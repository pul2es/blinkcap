//! The frozen screens: choosing an area, drawing on it, and the flight of the
//! finished picture into the corner.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use blinkcap_system::settings::{After, Settings};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::Direct2D::ID2D1Bitmap1,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{Result, w},
};

use crate::{
    freeze::{self, Display, Pointer, Win},
    geometry::{P, R, p, pull, r},
    gfx::{Gfx, Image, Surface},
    marks::{self, Mark, Shape, TOOLS, Tool},
    text_field::Field,
    theme::{INKS, RED, Rgba, Theme, WHITE},
    ui::{BAR, BUTTON, Button, Hand, Id, Kind, PAD, State, Ui, quint, square},
    win::{self, Said, Sort},
};

struct Screen {
    hwnd: HWND,
    surface: Surface,
    display: Display,
    shot: Option<ID2D1Bitmap1>,
}

enum Phase {
    Aim,
    Mark,
    /// The picture is on its way to its corner; clicks go through already.
    Fly {
        picture: ID2D1Bitmap1,
        from: R,
        to: R,
        since: Instant,
    },
}

/// What a press of the mouse is doing.
enum Drag {
    None,
    Area { from: P, moved: bool },
    Side { which: &'static str, was: R, from: P },
    Draw,
    Carry { which: usize, was: P, from: P },
}

enum Step {
    Added,
    Moved { which: usize, was: P },
}

pub enum Want {
    /// Closed, nothing more to do.
    Nothing,
    /// An area was chosen: this can go to the clipboard at once.
    Copy(Image),
    Done { picture: Image, area: R },
    Record { area: R, window: Option<isize>, whole: bool },
    Settings,
    /// The picture could not be made; the overlay is still open.
    Failed,
    /// Something in the settings was changed here.
    Keep,
}

pub struct Overlay {
    g: Rc<Gfx>,
    screens: Vec<Screen>,
    open: bool,
    /// The screen with the bar.
    home: usize,
    phase: Phase,
    drag: Drag,
    windows: Vec<Win>,
    pointer: Option<Pointer>,
    pub video: bool,
    area: R,
    radius: f32,
    /// Chosen by a click on a window, and not changed since.
    window: Option<isize>,
    copied: bool,
    aimed: Option<usize>,
    mouse: P,
    /// Where the last press was.
    start: P,
    /// The frozen pictures, for the loupe while the screens are painted.
    shots: Vec<(R, ID2D1Bitmap1)>,
    marks: Vec<Mark>,
    /// What Undo takes back, the last one first.
    steps: Vec<Step>,
    tool: Tool,
    ink: usize,
    words: Option<(P, Field)>,
    state: State,
    since: Instant,
    pub levels: (f32, f32),
    pub dirty: bool,
    /// Not every screen could be prepared.
    broken: bool,
}

const SIDES: [&str; 8] = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];
const LEAST: f32 = 6.;
const FLIGHT: Duration = Duration::from_millis(340);

impl Overlay {
    pub fn new(g: Rc<Gfx>) -> Result<Self> {
        let mut o = Self {
            g,
            screens: vec![],
            open: false,
            home: 0,
            phase: Phase::Aim,
            drag: Drag::None,
            windows: vec![],
            pointer: None,
            video: false,
            area: R::default(),
            radius: 0.,
            window: None,
            copied: false,
            aimed: None,
            mouse: P::default(),
            start: P::default(),
            shots: vec![],
            marks: vec![],
            steps: vec![],
            tool: Tool::Arrow,
            ink: 0,
            words: None,
            state: State::default(),
            since: Instant::now(),
            levels: (0., 0.),
            dirty: false,
            broken: false,
        };
        o.rebuild()?;
        Ok(o)
    }

