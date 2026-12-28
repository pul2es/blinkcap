//! The thread that makes the film: at every moment n / fps it writes the picture that was on the
//! screen then, whether or not that is a new one, and the sound follows a little behind.

use std::fs::{self, File};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};

use crate::capture::{Capture, Picture, Subject};
use crate::files::{self, Saved};
use crate::gpu::{Converter, Gpu};
use crate::layout::{HARDWARE, SOFTWARE, bit_rate, canvas, place};
use crate::sound::Source;
use crate::system::{Alarm, Com, Media, Signal, explain};
use crate::time::{RATE, SECOND, Timeline, now, sample_at, tick};
use crate::tone::{ToneMap, hdr_scale};
use crate::track::{Frame, fade};
use crate::writer::{Settings, Writer};
use crate::{Event, Options, Poster};

type Tell = Arc<dyn Fn(Event) + Send + Sync>;

/// Sound is mixed this long after it was heard, when packets of slow devices have arrived too.
const SOUND_DELAY: i64 = SECOND / 4;
/// Pictures reach us a few milliseconds after their time stamp.
const PICTURE_DELAY: i64 = SECOND / 125;
/// A window may show nothing new, or nothing at all, when the recording starts.
const FIRST_PICTURE: i64 = SECOND;
/// Further behind than this the computer slept or cannot keep up; that time is left out.
const TOO_LATE: i64 = 3 * SECOND;
/// The recording ends when the disk has less room than this.
const LEAST_ROOM: u64 = 300 << 20;
/// AAC works on blocks of this many samples.
const BLOCK: i64 = 1024;

/// What the handle and the threads share.
pub struct Shared {
    time: Mutex<Timeline>,
    discarded: AtomicBool,
    pub wake: Arc<Signal>,
    pub system: Arc<Source>,
    pub microphone: Arc<Source>,
}

impl Shared {
    pub fn time(&self) -> MutexGuard<'_, Timeline> {
        self.time.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn discard(&self) {
        self.discarded.store(true, Ordering::Release);
        self.time().end(now());
        self.wake.set();
    }

    fn is_discarded(&self) -> bool {
        self.discarded.load(Ordering::Acquire)
    }
}

pub fn start(options: Options, tell: Tell) -> Result<Arc<Shared>, String> {
    if options.fps != 30 && options.fps != 60 {
        return Err("Only 30 and 60 pictures per second are possible".into());
    }
    // The monitor or window is looked up in physical pixels whatever the caller's thread uses.
    let subject = physical(|| Subject::find(options.target))?;
    fs::create_dir_all(&options.work_dir)
        .map_err(|error| format!("The work folder cannot be made: {error}"))?;
    if files::free_space(&options.work_dir).is_some_and(|free| free < LEAST_ROOM) {
        return Err("The disk is nearly full. Free some space and try again".into());
    }
    let failed = explain("The recorder cannot start");
    let make = || {
        windows::core::Result::Ok(Shared {
            time: Mutex::default(),
            discarded: AtomicBool::new(false),
            wake: Arc::new(Signal::new()?),
            system: Arc::new(Source::new(false, None, options.system_sound)?),
            microphone: Arc::new(Source::new(
                true,
                options.microphone_id.clone(),
                options.microphone,
            )?),
        })
    };
    let shared = Arc::new(make().map_err(failed)?);
    let for_thread = shared.clone();
    thread::Builder::new()
        .name("recorder".into())
        .spawn(move || run(options, subject, for_thread, tell))
        .map_err(|error| format!("The recorder cannot start: {error}"))?;
    Ok(shared)
}

fn physical<T>(work: impl FnOnce() -> T) -> T {
    unsafe {
        let before = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let result = work();
        SetThreadDpiAwarenessContext(before);
        result
    }
}

/// How the film ended.
struct End {
    pictures: i64,
    poster: Option<Poster>,
    note: Option<String>,
}

