//! Start with Windows, for the current user.

use std::env;
use std::io;
use std::path::Path;

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::core::HRESULT;
use windows_registry::CURRENT_USER;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager and the Settings of Windows note what the user turned off there.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NAME: &str = "Blinkcap";

/// False too if another copy of the program is started, or if it was turned off in Task Manager.
pub fn is_on() -> bool {
    env::current_exe().is_ok_and(|exe| is_on_in(RUN, APPROVED, &exe))
}

pub fn set(on: bool) -> io::Result<()> {
    let exe = env::current_exe()?;
    set_in(RUN, APPROVED, on.then_some(&exe))
}

fn command(exe: &Path) -> String {
    format!("\"{}\" --quiet", exe.display())
}

/// The keys are paths under HKEY_CURRENT_USER. Tests have their own.
fn is_on_in(run: &str, approved: &str, exe: &Path) -> bool {
    let starts = CURRENT_USER
        .open(run)
        .and_then(|key| key.get_string(NAME))
        .is_ok_and(|now| now.eq_ignore_ascii_case(&command(exe)));
    // An odd first byte means off.
    let refused = CURRENT_USER
        .open(approved)
        .and_then(|key| key.get_value(NAME))
        .is_ok_and(|value| value.first().is_some_and(|byte| byte % 2 == 1));
    starts && !refused
}

fn set_in(run: &str, approved: &str, exe: Option<&Path>) -> io::Result<()> {
    if let Some(exe) = exe {
        CURRENT_USER.create(run)?.set_string(NAME, command(exe))?;
    } else {
        remove(run)?;
    }
    // An old "off" would win over the new wish.
    remove(approved)
}

fn remove(key: &str) -> io::Result<()> {
    let removed = CURRENT_USER
        .options()
        .read()
        .write()
        .open(key)
        .and_then(|key| key.remove_value(NAME));
    match removed {
        Err(error) if error.code() != HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => {
            Err(error.into())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_on_only_for_this_program_and_if_the_user_lets_it() {
        let root = format!(r"Software\BlinkcapTest-{}-start", std::process::id());
        let (run, approved) = (format!(r"{root}\Run"), format!(r"{root}\Approved"));
        let exe = Path::new(r"C:\My Apps\blinkcap.exe");
        let is_on = |exe: &str| is_on_in(&run, &approved, Path::new(exe));
        // The key is not there at all.
        set_in(&run, &approved, None).unwrap();

        set_in(&run, &approved, Some(exe)).unwrap();
        let stored = CURRENT_USER.open(&run).unwrap().get_string(NAME).unwrap();
        assert_eq!(stored, r#""C:\My Apps\blinkcap.exe" --quiet"#);
        assert!(is_on(r"C:\My Apps\blinkcap.exe"));
        assert!(!is_on(r"D:\blinkcap.exe"));

        let off = CURRENT_USER.create(&approved).unwrap();
        off.set_bytes(NAME, windows_registry::Type::Bytes, &[3, 0, 0, 0])
            .unwrap();
        assert!(!is_on(r"C:\My Apps\blinkcap.exe"));
        set_in(&run, &approved, Some(exe)).unwrap();
        assert!(is_on(r"C:\My Apps\blinkcap.exe"));
        set_in(&run, &approved, None).unwrap();
        assert!(!is_on(r"C:\My Apps\blinkcap.exe"));

        CURRENT_USER.remove_tree(&root).unwrap();
    }
}
