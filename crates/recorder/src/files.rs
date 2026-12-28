//! Files: the growing film in the work folder, the finished one at its place, and what a crash left.

use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetVolumeInformationW, GetVolumePathNameW, MOVE_FILE_FLAGS, MoveFileExW,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{HSTRING, PCWSTR};

use crate::Recovered;
use crate::mp4::Film;
use crate::system::explain;

/// Ends of the names of files that are not finished.
const GROWING: &str = ".recording.mp4";
const SAVING: &str = ".saving.mp4";
/// Kept because something in it could not be read; [`recover`] does not touch these.
const DAMAGED: &str = ".damaged.mp4";
/// How long to wait for another program to let go of a new file.
const PATIENCE: Duration = Duration::from_secs(2);
/// Room to leave on a disk.
const SPARE: u64 = 64 << 20;

/// A file smaller than this that cannot be read has only a beginning and no fragment.
const LEAST_FILM: u64 = 8 << 10;

/// Bytes this user may still write there. None if Windows does not know.
pub fn free_space(folder: &Path) -> Option<u64> {
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Name for the growing film. It carries the final name, so that a crash does not lose it.
pub fn growing(work_dir: &Path, file: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .unwrap_or("Recording".as_ref())
        .to_string_lossy()
        .into_owned();
    numbered(|number| work_dir.join(format!("{stem}{number}{GROWING}")))
        .find(|path| !path.exists())
        .unwrap_or_else(|| work_dir.join(format!("{stem}{GROWING}")))
}

/// "", " (2)", " (3)" and so on.
fn numbered(name: impl Fn(&str) -> PathBuf) -> impl Iterator<Item = PathBuf> {
    (1..10_000).map(move |number| {
        if number == 1 {
            name("")
        } else {
            name(&format!(" ({number})"))
        }
    })
}

/// Keeps a file from being taken for a left-over while it is not open elsewhere.
pub fn hold(path: &Path) -> Option<File> {
    File::open(path).ok()
}

/// Moves within a disk without ever replacing a file; returns where it ended up.
fn move_new(from: &Path, folder: &Path, stem: &str, end: &str) -> Result<PathBuf, String> {
    let deadline = Instant::now() + PATIENCE;
    for path in numbered(|number| folder.join(format!("{stem}{number}{end}"))) {
        while !path.exists() {
            let flags = MOVE_FILE_FLAGS(0);
            let moved =
                unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(path.as_path()), flags) };
            let Err(error) = moved else { return Ok(path) };
            // Virus scanners and indexers open new files for a moment.
            let busy = [
                ERROR_SHARING_VIOLATION,
                ERROR_ACCESS_DENIED,
                ERROR_LOCK_VIOLATION,
            ]
            .iter()
            .any(|code| code.to_hresult() == error.code());
            if path.exists() {
                // Someone else was quicker with this name.
                break;
            }
            if !busy || Instant::now() > deadline {
                return Err(explain("it could not be renamed")(error));
            }
            sleep(Duration::from_millis(100));
        }
    }
    Err("there are too many files with this name".into())
}

/// The Videos folder of Windows, for when the chosen one cannot be used.
fn spare_folder() -> Option<PathBuf> {
    unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok()?;
        let folder = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as _));
        Some(PathBuf::from(folder?).join("Blinkcap"))
    }
}

/// Largest file that the disk of this folder can hold, if there is a limit that matters.
fn largest_file(folder: &Path) -> Option<u64> {
    let (mut root, mut kind) = ([0; 261], [0; 32]);
    unsafe {
        GetVolumePathNameW(&HSTRING::from(folder), &mut root).ok()?;
        let root = PCWSTR(root.as_ptr());
        GetVolumeInformationW(root, None, None, None, None, Some(&mut kind)).ok()?;
    }
    // FAT and FAT32; exFAT has no such limit.
    String::from_utf16_lossy(&kind)
        .starts_with("FAT")
        .then_some(u32::MAX as u64)
}

/// Makes the folder if needed and tries whether files can be written there.
pub fn check_folder(folder: &Path) -> std::io::Result<()> {
    fs::create_dir_all(folder)?;
    let trial = folder.join(format!(".blinkcap-{}.tmp", std::process::id()));
    File::create(&trial)?;
    fs::remove_file(&trial)
}

#[derive(Debug)]
pub struct Saved {
    pub file: PathBuf,
    /// What is not as the user expects.
    pub note: Option<String>,
}

#[derive(Debug)]
pub enum Unsaved {
    /// Nothing was recorded.
    Empty,
    /// The film is still where it grew, and the next [`recover`] will try again.
    Waiting { file: PathBuf, why: String },
    /// Nothing in it can be read. It is kept under this name and not tried again.
    Damaged { file: PathBuf, why: String },
}

