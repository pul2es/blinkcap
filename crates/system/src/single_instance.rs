//! One running copy for each data folder. A later start hands its command to the first and ends.
//!
//! The first holds a named mutex and one named event for each command. An event stays set until
//! somebody waits for it, so a command that comes before the window is there is not lost.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{Arc, LazyLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HANDLE, HWND, LPARAM, WAIT_OBJECT_0,
    WPARAM,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenMutexW,
    SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForMultipleObjects,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, PostMessageW, RegisterWindowMessageW,
};
use windows::core::{HRESULT, HSTRING, w};

use crate::paths;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Capture,
    Record,
    Settings,
    /// From the installer: finish a recording, save it and end.
    Quit,
}

const ALL: [Command; 4] = [
    Command::Capture,
    Command::Record,
    Command::Settings,
    Command::Quit,
];

impl Command {
    /// What the message says that the window of `Guard::listen` has got.
    pub fn from_message(message: u32, wparam: WPARAM) -> Option<Command> {
        (message == *MESSAGE).then(|| ALL.get(wparam.0).copied())?
    }
}

static MESSAGE: LazyLock<u32> =
    // SAFETY: a plain call with a fixed text.
    LazyLock::new(|| unsafe { RegisterWindowMessageW(w!("Blinkcap.Command")) });

/// This is the only copy as long as it lives. Dropping it frees the name for the next one.
pub struct Guard {
    /// The first one ends the thread, the others are the commands in their order.
    events: Arc<Vec<OwnedHandle>>,
    listener: Option<JoinHandle<()>>,
    _mutex: OwnedHandle,
}

/// None if another copy runs, also one with other rights.
pub fn first() -> Option<Guard> {
    first_of(&name())
}

/// Hands the command to the copy that runs, with the right to come to the front. False if it
/// cannot be asked, for example since it runs as administrator.
pub fn send(command: Command) -> bool {
    send_to(&name(), command)
}

/// Asks the running copy to end and waits for it. True if none runs any more.
pub fn quit_first(limit: Duration) -> bool {
    let name = name();
    if !runs(&name) {
        return true;
    }
    send_to(&name, Command::Quit);
    let started = Instant::now();
    while started.elapsed() < limit {
        thread::sleep(Duration::from_millis(100));
        if !runs(&name) {
            return true;
        }
    }
    false
}

/// The installer looks for `Local\Blinkcap`, so the usual folder has this exact name.
fn name() -> String {
    if std::env::var_os("BLINKCAP_DATA").is_none_or(|folder| folder.is_empty()) {
        return r"Local\Blinkcap".into();
    }
    let mut hasher = DefaultHasher::new();
    paths::data_dir()
        .to_string_lossy()
        .to_lowercase()
        .hash(&mut hasher);
    format!(r"Local\Blinkcap-{:016x}", hasher.finish())
}

fn event_name(name: &str, command: Command) -> HSTRING {
    HSTRING::from(format!("{name}-{command:?}"))
}

fn first_of(name: &str) -> Option<Guard> {
    // The events come first: whoever finds the mutex taken also finds the events.
    let mut events = vec![event(None)?];
    for command in ALL {
        events.push(event(Some(&event_name(name, command)))?);
    }
    // SAFETY: a valid name, and the new handle has no other owner. The error is read at once.
    let mutex = unsafe {
        let mutex = CreateMutexW(None, false, &HSTRING::from(name));
        let is_taken = GetLastError() == ERROR_ALREADY_EXISTS;
        // Windows refuses the mutex of a copy that runs as administrator.
        let mutex = OwnedHandle::from_raw_handle(mutex.ok()?.0);
        (!is_taken).then_some(mutex)?
    };
    Some(Guard {
        events: Arc::new(events),
        listener: None,
        _mutex: mutex,
    })
}

fn send_to(name: &str, command: Command) -> bool {
    // SAFETY: a valid name, and the new handle has no other owner.
    unsafe {
        // Only the program that the user has just started may give this right away.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &event_name(name, command)) else {
            return false;
        };
        let event = OwnedHandle::from_raw_handle(event.0);
        SetEvent(raw(&event)).is_ok()
    }
}

fn runs(name: &str) -> bool {
    // SAFETY: as above.
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) } {
        Ok(mutex) => {
            // SAFETY: as above.
            drop(unsafe { OwnedHandle::from_raw_handle(mutex.0) });
            true
        }
        Err(error) => error.code() != HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0),
    }
}

/// It goes back by itself when somebody has waited for it.
fn event(name: Option<&HSTRING>) -> Option<OwnedHandle> {
    // SAFETY: the name is valid or missing, and the new handle has no other owner.
    unsafe {
        let event = match name {
            Some(name) => CreateEventW(None, false, false, name),
            None => CreateEventW(None, false, false, None),
        };
        Some(OwnedHandle::from_raw_handle(event.ok()?.0))
    }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

impl Guard {
    /// From now on the window gets the commands of later starts, and those that came before.
    /// `Command::from_message` reads them.
    pub fn listen(&mut self, window: HWND) {
        self.stop();
        let events = self.events.clone();
        let window = window.0 as isize;
        self.listener = Some(thread::spawn(move || {
            let all: Vec<HANDLE> = events.iter().map(raw).collect();
            loop {
                // SAFETY: this thread keeps the handles open.
                let set = unsafe { WaitForMultipleObjects(&all, false, INFINITE) };
                let number = set.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
                if number == 0 || number >= all.len() {
                    return;
                }
                // SAFETY: Windows refuses a window that is gone.
                let _ = unsafe {
                    PostMessageW(
                        Some(HWND(window as _)),
                        *MESSAGE,
                        WPARAM(number - 1),
                        LPARAM(0),
                    )
                };
            }
        }));
    }

    fn stop(&mut self) {
        if let Some(listener) = self.listener.take() {
            // SAFETY: the handle is ours and open.
            let _ = unsafe { SetEvent(raw(&self.events[0])) };
            let _ = listener.join();
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetMessageW, HWND_MESSAGE, MSG, WINDOW_EX_STYLE,
        WINDOW_STYLE,
    };

    use super::*;

    #[test]
    fn a_later_start_reaches_the_window_of_the_first() {
        let name = format!(r"Local\BlinkcapTest-{}", std::process::id());
        assert!(!send_to(&name, Command::Capture));
        let mut guard = first_of(&name).unwrap();
        assert!(first_of(&name).is_none());
        // Before there is a window.
        assert!(send_to(&name, Command::Record));

        // SAFETY: a window of this thread that only gets messages. It is destroyed below.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .unwrap();
        guard.listen(window);
        let next = || {
            let mut message = MSG::default();
            loop {
                // SAFETY: the window belongs to this thread.
                assert!(unsafe { GetMessageW(&mut message, Some(window), 0, 0) }.0 > 0);
                if let Some(command) = Command::from_message(message.message, message.wParam) {
                    return command;
                }
            }
        };
        assert_eq!(next(), Command::Record);
        assert!(send_to(&name, Command::Settings));
        assert_eq!(next(), Command::Settings);

        assert!(runs(&name));
        drop(guard);
        assert!(!runs(&name));
        assert!(first_of(&name).is_some());
        // SAFETY: as above.
        unsafe { DestroyWindow(window) }.unwrap();
    }
}
