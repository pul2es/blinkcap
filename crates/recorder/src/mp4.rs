//! Makes an ordinary MP4 out of a fragmented one: the sound and picture data is copied as it is,
//! and the tables of all fragments become one table at the end.
//!
//! Media Foundation could do this, but its reader leaves out the pictures between the start of a
//! fragment and a key picture inside it, without an error.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Error, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;

type Name = [u8; 4];

/// Far beyond a real fragment (half a second) or its table; a damaged number may say anything.
const MOST_SAMPLES: u32 = 1 << 20;
const MOST_TABLE: u64 = 64 << 20;
/// How much a crash can cut off at most, if nothing before shows how large fragments are.
const LAST_FRAGMENT: u64 = 16 << 20;

fn broken(what: &str) -> Error {
    Error::new(
        ErrorKind::InvalidData,
        format!("the recording is damaged ({what})"),
    )
}

/// Reads numbers from a box and never beyond its end.
struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let (first, rest) = self
            .0
            .split_first_chunk()
            .ok_or_else(|| broken("a box ends too early"))?;
        self.0 = rest;
        Ok(*first)
    }

    fn u32(&mut self) -> io::Result<u32> {
        self.take().map(u32::from_be_bytes)
    }

    fn u64(&mut self) -> io::Result<u64> {
        self.take().map(u64::from_be_bytes)
    }

    fn u32_if(&mut self, there: bool) -> io::Result<Option<u32>> {
        there.then(|| self.u32()).transpose()
    }
}

/// The boxes inside a box: name and content.
fn children(mut data: &[u8]) -> io::Result<Vec<(Name, &[u8])>> {
    let mut found = Vec::new();
    while data.len() >= 8 {
        let mut head = Cursor(data);
        let size = head.u32()? as usize;
        let name = head.take()?;
        let content = data
            .get(8..size)
            .ok_or_else(|| broken("a box has a wrong size"))?;
        found.push((name, content));
        data = &data[size..];
    }
    Ok(found)
}

fn child<'a>(data: &'a [u8], name: &Name) -> io::Result<&'a [u8]> {
    let found = children(data)?.into_iter().find(|(other, _)| other == name);
    found
        .map(|(_, content)| content)
        .ok_or_else(|| broken("a box is missing"))
}

fn write_box(name: &Name, content: &[u8]) -> Vec<u8> {
    let mut all = Vec::with_capacity(content.len() + 8);
    all.extend((content.len() as u32 + 8).to_be_bytes());
    all.extend(name);
    all.extend(content);
    all
}

/// A box that is a table: version and flags, the number of rows, the rows.
fn write_table(name: &Name, count: usize, rows: impl IntoIterator<Item = u32>) -> Vec<u8> {
    let mut content = vec![0; 4];
    content.extend((count as u32).to_be_bytes());
    content.extend(rows.into_iter().flat_map(u32::to_be_bytes));
    write_box(name, &content)
}

#[derive(Clone, Copy, Default)]
struct Defaults {
    duration: u32,
    size: u32,
    flags: u32,
}

struct Sample {
    size: u32,
    duration: u32,
    shift: u32,
    key: bool,
}

/// Samples that lie one after the other in the file.
struct Chunk {
    offset: u64,
    /// Where it is in the new file.
    place: u64,
    samples: u32,
    bytes: u64,
}

#[derive(Default)]
struct Track {
    defaults: Defaults,
    samples: Vec<Sample>,
    chunks: Vec<Chunk>,
}

/// Samples of one track inside a fragment.
struct Run {
    track: u32,
    chunk: Chunk,
    samples: Vec<Sample>,
}

