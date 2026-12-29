//! Small widgets. A panel is painted anew for each frame; what can be clicked
//! is noted while painting, and motion is kept between frames by name.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{
    geometry::{P, R, p, r},
    gfx::Gfx,
    theme::{RED, Rgba, Theme, WHITE},
};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

pub type Id = (&'static str, u16);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hand {
    #[default]
    Arrow,
    Finger,
    Open,
    Closed,
    Cross,
    Text,
    /// Sides like in `geometry::pull`.
    Pull(&'static str),
}

struct Hit {
    id: Id,
    /// Without what is rolled out of sight.
    place: R,
    whole: R,
    rolls: bool,
    hand: Hand,
    tip: Option<String>,
}

struct Move {
    from: f32,
    to: f32,
    since: Instant,
}

#[derive(Default)]
pub struct State {
    hits: Vec<Hit>,
    moves: HashMap<Id, Move>,
    pub mouse: Option<P>,
    pub down: Option<Id>,
    /// Shown for a moment also after a very quick click.
    released: Option<(Id, Instant)>,
    /// Keyboard focus, seen only after a key was used.
    pub focus: Option<Id>,
    rest: Option<(Id, Instant)>,
    /// A picture is still moving.
    pub moving: bool,
    /// Look again at this time, though nothing moves now.
    pub wake: Option<Instant>,
    pub alpha: f32,
}

pub fn quint(t: f32) -> f32 {
    1. - (1. - t).powi(5)
}
pub fn square(t: f32) -> f32 {
    1. - (1. - t) * (1. - t)
}

const TIP_AFTER: Duration = Duration::from_millis(500);
const PRESS_SEEN: Duration = Duration::from_millis(70);

impl State {
    pub fn over(&self, at: P) -> Option<Id> {
        self.hits.iter().rev().find(|h| h.place.has(at)).map(|h| h.id)
    }
    pub fn hand(&self, at: P) -> Option<Hand> {
        self.hits.iter().rev().find(|h| h.place.has(at)).map(|h| h.hand)
    }
    pub fn hot(&self) -> Option<Id> {
        self.mouse.and_then(|m| self.over(m))
    }
    /// True if something looks different now.
    pub fn mouse_to(&mut self, at: Option<P>) -> bool {
        let was = self.hot();
        self.mouse = at;
        let now = self.hot();
        if was != now {
            self.rest = now.map(|id| (id, Instant::now()));
        }
        was != now
    }
    pub fn press(&mut self, at: P) -> Option<Id> {
        self.mouse = Some(at);
        self.focus = None;
        self.rest = None;
        self.down = self.over(at);
        self.down
    }
    /// What was clicked.
    pub fn release(&mut self, at: P) -> Option<Id> {
        let id = self.down.take()?;
        self.released = Some((id, Instant::now()));
        (self.over(at) == Some(id)).then_some(id)
    }
    pub fn step_focus(&mut self, back: bool) {
        let all: Vec<Id> = self
            .hits
            .iter()
            .filter(|h| h.hand == Hand::Finger)
            .map(|h| h.id)
            .collect();
        if all.is_empty() {
            return;
        }
        let at = self.focus.and_then(|f| all.iter().position(|i| *i == f));
        let n = all.len();
        self.focus = Some(all[match (at, back) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        }]);
    }
    /// Where the focus is, if it can be out of sight.
    pub fn rolled_focus(&self) -> Option<R> {
        let f = self.focus?;
        self.hits.iter().find(|h| h.id == f && h.rolls).map(|h| h.whole)
    }
    pub fn forget(&mut self) {
        *self = Self {
            alpha: 1.,
            ..Self::default()
        };
    }
    /// Begins the motion `id` anew.
    pub fn restart(&mut self, id: Id) {
        self.moves.remove(&id);
    }
}

pub struct Ui<'a> {
    pub g: &'a Gfx,
    pub t: &'a Theme,
    pub s: &'a mut State,
    pub now: Instant,
    /// False when Windows was told to show no animations.
    pub lively: bool,
    /// What lies under this, made soft, and where that is.
    pub glass: Option<(ID2D1Bitmap1, R)>,
    /// Only here is anything clicked: the rest is rolled out of sight.
    pub window: Option<R>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Plain,
    /// Lies on the gliding ground.
    On,
    Off,
    Main,
    Red,
    /// On a darkened picture.
    Light,
    Dead,
}

pub struct Button<'a> {
    pub id: Id,
    pub icon: Option<&'static str>,
    pub label: &'a str,
    pub key: &'a str,
    pub tip: &'a str,
    pub kind: Kind,
}

