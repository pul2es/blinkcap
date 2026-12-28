//! Windows of the app. What Windows tells them is only noted here; the main
//! loop works through it, so that nothing is ever called back into itself.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    mem::size_of,
};

use blinkcap_system::single_instance::Command;
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMWA_EXCLUDED_FROM_PEEK, DWMWA_TRANSITIONS_FORCEDISABLED,
                DwmSetWindowAttribute,
            },
            Gdi::{BeginPaint, EndPaint, PAINTSTRUCT},
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
                TrackMouseEvent, VK_CONTROL, VK_SHIFT,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, PCWSTR, Result, w},
};

use crate::{
    geometry::{P, p},
    ui::Hand,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said {
    Down(P),
    Up(P),
    /// The other button.
    Back(P),
    Move(P),
    Leave,
    /// The mouse was taken away in the middle of a drag.
    Lost,
    Key {
        code: u16,
        ctrl: bool,
        shift: bool,
        again: bool,
    },
    Char(char),
    Focus(bool),
    Close,
    Hotkey(i32),
    Tray(u32),
    Command(Command),
    Screens,
    Scale,
    TaskbarMade,
    Ending,
    Wake,
}

/// Messages of our own to the main window.
pub const WM_TRAY: u32 = WM_APP + 1;
pub const WM_WAKE: u32 = WM_APP + 2;

thread_local! {
    static QUEUE: RefCell<VecDeque<(isize, Said)>> = RefCell::default();
    static HAND: Cell<Hand> = const { Cell::new(Hand::Arrow) };
    static HIGH: Cell<u16> = const { Cell::new(0) };
    static TASKBAR: Cell<u32> = const { Cell::new(0) };
    /// Height and right margin in pixels of the strip a window can be moved by.
    static STRIP: Cell<(isize, i32, i32)> = const { Cell::new((0, 0, 0)) };
}

/// Set while scenes are painted into files: no window is made then.
pub static STAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn on_stage() -> bool {
    STAGE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn next() -> Option<(isize, Said)> {
    QUEUE.with_borrow_mut(VecDeque::pop_front)
}

fn say(h: HWND, what: Said) {
    QUEUE.with_borrow_mut(|q| {
        // Only the last of many moves matters.
        if let (Said::Move(_), Some((w, Said::Move(at)))) = (what, q.back_mut())
            && *w == h.0 as isize
        {
            if let Said::Move(new) = what {
                *at = new;
            }
            return;
        }
        q.push_back((h.0 as isize, what));
    });
}

pub fn window(id: isize) -> HWND {
    HWND(id as *mut _)
}

pub fn set_strip(h: HWND, height: i32, right: i32) {
    STRIP.set((h.0 as isize, height, right));
}

extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let at = || {
            let mut q = POINT {
                x: (lp.0 & 0xffff) as i16 as i32,
                y: ((lp.0 >> 16) & 0xffff) as i16 as i32,
            };
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(h, &mut q);
            p(q.x as f32, q.y as f32)
        };
        match m {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(h);
                say(h, Said::Down(at()));
            }
            WM_LBUTTONUP => {
                say(h, Said::Up(at()));
                let _ = ReleaseCapture();
            }
            WM_RBUTTONUP => say(h, Said::Back(at())),
            WM_CAPTURECHANGED => say(h, Said::Lost),
            WM_MOUSEMOVE => {
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                });
                say(h, Said::Move(at()));
            }
            WM_MOUSELEAVE => say(h, Said::Leave),
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if m == WM_SYSKEYDOWN {
                    return DefWindowProcW(h, m, wp, lp);
                }
                let held = |k: u16| GetKeyState(k as i32) < 0;
                say(
                    h,
                    Said::Key {
                        code: wp.0 as u16,
                        ctrl: held(VK_CONTROL.0),
                        shift: held(VK_SHIFT.0),
                        again: lp.0 & (1 << 30) != 0,
                    },
                );
            }
            WM_CHAR => {
                let unit = wp.0 as u16;
                match unit {
                    0xd800..=0xdbff => HIGH.set(unit),
                    _ => {
                        let pair = [HIGH.take(), unit];
                        let pair = if pair[0] == 0 { &pair[1..] } else { &pair[..] };
                        if let Some(Ok(c)) = char::decode_utf16(pair.iter().copied()).next() {
                            say(h, Said::Char(c));
                        }
                    }
                }
            }
            WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
                show_hand(HAND.get());
                return LRESULT(1);
            }
            WM_ACTIVATE => say(h, Said::Focus(wp.0 & 0xffff != WA_INACTIVE as usize)),
            WM_CLOSE => say(h, Said::Close),
            WM_HOTKEY => say(h, Said::Hotkey(wp.0 as i32)),
            WM_TRAY => say(h, Said::Tray((lp.0 & 0xffff) as u32)),
            WM_WAKE => say(h, Said::Wake),
            WM_DISPLAYCHANGE => say(h, Said::Screens),
            WM_DPICHANGED => say(h, Said::Scale),
            WM_QUERYENDSESSION => return LRESULT(1),
            WM_ENDSESSION => {
                // A recording is safe as it is; the next start makes a usual file of it.
                if wp.0 != 0 {
                    say(h, Said::Ending);
                    // After this returns Windows may end the app at any time.
                    crate::output::settle(std::time::Duration::from_secs(3));
                }
            }
            WM_ERASEBKGND => return LRESULT(1),
            // Not ValidateRect: a window that lets clicks through would be asked for ever.
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                BeginPaint(h, &mut paint);
                let _ = EndPaint(h, &paint);
            }
            WM_NCHITTEST => {
                let (strip, high, right) = STRIP.get();
                if strip == h.0 as isize {
                    let mut q = RECT::default();
                    let _ = GetWindowRect(h, &mut q);
                    let (x, y) = (
                        (lp.0 & 0xffff) as i16 as i32,
                        ((lp.0 >> 16) & 0xffff) as i16 as i32,
                    );
                    let free = QUIET.with_borrow(|places| {
                        !places
                            .iter()
                            .any(|c| (c.0..c.1).contains(&(x - q.left)))
                    });
                    if y - q.top < high && x < q.right - right && free {
                        return LRESULT(HTCAPTION as isize);
                    }
                }
                return LRESULT(HTCLIENT as isize);
            }
            _ if m != 0 && m == TASKBAR.get() => say(h, Said::TaskbarMade),
            _ => match Command::from_message(m, wp) {
                Some(c) => say(h, Said::Command(c)),
                None => return DefWindowProcW(h, m, wp, lp),
            },
        }
        LRESULT(0)
    }
}