/// Reads the tables of one fragment. Returns its runs, and where its data ends.
fn read_fragment(
    moof: &[u8],
    start: u64,
    tracks: &HashMap<u32, Track>,
) -> io::Result<(Vec<Run>, u64)> {
    let (mut found, mut end) = (Vec::new(), 0);
    for (_, traf) in children(moof)?
        .into_iter()
        .filter(|(name, _)| name == b"traf")
    {
        let mut head = Cursor(child(traf, b"tfhd")?);
        let flags = head.u32()?;
        let id = head.u32()?;
        let track = tracks
            .get(&id)
            .ok_or_else(|| broken("a track is unknown"))?;
        let base = if flags & 1 != 0 { head.u64()? } else { start };
        head.u32_if(flags & 2 != 0)?;
        let defaults = Defaults {
            duration: head
                .u32_if(flags & 8 != 0)?
                .unwrap_or(track.defaults.duration),
            size: head
                .u32_if(flags & 0x10 != 0)?
                .unwrap_or(track.defaults.size),
            flags: head
                .u32_if(flags & 0x20 != 0)?
                .unwrap_or(track.defaults.flags),
        };
        let mut next = base;
        for (_, trun) in children(traf)?
            .into_iter()
            .filter(|(name, _)| name == b"trun")
        {
            let mut run = Cursor(trun);
            let flags = run.u32()?;
            let count = run.u32()?;
            if count > MOST_SAMPLES {
                return Err(broken("a fragment is too long"));
            }
            if let Some(shift) = run.u32_if(flags & 1 != 0)? {
                next = base.saturating_add_signed(shift as i32 as i64);
            }
            let mut first_flags = run.u32_if(flags & 4 != 0)?;
            let (offset, mut samples) = (next, Vec::new());
            for _ in 0..count {
                let duration = run.u32_if(flags & 0x100 != 0)?.unwrap_or(defaults.duration);
                let size = run.u32_if(flags & 0x200 != 0)?.unwrap_or(defaults.size);
                let own = run.u32_if(flags & 0x400 != 0)?;
                let shift = run.u32_if(flags & 0x800 != 0)?.unwrap_or(0);
                let about = own.or(first_flags.take()).unwrap_or(defaults.flags);
                samples.push(Sample {
                    size,
                    duration,
                    shift,
                    key: about & 0x1_0000 == 0,
                });
                next += size as u64;
            }
            end = end.max(next);
            found.push(Run {
                track: id,
                chunk: Chunk {
                    offset,
                    place: 0,
                    samples: count,
                    bytes: next - offset,
                },
                samples,
            });
        }
    }
    Ok((found, end))
}

/// A fragmented film with its tables read.
pub struct Film {
    input: BufReader<File>,
    moov: Vec<u8>,
    tracks: HashMap<u32, Track>,
    /// Track and number of each chunk, in the order of the file.
    order: Vec<(u32, usize)>,
    /// Bytes at the end that cannot be read, beyond the one fragment that a crash cuts off.
    pub lost: u64,
}

