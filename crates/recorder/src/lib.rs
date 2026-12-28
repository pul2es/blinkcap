//! Records a screen, a region of it or a window into an MP4 file: H.264 at a constant frame rate
//! and one AAC track with the sound of the computer and the microphone. No interface.
//!
//! One thread takes pictures and writes ([`engine`]), one thread per sound source fills a
//! [`track::Track`]. All of them measure time on the QPC clock, and [`time::Timeline`] says
//! which moment of it belongs to which moment of the film.

mod capture;
mod engine;
mod files;
mod gpu;
mod layout;
mod mp4;
mod sound;
mod system;
mod time;
mod tone;
mod track;
mod writer;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub use files::{recover, recover_all};
pub use sound::microphones;

/// Physical pixels of the virtual desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// An HMONITOR.
    Monitor { handle: isize },
    /// Belongs to the monitor that has most of it; the rest is left out.
    Region { rect: Rect },
    /// An HWND.
    Window { handle: isize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Small,
    High,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub target: Target,
    /// 30 or 60.
    pub fps: u32,
    pub quality: Quality,
    pub pointer: bool,
    pub system_sound: bool,
    pub microphone: bool,
    /// None: the default microphone of Windows, also when that changes.
    pub microphone_id: Option<String>,
    /// The finished .mp4. If it exists by then, " (2)" is added.
    pub file: PathBuf,
    /// Where the film grows. After a crash [`recover`] finds it there.
    pub work_dir: PathBuf,
}

/// Small first picture, longest side at most 480. Rows without gaps, alpha is 255.
#[derive(Clone, Debug)]
pub struct Poster {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Recording runs; the time of the film starts here.
    Started,
    /// This sound cannot be had now. The film goes on with silence, and the sound comes back by
    /// itself when a device is there again. Also told when the chosen microphone is missing and
    /// the default one is recorded instead; `why` says so.
    SoundLost {
        microphone: bool,
        why: String,
    },
    Stopped {
        file: PathBuf,
        length: Duration,
        poster: Option<Poster>,
        note: Option<String>,
    },
    Discarded,
    Failed {
        why: String,
        saved: Option<PathBuf>,
    },
}

/// What became of a recording that a crash left behind, see [`recover_all`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovered {
    /// A finished film. The note tells if it is in another folder or not complete.
    Saved { file: PathBuf, note: Option<String> },
    /// It could not be put anywhere now. The next start tries again.
    Waiting { file: PathBuf, why: String },
    /// Nothing in it can be read. The file is kept and not tried again.
    Damaged { file: PathBuf, why: String },
}

/// A running recording. The last event is Stopped, Discarded or Failed.
/// Dropping it stops the recording like [`Recording::stop`].
pub struct Recording {
    shared: Arc<engine::Shared>,
}

impl Recording {
    /// Returns quickly; `Started` or `Failed` follows. Events come from threads of the recorder.
    pub fn start(
        options: Options,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Recording, String> {
        engine::start(options, Arc::new(on_event)).map(|shared| Recording { shared })
    }

    pub fn pause(&self) {
        self.shared.time().pause(time::now());
        self.shared.wake.set();
    }

    pub fn resume(&self) {
        self.shared.time().resume(time::now());
        self.shared.wake.set();
    }

    pub fn is_paused(&self) -> bool {
        self.shared.time().is_paused()
    }

    pub fn set_system_sound(&self, on: bool) {
        self.shared.system.turn(on);
    }

    pub fn set_microphone(&self, on: bool) {
        self.shared.microphone.turn(on);
    }

    /// Computer and microphone, 0 to 1, for meters. Falls smoothly by itself.
    pub fn levels(&self) -> (f32, f32) {
        (self.shared.system.level(), self.shared.microphone.level())
    }

    /// Length of the film so far, without pauses.
    pub fn elapsed(&self) -> Duration {
        Duration::from_nanos(self.shared.time().position(time::now()).max(0) as u64 * 100)
    }

    /// Ends the film at this moment and returns at once; `Stopped` follows.
    pub fn stop(&self) {
        self.shared.time().end(time::now());
        self.shared.wake.set();
    }

    /// Throws the film away and returns at once; `Discarded` follows.
    pub fn discard(&self) {
        self.shared.discard();
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}
