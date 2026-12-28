//! The app's own updates: found on GitHub, checked against a signed manifest, kept ready and put
//! in the place of the running program when the app says so.
//!
//! In the folder `updates`: `staged.json` holds the manifest of the update that is ready, with its
//! signature, so that all can be checked again before the program is replaced; `<sha256>.exe` is
//! the new program; `bad.txt` names a version that did not start here.

mod manifest;
mod swap;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::net::{self, NetError};
use crate::paths;
use crate::single_instance::Guard;
use crate::store::{HELD, is_held, while_held, write_atomic};
use manifest::Manifest;
use swap::Swap;

pub use swap::{Started, how_started, started_well};

const RELEASES: &str = "https://github.com/pul2es/blinkcap/releases";
/// Empty if the program was built without one.
const KEY: &str = include_str!(concat!(env!("OUT_DIR"), "/update.pub"));
const STAGED: &str = "staged.json";
const BAD: &str = "bad.txt";
const LONGEST_TEXT: usize = 1024 * 1024;

const MINUTE: Duration = Duration::from_secs(60);
const NORMAL: Duration = Duration::from_secs(12 * 60 * 60);
/// The waits of Windows stand still while the computer sleeps, so the clock is looked at again
/// after this time.
const LONGEST_WAIT: Duration = Duration::from_secs(60 * 60);
/// Between two messages about a download.
const PROGRESS: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// This copy does not update itself: it has no key, or it was not installed.
    Off,
    /// Not looked yet.
    Unknown,
    Checking,
    /// There is no newer version.
    Newest,
    Downloading {
        done: u64,
        total: u64,
    },
    /// On this computer and checked. It goes in with `Updater::apply`.
    Ready {
        version: String,
        notes: String,
    },
    /// There is a newer version, but it did not start here before. `check_now` takes it again.
    DidNotStart {
        version: String,
    },
    /// A whole sentence for the user.
    Failed(String),
}

#[derive(Debug)]
pub enum UpdateError {
    Key,
    Signature,
    Manifest,
    NotNewer,
    /// The size or the checksum is wrong.
    Mismatch,
    NothingReady,
    Net(NetError),
    File(io::Error),
}

/// The reason only, to be put behind "Couldn't update Blinkcap: ".
impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            UpdateError::Key => "this copy has no key to check updates with",
            UpdateError::Signature => "the update is not signed by its maker",
            UpdateError::Manifest => "the description of the update cannot be read",
            UpdateError::NotNewer => "there is no newer version",
            UpdateError::Mismatch => "the download does not match its checksum",
            UpdateError::NothingReady => "no update is ready",
            UpdateError::Net(error) => return error.fmt(f),
            UpdateError::File(error) => match error.kind() {
                io::ErrorKind::StorageFull => "the disk is full",
                _ if is_held(error) => "Windows does not let its files be written",
                _ => return error.fmt(f),
            },
        })
    }
}

impl std::error::Error for UpdateError {}

impl From<NetError> for UpdateError {
    fn from(error: NetError) -> UpdateError {
        UpdateError::Net(error)
    }
}

impl From<io::Error> for UpdateError {
    fn from(error: io::Error) -> UpdateError {
        UpdateError::File(error)
    }
}

/// What tests set differently.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct Setup {
    /// The address of the releases, without a slash at the end.
    pub releases: String,
    /// The content of a minisign public key file.
    pub key: String,
    /// The version that is running.
    pub present: String,
    /// The program that is replaced.
    pub exe: PathBuf,
    pub updates: PathBuf,
}

impl Setup {
    /// None: this copy does not update itself.
    fn usual() -> Option<Setup> {
        let exe = std::env::current_exe().ok()?;
        // The uninstaller of Inno Setup lies beside an installed copy only.
        let is_installed = exe.with_file_name("unins000.exe").exists();
        (!KEY.is_empty() && is_installed).then(|| Setup {
            releases: RELEASES.into(),
            key: KEY.into(),
            present: env!("CARGO_PKG_VERSION").into(),
            exe,
            updates: paths::data_dir().join("updates"),
        })
    }
}

/// Looks for updates on a thread of its own, which ends when this is dropped.
pub struct Updater {
    shared: Arc<Shared>,
}

struct Shared {
    /// None: updates are off.
    setup: Option<Setup>,
    now: Mutex<Now>,
    changed: Condvar,
}

struct Now {
    state: State,
    automatic: bool,
    asked: bool,
    closed: bool,
}

