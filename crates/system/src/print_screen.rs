//! Who gets the Print Screen key.
//!
//! Windows 11 opens Snipping Tool with it unless `PrintScreenKeyForSnippingEnabled` is 0; absent
//! means on. `RegisterHotKey` succeeds in both cases, but the hot key only arrives with 0. Explorer
//! reads the value when it is told that the keyboard settings have changed, so nobody has to sign
//! out. The hot key has to be registered after `take`, and again if it was registered before.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_HOTKEY_ALREADY_REGISTERED, LPARAM, WPARAM,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_SNAPSHOT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use windows::core::{Error, HRESULT, HSTRING};
use windows_registry::CURRENT_USER;

use crate::paths;
use crate::store::write_atomic;

const KEYBOARD: &str = r"Control Panel\Keyboard";
const VALUE: &str = "PrintScreenKeyForSnippingEnabled";
/// In the file that remembers the value from before.
const ABSENT: &str = "absent";
/// For each window that does not answer.
const PATIENCE: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Free,
    SnippingTool,
    /// Another program has registered it, such as OneDrive or Dropbox.
    Other,
}

/// To be asked before the app registers the key itself, or it finds its own registration.
pub fn owner() -> Owner {
    if snipping_setting() != Some(0) {
        return Owner::SnippingTool;
    }
    const ID: i32 = 0x5053;
    // SAFETY: plain calls; the key is given up at once.
    unsafe {
        match RegisterHotKey(None, ID, MOD_NOREPEAT, u32::from(VK_SNAPSHOT.0)) {
            Ok(()) => {
                let _ = UnregisterHotKey(None, ID);
                Owner::Free
            }
            Err(error)
                if error.code() == HRESULT::from_win32(ERROR_HOTKEY_ALREADY_REGISTERED.0) =>
            {
                Owner::Other
            }
            Err(_) => Owner::Free,
        }
    }
}

/// The setting "Use the Print screen key to open screen capture". None: absent, which means on.
pub fn snipping_setting() -> Option<u32> {
    read(KEYBOARD).ok().flatten()
}

/// Takes the key from Snipping Tool and remembers what was set before. It can take a second for
/// each program that hangs.
pub fn take() -> io::Result<()> {
    take_in(KEYBOARD, &note())?;
    tell_windows();
    Ok(())
}

/// Restores what was set before `take`, unless it was changed since or was never taken.
pub fn give_back() -> io::Result<()> {
    if give_back_in(KEYBOARD, &note())? {
        tell_windows();
    }
    Ok(())
}

fn note() -> PathBuf {
    paths::data_dir().join("print-screen.txt")
}

/// `key` is a path under HKEY_CURRENT_USER. Tests have their own.
fn take_in(key: &str, note: &Path) -> io::Result<()> {
    let before = read(key)?;
    if before == Some(0) {
        // Ours already, or the user's own wish, and then there is nothing to give back.
        return Ok(());
    }
    // First the note, or a crash in between would lose the value.
    let text = before.map_or(ABSENT.into(), |value| value.to_string());
    write_atomic(note, text.as_bytes())?;
    write(key, Some(0))
}

/// True if the value was changed.
fn give_back_in(key: &str, note: &Path) -> io::Result<bool> {
    let text = match fs::read_to_string(note) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        text => text?,
    };
    let is_ours = read(key)? == Some(0);
    if is_ours {
        // A damaged note counts as absent, which is what Windows comes with.
        write(key, text.trim().parse().ok())?;
    }
    fs::remove_file(note)?;
    Ok(is_ours)
}

fn read(key: &str) -> io::Result<Option<u32>> {
    let value = CURRENT_USER.open(key).and_then(|key| key.get_u32(VALUE));
    match value {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_missing(&error) => Ok(None),
        // Also a value of another type: it could not be restored.
        Err(error) => Err(error.into()),
    }
}

/// None removes the value.
fn write(key: &str, value: Option<u32>) -> io::Result<()> {
    let key = CURRENT_USER.create(key)?;
    match value {
        Some(value) => key.set_u32(VALUE, value)?,
        None => match key.remove_value(VALUE) {
            Err(error) if !is_missing(&error) => return Err(error.into()),
            _ => {}
        },
    }
    Ok(())
}

fn is_missing(error: &Error) -> bool {
    error.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
}

fn tell_windows() {
    let what = HSTRING::from(KEYBOARD);
    // SAFETY: the text lives until the call returns.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(what.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            PATIENCE,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_former_value_comes_back_unless_it_was_changed() {
        let key = format!(r"Software\BlinkcapTest-{}-key", std::process::id());
        let note = std::env::temp_dir().join(format!("blinkcap-note-{}.txt", std::process::id()));
        CURRENT_USER.create(&key).unwrap();

        for before in [None, Some(1), Some(7)] {
            write(&key, before).unwrap();
            take_in(&key, &note).unwrap();
            // The second time must not remember our own 0.
            take_in(&key, &note).unwrap();
            assert_eq!(read(&key).unwrap(), Some(0));
            assert!(give_back_in(&key, &note).unwrap());
            assert_eq!(read(&key).unwrap(), before);
            assert!(!give_back_in(&key, &note).unwrap());
        }

        // The user turned Snipping Tool on again.
        write(&key, None).unwrap();
        take_in(&key, &note).unwrap();
        write(&key, Some(1)).unwrap();
        assert!(!give_back_in(&key, &note).unwrap());
        assert_eq!(read(&key).unwrap(), Some(1));

        // The user had turned it off before Blinkcap came.
        write(&key, Some(0)).unwrap();
        take_in(&key, &note).unwrap();
        assert!(!give_back_in(&key, &note).unwrap());
        assert_eq!(read(&key).unwrap(), Some(0));

        CURRENT_USER.remove_tree(&key).unwrap();
        assert!(!note.exists());
    }
}
