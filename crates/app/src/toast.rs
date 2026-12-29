//! One sentence at the foot of the screen, for a few seconds.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use windows::core::Result;

use crate::{
    geometry::p,
    gfx::Gfx,
    panel::{Panel, Touch, free_place, scale_at},
    theme::{RED, Theme},
    ui::{quint, square},
    win,
};

pub struct Toast {
    pub panel: Panel,
    text: String,
    bad: bool,
    until: Instant,
}

const OUT: Duration = Duration::from_millis(130);

impl Toast {
    pub fn new(g: &Rc<Gfx>, text: &str, bad: bool) -> Result<Self> {
        let at = win::mouse();
        let scale = scale_at(at);
        let free = free_place(at);
        let (w, h) = g
            .layout(text, 14., 500, Some(420.))
            .map_or((200., 20.), |l| Gfx::measure(&l));
        let size = (w.ceil() + if bad { 54. } else { 36. }, h.ceil() + 24.);
        let x = free.middle().x - size.0 * scale / 2.;
        let y = free.bottom() - (size.1 + 40.) * scale;
        let read = Duration::from_millis(2200 + 45 * text.chars().count() as u64);
        let mut panel = Panel::new(g, Touch::None, p(x, y), size, scale)?;
        panel.be_glass();
        Ok(Self {
            panel,
            text: text.to_owned(),
            bad,
            until: Instant::now() + read,
        })
    }

    pub fn gone(&self) -> bool {
        Instant::now() >= self.until + OUT
    }
    pub fn moving(&self) -> bool {
        self.panel.wants_frame() || Instant::now() >= self.until
    }
    pub fn wake(&self) -> Instant {
        self.until
    }

    pub fn step(&mut self, t: &Theme, lively: bool) -> Result<()> {
        let out = (Instant::now().saturating_duration_since(self.until)).as_secs_f32()
            / OUT.as_secs_f32();
        let (text, bad) = (&self.text, self.bad);
        self.panel.paint(t, lively, |ui, q| {
            let a = ui.glide_from(("in", 0), 0., 1., 200., quint);
            ui.s.alpha = a * (1. - square(out.min(1.)));
            let q = q.shift(p(0., 8. * (1. - a)));
            ui.floating(q, 18.);
            let mut x = q.x + 18.;
            if bad {
                ui.fill(crate::geometry::r(x, q.y + 18., 8., 8.), 4., RED);
                x += 18.;
            }
            ui.lines(text, p(x, q.y + 12.), 420., 14., 500, ui.t.ink);
        })
    }
}
