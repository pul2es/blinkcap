//! Small safe covers for Windows handles.

use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, INFINITE,
    SetEvent, SetWaitableTimer, TIMER_ALL_ACCESS, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::{Error, Result};

use crate::time::SECOND;

/// Wakes one waiting thread; a signal given while nobody waits is kept.
pub struct Signal(HANDLE);

// An event handle may be used from every thread.
unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

impl Signal {
    pub fn new() -> Result<Self> {
        unsafe { CreateEventW(None, false, false, None) }.map(Self)
    }

    pub fn set(&self) {
        let _ = unsafe { SetEvent(self.0) };
    }

    /// Waits for the signal, at most `limit`; None waits for ever.
    pub fn wait(&self, limit: Option<Duration>) -> bool {
        let limit = limit.map_or(INFINITE, |limit| limit.as_millis() as u32);
        unsafe { WaitForSingleObject(self.0, limit) == WAIT_OBJECT_0 }
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Sleeps precisely (about half a millisecond) without raising the timer rate of the computer.
pub struct Alarm(HANDLE);

impl Alarm {
    pub fn new() -> Result<Self> {
        unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .map(Self)
    }

    /// Sleeps for `time` (100 ns units) or until the signal comes.
    pub fn sleep(&self, time: i64, signal: &Signal) {
        let due = -time.max(1);
        if unsafe { SetWaitableTimer(self.0, &due, 0, None, None, false) }.is_ok() {
            unsafe { WaitForMultipleObjects(&[signal.0, self.0], false, INFINITE) };
        } else {
            signal.wait(Some(Duration::from_millis(
                (time * 1000 / SECOND).max(1) as u64
            )));
        }
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// COM on this thread, for as long as the value lives.
pub struct Com(());

impl Com {
    pub fn new() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map(|()| Self(()))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// Media Foundation, for as long as the value lives.
pub struct Media(());

impl Media {
    pub fn new() -> Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map(|()| Self(()))
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        let _ = unsafe { MFShutdown() };
    }
}

/// Keeps the computer and its screen from falling asleep. Belongs to the thread that made it.
pub struct Awake {
    on: bool,
}

impl Awake {
    pub fn new() -> Self {
        Self { on: false }
    }

    pub fn set(&mut self, on: bool) {
        if self.on != on {
            self.on = on;
            let wish = if on {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
            } else {
                ES_CONTINUOUS
            };
            unsafe { SetThreadExecutionState(wish) };
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// "what failed: message of Windows (code)", for people and for reports.
pub fn explain(what: &str) -> impl FnOnce(Error) -> String + '_ {
    move |error| {
        format!(
            "{what}: {} (0x{:08X})",
            error.message().trim_end_matches(['.', ' ']),
            error.code().0
        )
    }
}
