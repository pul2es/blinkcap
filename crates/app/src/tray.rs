//! The icon beside the clock.

use windows::Win32::{
    Foundation::HWND,
    UI::{
        Shell::*,
        WindowsAndMessaging::{
            GetSystemMetrics, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXSMICON,
            SM_CYSMICON,
        },
    },
};
use windows_core::PCWSTR;

use crate::win::{WM_TRAY, instance};

pub struct Tray {
    window: HWND,
}

impl Tray {
    pub fn new(window: HWND) -> Self {
        let t = Self { window };
        t.add();
        t
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            ..Default::default()
        }
    }

    /// Also when the taskbar was made anew.
    pub fn add(&self) {
        let mut d = self.data();
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_TRAY;
        for (to, from) in d.szTip.iter_mut().zip("Blinkcap".encode_utf16()) {
            *to = from;
        }
        unsafe {
            if let Ok(i) = LoadImageW(
                Some(instance()),
                PCWSTR(std::ptr::without_provenance(1)),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            ) {
                d.hIcon = HICON(i.0);
            }
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
    }

    pub fn remove(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove();
    }
}