/// Makes the finished film out of the growing one and removes that.
pub fn save(growing: &Path, file: &Path) -> Result<Saved, Unsaved> {
    save_with(growing, file, spare_folder().as_deref())
}

fn save_with(growing: &Path, file: &Path, spare: Option<&Path>) -> Result<Saved, Unsaved> {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let size = fs::metadata(growing).map_or(0, |about| about.len());
    let waiting = |why: String| Unsaved::Waiting {
        file: growing.to_owned(),
        why,
    };
    let keep = || {
        let folder = growing.parent().unwrap_or(Path::new(""));
        move_new(growing, folder, &stem, DAMAGED).unwrap_or_else(|_| growing.to_owned())
    };
    let read = Film::read(growing).and_then(|film| Ok((film.pictures()?, film)));
    let mut film = match read {
        Ok((pictures, film)) if pictures > 0 => film,
        Err(error) if !is_damage(&error) => return Err(waiting(error.to_string())),
        _ if size < LEAST_FILM => return Err(Unsaved::Empty),
        other => {
            let why = other.err().map_or_else(
                || "the recording has no complete part".to_string(),
                |error| error.to_string(),
            );
            return Err(Unsaved::Damaged { file: keep(), why });
        }
    };

    let wanted = file.parent().unwrap_or(Path::new(""));
    let folders: Vec<&Path> = [wanted]
        .into_iter()
        .chain(spare.filter(|spare| *spare != wanted))
        .collect();
    let mut problem = None;
    for &folder in &folders {
        match save_in(&mut film, size, folder, &stem) {
            Ok(file) => {
                let mut notes = Vec::new();
                if let Some(why) = problem {
                    notes.push(moved_note(wanted, folder, why));
                }
                let lost = film.lost;
                drop(film);
                if lost > 0 {
                    let kept = keep();
                    notes.push(format!(
                        "The last {} MB of the recording are damaged and not in the video. The damaged file is kept: {}.",
                        lost.div_ceil(1 << 20),
                        kept.display()
                    ));
                } else {
                    let _ = fs::remove_file(growing);
                }
                let note = (!notes.is_empty()).then(|| notes.join(" "));
                return Ok(Saved { file, note });
            }
            // The first reason is about the folder that the user chose.
            Err(why) => drop(problem.get_or_insert(why)),
        }
    }
    drop(film);
    let why = problem.unwrap_or_default();
    // No room for a second copy, but on the same disk the recording itself can move.
    for &folder in &folders {
        if fs::create_dir_all(folder).is_ok()
            && let Ok(file) = move_new(growing, folder, &stem, ".mp4")
        {
            let mut note = format!(
                "The video was kept in its recording format, which some editors cannot open: {why}."
            );
            if folder != wanted {
                note = format!("{note} It is in {}.", folder.display());
            }
            return Ok(Saved {
                file,
                note: Some(note),
            });
        }
    }
    Err(waiting(why))
}

fn moved_note(wanted: &Path, folder: &Path, why: String) -> String {
    format!(
        "The video could not be saved in {} ({why}), so it is in {}.",
        wanted.display(),
        folder.display()
    )
}

/// Whether the content of a file is wrong, and not the access to it.
fn is_damage(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::InvalidData | ErrorKind::UnexpectedEof
    )
}

fn save_in(film: &mut Film, size: u64, folder: &Path, stem: &str) -> Result<PathBuf, String> {
    // Looked at before the copy, which may take minutes.
    fs::create_dir_all(folder).map_err(|error| format!("the folder cannot be used: {error}"))?;
    if largest_file(folder).is_some_and(|most| size > most) {
        return Err("its disk cannot hold files of more than 4 GB".into());
    }
    if free_space(folder).is_some_and(|free| free < size + SPARE) {
        return Err("there is not enough room on the disk".into());
    }
    let half = folder.join(format!("{stem}{SAVING}"));
    let _ = fs::remove_file(&half);
    let result = film
        .write(&half)
        .map_err(|error| error.to_string())
        .and_then(|()| move_new(&half, folder, stem, ".mp4"));
    if result.is_err() {
        let _ = fs::remove_file(&half);
    }
    result
}

/// Turns recordings that a crash left in `work_dir` into normal MP4 files in `into` and returns
/// them. Like [`recover_all`], without the reasons for what could not be done.
pub fn recover(work_dir: &Path, into: &Path) -> Vec<PathBuf> {
    recover_all(work_dir, into)
        .into_iter()
        .filter_map(|recovered| match recovered {
            Recovered::Saved { file, .. } => Some(file),
            _ => None,
        })
        .collect()
}

/// Turns recordings that a crash left in `work_dir` into normal MP4 files in `into`, or in the
/// Videos folder if `into` cannot be used. Files that a running recorder still uses are skipped.
/// May take a while for long ones.
pub fn recover_all(work_dir: &Path, into: &Path) -> Vec<Recovered> {
    recover_with(work_dir, into, spare_folder().as_deref())
}