fn run(options: Options, subject: Subject, shared: Arc<Shared>, tell: Tell) {
    let growing = files::growing(&options.work_dir, &options.file);
    let work = AssertUnwindSafe(|| {
        let _com = Com::new().map_err(explain("COM does not start"))?;
        let _media = Media::new().map_err(explain("Media Foundation does not start"))?;
        let sources = start_sources(&shared, &tell);
        // Whatever happens inside, the sound threads end before the film is finished.
        let result = catch_unwind(AssertUnwindSafe(|| {
            physical(|| film(&options, subject, &shared, &tell, &growing))
        }));
        shared.system.quit();
        shared.microphone.quit();
        for thread in sources {
            let _ = thread.join();
        }
        let result = result.unwrap_or_else(|_| Err("The recorder had an internal error".into()));
        Ok(conclude(&options, &shared, &growing, result))
    });
    let event = catch_unwind(work)
        .unwrap_or_else(|_| Err("The recorder had an internal error".into()))
        .unwrap_or_else(|why: String| Event::Failed { why, saved: None });
    tell(event);
}

fn start_sources(shared: &Shared, tell: &Tell) -> Vec<JoinHandle<()>> {
    [&shared.system, &shared.microphone]
        .into_iter()
        .filter_map(|source| {
            let (source, tell) = (source.clone(), tell.clone());
            let name = if source.microphone {
                "recorder microphone"
            } else {
                "recorder sound"
            };
            thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    source.run(|why| {
                        tell(Event::SoundLost {
                            microphone: source.microphone,
                            why,
                        })
                    })
                })
                .ok()
        })
        .collect()
}

/// Turns the growing file into the result and says how it went.
fn conclude(
    options: &Options,
    shared: &Shared,
    growing: &Path,
    result: Result<(End, Option<File>), String>,
) -> Event {
    let (end, _held, failure) = match result {
        Ok((end, held)) => (end, held, None),
        Err(why) => (
            End {
                pictures: 0,
                poster: None,
                note: None,
            },
            None,
            Some(why),
        ),
    };
    if shared.is_discarded() {
        let _ = fs::remove_file(growing);
        return Event::Discarded;
    }
    if !growing.exists() {
        return Event::Failed {
            why: failure.unwrap_or("Nothing was recorded".into()),
            saved: None,
        };
    }
    let saved = files::save(growing, &options.file);
    let (file, reason) = match saved {
        Ok(Saved::Normal(file)) => (file, None),
        Ok(Saved::Fragments(file, reason)) => (file, Some(reason)),
        Ok(Saved::Empty) => {
            let _ = fs::remove_file(growing);
            return Event::Failed {
                why: failure.unwrap_or("Nothing was recorded".into()),
                saved: None,
            };
        }
        Err(why) => {
            let why = failure.map_or(why.clone(), |first| format!("{first}. {why}"));
            return Event::Failed {
                why,
                saved: Some(growing.to_owned()),
            };
        }
    };
    if let Some(why) = failure {
        return Event::Failed {
            why,
            saved: Some(file),
        };
    }
    let reason = reason.map(|reason| {
        format!(
            "The video was kept in its recording format, which some editors cannot open: {reason}."
        )
    });
    let notes: Vec<String> = [end.note, reason].into_iter().flatten().collect();
    Event::Stopped {
        file,
        length: Duration::from_nanos(tick(end.pictures, options.fps) as u64 * 100),
        poster: end.poster,
        note: (!notes.is_empty()).then(|| notes.join(" ")),
    }
}

/// The parts that make a film.
struct Studio {
    subject: Subject,
    capture: Capture,
    converter: Converter,
    tone: Option<ToneMap>,
    gpu: Arc<Gpu>,
    writer: Writer,
    size: (u32, u32),
    poster: Option<Poster>,
    /// Pictures and sound samples written so far.
    pictures: i64,
    samples: i64,
}

fn film(
    options: &Options,
    subject: Subject,
    shared: &Shared,
    tell: &Tell,
    growing: &Path,
) -> Result<(End, Option<File>), String> {
    // Above normal: a busy computer should not make the pictures late.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    let alarm = Alarm::new().map_err(explain("The clock does not start"))?;
    let mut studio = Studio::open(options, subject, shared, growing)?;
    let held = files::hold(growing);
    studio.first_picture(shared, &alarm)?;

    shared.time().begin(now());
    tell(Event::Started);
    let result = studio.shoot(options, shared, &alarm);

    let Studio {
        writer,
        pictures,
        poster,
        capture,
        ..
    } = studio;
    drop(capture);
    let note = match (result, writer.finish()) {
        (Ok(note), Ok(())) => note,
        // The fragments written before are in the file; the rest of the work goes on with them.
        (Err(why), _) => return Err(why),
        (Ok(_), Err(error)) => {
            return Err(explain("The end of the video could not be written")(error));
        }
    };
    Ok((
        End {
            pictures,
            poster,
            note,
        },
        held,
    ))
}