impl<'a> Button<'a> {
    pub fn icon(id: Id, icon: &'static str, tip: &'a str) -> Self {
        Self {
            id,
            icon: Some(icon),
            label: "",
            key: "",
            tip,
            kind: Kind::Plain,
        }
    }
    pub fn word(id: Id, icon: &'static str, label: &'a str) -> Self {
        Self {
            label,
            ..Self::icon(id, icon, "")
        }
    }
    pub fn kind(self, kind: Kind) -> Self {
        Self { kind, ..self }
    }
}

pub const BUTTON: f32 = 36.;
/// A bar of buttons, and the room round them.
pub const BAR: f32 = 52.;
pub const PAD: f32 = 8.;

impl<'a> Ui<'a> {
    pub fn new(g: &'a Gfx, t: &'a Theme, s: &'a mut State, lively: bool) -> Self {
        s.hits.clear();
        s.moving = false;
        s.wake = None;
        Self {
            g,
            t,
            s,
            now: Instant::now(),
            lively,
            glass: None,
            window: None,
        }
    }

    fn dim(&self, c: Rgba) -> Rgba {
        c.a(self.s.alpha)
    }

    // ---- motion ----

    /// The value on its way to `to`. The first time it stands there at once.
    pub fn glide(&mut self, id: Id, to: f32, ms: f32, ease: fn(f32) -> f32) -> f32 {
        self.glide_from(id, to, to, ms, ease)
    }

    pub fn glide_from(&mut self, id: Id, first: f32, to: f32, ms: f32, ease: fn(f32) -> f32) -> f32 {
        let now = self.now;
        let m = self.s.moves.entry(id).or_insert(Move {
            from: first,
            to,
            since: now,
        });
        let at = |m: &Move| {
            let t = (now - m.since).as_secs_f32() * 1000. / ms;
            if t >= 1. || !self.lively {
                (m.to, false)
            } else {
                (m.from + (m.to - m.from) * ease(t), true)
            }
        };
        if m.to != to {
            m.from = at(m).0;
            m.to = to;
            m.since = now;
        }
        let (value, moving) = at(m);
        self.s.moving |= moving;
        value
    }

    // ---- drawing ----

    pub fn fill(&self, q: R, radius: f32, c: Rgba) {
        self.g.fill(q, radius, self.dim(c));
    }
    pub fn frame(&self, q: R, radius: f32, w: f32, c: Rgba) {
        self.g.frame(q, radius, w, self.dim(c));
    }
    pub fn glyph(&self, name: &'static str, q: R, c: Rgba) {
        self.g.icon(name, q, self.dim(c));
    }

    /// Soft shadow under a floating thing; many faint layers make one blur.
    pub fn shadow(&self, q: R, radius: f32) {
        const N: i32 = 15;
        let base = q.grow(-6.).shift(p(0., 10.));
        for i in 0..N {
            let out = i as f32 * 2. - 6.;
            let k = 1. - i as f32 / N as f32;
            self.fill(
                base.grow(out),
                radius + out.max(-radius + 1.),
                Rgba(0., 0., 0., self.t.shadow * 0.115 * k),
            );
        }
    }

    pub fn floating(&self, q: R, radius: f32) {
        self.shadow(q, radius);
        let dark = self.t.is_dark();
        if let Some((b, all)) = &self.glass {
            let k = all.w / unsafe { b.GetSize() }.width;
            self.g.cut_image(b, k, p(all.x, all.y), q, radius, self.s.alpha, false);
            if dark {
                self.fill(q, radius, Rgba(0., 0., 0., 0.38));
            }
            self.fill(q, radius, self.t.float.a(if dark { 0.56 } else { 0.74 }));
        } else {
            self.fill(q, radius, self.t.float);
        }
        // A dark hair outside, a light one inside: the edge of glass.
        self.frame(q.grow(0.75), radius + 0.75, 0.75, Rgba(0., 0., 0., if dark { 0.5 } else { 0.16 }));
        self.frame(q, radius, 0.75, WHITE.a(if dark { 0.2 } else { 0.8 }));
    }

    pub fn wide(&self, s: &str, size: f32, weight: i32) -> f32 {
        self.g
            .layout(s, size, weight, None)
            .map_or(0., |l| Gfx::measure(&l).0)
    }

    /// Text in the middle of the height of `q`, from its left side.
    pub fn text(&self, s: &str, q: R, size: f32, weight: i32, c: Rgba) -> f32 {
        let Ok(l) = self.g.layout(s, size, weight, None) else {
            return 0.;
        };
        let (w, h) = Gfx::measure(&l);
        self.g
            .draw_layout(&l, p(q.x, q.y + (q.h - h) / 2.), self.dim(c));
        w
    }

    pub fn middle_text(&self, s: &str, q: R, size: f32, weight: i32, c: Rgba) {
        let w = self.wide(s, size, weight);
        self.text(s, r(q.x + (q.w - w) / 2., q.y, w, q.h), size, weight, c);
    }

