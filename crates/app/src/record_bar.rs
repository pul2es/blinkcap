//! What is seen while a recording runs: a count down, the corners round the
//! area, and the bar. None of it is in the recording.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use blinkcap_system::settings::Settings;
use windows::core::Result;

use crate::{
    geometry::{P, R, p, r},
    gfx::Gfx,
    overlay::sound_buttons,
    panel::{Panel, Touch, free_place},
    theme::{RED, Rgba, Theme, WHITE},
    ui::{Button, Hand, Kind, quint},
    win,
};

pub struct RecordBar {
    pub panel: Panel,
    frame: Option<Panel>,
    pub counting: Option<Instant>,
    area: R,
    hold: Option<(P, R)>,
    blink: Instant,
    pub time: Duration,
    pub paused: bool,
    pub levels: (f32, f32),
    /// What is happening after the last click.
    pub ending: Option<&'static str>,
    ticked: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Pressed {
    Pause,
    Sound,
    Mic,
    Discard,
    Stop,
}

const STEP: Duration = Duration::from_millis(800);
pub const COUNT: Duration = Duration::from_millis(2400);

pub fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

const WIDE: f32 = 352.;

impl RecordBar {
    pub fn new(g: &Rc<Gfx>, area: R, corners: bool, scale: f32, count: bool) -> Result<Self> {
        let free = free_place(area.middle());
        let (w, h) = (WIDE * scale, 46. * scale);
        let below = area.bottom() + 18. * scale;
        let y = if below + h <= free.bottom() - 6. * scale {
            below
        } else if area.y - 64. * scale >= free.y {
            area.y - 64. * scale
        } else {
            free.bottom() - 70. * scale
        };
        let x = (area.middle().x - w / 2.)
            .clamp(free.x + 8. * scale, (free.right() - w - 8. * scale).max(free.x + 8. * scale));
        let panel = Panel::new(g, Touch::Mouse, p(x, y), (WIDE, 46.), scale)?;
        let frame = if corners || count {
            let q = area.grow(6. * scale);
            Some(Panel::new(g, Touch::None, p(q.x, q.y), (q.w / scale, q.h / scale), scale)?)
        } else {
            None
        };
        let mut bar = Self {
            panel,
            frame,
            counting: count.then(Instant::now),
            area: if corners { area } else { R::default() },
            hold: None,
            blink: Instant::now(),
            time: Duration::ZERO,
            paused: false,
            levels: (0., 0.),
            ending: None,
            ticked: None,
        };
        bar.panel.dirty = !count;
        Ok(bar)
    }

    pub fn counted(&mut self) -> bool {
        if self.counting.is_some_and(|c| c.elapsed() >= COUNT) {
            self.counting = None;
            self.panel.dirty = true;
            if self.area == R::default() {
                self.frame = None;
            } else if let Some(f) = &mut self.frame {
                f.dirty = true;
            }
            return true;
        }
        false
    }

    pub fn moving(&self) -> bool {
        self.counting.is_some()
            || self.panel.wants_frame()
            || self.frame.as_ref().is_some_and(Panel::wants_frame)
    }

    pub fn wake(&self) -> Option<Instant> {
        let mut next = Instant::now() + Duration::from_millis(100);
        if let Some(w) = self.panel.state.wake {
            next = next.min(w);
        }
        Some(next)
    }

    /// The time and the meters are shown ten times a second.
    pub fn stale(&self) -> bool {
        self.ticked.is_none_or(|t| t.elapsed() >= Duration::from_millis(95))
    }

    pub fn tick(&mut self, time: Duration, paused: bool, levels: (f32, f32)) {
        let fall = |old: f32, new: f32| new.max(old * 0.7);
        self.levels = (fall(self.levels.0, levels.0), fall(self.levels.1, levels.1));
        self.time = time;
        self.ticked = Some(Instant::now());
        self.paused = paused;
        self.panel.dirty = true;
    }

    pub fn mouse(&mut self, at: Option<P>) {
        if let (Some((from, was)), Some(now)) = (self.hold, at) {
            self.panel.move_to(was.shift(now.sub(from)));
        }
        let local = at.map(|a| self.panel.local(a));
        if self.panel.state.mouse_to(local) {
            self.panel.dirty = true;
        }
        if let Some(l) = local {
            win::set_hand(if self.hold.is_some() {
                Hand::Closed
            } else {
                self.panel.state.hand(l).unwrap_or(Hand::Open)
            });
        }
    }

    /// The mouse was taken away.
    pub fn let_go(&mut self) {
        self.hold = None;
        self.panel.state.down = None;
        self.panel.dirty = true;
    }

    /// Back onto a screen that is there.
    pub fn stay_seen(&mut self) {
        let q = self.panel.place;
        self.panel.move_to(q.within(free_place(q.middle())));
        self.panel.dirty = true;
    }

    pub fn down(&mut self, at: P) {
        if self.panel.state.press(self.panel.local(at)).is_none() {
            self.hold = Some((at, self.panel.place));
            win::set_hand(Hand::Closed);
        }
        self.panel.dirty = true;
    }

    pub fn up(&mut self, at: P) -> Option<Pressed> {
        self.panel.dirty = true;
        if self.hold.take().is_some() {
            win::set_hand(Hand::Open);
        }
        match self.panel.state.release(self.panel.local(at))? {
            ("pause", _) => Some(Pressed::Pause),
            ("sound", _) => Some(Pressed::Sound),
            ("mic", _) => Some(Pressed::Mic),
            ("bin", _) => Some(Pressed::Discard),
            ("stop", _) => Some(Pressed::Stop),
            _ => None,
        }
    }

