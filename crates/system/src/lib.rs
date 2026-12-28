//! Everything of Blinkcap that has to do with the computer and not with pictures: settings, file
//! names, the Print Screen key, start with Windows, one running copy, updates. No interface.

pub mod autostart;
pub mod files;
mod net;
pub mod paths;
pub mod print_screen;
pub mod settings;
pub mod single_instance;
mod store;
pub mod update;

use std::ffi::OsString;
use std::time::Duration;

/// Longer than a recording needs to be finished and written.
const QUIT: Duration = Duration::from_secs(30);

/// Does what the installer starts the program for, and returns the exit code. None: a normal start.
/// To be called first in `main`, with the arguments behind the program's name.
///
/// - `--quit`: asks the running copy to close and waits for it;
/// - `--give-back`: puts Print Screen back and no longer starts with Windows.
pub fn run_command(args: impl IntoIterator<Item = OsString>) -> Option<i32> {
    let first = args.into_iter().next()?;
    let done = match first.to_str()? {
        "--quit" => single_instance::quit_first(QUIT),
        "--give-back" => {
            // The second is done even if the first fails.
            let key = print_screen::give_back();
            let start = autostart::set(false);
            key.and(start).is_ok()
        }
        _ => return None,
    };
    Some(i32::from(!done))
}