    /// Text over several lines; returns its height.
    pub fn lines(&self, s: &str, at: P, wide: f32, size: f32, weight: i32, c: Rgba) -> f32 {
        let Ok(l) = self.g.layout(s, size, weight, Some(wide)) else {
            return 0.;
        };
        self.g.draw_layout(&l, at, self.dim(c));
        Gfx::measure(&l).1
    }

    // ---- touching ----

    pub fn hit(&mut self, id: Id, place: R, hand: Hand, tip: &str) {
        self.s.hits.push(Hit {
            id,
            place: self.window.map_or(place, |w| place.meet(w)),
            whole: place,
            rolls: self.window.is_some(),
            hand,
            tip: (!tip.is_empty()).then(|| tip.to_owned()),
        });
    }

    /// What was painted is on its way out and cannot be clicked.
    pub fn unhit(&mut self) {
        self.s.hits.clear();
    }

    pub fn is_hot(&self, id: Id) -> bool {
        self.s.hot() == Some(id) && self.s.down.is_none_or(|d| d == id)
    }

    pub fn is_down(&mut self, id: Id) -> bool {
        if self.s.down == Some(id) && self.s.hot() == Some(id) {
            return true;
        }
        if let Some((was, at)) = self.s.released
            && was == id
            && self.now - at < PRESS_SEEN
        {
            self.s.moving = true;
            return true;
        }
        false
    }

    fn ring(&self, id: Id, q: R, radius: f32, on: Rgba) {
        if self.s.focus == Some(id) {
            self.frame(q, radius, 2., self.t.accent.over(0.8, on));
        }
    }

    pub fn button_wide(&self, b: &Button) -> f32 {
        if b.label.is_empty() {
            return BUTTON;
        }
        let key = if b.key.is_empty() {
            0.
        } else {
            8. + self.wide(b.key, 12., 500)
        };
        let sides = if matches!(b.kind, Kind::Main | Kind::Red) { 34. } else { 26. };
        let icon = if b.icon.is_some() { 26. } else { 0. };
        (sides + icon + self.wide(b.label, 14., 600) + key).ceil()
    }

    /// Returns its width.
    pub fn button(&mut self, b: &Button, at: P) -> f32 {
        let q = r(at.x, at.y, self.button_wide(b), BUTTON);
        let t = *self.t;
        let dead = b.kind == Kind::Dead;
        self.hit(b.id, q, if dead { Hand::Arrow } else { Hand::Finger }, b.tip);
        let hot = !dead && self.is_hot(b.id);
        let down = !dead && self.is_down(b.id);
        let (mut ink, ground) = match b.kind {
            Kind::Plain | Kind::Dead => (t.ink.over(0.78, t.float), None),
            Kind::Off => (t.ink.over(0.5, t.float), None),
            Kind::On => (t.ink, None),
            Kind::Light => (WHITE, None),
            Kind::Main => (t.on_accent, Some((t.accent, t.on_accent))),
            Kind::Red => (WHITE, Some((RED, WHITE))),
        };
        if let Some((under, over)) = ground {
            let k = if down { 0.2 } else if hot { 0.11 } else { 0. };
            self.fill(q, BUTTON / 2., over.over(k, under));
        } else if b.kind != Kind::On && (hot || down) {
            let over = if b.kind == Kind::Light { WHITE } else { t.ink };
            let (h, d) = if b.kind == Kind::Light { (0.2, 0.32) } else { (0.09, 0.16) };
            self.fill(q, BUTTON / 2., over.a(if down { d } else { h }));
            if b.kind != Kind::Off {
                ink = over;
            }
        }
        if dead {
            ink = ink.a(0.4);
        }
        let mut x = q.x + if b.label.is_empty() {
            (BUTTON - 19.) / 2.
        } else if ground.is_some() {
            17.
        } else {
            13.
        };
        if let Some(icon) = b.icon {
            let k = self.glide((b.id.0, b.id.1 | 0x4000), if down { 0.85 } else { 1. }, 150., quint);
            let i = r(x, q.y + 8.5, 19., 19.);
            self.glyph(icon, i.grow(-9.5 * (1. - k)), ink);
            x += 26.;
        }
        if !b.label.is_empty() {
            x += self.text(b.label, r(x, q.y, 0., q.h), 14., 600, ink);
            if !b.key.is_empty() {
                self.text(b.key, r(x + 8., q.y, 0., q.h), 12., 500, t.small);
            }
        }
        self.ring(b.id, q, BUTTON / 2., t.float);
        q.w
    }

    fn slide_shadow(&mut self, name: &'static str, to: R) {
        let x = self.glide((name, 0x2000), to.x, 180., quint);
        let w = self.glide((name, 0x2001), to.w, 180., quint);
        self.fill(r(x, to.y + 1., w, to.h), 7., Rgba(0., 0., 0., 0.13));
    }

