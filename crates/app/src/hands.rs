//! The open and the closed hand, which Windows does not have.

use std::cell::OnceCell;

use windows::{
    Win32::UI::WindowsAndMessaging::{
        HCURSOR, IDC_HAND, IDC_SIZEALL, IMAGE_CURSOR, LR_DEFAULTSIZE, LoadCursorW, LoadImageW,
    },
    core::PCWSTR,
};

use crate::win::instance;

fn load(number: u16, other: PCWSTR) -> HCURSOR {
    unsafe {
        LoadImageW(
            Some(instance()),
            PCWSTR(number as usize as *const u16),
            IMAGE_CURSOR,
            0,
            0,
            LR_DEFAULTSIZE,
        )
        .map(|h| HCURSOR(h.0))
        .or_else(|_| LoadCursorW(None, other))
        .unwrap_or_default()
    }
}

thread_local! {
    static HANDS: [OnceCell<HCURSOR>; 2] = const { [OnceCell::new(), OnceCell::new()] };
}

pub fn open() -> HCURSOR {
    HANDS.with(|h| *h[0].get_or_init(|| load(2, IDC_HAND)))
}
pub fn closed() -> HCURSOR {
    HANDS.with(|h| *h[1].get_or_init(|| load(3, IDC_SIZEALL)))
}
