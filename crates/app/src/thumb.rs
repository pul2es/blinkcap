//! The small picture in the corner. It can be dragged into other programs.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, E_FAIL, HWND, S_OK},
        Graphics::Direct2D::ID2D1Bitmap1,
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, IDropSource, IDropSource_Impl},
            SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::{
            Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName},
            WindowsAndMessaging::{
                SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetCursor, SetWindowPos,
            },
        },
    },
    core::{BOOL, HRESULT, HSTRING, Result, implement},
};

use crate::{
    geometry::{P, R, p, r},
    gfx::{Gfx, Image},
    panel::{Panel, Touch, free_place},
    theme::{Rgba, Theme, WHITE},
    ui::{BUTTON, Button, Hand, quint, square},
    win,
};

const PAD: f32 = 4.;
const GAP: f32 = 10.;
const SIDE: f32 = 18.;
const STAY: Duration = Duration::from_secs(6);
const STAY_AFTER: Duration = Duration::from_secs(3);

pub struct Thumb {
    pub number: u64,
    pub panel: Panel,
    bitmap: ID2D1Bitmap1,
    /// Missing until the file is written.
    pub file: Option<PathBuf>,
    /// To copy it once more.
    pub picture: Option<Image>,
    /// The file is only for dragging and goes with the picture.
    pub passing: bool,
    /// Another program took the file.
    pub given: bool,
    /// Of a recording.
    length: Option<String>,
    until: Option<Instant>,
    stay: bool,
    over: bool,
    press: Option<P>,
    /// On its way home, or to a new place.
    glide: Option<(R, R, Instant)>,
    leaving: Option<Instant>,
    /// Not painted before the flying picture is there.
    pub waiting: bool,
}

pub enum Asked {
    Close,
    Copy,
    Folder,
    Open,
    /// The hand left the place of the press.
    Drag(P),
}

fn size_of(w: f32, h: f32) -> (f32, f32) {
    let k = (224. / w).min(150. / h).min(1.);
    (
        (w * k).max(116.).round() + 2. * PAD,
        (h * k).max(60.).round() + 2. * PAD,
    )
}

/// The place in the corner of the screen `near`, `lift` logical above its foot.
fn corner(near: P, size: (f32, f32), scale: f32, lift: f32) -> R {
    let free = free_place(near);
    let (w, h) = (size.0 * scale, size.1 * scale);
    r(
        free.right() - w - SIDE * scale,
        free.bottom() - h - (SIDE + lift) * scale,
        w,
        h,
    )
    .whole()
}

impl Thumb {
    pub fn new(
        g: &Rc<Gfx>,
        number: u64,
        picture: &Image,
        length: Option<String>,
        near: P,
        scale: f32,
        stay: bool,
    ) -> Result<Self> {
        let size = size_of(picture.w as f32 / scale, picture.h as f32 / scale);
        let q = corner(near, size, scale, 0.);
        Ok(Self {
            number,
            panel: Panel::new(g, Touch::Mouse, p(q.x, q.y), size, scale)?,
            bitmap: g.bitmap(picture)?,
            file: None,
            picture: length.is_none().then(|| picture.clone()),
            passing: false,
            given: false,
            length,
            until: None,
            stay,
            over: false,
            press: None,
            glide: None,
            leaving: None,
            waiting: true,
        })
    }

    /// Where the picture itself is, in pixels.
    pub fn picture_place(&self) -> R {
        self.panel.place.grow(-PAD * self.panel.scale)
    }

    pub fn landed(&mut self) {
        self.waiting = false;
        self.panel.dirty = true;
        if !self.stay {
            self.until = Some(Instant::now() + STAY);
        }
    }

    pub fn height(&self) -> f32 {
        self.panel.body().h + GAP
    }

