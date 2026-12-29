//! A menu that floats at a place on the desktop.

use std::rc::Rc;

use windows::{
    Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::SetForegroundWindow},
    core::Result,
};

use crate::{
    geometry::{P, p, r},
    gfx::Gfx,
    panel::{Panel, Touch, free_place},
    theme::{Rgba, Theme},
    ui::{Hand, quint},
    win::{self, Said},
};

#[derive(Clone)]
pub struct Item {
    pub icon: Option<&'static str>,
    pub label: String,
    pub key: &'static str,
    pub number: usize,
    /// The one that counts now.
    pub on: bool,
    /// Ground and accent of a theme.
    pub dot: Option<(Rgba, Rgba)>,
}

pub struct Menu {
    pub panel: Panel,
    items: Vec<Item>,
    picked: Option<usize>,
    /// The ground slides for the mouse and jumps for the keys.
    by_keys: bool,
    /// Black like the other bars; from the settings it has their theme.
    black: bool,
}

pub enum Chosen {
    Item(usize),
    Close,
}

const ROW: f32 = 32.;

impl Menu {
    /// `at` is the corner nearest to what opened it.
    pub fn new(g: &Rc<Gfx>, items: Vec<Item>, at: P, up: bool, wide: f32, of_tray: bool) -> Result<Self> {
        let scale = crate::panel::scale_at(at);
        let size = (wide, items.len() as f32 * ROW + 12.);
        let free = free_place(at);
        let (w, h) = (size.0 * scale, size.1 * scale);
        let x = (at.x - if of_tray { w / 2. } else { w })
            .min(free.right() - w - 8. * scale)
            .max(free.x + 8. * scale);
        let y = if up { at.y - h - 8. * scale } else { at.y + 6. * scale };
        let y = y
            .min(free.bottom() - h - 8. * scale)
            .max(free.y + 8. * scale);
        let panel = Panel::new(g, Touch::Keys, p(x, y), size, scale)?;
        Ok(Self {
            panel,
            picked: items.iter().position(|i| i.on),
            items,
            by_keys: false,
            black: of_tray,
        })
    }

    pub fn take_keys(&self) {
        if let Some(h) = self.panel.touched {
            unsafe {
                let _ = SetForegroundWindow(h);
            }
        }
    }

    pub fn hear(&mut self, said: Said) -> Option<Chosen> {
        self.panel.dirty = true;
        let row = |m: &Self, at| {
            let l = m.panel.local(at);
            m.panel.state.over(l).map(|i| i.1 as usize)
        };
        match said {
            Said::Move(at) => {
                let l = self.panel.local(at);
                self.panel.state.mouse_to(Some(l));
                if let Some(i) = row(self, at) {
                    self.by_keys = false;
                    self.picked = Some(i);
                }
                win::set_hand(self.panel.state.hand(l).unwrap_or(Hand::Arrow));
                None
            }
            Said::Down(at) => {
                self.panel.state.press(self.panel.local(at));
                None
            }
            Said::Up(at) => {
                let id = self.panel.state.release(self.panel.local(at))?;
                Some(Chosen::Item(self.items[id.1 as usize].number))
            }
            Said::Focus(false) | Said::Close => Some(Chosen::Close),
            Said::Key { code, again, .. } => {
                let n = self.items.len();
                match VIRTUAL_KEY(code) {
                    VK_ESCAPE => return Some(Chosen::Close),
                    VK_DOWN | VK_TAB => self.picked = Some(self.picked.map_or(0, |i| (i + 1) % n)),
                    VK_UP => self.picked = Some(self.picked.map_or(n - 1, |i| (i + n - 1) % n)),
                    VK_RETURN | VK_SPACE if !again => {
                        return self.picked.map(|i| Chosen::Item(self.items[i].number));
                    }
                    _ => return None,
                }
                self.by_keys = true;
                None
            }
            _ => None,
        }
    }

    pub fn step(&mut self, t: &Theme, lively: bool) -> Result<()> {
        let (items, picked, keys) = (&self.items, self.picked, self.by_keys);
        let t = if self.black { t.black() } else { *t };
        self.panel.paint(&t, lively, |ui, q| {
            let a = ui.glide_from(("in", 0), 0., 1., 150., quint);
            ui.s.alpha = a;
            let q = q.shift(p(0., 6. * (1. - a)));
            ui.floating(q, 14.);
            if let Some(i) = picked {
                let y = 6. + i as f32 * ROW;
                if keys {
                    ui.s.restart(("row", 0));
                }
                let y = ui.glide(("row", 0), y, 150., quint);
                let down = ui.is_down(("item", i as u16));
                ui.fill(
                    r(q.x + 6., q.y + y, q.w - 12., ROW),
                    9.,
                    ui.t.ink.a(if down { 0.2 } else { 0.12 }),
                );
            }
            for (i, item) in items.iter().enumerate() {
                let row = r(q.x + 6., q.y + 6. + i as f32 * ROW, q.w - 12., ROW);
                ui.hit(("item", i as u16), row, Hand::Finger, "");
                let mut x = row.x + 10.;
                if let Some(icon) = item.icon {
                    ui.glyph(icon, r(x - 1., row.y + 7., 18., 18.), ui.t.ink.over(0.8, ui.t.float));
                    x += 27.;
                }
                if let Some((ground, accent)) = item.dot {
                    let m = p(x + 8., row.middle().y);
                    let q = r(m.x - 8., m.y - 8., 16., 16.);
                    ui.fill(q, 8., ground);
                    ui.frame(q, 8., 0.75, ui.t.ink.a(0.3));
                    ui.fill(q.grow(-5.), 3., accent);
                    x += 27.;
                }
                if item.on {
                    ui.glyph("check-bold", r(row.right() - 25., row.y + 8.5, 15., 15.), ui.t.ink);
                }
                ui.text(&item.label, r(x, row.y, 0., ROW), 14., 400, ui.t.ink);
                let w = ui.wide(item.key, 12., 400);
                ui.text(item.key, r(row.right() - 10. - w, row.y, 0., ROW), 12., 400, ui.t.small);
            }
        })
    }
}