impl Updater {
    /// Checks now and every 12 hours if `automatic`, or else only when asked. `tell` is called on
    /// the thread of the updater with each new state.
    pub fn start(automatic: bool, tell: impl Fn(State) + Send + 'static) -> Updater {
        Updater::with(Setup::usual(), automatic, tell)
    }

    #[doc(hidden)]
    pub fn with(
        setup: Option<Setup>,
        automatic: bool,
        tell: impl Fn(State) + Send + 'static,
    ) -> Updater {
        let state = match setup {
            Some(_) => State::Unknown,
            None => State::Off,
        };
        let shared = Arc::new(Shared {
            setup,
            now: Mutex::new(Now {
                state,
                automatic,
                asked: false,
                closed: false,
            }),
            changed: Condvar::new(),
        });
        if shared.setup.is_some() {
            let shared = shared.clone();
            thread::spawn(move || shared.run(&tell));
        }
        Updater { shared }
    }

    pub fn state(&self) -> State {
        self.shared.now().state.clone()
    }

    pub fn set_automatic(&self, on: bool) {
        self.shared.now().automatic = on;
        self.shared.changed.notify_all();
    }

    /// Also when automatic checks are off, and takes a version too that did not start before.
    pub fn check_now(&self) {
        self.shared.now().asked = true;
        self.shared.changed.notify_all();
    }

    /// Puts the update in and starts it. Never call it during a capture or a recording.
    ///
    /// Everything that can fail easily is done first; if it does, the error is returned and the app
    /// goes on as before. Then `close` is called. It has to save, take away the windows and the tray
    /// icon and give up the hot keys, since the new version wants them while this one still waits
    /// to see whether it works. After that the process ends in here, in any case.
    pub fn apply(&self, guard: &mut Option<Guard>, close: impl FnOnce()) -> UpdateError {
        let Some(setup) = &self.shared.setup else {
            return UpdateError::NothingReady;
        };
        let swap = match self.shared.prepare(setup) {
            Ok(swap) => swap,
            Err(error) => return error,
        };
        close();
        swap.run(guard)
    }
}

impl Drop for Updater {
    fn drop(&mut self) {
        self.shared.now().closed = true;
        self.shared.changed.notify_all();
    }
}

#[derive(Serialize, Deserialize)]
struct Staged {
    manifest: String,
    signature: String,
}