impl Studio {
    fn open(
        options: &Options,
        subject: Subject,
        shared: &Shared,
        growing: &Path,
    ) -> Result<Self, String> {
        let gpu = Arc::new(Gpu::new().map_err(explain("The graphics card cannot be used"))?);
        let scale = hdr_scale(subject.monitor());
        // A screen that was asked for in HDR but cannot be converted is recorded as it comes.
        let tone = scale.and_then(|scale| ToneMap::new(gpu.clone(), scale).ok());
        let interval = tick(1, options.fps);
        let capture = Capture::new(
            &gpu,
            &subject,
            options.pointer,
            tone.is_some(),
            interval,
            shared.wake.clone(),
        )
        .map_err(explain(match subject {
            Subject::Window(_) => {
                "Windows does not let this window be recorded by itself. Record an area instead"
            }
            Subject::Monitor { .. } => "Windows does not let this screen be recorded",
        }))?;
        let part = subject.part(capture.size);
        let (width, height) = (part.width().max(0) as u32, part.height().max(0) as u32);

        let open = |hardware: bool| {
            let size = canvas(width, height, if hardware { HARDWARE } else { SOFTWARE });
            let bit_rate = bit_rate(size, options.fps, options.quality);
            let settings = Settings {
                size,
                fps: options.fps,
                bit_rate,
                hardware,
            };
            Writer::new(growing, &gpu, &settings).map(|writer| (writer, size))
        };
        // For trying out what a computer without a video encoder does.
        let hardware = std::env::var_os("BLINKCAP_SOFTWARE_ENCODER").is_none();
        let best = if hardware {
            open(true).ok().filter(|(writer, _)| writer.is_hardware())
        } else {
            None
        };
        let (writer, size) = match best {
            Some(best) => best,
            None => open(false).map_err(explain("The video encoder does not start"))?,
        };
        let converter = Converter::new(gpu.clone(), size)
            .map_err(explain("The graphics card cannot convert video"))?;
        Ok(Self {
            subject,
            capture,
            converter,
            tone,
            gpu,
            writer,
            size,
            poster: None,
            pictures: 0,
            samples: 0,
        })
    }

    /// Waits until there is something to show, so that the film does not begin with black.
    fn first_picture(&mut self, shared: &Shared, alarm: &Alarm) -> Result<(), String> {
        let deadline = now() + FIRST_PICTURE;
        while !self.capture.has_begun() && !shared.time().is_ended() && now() < deadline {
            alarm.sleep(deadline - now(), &shared.wake);
        }
        self.show(i64::MAX)?;
        if !self.converter.has_picture() {
            self.converter
                .blank()
                .map_err(explain("The first picture failed"))?;
        }
        Ok(())
    }

    /// Makes the picture of this real time the current one; without a new one the last stays.
    fn show(&mut self, time: i64) -> Result<(), String> {
        let Some(picture) = self.capture.take(time) else {
            return Ok(());
        };
        self.convert(&picture)
            .map_err(explain("A picture could not be converted"))
    }

    fn convert(&mut self, picture: &Picture) -> windows::core::Result<()> {
        let mut texture = picture.texture()?;
        if let Some(tone) = &mut self.tone {
            texture = tone.apply(&texture)?;
        }
        let (source, target) = place(self.subject.part(picture.size), self.size);
        self.converter.convert(&texture, source, target)?;
        if self.poster.is_none() {
            // Only an ornament: a film without it is still a film.
            self.poster = self.gpu.poster(&texture, source).ok();
        }
        Ok(())
    }

