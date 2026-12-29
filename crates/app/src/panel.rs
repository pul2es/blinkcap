//! A floating thing on the desktop. One window is seen: it has room for the
//! shadow and the tips, and clicks go through it. A second one, never seen,
//! lies exactly over the body and is touched.

use std::rc::Rc;

use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::Direct2D::ID2D1Bitmap1,
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
        UI::WindowsAndMessaging::*,
    },
    core::{Result, w},
};

use crate::{
    geometry::{P, R, p, r},
    gfx::{Gfx, Image, Surface},
    theme::Theme,
    ui::{State, Ui},
    win::{self, Sort},
};

/// Room for the shadow and the tips, logical.
pub const EDGE: f32 = 44.;

pub struct Panel {
    g: Rc<Gfx>,
    seen: HWND,
    pub touched: Option<HWND>,
    surface: Surface,
    pub scale: f32,
    /// Of the body, in pixels of the desktop.
    pub place: R,
    pub state: State,
    pub dirty: bool,
    shown: bool,
    /// The part of the body that is touched, logical; all of it if None.
    part: Option<R>,
    /// The desktop under the panel when it came, made soft.
    glass: Option<ID2D1Bitmap1>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Touch {
    None,
    Mouse,
    /// Also gets the keyboard.
    Keys,
}

impl Panel {
    /// `size` is logical.
    pub fn new(g: &Rc<Gfx>, touch: Touch, at: P, size: (f32, f32), scale: f32) -> Result<Self> {
        let place = r(at.x, at.y, size.0 * scale, size.1 * scale).whole();
        let seen = win::make(Sort::Seen, w!("Blinkcap"))?;
        let touched = match touch {
            Touch::None => None,
            Touch::Mouse => Some(win::make(Sort::Touched, w!("Blinkcap"))?),
            Touch::Keys => Some(win::make(Sort::Menu, w!("Blinkcap"))?),
        };
        let all = place.grow(EDGE * scale).whole();
        let mut panel = Self {
            surface: g.surface(seen, all.w as u32, all.h as u32)?,
            g: g.clone(),
            seen,
            touched,
            scale,
            place,
            state: State::default(),
            dirty: true,
            shown: false,
            part: None,
            glass: None,
        };
        panel.state.forget();
        panel.move_to(place);
        Ok(panel)
    }

    pub fn owns(&self, h: isize) -> bool {
        self.touched.is_some_and(|t| t.0 as isize == h)
    }

    pub fn local(&self, at: P) -> P {
        p(
            (at.x - self.place.x) / self.scale,
            (at.y - self.place.y) / self.scale,
        )
    }

    pub fn body(&self) -> R {
        r(
            0.,
            0.,
            self.place.w / self.scale,
            self.place.h / self.scale,
        )
    }

    pub fn move_to(&mut self, place: R) {
        self.place = place.whole();
        let all = self.place.grow(EDGE * self.scale).whole();
        let _ = self.g.resize(&mut self.surface, all.w as u32, all.h as u32);
        let set = |h, q: R| unsafe {
            let _ = SetWindowPos(
                h,
                None,
                q.x as i32,
                q.y as i32,
                q.w as i32,
                q.h as i32,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        };
        set(self.seen, all);
        if let Some(t) = self.touched {
            set(t, self.touch_place());
        }
    }

    fn touch_place(&self) -> R {
        self.part.map_or(self.place, |q| {
            q.times(self.scale).shift(p(self.place.x, self.place.y)).whole()
        })
    }

    /// Only this part of the body is touched from now on.
    pub fn touch_part(&mut self, part: Option<R>) {
        if self.part != part {
            self.part = part;
            self.move_to(self.place);
        }
    }

    /// Looks through to the desktop as it is now. For what stays for a short while only.
    pub fn be_glass(&mut self) {
        if !win::on_stage()
            && let Ok(i) = crate::freeze::blit(self.under())
        {
            self.lie_on(&i);
        }
    }

    /// What the glass has to know of the desktop.
    pub fn under(&self) -> R {
        self.place.grow(24. * self.scale).whole()
    }

    pub fn lie_on(&mut self, under: &Image) {
        self.glass = self.g.bitmap(under).and_then(|b| self.g.frost(&b, 26. * self.scale)).ok();
    }

    pub fn show(&mut self) {
        self.shown = true;
        for h in [Some(self.seen), self.touched].into_iter().flatten() {
            unsafe {
                let _ = SetWindowPos(
                    h,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }

    /// The part that is touched; without it everything goes to what lies under.
    pub fn touchable(&self, on: bool) {
        if let Some(t) = self.touched {
            unsafe {
                let _ = ShowWindow(t, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    pub fn wants_frame(&self) -> bool {
        self.dirty || self.state.moving
    }

    pub fn paint(&mut self, t: &Theme, lively: bool, f: impl FnOnce(&mut Ui, R)) -> Result<()> {
        self.dirty = false;
        let body = self.body();
        let g = self.g.clone();
        let edge = ((self.surface.w as f32 - self.place.w) / 2.).round();
        let scale = self.scale;
        let state = &mut self.state;
        let glass = self.glass.clone().map(|b| (b, body.grow(24.)));
        g.draw(&mut self.surface, || {
            g.place(scale, p(edge, edge));
            let mut ui = Ui::new(&g, t, state, lively);
            ui.glass = glass;
            f(&mut ui, body);
        })?;
        if !self.shown {
            self.show();
        }
        Ok(())
    }

    pub fn look(&self) -> Option<crate::gfx::Image> {
        self.g.look(&self.surface)
    }
    pub fn seen_handle(&self) -> HWND {
        self.seen
    }
    pub fn edge(&self) -> f32 {
        ((self.surface.w as f32 - self.place.w) / 2.).round()
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        unsafe {
            if let Some(t) = self.touched {
                let _ = DestroyWindow(t);
            }
            let _ = DestroyWindow(self.seen);
        }
    }
}

/// The part of the screen at `at` that the taskbar leaves free.
pub fn free_place(at: P) -> R {
    unsafe {
        let m = MonitorFromPoint(
            windows::Win32::Foundation::POINT {
                x: at.x as i32,
                y: at.y as i32,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut i = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = windows::Win32::Graphics::Gdi::GetMonitorInfoW(m, &mut i);
        let q = i.rcWork;
        r(
            q.left as f32,
            q.top as f32,
            (q.right - q.left) as f32,
            (q.bottom - q.top) as f32,
        )
    }
}

pub fn scale_at(at: P) -> f32 {
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x, mut y) = (96, 96);
    unsafe {
        let m = MonitorFromPoint(
            windows::Win32::Foundation::POINT {
                x: at.x as i32,
                y: at.y as i32,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x.max(48) as f32 / 96.
}
