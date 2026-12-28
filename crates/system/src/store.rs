//! Small files that hold state. A power loss leaves the old content or the new one, never a half.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, ERROR_USER_MAPPED_FILE,
};

use crate::files;

/// How long a small file may be held by another program, such as an antivirus.
pub const HELD: Duration = Duration::from_secs(2);

/// Replaces the file and makes its folder if needed.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut new = OsString::from(path);
    new.push(".tmp");
    let new = PathBuf::from(new);
    let mut file = while_held(HELD, || File::create(&new))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    while_held(HELD, || fs::rename(&new, path))
}

/// Tries again while another program holds the file, which an antivirus does with new ones.
pub fn while_held<T>(limit: Duration, mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let started = Instant::now();
    loop {
        match action() {
            Err(error) if is_held(&error) && started.elapsed() < limit => {
                thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

pub fn is_held(error: &io::Error) -> bool {
    [
        ERROR_ACCESS_DENIED,
        ERROR_SHARING_VIOLATION,
        ERROR_LOCK_VIOLATION,
        ERROR_USER_MAPPED_FILE,
    ]
    .iter()
    .any(|held| error.raw_os_error() == Some(held.0.cast_signed()))
}

/// Gives a file that cannot be used a dated name, so that nothing is written over it.
/// "settings.json" becomes "settings.damaged-2026-12-29-14-07-31.json".
pub fn set_aside(path: &Path) -> io::Result<()> {
    let mut ending = format!("damaged-{}", files::stamp(&files::now()));
    if let Some(kind) = path.extension() {
        ending = format!("{ending}.{}", kind.to_string_lossy());
    }
    while_held(HELD, || fs::rename(path, path.with_extension(&ending)))
}