impl Shared {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self, tell: &impl Fn(State)) {
        let Some(setup) = &self.setup else {
            return;
        };
        let tell = |state: State| {
            self.now().state = state.clone();
            tell(state);
        };
        // From an earlier time. It is there without a network too.
        if let Some(ready) = setup.ready() {
            tell(ready);
        }
        let mut last = None;
        let mut failures = 0;
        while let Some(asked) = self.wait(last, failures) {
            if asked {
                tell(State::Checking);
            }
            let result = self.check(setup, asked, &tell);
            if self.now().closed {
                return;
            }
            last = Some(SystemTime::now());
            failures = if result.is_err() { failures + 1 } else { 0 };
            tell(result.unwrap_or_else(|error| {
                // A failed check does not take away the update that is here already.
                setup
                    .ready()
                    .unwrap_or_else(|| State::Failed(format!("Couldn't update Blinkcap: {error}")))
            }));
        }
    }

    /// Returns when it is time for a check, with whether the user wants it. None: the app closes.
    fn wait(&self, last: Option<SystemTime>, failures: u32) -> Option<bool> {
        // At the start with Windows the network is often not there yet.
        let pause = match failures {
            1 => MINUTE,
            2 => 5 * MINUTE,
            3 => 30 * MINUTE,
            _ => NORMAL,
        };
        let mut now = self.now();
        loop {
            // A clock that was set back ends the wait, or it could last for years.
            let left = last
                .and_then(|last| last.elapsed().ok())
                .map_or(Duration::ZERO, |passed| pause.saturating_sub(passed));
            if now.closed {
                return None;
            }
            if std::mem::take(&mut now.asked) {
                return Some(true);
            }
            if now.automatic && left.is_zero() {
                return Some(false);
            }
            let limit = if now.automatic { left } else { LONGEST_WAIT };
            now = self
                .changed
                .wait_timeout(now, limit.min(LONGEST_WAIT))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn check(
        &self,
        setup: &Setup,
        asked: bool,
        tell: &impl Fn(State),
    ) -> Result<State, UpdateError> {
        let latest = format!("{}/latest/download/latest.json", setup.releases);
        let text = |url: &str| {
            let bytes = net::get(url, LONGEST_TEXT, |_| !self.now().closed)?;
            String::from_utf8(bytes).map_err(|_| UpdateError::Manifest)
        };
        let manifest = match text(&latest) {
            // Nothing has been released yet.
            Err(UpdateError::Net(NetError::Status(404))) => return Ok(State::Newest),
            manifest => manifest?,
        };
        let signature = text(&format!("{latest}.minisig"))?;
        let found = match setup.verify(&manifest, &signature) {
            Err(UpdateError::NotNewer) => {
                // What waits here was withdrawn, or it is the present version by now.
                setup.forget(None);
                return Ok(State::Newest);
            }
            found => found?,
        };
        let is_bad = fs::read_to_string(setup.updates.join(BAD)).is_ok_and(|v| v == found.version);
        if is_bad && !asked {
            return Ok(State::DidNotStart {
                version: found.version,
            });
        }

        if setup.program(&found).is_err() {
            // By the version and not "latest", which can be another one a moment later.
            let url = format!(
                "{}/download/v{}/{}",
                setup.releases, found.version, found.asset
            );
            let mut told: Option<Instant> = None;
            let program = net::get(&url, found.size as usize, |done| {
                if told.is_none_or(|told| told.elapsed() >= PROGRESS) {
                    told = Some(Instant::now());
                    tell(State::Downloading {
                        done: done as u64,
                        total: found.size,
                    });
                }
                !self.now().closed
            })?;
            found.check(&program)?;
            write_atomic(&setup.file(&found), &program)?;
        }
        let staged = serde_json::to_vec(&Staged {
            manifest,
            signature,
        });
        write_atomic(
            &setup.updates.join(STAGED),
            &staged.map_err(io::Error::from)?,
        )?;
        setup.forget(Some(&found));
        Ok(found.into())
    }

    fn prepare(&self, setup: &Setup) -> Result<Swap, UpdateError> {
        let found = setup.staged()?;
        let program = setup.program(&found).inspect_err(|error| {
            if let UpdateError::Mismatch = error {
                // The next check fetches it again.
                setup.forget(None);
            }
        })?;
        Swap::prepare(&setup.exe, &program, setup.updates.join(BAD), found.version)
    }
}

impl Setup {
    fn verify(&self, manifest: &str, signature: &str) -> Result<Manifest, UpdateError> {
        manifest::verify(manifest.as_bytes(), signature, &self.key, &self.present)
    }

    fn staged(&self) -> Result<Manifest, UpdateError> {
        let staged = fs::read(self.updates.join(STAGED)).map_err(|_| UpdateError::NothingReady)?;
        let staged: Staged =
            serde_json::from_slice(&staged).map_err(|_| UpdateError::NothingReady)?;
        self.verify(&staged.manifest, &staged.signature)
    }

    /// The update that waits. Its file is checked in full before it goes in.
    fn ready(&self) -> Option<State> {
        let found = self.staged().ok()?;
        let size = fs::metadata(self.file(&found)).ok()?.len();
        (size == found.size).then(|| found.into())
    }

    fn file(&self, found: &Manifest) -> PathBuf {
        self.updates.join(format!("{}.exe", found.sha256))
    }

    /// The downloaded program, if it is the one that the manifest names. It is used from memory, so
    /// nobody can change the file between the check and the use.
    fn program(&self, found: &Manifest) -> Result<Vec<u8>, UpdateError> {
        let program = while_held(HELD, || fs::read(self.file(found)))?;
        found.check(&program)?;
        Ok(program)
    }

    /// Removes the downloads, except that of `keep`.
    fn forget(&self, keep: Option<&Manifest>) {
        for entry in fs::read_dir(&self.updates).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let goes = match keep {
                Some(found) => name.contains(".exe") && !name.starts_with(&found.sha256),
                None => name.contains(".exe") || name == STAGED,
            };
            if goes {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

impl Manifest {
    fn check(&self, program: &[u8]) -> Result<(), UpdateError> {
        let sha256: String = Sha256::digest(program)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if program.len() as u64 == self.size && sha256 == self.sha256 {
            Ok(())
        } else {
            Err(UpdateError::Mismatch)
        }
    }
}

/// The names that the program has around an update.
fn beside(exe: &Path, ending: &str) -> PathBuf {
    exe.with_extension(ending)
}