fn recover_with(work_dir: &Path, into: &Path, spare: Option<&Path>) -> Vec<Recovered> {
    let Ok(files) = fs::read_dir(work_dir) else {
        return Vec::new();
    };
    // Collected first: saving adds files to this folder and removes some.
    let left: Vec<(String, PathBuf)> = files
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let stem = path.file_name()?.to_str()?.strip_suffix(GROWING)?;
            Some((stem.to_owned(), path))
        })
        .collect();
    let mut found = Vec::new();
    for (stem, path) in left {
        // Opens only if nobody else has it open.
        if OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path)
            .is_err()
        {
            continue;
        }
        // The crash may have come while the film was being saved.
        let _ = fs::remove_file(into.join(format!("{stem}{SAVING}")));
        found.push(
            match save_with(&path, &into.join(format!("{stem}.mp4")), spare) {
                Ok(Saved { file, note }) => Recovered::Saved { file, note },
                Err(Unsaved::Empty) => {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                Err(Unsaved::Waiting { file, why }) => Recovered::Waiting { file, why },
                Err(Unsaved::Damaged { file, why }) => Recovered::Damaged { file, why },
            },
        );
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::tests::film;

    /// Folders for one test, removed at its end.
    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> std::io::Result<Self> {
            let root = std::env::temp_dir().join(format!("blinkcap-{name}-{}", std::process::id()));
            fs::create_dir_all(root.join("work"))?;
            Ok(Self(root))
        }

        fn growing(&self, content: &[u8]) -> std::io::Result<PathBuf> {
            let path = self.0.join("work").join(format!("film{GROWING}"));
            fs::write(&path, content)?;
            Ok(path)
        }

        fn recover(&self, into: &str) -> Vec<Recovered> {
            recover_with(
                &self.0.join("work"),
                &self.0.join(into),
                Some(&self.0.join("spare")),
            )
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn unreadable_films_are_kept_once() -> std::io::Result<()> {
        let place = Place::new("unreadable")?;
        let growing = place.growing(&vec![0; 1 << 20])?;
        let found = place.recover("out");
        let [Recovered::Damaged { file, .. }] = &found[..] else {
            panic!("{found:?}")
        };
        assert_eq!(fs::metadata(file)?.len(), 1 << 20);
        assert!(!growing.exists() && place.recover("out").is_empty());

        // Only a beginning: nothing was recorded.
        let growing = place.growing(&film(0))?;
        assert!(place.recover("out").is_empty() && !growing.exists());
        Ok(())
    }

    #[test]
    fn a_damaged_end_is_kept_beside_the_film() -> std::io::Result<()> {
        let place = Place::new("damaged")?;
        let content = [film(3), vec![0; 3 << 20], film(3)].concat();
        place.growing(&content)?;
        let found = place.recover("out");
        let [
            Recovered::Saved {
                file,
                note: Some(note),
            },
        ] = &found[..]
        else {
            panic!("{found:?}")
        };
        assert!(
            file.ends_with("out/film.mp4") && note.contains("film.damaged.mp4"),
            "{note}"
        );
        let kept = place.0.join("work").join("film.damaged.mp4");
        assert_eq!(fs::metadata(kept)?.len(), content.len() as u64);
        assert!(place.recover("out").is_empty());
        Ok(())
    }

    #[test]
    fn another_folder_if_the_chosen_one_is_gone() -> std::io::Result<()> {
        let place = Place::new("gone")?;
        // A file where the folder should be cannot be used, like a missing disk.
        fs::write(place.0.join("out"), b"")?;
        let growing = place.growing(&film(3))?;
        let found = place.recover("out");
        let [
            Recovered::Saved {
                file,
                note: Some(_),
            },
        ] = &found[..]
        else {
            panic!("{found:?}")
        };
        assert!(file.ends_with("spare/film.mp4") && file.exists() && !growing.exists());
        Ok(())
    }

    #[test]
    fn waits_for_a_scanner_and_never_replaces() -> std::io::Result<()> {
        let place = Place::new("scanner")?;
        fs::write(place.0.join("film.mp4"), b"old")?;
        let growing = place.growing(b"new")?;
        // Open without sharing, as a scanner may do.
        let scanner = OpenOptions::new().read(true).share_mode(0).open(&growing)?;
        let ends = std::thread::spawn(move || {
            sleep(Duration::from_millis(400));
            drop(scanner);
        });
        let moved = move_new(&growing, &place.0, "film", ".mp4");
        let _ = ends.join();
        assert_eq!(moved, Ok(place.0.join("film (2).mp4")));
        assert_eq!(fs::read(place.0.join("film.mp4"))?, b"old");
        Ok(())
    }
}