    pub fn step(&mut self, set: &Settings, t: &Theme, lively: bool) -> Result<()> {
        if let Some(f) = &mut self.frame
            && (f.wants_frame() || self.counting.is_some())
        {
            let count = self.counting.map(|c| c.elapsed());
            let corners = self.area != R::default();
            f.paint(t, lively, |ui, q| {
                if corners {
                    corner_marks(ui, q);
                }
                if let Some(gone) = count {
                    let n = 3 - (gone.as_millis() / STEP.as_millis()).min(2);
                    let k = (gone.as_millis() % STEP.as_millis()) as f32 / STEP.as_millis() as f32;
                    let a = (k / 0.25).min(1.).min((1. - k) / 0.15).clamp(0., 1.);
                    let size = 96. * if lively { 1. + 0.3 * (1. - quint((k / 0.35).min(1.))) } else { 1. };
                    let s = n.to_string();
                    for i in 1..8 {
                        let d = i as f32 * 1.3;
                        for (x, y) in [(d, 0.), (-d, 0.), (0., d), (0., -d)] {
                            ui.middle_text(&s, q.shift(p(x, y)), size, 700, Rgba(0., 0., 0., 0.035 * a));
                        }
                    }
                    ui.middle_text(&s, q, size, 700, WHITE.a(a));
                }
            })?;
        }
        if self.counting.is_some() || !self.panel.wants_frame() {
            return Ok(());
        }
        let (time, paused, levels, ending) = (clock(self.time), self.paused, self.levels, self.ending);
        // The face shuts its eyes for a moment now and then.
        let beat = self.blink.elapsed().as_millis() % 3600;
        let shut = if paused {
            0.3
        } else if lively && beat < 260 {
            1. - 0.88 * (beat as f32 / 260. * std::f32::consts::PI).sin()
        } else {
            1.
        };
        self.panel.paint(t, lively, |ui, q| {
            let a = ui.glide_from(("in", 0), 0., 1., 150., quint);
            ui.s.alpha = a;
            let q = q.shift(p(0., 6. * (1. - a)));
            ui.floating(q, 14.);
            let y = q.y + 6.;
            let ground = if paused { ui.t.ink.over(0.38, ui.t.float) } else { RED };
            face(ui, r(q.x + 11., q.y + 11., 24., 24.), ground, shut);
            ui.text(&time, r(q.x + 45., q.y, 0., q.h), 15., 500, ui.t.ink);
            let mut x = q.x + 106.;
            let (icon, tip) = if paused { ("play-fill", "Resume") } else { ("pause", "Pause") };
            x += ui.button(&Button::icon(("pause", 0), icon, tip), p(x, y)) + 2.;
            x += sound_buttons(ui, set.system_sound, set.microphone, levels, p(x, y)) + 7.;
            ui.line(x, y + 8.);
            x += 6.;
            ui.button(&Button::icon(("bin", 0), "trash", "Discard"), p(x, y));
            let stop = Button::word(("stop", 0), "stop-fill", ending.unwrap_or("Stop")).kind(Kind::Red);
            let w = ui.button_wide(&stop);
            ui.button(&stop, p(q.right() - 6. - w, y));
            if beat < 260 && !paused && ui.lively {
                ui.s.moving = true;
            }
            ui.tip(q.grow(40.));
        })
    }
}

/// Red corners just outside of the area.
fn corner_marks(ui: &crate::ui::Ui, q: R) {
    const LONG: f32 = 22.;
    for (i, at) in [p(q.x, q.y), p(q.right(), q.y), p(q.x, q.bottom()), p(q.right(), q.bottom())]
        .into_iter()
        .enumerate()
    {
        let (right, low) = (i % 2 == 1, i >= 2);
        let part = r(
            if right { at.x - LONG } else { at.x },
            if low { at.y - LONG } else { at.y },
            LONG,
            LONG,
        );
        ui.g.clip(part);
        ui.frame(q, 9., 3., RED);
        ui.g.unclip();
    }
}

/// The face of the logo: crop corners and two eyes.
pub fn face(ui: &crate::ui::Ui, q: R, ground: Rgba, open: f32) {
    ui.fill(q, 7.5, ground);
    let k = q.w / 24.;
    let u = |x: f32, y: f32, w: f32, h: f32| r(q.x + x * k, q.y + y * k, w * k, h * k);
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let (right, low) = (x == 1, y == 1);
        let cx = if right { 13.8 } else { 4.6 };
        let cy = if low { 13.8 } else { 4.6 };
        ui.fill(u(cx, if low { 17.6 } else { 4.6 }, 5.6, 1.8), 0.9 * k, WHITE);
        ui.fill(u(if right { 17.6 } else { 4.6 }, cy, 1.8, 5.6), 0.9 * k, WHITE);
    }
    let h = 5.6 * open;
    for x in [9., 13.] {
        ui.fill(u(x, 12. - h / 2., 2., h), k, WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_grows_an_hour() {
        assert_eq!(clock(Duration::from_secs(62)), "1:02");
        assert_eq!(clock(Duration::from_secs(3725)), "1:02:05");
    }
}