    /// Runs until the end of the film and returns a note if that was not the user's wish.
    fn shoot(
        &mut self,
        options: &Options,
        shared: &Shared,
        alarm: &Alarm,
    ) -> Result<Option<String>, String> {
        let fps = options.fps;
        let mut note = None;
        let mut next_look = now() + SECOND;
        let mut missing = 0;
        loop {
            if shared.is_discarded() {
                return Ok(None);
            }
            let time = now();
            if self.capture.is_closed() || time >= next_look {
                next_look = time + SECOND;
                let ended = shared.time().is_ended();
                if let Some(why) = self.trouble(options).filter(|_| !ended) {
                    shared.time().end(time);
                    note = Some(why);
                }
            }

            let start = tick(self.pictures, fps);
            let (real, ended, length) = {
                let line = shared.time();
                (
                    line.real(start),
                    line.is_ended(),
                    line.position(i64::MAX / 4),
                )
            };
            // Even a recording stopped at once has one picture; a file without any is none.
            let real = real.or((ended && self.pictures == 0).then_some(time));
            match real {
                Some(real) if time >= real + PICTURE_DELAY => {
                    let late = time - real;
                    if late > TOO_LATE && shared.time().skip(start, time) {
                        missing += late;
                        continue;
                    }
                    self.show(real)?;
                    self.write_picture()?;
                    let next = shared.time().real(tick(self.pictures, fps));
                    self.capture.want(next.unwrap_or(i64::MAX));
                    self.write_sound(shared, None)?;
                }
                Some(real) => alarm.sleep(real + PICTURE_DELAY - time, &shared.wake),
                // All pictures are written; the sound of the last quarter second is still to come.
                None if ended => {
                    let ready = shared.time().position(time - SOUND_DELAY) >= length;
                    if ready {
                        break;
                    }
                    alarm.sleep(SOUND_DELAY / 4, &shared.wake);
                }
                None => {
                    self.write_sound(shared, None)?;
                    // Paused. Look now and then whether the window is still there.
                    alarm.sleep(SECOND / 2, &shared.wake);
                }
            }
        }
        // As near to the length of the pictures as whole AAC blocks can be.
        let wanted = self.pictures * RATE / fps as i64;
        self.write_sound(shared, Some(((wanted + BLOCK / 2) / BLOCK).max(1) * BLOCK))?;
        if missing > 0 && note.is_none() {
            let seconds = (missing + SECOND / 2) / SECOND;
            note = Some(format!(
                "The computer slept or could not keep up: {seconds} s are left out."
            ));
        }
        Ok(note)
    }

    /// Something that ends the recording.
    fn trouble(&self, options: &Options) -> Option<String> {
        if self.capture.is_closed() || !self.subject.is_there() {
            return Some(self.subject.gone().into());
        }
        files::free_space(&options.work_dir)
            .is_some_and(|free| free < LEAST_ROOM)
            .then(|| "The disk is nearly full, so the recording ended there.".into())
    }

    fn write_picture(&mut self) -> Result<(), String> {
        let write = || {
            self.writer
                .picture(self.pictures, &self.converter.sample()?)
        };
        write().map_err(explain("The video could not be written"))?;
        self.pictures += 1;
        Ok(())
    }

    /// Mixes and writes the sound that is ready in whole blocks, or everything up to `end`.
    fn write_sound(&mut self, shared: &Shared, end: Option<i64>) -> Result<(), String> {
        // Never ahead of the pictures: time that is left out later must not have sound yet.
        let heard = sample_at(shared.time().position(now() - SOUND_DELAY));
        let ready = end.unwrap_or(heard.min(self.pictures * RATE / self.writer.fps() as i64));
        let mut mix = [[0.0; 2]; BLOCK as usize];
        while self.samples + BLOCK <= ready {
            let stretches = shared.time().stretches(self.samples, mix.len());
            mix.fill([0.0; 2]);
            let mut rest: &mut [Frame] = &mut mix;
            for stretch in stretches {
                let (part, after) = rest.split_at_mut(stretch.count);
                rest = after;
                if let Some(real) = stretch.real {
                    shared.system.track().add_to(real, part);
                    shared.microphone.track().add_to(real, part);
                    fade(part, stretch.since_cut, stretch.until_cut);
                }
            }
            self.writer
                .sound(self.samples, &mix)
                .map_err(explain("The sound could not be written"))?;
            self.samples += BLOCK;
        }
        Ok(())
    }
}
