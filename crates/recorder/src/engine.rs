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
use crate::files::{self, Saved, Unsaved};
use crate::gpu::{Converter, Gpu};
use crate::layout::{SOFTWARE, bit_rate, canvas, hardware, place};
use crate::sound::Source;
use crate::system::{Alarm, Awake, Com, Media, Signal, explain};
use crate::time::{RATE, SECOND, SOUND_DELAY, Step, Timeline, now, sample_at, tick};
use crate::tone::{ToneMap, hdr_scale};
use crate::track::{Frame, fade, mix};
use crate::writer::{Settings, Writer};
use crate::{Event, Options, Poster};

type Tell = Arc<dyn Fn(Event) + Send + Sync>;

/// A window may show nothing new, or nothing at all, when the recording starts.
const FIRST_PICTURE: i64 = SECOND;
/// The recording ends when the disk has less room than this.
const LEAST_ROOM: u64 = 300 << 20;
/// AAC works on blocks of this many samples.
const BLOCK: usize = 1024;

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
    let folder = options.file.parent().unwrap_or(Path::new(""));
    files::check_folder(folder)
        .map_err(|error| format!("Videos cannot be saved in {}: {error}", folder.display()))?;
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
    let Saved { file, note } = match files::save(growing, &options.file) {
        Ok(saved) => saved,
        Err(Unsaved::Empty) => {
            let _ = fs::remove_file(growing);
            return Event::Failed {
                why: failure.unwrap_or("Nothing was recorded".into()),
                saved: None,
            };
        }
        Err(Unsaved::Waiting { file, why }) => {
            let why = format!("The video could not be saved: {why}");
            return Event::Failed {
                why: failure.map_or(why.clone(), |first| format!("{first}. {why}")),
                saved: Some(file),
            };
        }
        Err(Unsaved::Damaged { file, why }) => {
            let why = format!(
                "The video cannot be read: {why}. It is kept: {}",
                file.display()
            );
            return Event::Failed {
                why: failure.map_or(why.clone(), |first| format!("{first}. {why}")),
                saved: None,
            };
        }
    };
    if let Some(why) = failure {
        return Event::Failed {
            why: note.map_or(why.clone(), |note| {
                format!("{why}. {}", note.trim_end_matches('.'))
            }),
            saved: Some(file),
        };
    }
    let microphone = shared.microphone.was_replaced().then(|| {
        "The microphone you chose was not connected all the time; the default one was recorded meanwhile."
            .to_string()
    });
    let notes: Vec<String> = [end.note, microphone, note].into_iter().flatten().collect();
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
    /// Brightness of the HDR screen that `tone` was made for; None on an ordinary screen.
    scale: Option<f32>,
    gpu: Arc<Gpu>,
    writer: Writer,
    size: (u32, u32),
    poster: Option<Poster>,
    /// Why the film is not made as it should be.
    encoder_note: Option<String>,
    /// Pictures and sound samples written so far.
    pictures: i64,
    samples: i64,
    /// Mixed sound that does not fill a block yet.
    waiting: Vec<Frame>,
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
        encoder_note,
        ..
    } = studio;
    drop(capture);
    let note = match (result, writer.finish()) {
        (Ok(note), Ok(())) => {
            let notes: Vec<String> = [note, encoder_note].into_iter().flatten().collect();
            (!notes.is_empty()).then(|| notes.join(" "))
        }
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
        let capture = start_capture(&gpu, &subject, options, tone.is_some(), shared).map_err(
            explain(match subject {
                Subject::Window(_) => {
                    "Windows does not let this window be recorded by itself. Record an area instead"
                }
                Subject::Monitor { .. } => "Windows does not let this screen be recorded",
            }),
        )?;
        let part = subject
            .part(capture.size)
            .ok_or("The chosen area is too small")?;
        let (width, height) = (part.width() as u32, part.height() as u32);
        let (writer, encoder_note) = open_writer(options, growing, &gpu, (width, height))?;
        let size = writer.size();
        let converter = Converter::new(gpu.clone(), size)
            .map_err(explain("The graphics card cannot convert video"))?;
        Ok(Self {
            subject,
            capture,
            converter,
            tone,
            scale,
            gpu,
            writer,
            size,
            poster: None,
            encoder_note,
            pictures: 0,
            samples: 0,
            waiting: Vec::new(),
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
        // The area is not on the screen any more: the last picture stays.
        let Some(part) = self.subject.part(picture.size) else {
            return Ok(());
        };
        let mut texture = picture.texture()?;
        if let Some(tone) = &mut self.tone {
            texture = tone.apply(&texture)?;
        }
        let (source, target) = place(part, self.size);
        self.converter.convert(&texture, source, target)?;
        if self.poster.is_none() {
            // Only an ornament: a film without it is still a film.
            self.poster = self.gpu.poster(&texture, source).ok();
        }
        Ok(())
    }

    /// The user may turn HDR on or off, change its brightness, or move the window to another
    /// screen. Without the matching conversion the film would be washed out or too dark.
    fn follow_colours(&mut self, options: &Options, shared: &Shared) {
        let scale = hdr_scale(self.subject.monitor());
        if scale == self.scale {
            return;
        }
        let tone = scale.and_then(|scale| ToneMap::new(self.gpu.clone(), scale).ok());
        if tone.is_some() != self.tone.is_some() {
            // The pictures come in another format. If that fails now, the next look tries again.
            let Ok(capture) =
                start_capture(&self.gpu, &self.subject, options, tone.is_some(), shared)
            else {
                return;
            };
            self.capture = capture;
        }
        (self.scale, self.tone) = (scale, tone);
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
        // Lets go by itself at the end, however that comes.
        let mut awake = Awake::new();
        loop {
            if shared.is_discarded() {
                return Ok(None);
            }
            let time = now();
            // Time that was slept through is left out before anything else can end the film late.
            let step = shared.time().step(time);
            if step == Step::Skipped {
                continue;
            }
            if self.capture.is_closed() || time >= next_look {
                next_look = time + SECOND;
                if !shared.time().is_ended() {
                    if let Some(why) = self.trouble(options) {
                        shared.time().end(time);
                        note = Some(why);
                        continue;
                    }
                    self.follow_colours(options, shared);
                }
            }
            awake.set(!matches!(step, Step::Paused | Step::Drain | Step::Done));
            match step {
                Step::Write(real) => {
                    self.show(real)?;
                    self.write_picture()?;
                    let next = {
                        let mut line = shared.time();
                        line.wrote(tick(self.pictures, fps));
                        line.real(tick(self.pictures, fps))
                    };
                    self.capture.want(next.unwrap_or(i64::MAX));
                    self.write_sound(shared, None)?;
                }
                Step::Wait(time) => alarm.sleep(time, &shared.wake),
                Step::Paused => {
                    self.write_sound(shared, None)?;
                    // Look now and then whether the window is still there.
                    alarm.sleep(SECOND / 2, &shared.wake);
                }
                Step::Drain => alarm.sleep(SOUND_DELAY / 4, &shared.wake),
                Step::Done => break,
                Step::Skipped => {}
            }
        }
        // As near to the length of the pictures as whole AAC blocks can be.
        let (wanted, block) = (self.pictures * RATE / fps as i64, BLOCK as i64);
        self.write_sound(shared, Some(((wanted + block / 2) / block).max(1) * block))?;
        let missing = shared.time().missing();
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

    /// Mixes the sound that is ready, or everything up to `end`, and writes it in whole blocks.
    fn write_sound(&mut self, shared: &Shared, end: Option<i64>) -> Result<(), String> {
        // Never ahead of the pictures: time that is left out later must not have sound yet.
        let heard = sample_at(shared.time().position(now() - SOUND_DELAY));
        let ready = end.unwrap_or(heard.min(self.pictures * RATE / self.writer.fps() as i64));
        loop {
            // Mixed up to the last sample and not only in whole blocks: during a long pause the
            // sources throw away what is still waiting for its block.
            let at = self.samples + self.waiting.len() as i64;
            let count = (ready - at).clamp(0, (BLOCK - self.waiting.len()) as i64) as usize;
            self.waiting.extend(mixed(shared, at, count));
            if self.waiting.len() < BLOCK || self.samples + BLOCK as i64 > ready {
                return Ok(());
            }
            self.writer
                .sound(self.samples, &self.waiting)
                .map_err(explain("The sound could not be written"))?;
            self.waiting.clear();
            self.samples += BLOCK as i64;
        }
    }
}

/// `count` samples of the film from `at` on, of both sources.
fn mixed(shared: &Shared, at: i64, count: usize) -> Vec<Frame> {
    let stretches = shared.time().stretches(at, count);
    let mut system = vec![[0.0; 2]; count];
    let mut microphone = vec![[0.0; 2]; count];
    let mut from = 0;
    for stretch in stretches {
        let part = from..from + stretch.count;
        from = part.end;
        if let Some(real) = stretch.real {
            for (source, sound) in [
                (&shared.system, &mut system[part.clone()]),
                (&shared.microphone, &mut microphone[part]),
            ] {
                source.track().add_to(real, sound);
                fade(sound, stretch.since_cut, stretch.until_cut);
            }
        }
    }
    let both = system.into_iter().zip(microphone);
    both.map(|(one, other)| [mix(one[0], other[0]), mix(one[1], other[1])])
        .collect()
}

fn start_capture(
    gpu: &Gpu,
    subject: &Subject,
    options: &Options,
    hdr: bool,
    shared: &Shared,
) -> windows::core::Result<Capture> {
    let interval = tick(1, options.fps);
    Capture::new(
        gpu,
        subject,
        options.pointer,
        hdr,
        interval,
        shared.wake.clone(),
    )
}

/// The best encoder that takes the film: the graphics card, the graphics card with a smaller
/// picture, the processor. Returns a note too if it is not the first.
fn open_writer(
    options: &Options,
    growing: &Path,
    gpu: &Gpu,
    source: (u32, u32),
) -> Result<(Writer, Option<String>), String> {
    let open = |size, hardware| {
        let settings = Settings {
            size,
            fps: options.fps,
            bit_rate: bit_rate(size, options.fps, options.quality),
            hardware,
        };
        Writer::new(growing, gpu, &settings)
    };
    let mut sizes = hardware(options.fps)
        .map(|limit| canvas(source.0, source.1, limit))
        .to_vec();
    let best = sizes[0];
    sizes.dedup();
    // For trying out what a computer without a video encoder does.
    if std::env::var_os("BLINKCAP_SOFTWARE_ENCODER").is_some() {
        sizes.clear();
    }
    for size in sizes {
        // Windows may answer with its own encoder instead of an error.
        if let Some(writer) = open(size, true).ok().filter(Writer::is_hardware) {
            let note = (size != best).then(|| {
                format!(
                    "The graphics card could not encode {}x{}, so the video is {}x{}.",
                    best.0, best.1, size.0, size.1
                )
            });
            return Ok((writer, note));
        }
    }
    let size = canvas(source.0, source.1, SOFTWARE);
    let writer = open(size, false).map_err(explain("The video encoder does not start"))?;
    let note = format!(
        "The graphics card could not encode the video, so the processor did it, at {}x{}.",
        size.0, size.1
    );
    Ok((writer, Some(note)))
}