impl Film {
    /// Reads all tables up to the end, the last whole fragment, or damage.
    pub fn read(from: &Path) -> io::Result<Self> {
        let file = File::open(from)?;
        let length = file.metadata()?.len();
        let mut film = Self {
            input: BufReader::new(file),
            moov: Vec::new(),
            tracks: HashMap::new(),
            order: Vec::new(),
            lost: 0,
        };
        // Beginnings of the fragment being read, and the size of the largest one.
        let (mut at, mut fragment, mut largest) = (0, 0, 0);
        let mut damaged = false;
        while at + 8 <= length {
            match film.read_box(at, length) {
                Ok(Some((name, end))) => {
                    if name == *b"moof" {
                        fragment = at;
                    } else if name == *b"mdat" {
                        largest = largest.max(end - fragment);
                    }
                    at = end;
                }
                Ok(None) => break,
                Err(error) if error.kind() == ErrorKind::InvalidData => {
                    damaged = true;
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        let rest = length - at.min(length);
        // Fragments differ in size, so a cut one may be larger than those before.
        let cut = if largest == 0 {
            LAST_FRAGMENT
        } else {
            4 * largest + (1 << 20)
        };
        if damaged || rest > cut {
            film.lost = rest;
        }
        Ok(film)
    }

    /// Reads the box at `at`. Returns its name and end, or None if it is not whole.
    fn read_box(&mut self, at: u64, length: u64) -> io::Result<Option<(Name, u64)>> {
        self.input.seek(SeekFrom::Start(at))?;
        let mut head = [0; 16];
        let there = (length - at).min(16) as usize;
        self.input.read_exact(&mut head[..there])?;
        let mut cursor = Cursor(&head);
        let (short, name) = (cursor.u32()? as u64, cursor.take::<4>()?);
        let (size, start) = if short == 1 {
            (cursor.u64()?, 16)
        } else {
            (short, 8)
        };
        // Cut off by a crash, or a length that was never filled in.
        if size < start || size > length - at {
            return Ok(None);
        }
        if name == *b"moov" || name == *b"moof" {
            if size > MOST_TABLE {
                return Err(broken("a table is too long"));
            }
            let mut content = vec![0; (size - start) as usize];
            self.input.seek(SeekFrom::Start(at + start))?;
            self.input.read_exact(&mut content)?;
            if name == *b"moov" {
                self.tracks = read_tracks(&content)?;
                self.moov = content;
            } else {
                let (runs, end) = read_fragment(&content, at, &self.tracks)?;
                if end > length {
                    return Ok(None);
                }
                for run in runs {
                    if let Some(track) = self.tracks.get_mut(&run.track) {
                        self.order.push((run.track, track.chunks.len()));
                        track.chunks.push(run.chunk);
                        track.samples.extend(run.samples);
                    }
                }
            }
        }
        Ok(Some((name, at + size)))
    }

    pub fn pictures(&self) -> io::Result<u64> {
        let mut pictures = 0;
        for (_, trak) in children(&self.moov)?
            .into_iter()
            .filter(|(name, _)| name == b"trak")
        {
            if is_video(child(trak, b"mdia")?)? {
                pictures += self
                    .tracks
                    .get(&track_id(trak)?)
                    .map_or(0, |track| track.samples.len() as u64);
            }
        }
        Ok(pictures)
    }

    /// Writes an ordinary MP4 to the new file `to`.
    pub fn write(&mut self, to: &Path) -> io::Result<()> {
        let Self {
            input,
            moov,
            tracks,
            order,
            ..
        } = self;
        let mut output = File::create_new(to)?;
        output.write_all(&write_box(b"ftyp", b"mp42\0\0\0\0mp41isom"))?;
        // The long form of the length, for films of more than 4 GB.
        let bytes: u64 = tracks
            .values()
            .flat_map(|track| &track.chunks)
            .map(|chunk| chunk.bytes)
            .sum();
        output.write_all(&1u32.to_be_bytes())?;
        output.write_all(b"mdat")?;
        output.write_all(&(bytes + 16).to_be_bytes())?;
        let mut place = output.stream_position()?;
        let mut buffer = vec![0; 1 << 20];
        for (id, index) in order {
            let Some(chunk) = tracks
                .get_mut(id)
                .and_then(|track| track.chunks.get_mut(*index))
            else {
                continue;
            };
            input.seek(SeekFrom::Start(chunk.offset))?;
            let mut left = chunk.bytes;
            while left > 0 {
                let part = &mut buffer[..left.min(1 << 20) as usize];
                input.read_exact(part)?;
                output.write_all(part)?;
                left -= part.len() as u64;
            }
            chunk.place = place;
            place += chunk.bytes;
        }
        output.write_all(&write_moov(moov, tracks)?)?;
        // The growing file is deleted next, so this one has to be on the disk.
        output.sync_all()
    }
}

/// Whether an mdia box describes pictures.
fn is_video(mdia: &[u8]) -> io::Result<bool> {
    Ok(child(mdia, b"hdlr")?.get(8..12) == Some(b"vide"))
}

fn read_tracks(moov: &[u8]) -> io::Result<HashMap<u32, Track>> {
    let mut tracks = HashMap::new();
    for (name, content) in children(moov)? {
        if name == *b"trak" {
            tracks
                .entry(track_id(content)?)
                .or_insert_with(Track::default);
        } else if name == *b"mvex" {
            for (_, trex) in children(content)?
                .into_iter()
                .filter(|(name, _)| name == b"trex")
            {
                let mut cursor = Cursor(trex);
                cursor.u32()?;
                let id = cursor.u32()?;
                cursor.u32()?;
                let defaults = Defaults {
                    duration: cursor.u32()?,
                    size: cursor.u32()?,
                    flags: cursor.u32()?,
                };
                tracks.entry(id).or_insert_with(Track::default).defaults = defaults;
            }
        }
    }
    Ok(tracks)
}

/// Where the times of mvhd, tkhd and mdhd end and the next field begins.
fn after_times(content: &[u8]) -> usize {
    if content.first() == Some(&1) { 20 } else { 12 }
}

fn track_id(trak: &[u8]) -> io::Result<u32> {
    let head = child(trak, b"tkhd")?;
    Cursor(head.get(after_times(head)..).unwrap_or_default()).u32()
}

/// Units per second of an mvhd or mdhd.
fn time_scale(head: &[u8]) -> io::Result<u32> {
    let scale = Cursor(head.get(after_times(head)..).unwrap_or_default()).u32()?;
    if scale == 0 {
        Err(broken("a time scale is 0"))
    } else {
        Ok(scale)
    }
}

/// A copy of mvhd, tkhd or mdhd with another length.
fn with_duration(head: &[u8], duration: u64, is_track: bool) -> io::Result<Vec<u8>> {
    let mut head = head.to_vec();
    // The length follows the time scale, or in a track its number and a reserved field.
    let at = after_times(&head) + if is_track { 8 } else { 4 };
    let long = head.first() == Some(&1);
    let place = head
        .get_mut(at..at + if long { 8 } else { 4 })
        .ok_or_else(|| broken("a head is too short"))?;
    if long {
        place.copy_from_slice(&duration.to_be_bytes());
    } else {
        place.copy_from_slice(&u32::try_from(duration).unwrap_or(u32::MAX).to_be_bytes());
    }
    Ok(head)
}

fn write_moov(old: &[u8], tracks: &HashMap<u32, Track>) -> io::Result<Vec<u8>> {
    let head = child(old, b"mvhd")?;
    let scale = time_scale(head)? as u64;
    let (mut longest, mut content) = (0, Vec::new());
    for (name, part) in children(old)? {
        match &name {
            b"trak" => {
                let track = tracks
                    .get(&track_id(part)?)
                    .ok_or_else(|| broken("a track is unknown"))?;
                let mdia = child(part, b"mdia")?;
                let own_scale = time_scale(child(mdia, b"mdhd")?)? as u64;
                let duration: u64 = track
                    .samples
                    .iter()
                    .map(|sample| sample.duration as u64)
                    .sum();
                let in_film = (duration * scale).div_ceil(own_scale);
                longest = longest.max(in_film);
                let mut trak = Vec::new();
                for (name, part) in children(part)? {
                    trak.extend(match &name {
                        b"tkhd" => write_box(&name, &with_duration(part, in_film, true)?),
                        b"mdia" => write_mdia(part, track, duration)?,
                        _ => write_box(&name, part),
                    });
                }
                content.extend(write_box(b"trak", &trak));
            }
            // The first is written below, the second announces fragments.
            b"mvhd" | b"mvex" => {}
            _ => content.extend(write_box(&name, part)),
        }
    }
    let mut all = write_box(b"mvhd", &with_duration(head, longest, false)?);
    all.extend(content);
    Ok(write_box(b"moov", &all))
}

fn write_mdia(old: &[u8], track: &Track, duration: u64) -> io::Result<Vec<u8>> {
    let mut mdia = Vec::new();
    for (name, part) in children(old)? {
        mdia.extend(match &name {
            b"mdhd" => write_box(&name, &with_duration(part, duration, false)?),
            b"minf" => {
                let mut minf = Vec::new();
                for (name, part) in children(part)? {
                    minf.extend(match &name {
                        b"stbl" => write_box(&name, &write_tables(child(part, b"stsd")?, track)),
                        _ => write_box(&name, part),
                    });
                }
                write_box(&name, &minf)
            }
            _ => write_box(&name, part),
        });
    }
    Ok(write_box(b"mdia", &mdia))
}

/// Equal neighbours as (how many, value).
fn runs(values: impl Iterator<Item = u32>) -> Vec<[u32; 2]> {
    let mut runs: Vec<[u32; 2]> = Vec::new();
    for value in values {
        match runs.last_mut() {
            Some([count, same]) if *same == value => *count += 1,
            _ => runs.push([1, value]),
        }
    }
    runs
}

fn write_tables(description: &[u8], track: &Track) -> Vec<u8> {
    let Track {
        samples, chunks, ..
    } = track;
    let mut all = write_box(b"stsd", description);
    let durations = runs(samples.iter().map(|sample| sample.duration));
    all.extend(write_table(
        b"stts",
        durations.len(),
        durations.into_iter().flatten(),
    ));
    if samples.iter().any(|sample| sample.shift != 0) {
        let shifts = runs(samples.iter().map(|sample| sample.shift));
        all.extend(write_table(
            b"ctts",
            shifts.len(),
            shifts.into_iter().flatten(),
        ));
    }
    // Without this table every sample is a key one, as in sound.
    if samples.iter().any(|sample| !sample.key) {
        let keys: Vec<u32> = (1..)
            .zip(samples)
            .filter(|(_, sample)| sample.key)
            .map(|(number, _)| number)
            .collect();
        all.extend(write_table(b"stss", keys.len(), keys));
    }
    let mut first = 1;
    let mut rows = Vec::new();
    for [count, samples] in runs(chunks.iter().map(|chunk| chunk.samples)) {
        rows.push([first, samples, 1]);
        first += count;
    }
    all.extend(write_table(b"stsc", rows.len(), rows.into_iter().flatten()));
    // One number more than other tables: a common size, 0 for "each has its own".
    let sizes = [samples.len() as u32]
        .into_iter()
        .chain(samples.iter().map(|sample| sample.size));
    all.extend(write_table(b"stsz", 0, sizes));
    let places = chunks.iter().map(|chunk| chunk.place);
    if chunks.iter().all(|chunk| chunk.place <= u32::MAX as u64) {
        all.extend(write_table(
            b"stco",
            chunks.len(),
            places.map(|place| place as u32),
        ));
    } else {
        let halves = places.flat_map(|place| [(place >> 32) as u32, place as u32]);
        all.extend(write_table(b"co64", chunks.len(), halves));
    }
    all
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn head(id: u32, scale: u32) -> Vec<u8> {
        [0, 0, 0, if id > 0 { id } else { scale }, 0, 0, 0]
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    /// A film of tiny fragments with two pictures each.
    pub fn film(fragments: u32) -> Vec<u8> {
        let kind = [&[0; 8][..], b"vide", &[0; 12]].concat();
        let stbl = write_box(b"stbl", &write_box(b"stsd", b"codec"));
        let mdia = [
            write_box(b"mdhd", &head(0, 60_000)),
            write_box(b"hdlr", &kind),
            write_box(b"minf", &stbl),
        ]
        .concat();
        let trak = [write_box(b"tkhd", &head(1, 0)), write_box(b"mdia", &mdia)].concat();
        let moov = [
            write_box(b"mvhd", &head(0, 48_000)),
            write_box(b"trak", &trak),
            write_box(b"mvex", b""),
        ]
        .concat();
        let mut film = write_box(b"moov", &moov);
        for number in 0..fragments {
            // Two pictures of 3 and 5 bytes; the second of each fragment is the key one.
            let start = film.len() as u64;
            let tfhd = [0u32, 1].map(u32::to_be_bytes).concat();
            let trun = [0x701, 2, 76 + 20 + 8, 1000, 3, 0x1_0000, 1000, 5, 0]
                .map(u32::to_be_bytes)
                .concat();
            let traf = [write_box(b"tfhd", &tfhd), write_box(b"trun", &trun)].concat();
            film.extend(write_box(b"moof", &write_box(b"traf", &traf)));
            assert_eq!(film.len() as u64 - start, 8 + 8 + 16 + 44);
            film.extend(write_box(b"free", &[0; 12]));
            film.extend(write_box(b"mdat", &[number as u8; 8]));
        }
        film
    }

    #[test]
    fn keeps_every_whole_fragment() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("blinkcap-mp4-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let (from, to) = (folder.join("from.mp4"), folder.join("to.mp4"));
        let mut film = film(3);
        // A crash in the middle of the last fragment.
        film.truncate(film.len() - 4);
        std::fs::write(&from, film)?;
        let mut film = Film::read(&from)?;
        film.write(&to)?;
        assert_eq!((film.pictures()?, film.lost), (4, 0));
        drop(film);
        let made = std::fs::read(&to);
        let _ = std::fs::remove_dir_all(&folder);
        let made = made?;
        assert_eq!(
            made[24..]
                .windows(16)
                .filter(|part| *part == [[0; 8], [1; 8]].concat())
                .count(),
            1
        );
        for table in [
            write_table(b"stts", 1, [4, 1000]),
            write_table(b"stss", 2, [2, 4]),
            write_table(b"stsc", 1, [1, 2, 1]),
            write_table(b"stsz", 0, [4, 3, 5, 3, 5]),
            write_table(b"stco", 2, [40, 48]),
        ] {
            assert!(
                made.windows(table.len()).any(|part| part == table),
                "{:?} is missing",
                &table[4..8]
            );
        }
        Ok(())
    }
}