    pub fn lift(&mut self, near: P, lift: f32) {
        let b = self.panel.body();
        let to = corner(near, (b.w, b.h), self.panel.scale, lift);
        if self.waiting {
            self.panel.move_to(to);
        } else if self.glide.map_or(self.panel.place, |g| g.1) != to {
            self.glide = Some((self.panel.place, to, Instant::now()));
        }
    }

    pub fn leave(&mut self) {
        if self.leaving.is_none() {
            self.leaving = Some(Instant::now());
            self.panel.touchable(false);
            self.panel.dirty = true;
        }
    }
    pub fn is_leaving(&self) -> bool {
        self.leaving.is_some()
    }
    pub fn gone(&self) -> bool {
        self.leaving
            .is_some_and(|l| l.elapsed() >= Duration::from_millis(130))
    }

    pub fn wake(&self) -> Option<Instant> {
        [
            self.until.filter(|_| self.leaving.is_none()),
            self.panel.state.wake,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn moving(&self) -> bool {
        !self.waiting
            && (self.panel.wants_frame()
                || self.glide.is_some()
                || self.leaving.is_some()
                || self.until.is_some_and(|u| u <= Instant::now()))
    }

    pub fn mouse(&mut self, at: Option<P>) -> Option<Asked> {
        let local = at.map(|a| self.panel.local(a));
        self.panel.state.mouse_to(local);
        self.panel.dirty = true;
        let over = local.is_some_and(|l| self.panel.body().has(l));
        if over != self.over {
            self.over = over;
            if !self.stay {
                self.until = (!over).then(|| Instant::now() + STAY_AFTER);
            }
        }
        if let Some(l) = local {
            win::set_hand(self.panel.state.hand(l).unwrap_or(Hand::Open));
        }
        match (self.press, at) {
            (Some(from), Some(now)) if from.far(now) > 4. * self.panel.scale => {
                self.press = None;
                self.panel.state.down = None;
                Some(Asked::Drag(from))
            }
            _ => None,
        }
    }

    pub fn down(&mut self, at: P) {
        let id = self.panel.state.press(self.panel.local(at));
        if id.is_none() {
            self.press = Some(at);
            win::set_hand(Hand::Closed);
        }
        self.panel.dirty = true;
    }

    /// The mouse was taken away.
    pub fn let_go(&mut self) {
        self.press = None;
        self.panel.state.down = None;
    }

    pub fn up(&mut self, at: P) -> Option<Asked> {
        self.panel.dirty = true;
        let pressed = self.press.take().is_some();
        win::set_hand(Hand::Open);
        match self.panel.state.release(self.panel.local(at)) {
            Some(("close", _)) => Some(Asked::Close),
            Some(("copy", _)) => Some(Asked::Copy),
            Some(("folder", _)) => Some(Asked::Folder),
            None if pressed => Some(Asked::Open),
            _ => None,
        }
    }

    /// Glides back to its corner.
    pub fn home(&mut self, home: R) {
        self.glide = Some((self.panel.place, home, Instant::now()));
        self.panel.touchable(true);
        self.press = None;
        self.over = false;
        self.panel.state.mouse_to(None);
        if !self.stay {
            self.until = Some(Instant::now() + STAY_AFTER);
        }
        self.panel.dirty = true;
    }

    pub fn step(&mut self, t: &Theme, lively: bool) -> Result<()> {
        if self.waiting {
            return Ok(());
        }
        if self.until.is_some_and(|u| u <= Instant::now()) {
            self.until = None;
            self.leave();
        }
        if let Some((from, to, since)) = self.glide {
            let k = if lively {
                (since.elapsed().as_secs_f32() / 0.24).min(1.)
            } else {
                1.
            };
            self.panel.move_to(from.blend(to, quint(k)));
            if k >= 1. {
                self.glide = None;
            }
        }
        let gone = self.leaving.map_or(0., |l| {
            let k = (l.elapsed().as_secs_f32() / 0.13).min(1.);
            if lively { square(k) } else { 1. }
        });
        let (over, video) = (self.over && self.press.is_none(), self.length.is_some());
        let (bitmap, length, ready) = (&self.bitmap, &self.length, self.file.is_some());
        self.panel.paint(&t.black(), lively, |ui, q| {
            let q = q.shift(p(30. * gone, 0.));
            ui.s.alpha = 1. - gone;
            ui.shadow(q, 13.);
            ui.fill(q.grow(3.), 16., ui.t.float);
            ui.frame(q.grow(3.), 16., 0.75, WHITE.a(0.13));
            let picture = q;
            // Small ones have a ground of their own.
            ui.fill(picture, 13., ui.t.float);
            ui.g.round_image(bitmap, picture, 13., ui.s.alpha);
            let k = ui.glide(("dark", 0), if over { 1. } else { 0. }, 130., quint);
            if k > 0. {
                let was = ui.s.alpha;
                ui.s.alpha = was * k;
                let mut all = vec![];
                if ready && !video {
                    all.push(Button::icon(("copy", 0), "copy-bold", ""));
                }
                if ready {
                    all.push(Button::icon(("folder", 0), "folder-simple-fill", ""));
                }
                all.push(Button::icon(("close", 0), "x-bold", ""));
                let wide = all.len() as f32 * BUTTON + 4.;
                let bar = r(q.right() - 6. - wide, q.bottom() - 6. - BUTTON - 4. + 6. * (1. - k), wide, BUTTON + 4.);
                ui.fill(bar, bar.h / 2., ui.t.float);
                for (i, b) in all.iter().enumerate() {
                    ui.button(b, p(bar.x + 2. + i as f32 * BUTTON, bar.y + 2.));
                }
                ui.s.alpha = was;
            }
            if let Some(s) = length {
                let w = ui.wide(s, 12., 500) + 14.;
                let c = r(q.x + 10., q.y + 10., w, 20.);
                ui.fill(c, 10., Rgba(0., 0., 0., 0.7));
                ui.middle_text(s, c, 12., 500, WHITE);
            }
        })
    }
}

/// What follows the hand while Windows runs the drag.
#[implement(IDropSource)]
struct Source {
    windows: Vec<(HWND, P)>,
    from: P,
    last: Cell<P>,
}

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        self.follow();
        if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if !keys.contains(MK_LBUTTON) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }
    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        self.follow();
        unsafe { SetCursor(Some(crate::hands::closed())) };
        S_OK
    }
}

