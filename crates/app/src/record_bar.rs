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
    ui::{BUTTON, Button, Hand, quint},
    win,
};

pub struct RecordBar {
    pub panel: Panel,
    frame: Option<Panel>,
    pub counting: Option<Instant>,
    area: R,
    hold: Option<(P, R)>,
    born: Instant,
    over: bool,
    left: Option<Instant>,
    /// As it was painted last.
    open: bool,
    /// What was heard in the last second, the newest at the end.
    heard: [f32; BARS],
    pub time: Duration,
    pub paused: bool,
    pub levels: (f32, f32),
    /// What is happening after the last click.
    pub ending: Option<&'static str>,
    ticked: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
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

/// Open, with an hour on the clock.
const SIZE: (f32, f32) = (360., 48.);
const LOW: f32 = 36.;
const BARS: usize = 10;
/// How long it stays open at the beginning, and after the mouse has left.
const GREET: Duration = Duration::from_millis(2600);
const LINGER: Duration = Duration::from_millis(600);

impl RecordBar {
    pub fn new(g: &Rc<Gfx>, area: R, corners: bool, scale: f32, count: bool) -> Result<Self> {
        let free = free_place(area.middle());
        let (w, h) = (SIZE.0 * scale, SIZE.1 * scale);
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
        let panel = Panel::new(g, Touch::Mouse, p(x, y), SIZE, scale)?;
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
            born: Instant::now(),
            over: false,
            left: None,
            open: true,
            heard: [0.; BARS],
            time: Duration::ZERO,
            paused: false,
            levels: (0., 0.),
            ending: None,
            ticked: None,
        };
        bar.panel.dirty = !count;
        Ok(bar)
    }

    /// For looking at it.
    pub fn be_small(&mut self) {
        self.born = self.born.checked_sub(GREET).unwrap_or(self.born);
    }

