//! The new program takes the place of the running one and is started. If it does not say within a
//! time that it works, everything goes back.

use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{self, Child, Command, Stdio};
use std::time::{Duration, SystemTime};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForMultipleObjects,
    WaitForSingleObject,
};
use windows::core::HSTRING;

use super::{UpdateError, beside};
use crate::single_instance::Guard;
use crate::store::{while_held, write_atomic};

const AFTER_UPDATE: &str = "--after-update";
const UPDATE_FAILED: &str = "--update-failed";
const NEW: &str = "new.exe";
const OLD: &str = "old.exe";
/// An antivirus looks through the new program at its first start.
const START: Duration = Duration::from_secs(90);
/// The same for how long it may hold the file.
const HELD: Duration = Duration::from_secs(15);

/// What the arguments of the program say about its start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Started {
    Normally,
    /// By the version before, which waits for `started_well`.
    AfterUpdate(String),
    /// Again, since the update did not work. A whole sentence for the user.
    UpdateFailed(String),
}

/// `args` are those of the program, without its own name.
pub fn how_started(args: impl IntoIterator<Item = OsString>) -> Started {
    let mut args = args.into_iter();
    let first = args.next().unwrap_or_default();
    if first == AFTER_UPDATE
        && let Some(token) = args.next()
    {
        Started::AfterUpdate(token.to_string_lossy().into_owned())
    } else if first == UPDATE_FAILED {
        Started::UpdateFailed("Couldn't update Blinkcap: the new version did not start".into())
    } else {
        Started::Normally
    }
}

/// To be called at every start as soon as the app works, with its tray icon and its hot keys, and
/// not before: the version before takes itself away then. Also if this start only hands its
/// command to another copy. After a normal start it removes what updates have left.
pub fn started_well(started: &Started) {
    if let Started::AfterUpdate(token) = started {
        // Without the event nobody waits any more.
        // SAFETY: the new handle has no other owner and is open for the length of the calls.
        unsafe {
            if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &event_name(token)) {
                let event = OwnedHandle::from_raw_handle(event.0);
                let _ = SetEvent(HANDLE(event.as_raw_handle()));
            }
        }
    } else if let Ok(exe) = env::current_exe() {
        for ending in [NEW, OLD] {
            let _ = fs::remove_file(beside(&exe, ending));
        }
    }
}

/// The new program lies beside the present one, and nothing has changed yet.
pub struct Swap {
    exe: PathBuf,
    new: PathBuf,
    old: PathBuf,
    /// Where a version is noted that does not start.
    bad: PathBuf,
    version: String,
    token: String,
    signal: OwnedHandle,
}

impl Swap {
    pub fn prepare(
        exe: &Path,
        program: &[u8],
        bad: PathBuf,
        version: String,
    ) -> Result<Swap, UpdateError> {
        let token = token();
        // SAFETY: the new handle has no other owner.
        let signal = unsafe {
            let event =
                CreateEventW(None, true, false, &event_name(&token)).map_err(io::Error::from)?;
            OwnedHandle::from_raw_handle(event.0)
        };
        let new = beside(exe, NEW);
        let written = File::create(&new).and_then(|mut file| {
            file.write_all(program)?;
            file.sync_all()
        });
        if let Err(error) = written {
            let _ = fs::remove_file(&new);
            return Err(error.into());
        }
        Ok(Swap {
            exe: exe.into(),
            old: beside(exe, OLD),
            new,
            bad,
            version,
            token,
            signal,
        })
    }

    /// The process ends in here. The name of the single copy is kept until the new program is in
    /// its place, so that nobody starts the old one meanwhile.
    pub fn run(self, guard: &mut Option<Guard>) -> ! {
        let replaced = self.replace();
        drop(guard.take());
        if replaced.is_ok() && self.new_works() {
            process::exit(0);
        }
        if replaced.is_ok() {
            // It works, but not this version. A note that cannot be written costs only another try.
            let _ = write_atomic(&self.bad, self.version.as_bytes());
            let _ = while_held(HELD, || fs::rename(&self.old, &self.exe));
        }
        let _ = fs::remove_file(&self.new);
        // The program that runs now works under its other name too.
        let is_back = self.exe.exists() && (replaced.is_err() || !self.old.exists());
        let program = if is_back { &self.exe } else { &self.old };
        process::exit(match start(program, &[UPDATE_FAILED]) {
            Ok(_) => 0,
            Err(_) => 1,
        })
    }

    /// After an error the present program is where it was.
    fn replace(&self) -> io::Result<()> {
        let Swap { exe, new, old, .. } = self;
        if old.exists() {
            while_held(HELD, || fs::remove_file(old))?;
        }
        // Windows lets a running program be replaced if its file has a second name. That is one
        // step, so a power loss cannot leave the folder without a program.
        if fs::hard_link(exe, old).is_ok() {
            if while_held(HELD, || fs::rename(new, exe)).is_ok() {
                return Ok(());
            }
            fs::remove_file(old)?;
        }
        // Not every file system has second names.
        while_held(HELD, || fs::rename(exe, old))?;
        while_held(HELD, || fs::rename(new, exe)).inspect_err(|_| {
            let _ = while_held(HELD, || fs::rename(old, exe));
        })
    }

    /// Starts the new version and waits for its signal. If none comes it is ended.
    fn new_works(&self) -> bool {
        let Ok(mut new) = start(&self.exe, &[AFTER_UPDATE, &self.token]) else {
            return false;
        };
        let signal = HANDLE(self.signal.as_raw_handle());
        // If both are set the first one counts: it has signalled and was then closed.
        let either = [signal, HANDLE(new.as_raw_handle())];
        // SAFETY: both handles are open for the length of the call.
        let set = unsafe { WaitForMultipleObjects(&either, false, START.as_millis() as u32) };
        if set == WAIT_OBJECT_0 {
            return true;
        }
        let _ = new.kill();
        let _ = new.wait();
        // It may have come in the last moment. Then this version works, and it was ended by
        // mistake.
        // SAFETY: as above.
        unsafe { WaitForSingleObject(signal, 0) == WAIT_OBJECT_0 && start(&self.exe, &[]).is_ok() }
    }
}

fn start(program: &Path, args: &[&str]) -> io::Result<Child> {
    let mut command = Command::new(program);
    command.args(args);
    command.stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    while_held(HELD, || command.spawn())
}

fn event_name(token: &str) -> HSTRING {
    HSTRING::from(format!(r"Local\Blinkcap-started-{token}"))
}

/// Different at each swap.
fn token() -> String {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    format!(
        "{:x}-{:x}",
        process::id(),
        now.map_or(0, |now| now.as_nanos())
    )
}