impl Source {
    fn follow(&self) {
        let now = win::mouse();
        if self.last.replace(now) == now {
            return;
        }
        let by = now.sub(self.from);
        for (h, at) in &self.windows {
            unsafe {
                let _ = SetWindowPos(
                    *h,
                    None,
                    (at.x + by.x) as i32,
                    (at.y + by.y) as i32,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
}

/// Runs until the hand lets go. True if somebody took the file.
pub fn drag(panel: &mut Panel, file: &Path, from: P) -> Result<bool> {
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(file.as_os_str()), None) }?;
    let data: IDataObject = unsafe { item.BindToHandler(None, &BHID_DataObject) }?;
    // Otherwise the drop would land on the picture itself.
    panel.touchable(false);
    let edge = panel.edge();
    let place = panel.place;
    let source: IDropSource = Source {
        windows: vec![(panel.seen_handle(), p(place.x - edge, place.y - edge))],
        from,
        last: Cell::new(from),
    }
    .into();
    let mut effect = DROPEFFECT_NONE;
    let end = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
    let by = win::mouse().sub(from);
    panel.place = place.shift(by);
    if end == E_FAIL {
        end.ok()?;
    }
    Ok(end == DRAGDROP_S_DROP && effect != DROPEFFECT_NONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_and_flat_pictures_keep_a_place_to_hold() {
        assert_eq!(size_of(3000., 20.), (232., 68.));
        assert_eq!(size_of(10., 10.), (124., 68.));
        assert_eq!(size_of(1920., 1080.).0, 232.);
    }
}