thread_local! {
    /// Parts of the strip that are clicked and not dragged, from left to right.
    static QUIET: RefCell<Vec<(i32, i32)>> = RefCell::default();
}
pub fn set_quiet(places: Vec<(i32, i32)>) {
    QUIET.set(places);
}

fn load(id: PCWSTR) -> HCURSOR {
    unsafe { LoadCursorW(None, id).unwrap_or_default() }
}

fn show_hand(hand: Hand) {
    let c = match hand {
        Hand::Arrow => load(IDC_ARROW),
        Hand::Finger => load(IDC_HAND),
        Hand::Cross => load(IDC_CROSS),
        Hand::Text => load(IDC_IBEAM),
        Hand::Open => crate::hands::open(),
        Hand::Closed => crate::hands::closed(),
        Hand::Pull("n" | "s") => load(IDC_SIZENS),
        Hand::Pull("w" | "e") => load(IDC_SIZEWE),
        Hand::Pull("nw" | "se") => load(IDC_SIZENWSE),
        Hand::Pull(_) => load(IDC_SIZENESW),
    };
    unsafe { SetCursor(Some(c)) };
}

pub fn set_hand(hand: Hand) {
    if HAND.replace(hand) != hand {
        show_hand(hand);
    }
}

pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

const CLASS: PCWSTR = w!("BlinkcapWindow");

pub fn register() {
    unsafe {
        TASKBAR.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: instance(),
            hIcon: LoadIconW(Some(instance()), PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Sort {
    /// Gets messages, is never seen.
    Hidden,
    /// The same, and messages to all programs pass it by.
    Alone,
    /// Freezes a screen and takes the keyboard.
    Overlay,
    /// Only seen; clicks go through it.
    Seen,
    /// Only touched, lies over one that is seen.
    Touched,
    /// Touched, and takes the keyboard.
    Menu,
    /// With a button in the taskbar.
    Settings,
}

pub fn make(sort: Sort, title: PCWSTR) -> Result<HWND> {
    if on_stage() {
        return Ok(HWND::default());
    }
    let bare = WS_EX_NOREDIRECTIONBITMAP;
    let float = bare | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    let ex = match sort {
        Sort::Hidden | Sort::Alone => WS_EX_TOOLWINDOW,
        Sort::Overlay | Sort::Menu => float,
        Sort::Seen => float | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
        Sort::Touched => float | WS_EX_NOACTIVATE,
        Sort::Settings => bare | WS_EX_APPWINDOW,
    };
    let style = if sort == Sort::Settings {
        WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX
    } else {
        WS_POPUP
    };
    unsafe {
        let h = CreateWindowExW(
            ex,
            CLASS,
            title,
            style,
            0,
            0,
            1,
            1,
            (sort == Sort::Alone).then_some(HWND_MESSAGE),
            None,
            Some(instance()),
            None,
        )?;
        if !matches!(sort, Sort::Settings | Sort::Hidden | Sort::Alone) {
            flag(h, DWMWA_TRANSITIONS_FORCEDISABLED.0, 1);
            flag(h, DWMWA_EXCLUDED_FROM_PEEK.0, 1);
            // BLINKCAP_VISIBLE lets other programs take pictures of the app for its page.
            if std::env::var_os("BLINKCAP_VISIBLE").is_none() {
                let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            }
        }
        Ok(h)
    }
}

pub fn flag(h: HWND, what: i32, value: i32) {
    unsafe {
        let _ = DwmSetWindowAttribute(
            h,
            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(what),
            (&raw const value).cast(),
            size_of::<BOOL>() as u32,
        );
    }
}

pub fn scale_of(h: HWND) -> f32 {
    (unsafe { GetDpiForWindow(h) }).max(48) as f32 / 96.
}

pub fn mouse() -> P {
    let mut q = POINT::default();
    let _ = unsafe { GetCursorPos(&mut q) };
    p(q.x as f32, q.y as f32)
}

/// Whether Windows is set to show animations.
pub fn lively() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    on.as_bool()
}