    /// The screens changed.
    pub fn rebuild(&mut self) -> Result<()> {
        self.broken = true;
        self.close();
        for s in self.screens.drain(..) {
            unsafe {
                let _ = DestroyWindow(s.hwnd);
            }
        }
        let displays = if win::on_stage() {
            vec![Display::staged(r(0., 0., 1920., 1080.), 1.)]
        } else {
            freeze::displays(&self.g)
        };
        for display in displays {
            let hwnd = win::make(Sort::Overlay, w!("Blinkcap"))?;
            let q = display.place;
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    q.x as i32,
                    q.y as i32,
                    q.w as i32,
                    q.h as i32,
                    SWP_NOACTIVATE,
                );
            }
            self.screens.push(Screen {
                surface: self.g.surface(hwnd, q.w as u32, q.h as u32)?,
                hwnd,
                display,
                shot: None,
            });
        }
        self.broken = self.screens.is_empty();
        Ok(())
    }

    /// Whether the screens are no longer those it was built for.
    pub fn is_stale(&self) -> bool {
        let now = freeze::displays(&self.g);
        now.len() != self.screens.len()
            || now.iter().zip(&self.screens).any(|(a, b)| {
                !a.is_like(&b.display)
            })
    }

    /// For scenes: opened over a picture that was made up.
    pub fn stage(&mut self, picture: &Image, windows: Vec<Win>, mouse: P, video: bool) -> Result<()> {
        let shot = self.g.bitmap(picture)?;
        self.screens[0].shot = Some(shot.clone());
        self.shots = vec![(self.screens[0].display.place, shot)];
        self.windows = windows;
        self.mouse = mouse;
        self.video = video;
        self.open = true;
        self.back_to_aim();
        Ok(())
    }
    pub fn look(&self) -> Option<Image> {
        self.g.look(&self.screens[0].surface)
    }
    pub fn monitor_at(&self, at: P) -> isize {
        self.screens
            .iter()
            .find(|s| s.display.place.has(at))
            .map_or(0, |s| s.display.monitor.0 as isize)
    }

    pub fn owns(&self, h: isize) -> bool {
        self.screens.iter().any(|s| s.hwnd.0 as isize == h)
    }
    pub fn is_open(&self) -> bool {
        self.open && !matches!(self.phase, Phase::Fly { .. })
    }
    pub fn screen_at(&self, at: P) -> Option<(R, f32)> {
        self.screens
            .iter()
            .find(|s| s.display.place.has(at))
            .or(self.screens.first())
            .map(|s| (s.display.place, s.display.scale))
    }
    pub fn whole_screen(&self, at: P) -> R {
        self.screen_at(at).map_or(R::default(), |s| s.0)
    }
    pub fn wake(&self) -> Option<Instant> {
        if self.open { self.state.wake } else { None }
    }
    pub fn moving(&self) -> bool {
        self.open && (self.dirty || self.state.moving)
    }

    pub fn open(&mut self, video: bool, set: &Settings) -> Result<()> {
        if self.is_open() {
            return Ok(());
        }
        self.close();
        if self.broken {
            self.rebuild()?;
            if self.broken {
                return Err(windows::core::Error::empty());
            }
        }
        self.mouse = win::mouse();
        self.pointer = Pointer::now();
        for s in &mut self.screens {
            s.display.refresh();
            s.shot = Some(freeze::shoot(&self.g, &s.display)?);
        }
        self.shots = self
            .screens
            .iter()
            .filter_map(|s| Some((s.display.place, s.shot.clone()?)))
            .collect();
        self.windows = freeze::windows();
        self.home = self
            .screens
            .iter()
            .position(|s| s.display.place.has(self.mouse))
            .unwrap_or(0);
        self.video = video;
        self.tool = TOOLS
            .iter()
            .find(|t| t.1 == set.mark_tool)
            .map_or(Tool::Arrow, |t| t.0);
        self.ink = INKS.iter().position(|i| *i == set.mark_colour).unwrap_or(0);
        self.back_to_aim();
        self.since = Instant::now();
        self.open = true;
        for i in 0..self.screens.len() {
            // The bare picture first; nobody sees the window come.
            let s = &mut self.screens[i];
            let shot = s.shot.clone();
            let g = self.g.clone();
            let q = r(0., 0., s.display.place.w, s.display.place.h);
            g.draw(&mut s.surface, || {
                if let Some(b) = &shot {
                    g.image(b, q, None, 1., true);
                }
            })?;
            through(s.hwnd, false);
            unsafe {
                let _ = SetWindowPos(
                    s.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
        if let Some(s) = self.screens.get(self.home) {
            unsafe {
                let _ = SetForegroundWindow(s.hwnd);
                let _ = SetFocus(Some(s.hwnd));
            }
        }
        Ok(())
    }

    fn back_to_aim(&mut self) {
        self.phase = Phase::Aim;
        self.drag = Drag::None;
        self.marks.clear();
        self.steps.clear();
        self.words = None;
        self.copied = false;
        self.window = None;
        self.aimed = None;
        self.state.forget();
        self.aim(self.mouse);
        self.dirty = true;
    }

    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        for s in &mut self.screens {
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_HIDE);
            }
            s.shot = None;
        }
        self.shots.clear();
        self.windows.clear();
        self.marks.clear();
        self.words = None;
        self.pointer = None;
        self.phase = Phase::Aim;
        self.state.forget();
        win::set_hand(Hand::Arrow);
    }

    /// `picture` leaves `from` and lands at `to`, where something else takes its place.
    pub fn fly(&mut self, picture: &Image, from: R, to: R) -> Result<()> {
        let picture = self.g.bitmap(picture)?;
        self.phase = Phase::Fly {
            picture,
            from,
            to,
            since: Instant::now(),
        };
        self.dirty = true;
        win::set_hand(Hand::Arrow);
        if !self.open {
            self.open = true;
        }
        self.paint(&Settings::default(), &crate::theme::named("Graphite"), true)?;
        for s in &self.screens {
            through(s.hwnd, true);
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        Ok(())
    }

    /// True once, when a flight is over.
    pub fn landed(&mut self) -> bool {
        let over = matches!(self.phase, Phase::Fly { since, .. } if since.elapsed() >= FLIGHT);
        over && self.open
    }

    // ---- choosing ----

    fn aim(&mut self, at: P) {
        let found = self.windows.iter().position(|w| w.place.has(at));
        let screen = self.whole_screen(at);
        self.aimed = found;
        (self.area, self.radius) = match found {
            Some(i) => {
                let w = &self.windows[i];
                (w.place.meet(self.desktop()), w.radius)
            }
            None => (screen, 0.),
        };
    }

    fn desktop(&self) -> R {
        let mut all = self.screens.iter().map(|s| s.display.place);
        let first = all.next().unwrap_or_default();
        all.fold(first, |a, b| {
            R::between(
                p(a.x.min(b.x), a.y.min(b.y)),
                p(a.right().max(b.right()), a.bottom().max(b.bottom())),
            )
        })
    }

    /// The pointer cannot leave the last pixel of a screen, which would be missing then.
    fn to_the_edge(&self, a: P, b: P) -> (P, P) {
        let out = |q: P, o: P| {
            let s = self.whole_screen(q);
            p(
                if q.x >= o.x && q.x == s.right() - 1. { q.x + 1. } else { q.x },
                if q.y >= o.y && q.y == s.bottom() - 1. { q.y + 1. } else { q.y },
            )
        };
        (out(a, b), out(b, a))
    }

    fn choose(&mut self, set: &Settings) -> Want {
        self.area = self.area.whole();
        self.phase = Phase::Mark;
        self.drag = Drag::None;
        self.state.forget();
        self.dirty = true;
        // The bar goes where most of the area is.
        self.home = (0..self.screens.len())
            .max_by(|a, b| {
                let m = |i: &usize| self.screens[*i].display.place.meet(self.area).area();
                m(a).total_cmp(&m(b))
            })
            .unwrap_or(0);
        if self.video {
            // A film shows one screen.
            if self.window.is_none() {
                self.area = self.area.meet(self.screens[self.home].display.place);
            }
            return Want::Keep;
        }
        if set.after == After::Finish {
            return self.done(set);
        }
        let picture = self.picture(set);
        self.copied = picture.is_some();
        picture.map_or(Want::Failed, Want::Copy)
    }

    /// The chosen area with its marks.
    fn picture(&self, set: &Settings) -> Option<Image> {
        let a = self.area.whole();
        let mut out = self
            .g
            .render(a.w as u32, a.h as u32, || {
                self.ground(a);
            })
            .ok()?;
        if set.picture_pointer
            && let Some(pointer) = &self.pointer
        {
            let _ = pointer.draw(&mut out, p(a.x, a.y));
        }
        if !self.marks.is_empty() {
            let under = self.g.bitmap(&out).ok()?;
            out = self
                .g
                .render(a.w as u32, a.h as u32, || {
                    self.g
                        .image(&under, r(0., 0., a.w, a.h), None, 1., true);
                    for m in &self.marks {
                        m.draw(&self.g, p(a.x, a.y));
                    }
                })
                .ok()?;
        }
        if self.radius > 0. {
            crate::output::round_corners(&mut out, self.radius);
        }
        Some(out)
    }

    fn ground(&self, of: R) {
        for (place, b) in &self.shots {
            self.g
                .image(b, place.shift(p(-of.x, -of.y)), None, 1., true);
        }
    }

    pub fn done(&mut self, set: &Settings) -> Want {
        self.end_words();
        if self.video {
            let whole = self.screens.iter().any(|s| s.display.place == self.area);
            let (area, window) = (self.area, self.window);
            self.close();
            return Want::Record { area, window, whole };
        }
        match self.picture(set) {
            Some(picture) => Want::Done {
                picture,
                area: self.area,
            },
            None => Want::Failed,
        }
    }

    pub fn not_copied(&mut self) {
        self.copied = false;
        self.dirty = true;
    }

    // ---- marks ----

    fn end_words(&mut self) {
        if let Some((at, field)) = self.words.take() {
            let s = field.text();
            if !s.trim().is_empty() {
                let mark = self.mark(Shape::Text(at, s.to_owned()));
                self.marks.push(mark);
                self.steps.push(Step::Added);
            }
            self.dirty = true;
        }
    }

    fn undo(&mut self) {
        if self.words.take().is_some() {
            return;
        }
        match self.steps.pop() {
            Some(Step::Added) => {
                self.marks.pop();
            }
            Some(Step::Moved { which, was }) => self.carry(which, was),
            None => {}
        }
    }

    /// What lies under a blur changes as it moves.
    fn carry(&mut self, i: usize, by: P) {
        self.marks[i].by = by;
        if matches!(self.marks[i].shape, Shape::Blur(..)) {
            let new = self.blur(self.marks[i].place(&self.g));
            if let Shape::Blur(_, b) = &mut self.marks[i].shape {
                *b = new;
            }
        }
    }

    fn mark(&self, shape: Shape) -> Mark {
        Mark {
            shape,
            ink: Rgba::parse(INKS[self.ink]).unwrap_or(RED),
            by: P::default(),
            scale: self.scale(),
        }
    }

    fn scale(&self) -> f32 {
        self.screens.get(self.home).map_or(1., |s| s.display.scale)
    }

    fn blur(&self, place: R) -> Option<ID2D1Bitmap1> {
        let q = place.whole();
        if q.w < 1. || q.h < 1. {
            return None;
        }
        let from = self
            .g
            .render(q.w as u32, q.h as u32, || self.ground(q))
            .ok()?;
        self.g
            .bitmap(&marks::hide(&from, 14. * self.scale()))
            .ok()
    }

    fn press(&mut self, at: P) {
        if self.words.is_some() {
            return self.end_words();
        }
        if let Some(which) = self.marks.iter().rposition(|m| m.has(&self.g, at)) {
            self.drag = Drag::Carry {
                which,
                was: self.marks[which].by,
                from: at,
            };
            return;
        }
        let shape = match self.tool {
            Tool::Arrow => Shape::Arrow(at, at),
            Tool::Box => Shape::Box(R::between(at, at)),
            Tool::Pen => Shape::Pen(vec![at]),
            Tool::Blur => Shape::Blur(R::between(at, at), None),
            Tool::Text => {
                let k = self.scale();
                self.words = Some((p(at.x, at.y - 14. * k), Field::default()));
                return;
            }
        };
        self.marks.push(self.mark(shape));
        self.drag = Drag::Draw;
    }

    fn draw_to(&mut self, at: P, straight: bool) {
        let blurred = match self.marks.last().map(|m| &m.shape) {
            Some(Shape::Blur(..)) => Some(self.start),
            _ => None,
        }
        .map(|a| {
            let q = R::between(a, at).meet(self.area);
            (q, self.blur(q))
        });
        let start = self.start;
        let Some(m) = self.marks.last_mut() else { return };
        match &mut m.shape {
            Shape::Arrow(a, b) => {
                *b = at;
                if straight {
                    let far = a.far(at);
                    let step = std::f32::consts::FRAC_PI_4;
                    let turn = ((at.y - a.y).atan2(at.x - a.x) / step).round() * step;
                    *b = p(a.x + far * turn.cos(), a.y + far * turn.sin());
                }
            }
            Shape::Box(q) => {
                let mut to = at;
                if straight {
                    let side = (at.x - start.x).abs().max((at.y - start.y).abs());
                    to = p(
                        start.x + side.copysign(at.x - start.x),
                        start.y + side.copysign(at.y - start.y),
                    );
                }
                *q = R::between(start, to);
            }
            Shape::Pen(all) => {
                if all.last().is_none_or(|z| z.far(at) > 1.5) {
                    all.push(at);
                }
            }
            Shape::Blur(q, b) => {
                if let Some((place, picture)) = blurred {
                    (*q, *b) = (place, picture);
                }
            }
            Shape::Text(..) => {}
        }
    }

    fn small(m: &Mark) -> bool {
        match &m.shape {
            Shape::Arrow(a, b) => a.far(*b) < 8. * m.scale,
            Shape::Box(q) | Shape::Blur(q, _) => q.w.max(q.h) < 6. * m.scale,
            _ => false,
        }
    }

    // ---- input ----

    /// Logical place on the screen with the bar.
    fn local(&self, at: P) -> P {
        let Some(s) = self.screens.get(self.home) else {
            return at;
        };
        let q = s.display.place;
        p(
            (at.x - q.x) / s.display.scale,
            (at.y - q.y) / s.display.scale,
        )
    }

    pub fn hear(&mut self, said: Said, set: &mut Settings) -> Option<Want> {
        if !self.is_open() {
            return None;
        }
        let want = match said {
            Said::Move(at) => {
                self.mouse_to(at);
                None
            }
            Said::Down(at) => {
                self.dirty = true;
                let id = self.state.press(self.local(at));
                if id.is_some_and(|i| i.0 != "side" && i.0 != "ground") {
                    self.drag = Drag::None;
                    return None;
                }
                self.start = at;
                match self.phase {
                    Phase::Aim => self.drag = Drag::Area { from: at, moved: false },
                    Phase::Mark => {
                        if let Some(("side", i)) = id {
                            self.end_words();
                            self.drag = Drag::Side {
                                which: SIDES[i as usize],
                                was: self.area,
                                from: at,
                            };
                        } else if !self.video {
                            self.press(at);
                        }
                    }
                    Phase::Fly { .. } => {}
                }
                None
            }
            Said::Up(at) => self.release(at, set),
            Said::Lost => {
                if matches!(self.drag, Drag::Area { .. }) {
                    self.back_to_aim();
                }
                self.drag = Drag::None;
                self.state.down = None;
                None
            }
            Said::Back(_) => match self.phase {
                Phase::Mark => {
                    self.back_to_aim();
                    None
                }
                _ => {
                    self.close();
                    Some(Want::Nothing)
                }
            },
            Said::Char(c) => {
                if let Some((_, f)) = &mut self.words {
                    f.put(c);
                    self.dirty = true;
                }
                None
            }
            Said::Key {
                code,
                ctrl,
                shift,
                again,
            } => self.key(VIRTUAL_KEY(code), ctrl, shift, again, set),
            Said::Focus(false) => {
                // Another program took the keyboard, for example by Alt Tab.
                let now = unsafe { GetForegroundWindow() }.0 as isize;
                if now != 0 && !self.owns(now) {
                    if !self.marks.is_empty() || self.words.is_some() {
                        // Not a minute of drawing lost for a window that came up.
                        return Some(self.done(set));
                    }
                    self.close();
                    return Some(Want::Nothing);
                }
                None
            }
            _ => None,
        };
        self.hand();
        want
    }

    fn mouse_to(&mut self, at: P) {
        self.mouse = at;
        let local = self.local(at);
        if self.state.mouse_to(Some(local)) {
            self.dirty = true;
        }
        let straight = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        match (&self.phase, &mut self.drag) {
            (Phase::Aim, Drag::Area { from, moved }) => {
                if *moved || from.far(at) > 4. {
                    *moved = true;
                    let from = *from;
                    self.radius = 0.;
                    let (from, at) = self.to_the_edge(from, at);
                    self.area = R::between(from, at);
                }
                self.dirty = true;
            }
            (Phase::Aim, Drag::None) => {
                if self.state.hot().is_none() {
                    self.aim(at);
                }
                self.dirty = true;
            }
            (Phase::Mark, Drag::Side { which, was, from }) => {
                let q = pull(*was, which, at.sub(*from), 20.);
                self.area = q.meet(if self.video {
                    self.screens[self.home].display.place
                } else {
                    self.desktop()
                });
                self.radius = 0.;
                self.window = None;
                self.copied = false;
                self.dirty = true;
            }
            (Phase::Mark, Drag::Draw) => {
                self.draw_to(at, straight);
                self.dirty = true;
            }
            (Phase::Mark, Drag::Carry { which, was, from }) => {
                let (i, by) = (*which, was.add(at.sub(*from)));
                self.carry(i, by);
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn release(&mut self, at: P, set: &mut Settings) -> Option<Want> {
        self.dirty = true;
        let clicked = self.state.release(self.local(at));
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Area { moved, .. } => {
                if moved && (self.area.w < LEAST || self.area.h < LEAST) {
                    self.aim(at);
                    return None;
                }
                if !moved {
                    self.window = self.aimed.map(|i| self.windows[i].handle);
                }
                return Some(self.choose(set));
            }
            Drag::Side { .. } => {
                if !self.video {
                    let picture = self.picture(set);
                    self.copied = picture.is_some();
                    return Some(picture.map_or(Want::Failed, Want::Copy));
                }
            }
            Drag::Draw => {
                if self.marks.last().is_some_and(Self::small) {
                    self.marks.pop();
                } else {
                    self.steps.push(Step::Added);
                }
            }
            Drag::Carry { which, was, .. } => {
                if self.marks[which].by != was {
                    self.steps.push(Step::Moved { which, was });
                }
            }
            Drag::None => return clicked.and_then(|id| self.click(id, set)),
        }
        None
    }

    fn click(&mut self, id: (&'static str, u16), set: &mut Settings) -> Option<Want> {
        match id {
            ("mode", i) => {
                self.video = i == 1;
                None
            }
            ("full", _) => Some(self.full(set)),
            ("gear", _) => {
                self.close();
                Some(Want::Settings)
            }
            ("close", _) => {
                self.close();
                Some(Want::Nothing)
            }
            ("tool", i) => self.pick(i as usize, set),
            ("ink", i) => {
                self.ink = i as usize;
                set.mark_colour = INKS[self.ink].to_owned();
                Some(Want::Keep)
            }
            ("undo", _) => {
                self.undo();
                None
            }
            ("done", _) => Some(self.done(set)),
            ("sound", _) => {
                set.system_sound = !set.system_sound;
                Some(Want::Keep)
            }
            ("mic", _) => {
                set.microphone = !set.microphone;
                Some(Want::Keep)
            }
            _ => None,
        }
    }

    fn pick(&mut self, i: usize, set: &mut Settings) -> Option<Want> {
        self.end_words();
        self.tool = TOOLS[i].0;
        set.mark_tool = TOOLS[i].1.to_owned();
        self.dirty = true;
        Some(Want::Keep)
    }

    fn full(&mut self, set: &Settings) -> Want {
        self.area = self.whole_screen(win::mouse());
        self.radius = 0.;
        self.window = None;
        self.choose(set)
    }

    fn key(
        &mut self,
        k: VIRTUAL_KEY,
        ctrl: bool,
        shift: bool,
        again: bool,
        set: &mut Settings,
    ) -> Option<Want> {
        self.dirty = true;
        if let Some((_, f)) = &mut self.words {
            match k {
                VK_ESCAPE => self.words = None,
                VK_RETURN if !shift => self.end_words(),
                _ => f.key(k, ctrl),
            }
            return None;
        }
        let marking = matches!(self.phase, Phase::Mark);
        // Nothing else while the hand holds something.
        if !matches!(self.drag, Drag::None) && k != VK_ESCAPE {
            return None;
        }
        if let Some(id) = self.state.focus
            && matches!(k, VK_RETURN | VK_SPACE)
        {
            return if again { None } else { self.click(id, set) };
        }
        match k {
            VK_ESCAPE if again => None,
            VK_ESCAPE => {
                if !matches!(self.drag, Drag::None) {
                    match std::mem::replace(&mut self.drag, Drag::None) {
                        Drag::Draw => {
                            self.marks.pop();
                        }
                        Drag::Side { was, .. } => self.area = was,
                        Drag::Carry { which, was, .. } => self.carry(which, was),
                        _ => self.aim(self.mouse),
                    }
                    return None;
                }
                self.close();
                Some(Want::Nothing)
            }
            VK_RETURN if again => None,
            VK_RETURN if marking => Some(self.done(set)),
            VK_RETURN => Some(self.full(set)),
            VK_TAB if marking => {
                self.state.step_focus(shift);
                None
            }
            VK_TAB if !again => {
                self.video = !self.video;
                None
            }
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => {
                let n = if shift { 10. } else { 1. };
                freeze::nudge(match k {
                    VK_LEFT => p(-n, 0.),
                    VK_RIGHT => p(n, 0.),
                    VK_UP => p(0., -n),
                    _ => p(0., n),
                });
                None
            }
            VK_Z if ctrl && marking => {
                self.undo();
                None
            }
            VK_C | VK_S if ctrl && marking && !self.video && !again => Some(self.done(set)),
            _ if marking && !self.video && !ctrl => TOOLS
                .iter()
                .position(|t| t.4 == k.0)
                .and_then(|i| self.pick(i, set)),
            _ => None,
        }
    }

    fn hand(&self) {
        let h = match &self.drag {
            Drag::Carry { .. } => Hand::Closed,
            Drag::Side { which, .. } => Hand::Pull(which),
            Drag::Area { .. } | Drag::Draw => Hand::Cross,
            Drag::None => match self.state.mouse.and_then(|m| self.state.hand(m)) {
                Some(h) => h,
                None if !matches!(self.phase, Phase::Mark) => Hand::Cross,
                None if self.video => Hand::Arrow,
                None if self.marks.iter().any(|m| m.has(&self.g, self.mouse)) => Hand::Open,
                None if self.tool == Tool::Text || self.words.is_some() => Hand::Text,
                None => Hand::Cross,
            },
        };
        win::set_hand(h);
    }

    // ---- painting ----

    pub fn paint(&mut self, set: &Settings, t: &Theme, lively: bool) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.dirty = false;
        // One with the bar of a recording, in every theme.
        let t = &t.black();
        let mut screens = std::mem::take(&mut self.screens);
        let mut state = std::mem::take(&mut self.state);
        state.alpha = 1.;
        let g = self.g.clone();
        let mut done = Ok(());
        {
            let mut ui = Ui::new(&g, t, &mut state, lively);
            // The dark and the hole are the same on every screen.
            let dark = ui.glide_from(("dark", 0), 0., 1., 140., |t| t);
            let free = matches!(self.drag, Drag::None);
            let hole = if free && self.words.is_none() {
                let a = self.area;
                r(
                    ui.glide(("hole", 0), a.x, 170., quint),
                    ui.glide(("hole", 1), a.y, 170., quint),
                    ui.glide(("hole", 2), a.w, 170., quint),
                    ui.glide(("hole", 3), a.h, 170., quint),
                )
            } else {
                for i in 0..4 {
                    ui.s.restart(("hole", i));
                }
                self.area
            };
            for (i, s) in screens.iter_mut().enumerate() {
                let place = s.display.place;
                let shot = s.shot.clone();
                let result = g.draw(&mut s.surface, || match &self.phase {
                    Phase::Fly {
                        picture,
                        from,
                        to,
                        since,
                    } => {
                        let k = since.elapsed().as_secs_f32() / FLIGHT.as_secs_f32();
                        let k = if lively { quint(k.min(1.)) } else { 1. };
                        let q = from.blend(*to, k).shift(p(-place.x, -place.y));
                        g.round_image(picture, q, 9. * s.display.scale * k, 1.);
                        ui.s.moving = true;
                    }
                    _ => {
                        if let Some(b) = &shot {
                            g.image(b, r(0., 0., place.w, place.h), None, 1., true);
                        }
                        self.paint_area(&g, place, s.display.scale, hole, dark);
                        if i == self.home {
                            g.place(s.display.scale, P::default());
                            self.paint_bars(&mut ui, set, place, s.display.scale);
                        }
                        if matches!(self.phase, Phase::Aim) && place.has(self.mouse) {
                            g.place(s.display.scale, P::default());
                            self.paint_loupe(&ui, place, s.display.scale);
                        }
                        g.place(1., P::default());
                    }
                });
                done = done.and(result);
            }
        }
        self.state = state;
        self.screens = screens;
        done
    }

    fn paint_area(&self, g: &Gfx, place: R, k: f32, hole: R, dark: f32) {
        let q = hole.shift(p(-place.x, -place.y));
        let all = r(0., 0., place.w, place.h);
        let night = Rgba::hex(0x08090c);
        let aiming = matches!(self.phase, Phase::Aim);
        let pulled = matches!(self.drag, Drag::Area { moved: true, .. });
        let whole = aiming && !pulled && self.aimed.is_none();
        if !aiming {
            g.clip(q);
            for m in &self.marks {
                m.draw(g, p(place.x, place.y));
            }
            if let Some((at, f)) = &self.words {
                self.paint_words(g, *at, f, place);
            }
            g.unclip();
        }
        g.around(all, q, self.radius, night.a(0.5 * dark));
        if whole {
            g.fill(q, 0., night.a(0.24 * dark));
        }
        let edge = if self.video {
            RED
        } else {
            WHITE
        };
        if aiming && !pulled && !whole && !self.video {
            g.fill(q, self.radius, WHITE.a(0.08 * dark));
        }
        if whole {
            g.frame(q, 0., 3. * k, edge.a(dark));
        } else {
            let w = if aiming && !pulled { 2. } else { 1.5 } * k;
            g.frame(q.grow(w), self.radius + w, w, edge.a(dark));
        }
    }

    fn paint_words(&self, g: &Gfx, at: P, f: &Field, place: R) {
        let k = self.scale();
        let mut m = self.mark(Shape::Text(at, f.text().to_owned()));
        m.by = P::default();
        m.draw(g, p(place.x, place.y));
        if let Ok(l) = g.layout(f.text(), marks::TEXT * k, 600, None) {
            let c = f.caret(&l);
            let q = r(at.x - place.x + c.x, at.y - place.y + c.y, 2. * k, c.h);
            g.fill(q, 0., marks::on(m.ink));
        }
    }

    fn paint_loupe(&self, ui: &Ui, place: R, k: f32) {
        if ui.s.hot().is_some() {
            return;
        }
        let at = p((self.mouse.x - place.x) / k, (self.mouse.y - place.y) / k);
        let (w, h) = (place.w / k, place.h / k);
        const W: f32 = 116.;
        const H: f32 = 150.;
        let x = if at.x + W + 24. > w { at.x - W - 20. } else { at.x + 20. };
        let y = if at.y + H + 28. > h { at.y - H - 20. } else { at.y + 20. };
        let lens = r(x, y, W, W);
        ui.shadow(lens, W / 2.);
        ui.fill(lens.grow(0.75), W / 2. + 1., Rgba(0., 0., 0., 0.45));
        ui.fill(lens, W / 2., WHITE);
        let view = lens.grow(-3.);
        ui.fill(view, 55., Rgba::hex(0x111111));
        if let Some(b) = self.screens_shot(place) {
            let px = p((self.mouse.x - place.x).floor(), (self.mouse.y - place.y).floor());
            // Eleven pixels, each ten wide.
            let corner = p(view.x - (px.x - 5.) * 10., view.y - (px.y - 5.) * 10.);
            ui.g.cut_image(&b, 10., corner, view, 55., 1., true);
        }
        let mid = r(view.x + 50., view.y + 50., 10., 10.);
        ui.frame(mid.grow(2.5), 2., 1.2, Rgba(0., 0., 0., 0.6));
        ui.frame(mid.grow(1.5), 1.5, 2., WHITE);
        let s = if matches!(self.drag, Drag::Area { moved: true, .. }) {
            format!("{} × {}", self.area.w.round(), self.area.h.round())
        } else {
            format!("{}, {}", self.mouse.x, self.mouse.y)
        };
        let wide = ui.wide(&s, 12.5, 400).ceil() + 24.;
        self.chip(ui, &s, "", p(lens.middle().x - wide / 2., lens.bottom() + 8.));
    }

    fn screens_shot(&self, place: R) -> Option<ID2D1Bitmap1> {
        self.shots.iter().find(|s| s.0 == place).map(|s| s.1.clone())
    }

    fn chip(&self, ui: &Ui, s: &str, extra: &str, at: P) {
        let w = ui.wide(s, 12.5, 400);
        let more = if extra.is_empty() {
            0.
        } else {
            8. + ui.wide(extra, 12.5, 400)
        };
        let q = r(at.x, at.y, (w + more).ceil() + 24., 26.);
        ui.floating(q, 13.);
        ui.text(s, r(q.x + 12., q.y, 0., 26.), 12.5, 400, ui.t.ink);
        if !extra.is_empty() {
            ui.text(extra, r(q.x + 20. + w, q.y, 0., 26.), 12.5, 400, ui.t.small);
        }
    }

    fn paint_bars(&self, ui: &mut Ui, set: &Settings, place: R, k: f32) {
        let (w, h) = (place.w / k, place.h / k);
        let area = self.area.shift(p(-place.x, -place.y)).times(1. / k);
        let bounds = r(0., 0., w, h);
        match self.phase {
            Phase::Aim => {
                let pulled = matches!(self.drag, Drag::Area { moved: true, .. });
                if !pulled {
                    let name = match self.aimed {
                        Some(i) => self.windows[i].name.as_str(),
                        None => "Whole screen",
                    };
                    if !name.is_empty() && place.has(self.mouse) {
                        let short: String = name.chars().take(60).collect();
                        self.chip(
                            ui,
                            &short,
                            "",
                            p(area.x.max(0.) + 10., area.y.max(0.) + 10.),
                        );
                    }
                }
                let a = ui.glide_from(("bar", 0), 0., if pulled { 0. } else { 1. }, 150., if pulled { square } else { quint });
                if a > 0. {
                    ui.s.alpha = a;
                    self.mode_bar(ui, w, h - 74. + 6. * (1. - a), pulled);
                    ui.s.alpha = 1.;
                }
            }
            Phase::Mark => {
                let busy = matches!(self.drag, Drag::Draw | Drag::Carry { .. });
                let whole = area.w >= w - 1. && area.h >= h - 1.;
                if !whole {
                    for (i, s) in SIDES.iter().enumerate() {
                        let x = if s.contains('w') { area.x } else if s.contains('e') { area.right() } else { area.middle().x };
                        let y = if s.contains('n') { area.y } else if s.contains('s') { area.bottom() } else { area.middle().y };
                        let id = ("side", i as u16);
                        if !busy {
                            ui.hit(id, r(x - 11., y - 11., 22., 22.), Hand::Pull(s), "");
                        }
                        let hot = ui.is_hot(id);
                        let n = ui.glide(id, if hot { 6.5 } else { 4.5 }, 120., quint);
                        let q = r(x - n, y - n, 2. * n, 2. * n);
                        ui.fill(q.grow(1.), n + 1., Rgba(0., 0., 0., 0.25));
                        ui.fill(q, n, WHITE);
                    }
                }
                let wide = self.tools_wide(ui);
                let below = area.bottom() + 14.;
                let y = if below + BAR <= h - 8. {
                    below
                } else if area.y > 136. {
                    area.y - 66.
                } else {
                    (area.bottom() - 66.).min(h - 66.)
                };
                // So that nothing moves under the mouse when the colours open.
                let most = wide + if self.video { 0. } else { INKS_MORE };
                let x = (area.middle().x - wide / 2.).clamp(8., (w - most - 8.).max(8.));
                let a = ui.glide_from(("bar", 1), 0., 1., 150., quint);
                ui.s.alpha = a;
                let size = format!("{} × {}", self.area.w.round(), self.area.h.round());
                let chip = if area.y > 42. && y >= area.y {
                    area.y - 34.
                } else {
                    area.y + 8.
                };
                self.chip(
                    ui,
                    &size,
                    if self.copied { "Copied" } else { "" },
                    p(area.x.max(8.), chip.max(8.)),
                );
                self.tools(ui, set, p(x.round(), (y + 6. * (1. - a)).round()), wide);
                ui.s.alpha = 1.;
            }
            Phase::Fly { .. } => {}
        }
        if matches!(self.drag, Drag::None) {
            ui.tip(bounds);
        }
    }

    fn mode_bar(&self, ui: &mut Ui, w: f32, bottom: f32, ghost: bool) {
        let t = *ui.t;
        let photo = Button::word(("mode", 0), "camera-fill", "Photo");
        let video = Button::word(("mode", 1), "video-camera-fill", "Video");
        let full = Button::icon(("full", 0), "monitor-fill", "Whole screen  Enter");
        let gear = Button::icon(("gear", 0), "gear-six-fill", "Settings");
        let close = Button::icon(("close", 0), "x-bold", "Close  Esc");
        let (a, b) = (ui.button_wide(&photo), ui.button_wide(&video));
        let whole = 2. * PAD + 3. * BUTTON + 4. + 2. * 8. + a + b + 2.;
        let q = r(((w - whole) / 2.).round(), bottom - BAR, whole, BAR);
        if !ghost {
            ui.hit(("bar", 0), q, Hand::Arrow, "");
        }
        ui.floating(q, BAR / 2.);
        let y = q.y + PAD;
        let mut x = q.x + PAD;
        x += ui.button(&close, p(x, y)) + 6.;
        x += 2.;
        ui.fill(r(x, y, a + b + 2., BUTTON), BUTTON / 2., t.ink.a(0.12));
        let (pa, pb) = (r(x, y, a, BUTTON), r(x + a + 2., y, b, BUTTON));
        ui.slide("mode", if self.video { pb } else { pa }, BUTTON / 2., t.ink);
        let on = |v| if self.video == v { Kind::On } else { Kind::Plain };
        ui.button(&photo.kind(on(false)), p(pa.x, y));
        ui.button(&video.kind(on(true)), p(pb.x, y));
        x = pb.right() + 6.;
        x += 2.;
        x += ui.button(&full, p(x, y)) + 4.;
        ui.button(&gear, p(x, y));
        if ghost {
            ui.unhit();
        }
    }

    fn done_button(&self) -> Button<'static> {
        if self.video {
            Button::word(("done", 0), "record-fill", "Record").kind(Kind::Red)
        } else {
            Button::icon(("done", 0), "check-bold", "Done  Enter").kind(Kind::Main)
        }
    }

    /// While the colours are not open.
    fn tools_wide(&self, ui: &Ui) -> f32 {
        let end = ui.button_wide(&self.done_button());
        if self.video {
            2. * PAD + 3. * BUTTON + 4. + 8. + 8. + end
        } else {
            2. * PAD + 8. * BUTTON + 4. * 4. + 6. + 4. + 4. + 8. + end
        }
    }

    fn tools(&self, ui: &mut Ui, set: &Settings, at: P, wide: f32) {
        let t = *ui.t;
        const OPEN: Id = ("inks", 1);
        let open = ui.at(OPEN, 220., quint);
        let q = r(at.x, at.y, wide + INKS_MORE * open, BAR);
        ui.hit(("bar", 1), q, Hand::Arrow, "");
        ui.floating(q, BAR / 2.);
        let (mut x, y) = (q.x + PAD, q.y + PAD);
        let close = |tip| Button::icon(("close", 0), "x-bold", tip);
        if self.video {
            x += sound_buttons(ui, set.system_sound, set.microphone, self.levels, p(x, y)) + 8.;
            x += ui.button(&close("Close  Esc"), p(x, y)) + 8.;
        } else {
            const STEP: f32 = BUTTON + 4.;
            let picked = TOOLS.iter().position(|i| i.0 == self.tool).unwrap_or(0);
            ui.slide("tool", r(x + picked as f32 * STEP, y, BUTTON, BUTTON), BUTTON / 2., t.ink);
            for (i, (tool, _, icon, tip, _)) in TOOLS.iter().enumerate() {
                let b = Button::icon(("tool", i as u16), icon, tip);
                ui.button(&b.kind(if *tool == self.tool { Kind::On } else { Kind::Plain }), p(x, y));
                x += STEP;
            }
            x += 2.;
            // One dot; under the mouse the others come out of it.
            let well = r(x, y, BUTTON + INKS_MORE * open, BUTTON);
            ui.hit(("inks", 0), well, Hand::Finger, "");
            let focus = ui.s.focus.is_some_and(|f| f.0 == "inks" || f.0 == "ink");
            let free = matches!(self.drag, Drag::None);
            let want = focus || free && ui.s.mouse.is_some_and(|m| well.has(m));
            let open = ui.glide(OPEN, if want { 1. } else { 0. }, 220., quint);
            let from = well.x + BUTTON / 2.;
            let others = (0..INKS.len()).filter(|i| *i != self.ink);
            for i in others.chain([self.ink]) {
                let id = ("ink", i as u16);
                let on = i == self.ink;
                if !on && open <= 0. {
                    continue;
                }
                let m = p(from + (i as f32 * 28.) * open, y + BUTTON / 2.);
                if open > 0.5 {
                    ui.hit(id, r(m.x - 14., m.y - 16., 28., 32.), Hand::Finger, "");
                }
                let n = if on && want { 7.5 } else if open > 0.5 && ui.is_hot(id) { 10.3 } else { 9. };
                let n = ui.glide(id, n, 150., quint);
                let dot = r(m.x - n, m.y - n, 2. * n, 2. * n);
                let seen = if on { 1. } else { open };
                ui.fill(dot, n, Rgba::parse(INKS[i]).unwrap_or(RED).a(seen));
                ui.frame(dot, n, 0.75, t.ink.a(0.3 * seen));
                if on || ui.s.focus == Some(id) {
                    ui.frame(r(m.x - 11.5, m.y - 11.5, 23., 23.), 11.5, 2., t.ink.a(open));
                }
            }
            x = q.right() - PAD - 3. * BUTTON - 12.;
            let undo = Button::icon(("undo", 0), "arrow-counter-clockwise-bold", "Undo  Ctrl Z");
            let kind = if self.steps.is_empty() && self.words.is_none() { Kind::Dead } else { Kind::Plain };
            x += ui.button(&undo.kind(kind), p(x, y)) + 4.;
            x += ui.button(&close("Discard  Esc"), p(x, y)) + 8.;
        }
        ui.button(&self.done_button(), p(x, y));
    }
}

/// How much wider the bar is while all colours are seen.
const INKS_MORE: f32 = 5. * 28.;

/// Two buttons that fill up with what is heard. Also in the bar of a recording.
/// Returns their width.
pub fn sound_buttons(ui: &mut Ui, sound: bool, mic: bool, levels: (f32, f32), at: P) -> f32 {
    let all = [
        ("sound", sound, levels.0, "speaker-high-fill", "speaker-slash", "Computer sound on", "Computer sound off"),
        ("mic", mic, levels.1, "microphone-fill", "microphone-slash", "Microphone on", "Microphone off"),
    ];
    let mut x = at.x;
    for (name, on, level, yes, no, tip, tip_off) in all {
        let id = (name, 0);
        ui.button(&Button::icon(id, if on { yes } else { no }, if on { tip } else { tip_off }).kind(Kind::Off), p(x, at.y));
        if on && !ui.is_down(id) {
            let i = r(x + 8.5, at.y + 8.5, 19., 19.);
            // Never empty, so that on and off look different in silence too.
            let high = 19. * (0.3 + 0.7 * level.clamp(0., 1.).sqrt());
            ui.g.clip(r(i.x - 1., i.bottom() - high, 21., high + 1.));
            ui.glyph(yes, i, ui.t.ink);
            ui.g.unclip();
        }
        x += BUTTON + 4.;
    }
    x - at.x - 4.
}

/// Clicks reach what lies under the window.
fn through(h: HWND, on: bool) {
    unsafe {
        let both = (WS_EX_TRANSPARENT | WS_EX_LAYERED).0 as i32;
        let was = GetWindowLongW(h, GWL_EXSTYLE);
        SetWindowLongW(h, GWL_EXSTYLE, if on { was | both } else { was & !both });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a graphics card, or the software one of Windows.
    #[test]
    fn undo_goes_back_step_by_step_and_not_while_a_mark_is_held() {
        win::STAGE.store(true, std::sync::atomic::Ordering::Relaxed);
        let g = Gfx::new().unwrap();
        let ground = g.render(1920, 1080, || {}).unwrap();
        let mut o = Overlay::new(g).unwrap();
        let mut set = Settings::default();
        o.stage(&ground, vec![], p(100., 100.), false).unwrap();
        let undo = Said::Key {
            code: VK_Z.0,
            ctrl: true,
            shift: false,
            again: false,
        };
        let mut go = |o: &mut Overlay, all: &[Said]| {
            all.iter().for_each(|s| {
                o.hear(*s, &mut set);
            });
        };
        go(&mut o, &[Said::Down(p(100., 100.)), Said::Move(p(1919., 1079.)), Said::Up(p(1919., 1079.))]);
        assert_eq!(o.area, r(100., 100., 1820., 980.));
        go(&mut o, &[Said::Down(p(300., 300.)), Said::Move(p(500., 300.)), Said::Up(p(500., 300.))]);
        assert_eq!(o.marks.len(), 1);
        go(&mut o, &[Said::Down(p(400., 300.)), Said::Move(p(400., 350.)), undo, Said::Move(p(400., 360.)), Said::Up(p(400., 360.))]);
        assert_eq!((o.marks.len(), o.marks[0].by), (1, p(0., 60.)));
        go(&mut o, &[undo]);
        assert_eq!((o.marks.len(), o.marks[0].by), (1, P::default()));
        go(&mut o, &[undo, undo]);
        assert!(o.marks.is_empty());
    }
}