    /// One ground that slides to the picked button.
    pub fn slide(&mut self, name: &'static str, to: R, radius: f32, c: Rgba) {
        let x = self.glide((name, 0x2000), to.x, 180., quint);
        let w = self.glide((name, 0x2001), to.w, 180., quint);
        self.fill(r(x, to.y, w, to.h), radius, c);
    }

    pub fn line(&self, x: f32, y: f32) {
        self.fill(r(x, y, 1., 20.), 0., self.t.ink.a(0.14));
    }

    pub fn toggle(&mut self, id: Id, on: bool, at: P) {
        let q = r(at.x, at.y, 40., 24.);
        self.hit(id, q.grow(5.), Hand::Finger, "");
        let t = *self.t;
        let k = self.glide((id.0, id.1 | 0x4000), if on { 1. } else { 0. }, 180., quint);
        let down = self.is_down(id);
        let w = self.glide((id.0, id.1 | 0x2000), if down { 21. } else { 18. }, 150., quint);
        self.fill(q, 12., t.ink.over(k, t.ink.over(0.22, t.page)));
        let x = q.x + 3. + k * (34. - w);
        self.fill(r(x, q.y + 3., w, 18.), 9., t.page.over(k, WHITE));
        if self.s.focus == Some(id) {
            self.frame(q.grow(4.), 16., 2., t.accent);
        }
    }

    /// Right-aligned row of choices that ends at `right`.
    pub fn choice(&mut self, name: &'static str, all: &[&str], picked: usize, right: f32, y: f32) {
        let t = *self.t;
        let w: Vec<f32> = all.iter().map(|s| self.wide(s, 14., 500).ceil() + 26.).collect();
        let whole = w.iter().sum::<f32>() + 6.;
        let left = right - whole;
        self.fill(r(left, y, whole, 34.), 9., t.ink.a(0.08));
        let mut x = left + 3.;
        let mut places = vec![];
        for w in &w {
            places.push(r(x, y + 3., *w, 28.));
            x += w;
        }
        let ground = if t.is_dark() { t.ink.over(0.22, t.page) } else { t.page };
        if !t.is_dark() {
            self.slide_shadow(name, places[picked]);
        }
        self.slide(name, places[picked], 7., ground);
        for (i, q) in places.into_iter().enumerate() {
            let id = (name, i as u16);
            self.hit(id, q, Hand::Finger, "");
            let strong = i == picked || self.is_hot(id);
            let c = if strong { t.ink } else { t.ink.over(0.76, t.page) };
            self.middle_text(all[i], q, 14., 500, c);
            if self.s.focus == Some(id) {
                self.frame(q, 6., 2., t.accent);
            }
        }
    }

    /// A quiet button with words, right-aligned at `right`. Returns its place.
    pub fn pick(&mut self, id: Id, label: &str, arrow: bool, right: f32, y: f32) -> R {
        let t = *self.t;
        let w = (self.wide(label, 14., 500) + if arrow { 48. } else { 28. }).ceil();
        let q = r(right - w, y, w, 34.);
        self.hit(id, q, Hand::Finger, "");
        let k = if self.is_down(id) { 0.18 } else if self.is_hot(id) { 0.13 } else { 0.08 };
        self.fill(q, 8., t.ink.a(k));
        self.text(label, r(q.x + 14., q.y, 0., q.h), 14., 500, t.ink);
        if arrow {
            self.glyph("caret-down", r(q.right() - 26., q.y + 11., 13., 13.), t.ink.a(0.6));
        }
        self.ring(id, q, 8., t.page);
        q
    }

    /// The name of what the mouse rests on, above it, within `bounds`.
    pub fn tip(&mut self, bounds: R) {
        let Some((id, since)) = self.s.rest else { return };
        if self.s.down.is_some() || self.s.hot() != Some(id) {
            return;
        }
        let Some(hit) = self.s.hits.iter().rev().find(|h| h.id == id) else { return };
        let (Some(tip), place) = (hit.tip.clone(), hit.place) else { return };
        if self.now - since < TIP_AFTER {
            self.s.wake = Some(since + TIP_AFTER);
            return;
        }
        let k = ((self.now - since - TIP_AFTER).as_secs_f32() * 10.).min(1.);
        self.s.moving |= k < 1. && self.lively;
        let k = if self.lively { k } else { 1. };
        let w = self.wide(&tip, 12.5, 500) + 20.;
        let x = (place.middle().x - w / 2.).clamp(bounds.x + 2., (bounds.right() - w - 2.).max(bounds.x + 2.));
        let mut y = place.y - 41.;
        if y < bounds.y {
            y = place.bottom() + 13.;
        }
        let q = r(x, y, w, 28.);
        self.fill(q, 8., self.t.ink.a(k));
        self.text(&tip, r(x + 10., y, 0., 28.), 12.5, 500, self.t.page.a(k));
    }
}