    pub fn counted(&mut self) -> bool {
        if self.counting.is_some_and(|c| c.elapsed() >= COUNT) {
            self.counting = None;
            self.born = Instant::now();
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
            || self.open != self.wants_open()
            || self.frame.as_ref().is_some_and(Panel::wants_frame)
    }

    /// Small while nobody needs it.
    fn wants_open(&self) -> bool {
        self.ending.is_none()
            && (self.over
                // How to go on has to be in sight.
                || self.paused
                || self.hold.is_some()
                || self.panel.state.down.is_some()
                || self.born.elapsed() < GREET
                || self.left.is_some_and(|l| l.elapsed() < LINGER))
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
        self.heard.rotate_left(1);
        self.heard[BARS - 1] = if paused { 0. } else { levels.0.max(levels.1).clamp(0., 1.) };
        self.time = time;
        self.ticked = Some(Instant::now());
        self.paused = paused;
        self.panel.dirty = true;
    }

    pub fn mouse(&mut self, at: Option<P>) {
        if let (Some((from, was)), Some(now)) = (self.hold, at) {
            self.panel.move_to(was.shift(now.sub(from)));
        }
        if self.over && at.is_none() {
            self.left = Some(Instant::now());
        }
        self.over = at.is_some();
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
        self.panel.dirty |= self.open != self.wants_open();
        if self.counting.is_some() || !self.panel.wants_frame() {
            return Ok(());
        }
        let (time, paused, levels) = (clock(self.time), self.paused, self.levels);
        let (ending, heard, open) = (self.ending, self.heard, self.wants_open());
        self.open = open;
        let sound = ending.is_none() && (set.system_sound || set.microphone);
        let beat = (self.born.elapsed().as_secs_f32() * 3.6).cos() * 0.5 + 0.5;
        let mut part = None;
        self.panel.paint(&t.black(), lively, |ui, all| {
            let a = ui.glide_from(("in", 0), 0., 1., 180., quint);
            ui.s.alpha = a;
            let k = ui.glide(("open", 0), if open { 1. } else { 0. }, 260., quint);
            let words = ending.unwrap_or(&time);
            let text = ui.wide(words, 14., 600).ceil();
            let wave = if sound { BARS as f32 * 4.5 + 8. } else { 0. };
            // The dot, the time and the wave; then the buttons.
            let first = 18. + text + wave;
            let small = r(0., 0., 28. + first, LOW);
            let step = BUTTON + 2.;
            let large = r(0., 0., 18. + first + 10. + 4. * step + 6. + 32. + 8., SIZE.1);
            let m = all.middle();
            let centre = |q: R| r(m.x - q.w / 2., m.y - q.h / 2., q.w, q.h);
            let q = centre(small).blend(centre(large), k);
            // At once when it opens, so that the mouse is not lost on the way.
            part = Some(if open { centre(large) } else { q });
            let q = q.shift(p(0., 6. * (1. - a)));
            ui.shadow(q, q.h / 2.);
            ui.fill(q, q.h / 2., ui.t.float);
            ui.frame(q, q.h / 2., 0.75, WHITE.a(0.14));
            let mut x = q.x + 14. + 4. * k;
            let y = q.middle().y;
            let dot = if paused || ending.is_some() { ui.t.small } else { RED.a(0.45 + 0.55 * beat) };
            ui.fill(r(x, y - 4.5, 9., 9.), 4.5, dot);
            x += 18.;
            let ink = if paused { ui.t.small } else { WHITE };
            ui.text(words, r(x, q.y, 0., q.h), 14., 600, ink);
            x += text;
            if sound {
                x += 10.;
                for l in heard {
                    let h = 3. + 16. * l.sqrt();
                    ui.fill(r(x, y - h / 2., 2.5, h), 1.25, if paused { ui.t.small } else { RED });
                    x += 4.5;
                }
                x -= 2.;
            }
            if k <= 0.02 {
                return;
            }
            ui.s.alpha = a * k;
            ui.g.clip(q);
            x += 10.;
            let y = m.y - BUTTON / 2.;
            let (icon, tip) = if paused { ("play-fill", "Resume") } else { ("pause-fill", "Pause") };
            x += ui.button(&Button::icon(("pause", 0), icon, tip), p(x, y)) + 2.;
            x += sound_buttons(ui, set.system_sound, set.microphone, levels, p(x, y)) + 2.;
            x += ui.button(&Button::icon(("bin", 0), "trash-fill", "Discard"), p(x, y)) + 6.;
            let ring = r(x, m.y - 16., 32., 32.);
            let id = ("stop", 0);
            ui.hit(id, ring.grow(4.), Hand::Finger, "Stop");
            let (hot, down) = (ui.is_hot(id), ui.is_down(id));
            ui.frame(ring, 16., 2., WHITE.a(if hot { 1. } else { 0.88 }));
            let n = ui.glide(id, if down { 5.5 } else if hot { 7.8 } else { 6.5 }, 150., quint);
            let c = ring.middle();
            ui.fill(r(c.x - n, c.y - n, 2. * n, 2. * n), 4., RED);
            if ui.s.focus == Some(id) {
                ui.frame(ring.grow(3.), 19., 2., ui.t.accent);
            }
            ui.g.unclip();
            if open {
                ui.s.alpha = 1.;
                ui.tip(all.grow(40.));
            } else {
                ui.unhit();
            }
        })?;
        self.panel.touch_part(part);
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a graphics card, or the software one of Windows.
    #[test]
    fn it_opens_under_the_mouse_and_its_buttons_work() {
        win::STAGE.store(true, std::sync::atomic::Ordering::Relaxed);
        let g = Gfx::new().unwrap();
        let (set, t) = (Settings::default(), graphite());
        let mut b = RecordBar::new(&g, r(300., 200., 600., 400.), false, 1., false).unwrap();
        b.be_small();
        b.step(&set, &t, false).unwrap();
        assert!(!b.open);
        let m = b.panel.place.middle();
        b.mouse(Some(m));
        b.step(&set, &t, false).unwrap();
        assert!(b.open);
        let mut found = vec![];
        for x in 0..SIZE.0 as i32 {
            let at = p(b.panel.place.x + x as f32, m.y);
            b.down(at);
            let what = b.up(at);
            if what.is_some() && found.last() != Some(&what) {
                found.push(what);
            }
        }
        use Pressed::*;
        assert_eq!(found, [Pause, Sound, Mic, Discard, Stop].map(Some));
        // Paused, it stays open without the mouse.
        b.mouse(None);
        b.left = None;
        b.tick(Duration::from_secs(3), true, (0., 0.));
        assert!(b.wants_open());
    }

    fn graphite() -> Theme {
        crate::theme::named("Graphite")
    }

    #[test]
    fn the_clock_grows_an_hour() {
        assert_eq!(clock(Duration::from_secs(62)), "1:02");
        assert_eq!(clock(Duration::from_secs(3725)), "1:02:05");
    }
}
