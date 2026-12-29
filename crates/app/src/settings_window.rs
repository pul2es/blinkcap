//! The settings, and the first question about Print Screen.

use std::{path::PathBuf, rc::Rc, time::Instant};

use blinkcap_recorder::Microphone;
use blinkcap_system::{
    paths,
    print_screen::Owner,
    settings::{After, Format, Settings, Thumbnail},
    update,
};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{Direct2D::ID2D1Bitmap1, Dwm::DWMWA_WINDOW_CORNER_PREFERENCE},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree,
        },
        UI::{
            Input::KeyboardAndMouse::*,
            Shell::{
                FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
                SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Result, w},
};

use crate::{
    geometry::{P, R, p, r},
    gfx::{Gfx, Image, Surface},
    panel::free_place,
    theme::{self, Theme},
    ui::{Hand, Id, State, Ui, quint},
    win::{self, Said, Sort},
};

const WIDE: f32 = 460.;
const HIGH: f32 = 720.;
/// Room at the sides of the column.
const SIDE: f32 = 24.;
/// The strip with the buttons of the window.
const STRIP: f32 = 34.;
const HEAD: f32 = STRIP + 108.;
const FOOT: f32 = 60.;
const WINDOW_BUTTON: f32 = 46.;

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Welcome,
    All,
}

pub enum Asked {
    Close,
    /// The settings were changed.
    Changed,
    PrintScreen(bool),
    Autostart(bool),
    CheckNow,
    Folder {
        videos: bool,
    },
    Restart,
    /// A list of microphones is wanted under this place on the desktop.
    Microphones(R),
}

/// What the window shows besides the settings.
pub struct About {
    pub update: update::State,
    pub owner: Owner,
    pub registered: bool,
    /// Whether Shift and Print Screen are ours.
    pub video_key: bool,
    pub autostart: bool,
}

pub struct SettingsWindow {
    g: Rc<Gfx>,
    hwnd: HWND,
    surface: Surface,
    scale: f32,
    /// Logical.
    size: (f32, f32),
    /// Where it was before it filled the screen.
    before: Option<R>,
    /// How far the list is rolled, how long it is, and the grip on its bar.
    rolled: f32,
    long: f32,
    grip: Option<(f32, f32)>,
    /// Where the microphones are chosen.
    mics: R,
    pub page: Page,
    pub state: State,
    pub dirty: bool,
    logo: Option<ID2D1Bitmap1>,
    pub microphones: Vec<Microphone>,
}

fn logo(g: &Gfx) -> Option<ID2D1Bitmap1> {
    let bytes = include_bytes!("../assets/logo-256.png");
    let mut read = png::Decoder::new(std::io::Cursor::new(&bytes[..])).read_info().ok()?;
    let mut out = vec![0; read.output_buffer_size()?];
    let i = read.next_frame(&mut out).ok()?;
    if i.color_type != png::ColorType::Rgba {
        return None;
    }
    let bgra = out
        .chunks_exact(4)
        .flat_map(|c| {
            let m = |v: u8| (u32::from(v) * u32::from(c[3]) / 255) as u8;
            [m(c[2]), m(c[1]), m(c[0]), c[3]]
        })
        .collect();
    g.bitmap(&Image {
        w: i.width,
        h: i.height,
        bgra,
    })
    .ok()
}

impl SettingsWindow {
    pub fn new(g: &Rc<Gfx>, page: Page) -> Result<Self> {
        let hwnd = win::make(Sort::Settings, w!("Blinkcap"))?;
        let free = free_place(win::mouse());
        // First onto its screen, then its size, for the screens can differ in scale.
        unsafe {
            let _ = SetWindowPos(hwnd, None, free.x as i32, free.y as i32, 1, 1, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let scale = win::scale_of(hwnd);
        win::flag(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE.0, 2);
        let size = (WIDE, HIGH.min(free.h / scale - 24.));
        let (w, h) = ((size.0 * scale).round(), (size.1 * scale).round());
        let surface = g.surface(hwnd, w as u32, h as u32)?;
        let me = Self::bare(g, hwnd, surface, page, scale, size);
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                (free.x + (free.w - w) / 2.) as i32,
                (free.y + (free.h - h) / 2.) as i32,
                w as i32,
                h as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
        }
        me.strip();
        Ok(me)
    }

    fn bare(g: &Rc<Gfx>, hwnd: HWND, surface: Surface, page: Page, scale: f32, size: (f32, f32)) -> Self {
        let mut me = Self {
            surface,
            g: g.clone(),
            hwnd,
            scale,
            size,
            before: None,
            rolled: 0.,
            long: 0.,
            grip: None,
            mics: R::default(),
            page,
            state: State::default(),
            dirty: true,
            logo: logo(g),
            microphones: vec![],
        };
        me.state.forget();
        me
    }

    /// `high` 0 is the usual height.
    pub fn unseen(g: &Rc<Gfx>, page: Page, scale: f32, high: f32) -> Self {
        let size = (WIDE, if high > 0. { high } else { HIGH });
        let surface = Gfx::unseen((size.0 * scale) as u32, (size.1 * scale) as u32);
        Self::bare(g, HWND::default(), surface, page, scale, size)
    }

    /// The window is moved by its strip, but not while it fills the screen.
    fn strip(&self) {
        let high = if self.before.is_some() { 0. } else { STRIP * self.scale };
        win::set_strip(self.hwnd, high as i32, (3. * WINDOW_BUTTON * self.scale) as i32);
    }

    fn fit(&mut self, q: R) {
        self.size = (q.w / self.scale, q.h / self.scale);
        let _ = self.g.resize(&mut self.surface, q.w as u32, q.h as u32);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                q.x as i32,
                q.y as i32,
                q.w as i32,
                q.h as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.strip();
        self.roll(0.);
        self.dirty = true;
    }

    /// Fills the screen, or goes back.
    fn zoom(&mut self) {
        let to = match self.before.take() {
            Some(q) => q,
            None => {
                let c = self.corner();
                let q = r(c.x, c.y, self.size.0 * self.scale, self.size.1 * self.scale).whole();
                self.before = Some(q);
                free_place(q.middle())
            }
        };
        win::flag(self.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE.0, if self.before.is_some() { 1 } else { 2 });
        self.fit(to);
    }

    fn view(&self) -> R {
        r(0., HEAD, self.size.0, self.size.1 - HEAD - FOOT)
    }

    fn roll(&mut self, by: f32) {
        let most = (self.long - self.view().h).max(0.);
        let to = (self.rolled + by).clamp(0., most);
        self.dirty |= to != self.rolled;
        self.rolled = to;
    }

    pub fn look(&self) -> Option<Image> {
        self.g.look(&self.surface)
    }

    pub fn show(&self) {
        unsafe {
            let _ = ShowWindow(
                self.hwnd,
                if IsIconic(self.hwnd).as_bool() { SW_RESTORE } else { SW_SHOW },
            );
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn owns(&self, h: isize) -> bool {
        self.hwnd.0 as isize == h
    }

    /// It came to a screen of another scale.
    pub fn rescale(&mut self) {
        let scale = win::scale_of(self.hwnd);
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        let c = self.corner();
        self.before = None;
        win::flag(self.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE.0, 2);
        let high = HIGH.min(free_place(c).h / scale - 24.);
        self.fit(r(c.x, c.y, (WIDE * scale).round(), (high * scale).round()));
    }

    fn corner(&self) -> P {
        let mut q = windows::Win32::Foundation::RECT::default();
        let _ = unsafe { GetWindowRect(self.hwnd, &mut q) };
        p(q.left as f32, q.top as f32)
    }
    fn local(&self, at: P) -> P {
        let c = self.corner();
        p((at.x - c.x) / self.scale, (at.y - c.y) / self.scale)
    }

    pub fn hear(&mut self, said: Said, set: &mut Settings, about: &About) -> Option<Asked> {
        match said {
            Said::Move(at) => {
                let l = self.local(at);
                if let Some((from, was)) = self.grip {
                    let view = self.view();
                    self.rolled = was;
                    self.roll((l.y - from) * self.long / view.h);
                    self.state.restart(("roll", 0));
                }
                if self.state.mouse_to(Some(l)) {
                    self.dirty = true;
                }
                win::set_hand(self.state.hand(l).unwrap_or(Hand::Arrow));
                None
            }
            Said::Leave => {
                self.dirty |= self.state.mouse_to(None);
                None
            }
            Said::Down(at) => {
                let l = self.local(at);
                if self.state.press(l) == Some(("bar", 0)) {
                    self.grip = Some((l.y, self.rolled));
                }
                self.dirty = true;
                None
            }
            Said::Lost => {
                self.grip = None;
                None
            }
            Said::Wheel(n) => {
                self.roll(n * 104.);
                None
            }
            Said::Zoom => {
                self.zoom();
                None
            }
            Said::Up(at) => {
                self.grip = None;
                self.dirty = true;
                let id = self.state.release(self.local(at))?;
                self.click(id, set, about)
            }
            Said::Close => Some(Asked::Close),
            Said::Scale => {
                self.rescale();
                None
            }
            Said::Key { code, shift, again, .. } => {
                self.dirty = true;
                match VIRTUAL_KEY(code) {
                    VK_ESCAPE => Some(Asked::Close),
                    VK_TAB => {
                        self.state.step_focus(shift);
                        if let Some(q) = self.state.rolled_focus() {
                            let view = self.view();
                            let (over, under) = (q.y - 14. - view.y, q.bottom() + 14. - view.bottom());
                            self.roll(over.min(0.) + under.max(0.));
                        }
                        None
                    }
                    VK_DOWN | VK_UP | VK_NEXT | VK_PRIOR | VK_HOME | VK_END => {
                        let page = self.view().h - 52.;
                        self.roll(match VIRTUAL_KEY(code) {
                            VK_DOWN => 52.,
                            VK_UP => -52.,
                            VK_NEXT => page,
                            VK_PRIOR => -page,
                            VK_HOME => f32::MIN,
                            _ => f32::MAX,
                        });
                        None
                    }
                    VK_RETURN | VK_SPACE if !again => {
                        let id = self.state.focus?;
                        self.click(id, set, about)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn click(&mut self, id: Id, set: &mut Settings, about: &About) -> Option<Asked> {
        match id {
            ("close", _) => return Some(Asked::Close),
            ("min", _) => {
                let _ = unsafe { ShowWindow(self.hwnd, SW_MINIMIZE) };
                return None;
            }
            ("max", _) => {
                self.zoom();
                return None;
            }
            ("key", _) => return Some(Asked::PrintScreen(set.print_screen != Some(true))),
            ("yes", _) => return Some(Asked::PrintScreen(true)),
            ("no", _) => return Some(Asked::PrintScreen(false)),
            ("auto", _) => return Some(Asked::Autostart(!about.autostart)),
            ("check", _) => return Some(Asked::CheckNow),
            ("restart", _) => return Some(Asked::Restart),
            ("mics", _) => {
                let c = self.corner();
                return Some(Asked::Microphones(self.mics.times(self.scale).shift(c)));
            }
            ("updates", _) => set.check_updates = !set.check_updates,
            ("thumb", i) => {
                set.thumbnail = [Thumbnail::Off, Thumbnail::Seconds, Thumbnail::UntilClosed][i as usize];
            }
            ("after", i) => set.after = [After::Tools, After::Finish][i as usize],
            ("pictures", _) => return Some(Asked::Folder { videos: false }),
            ("videos", _) => return Some(Asked::Folder { videos: true }),
            ("save", _) => set.save_pictures = !set.save_pictures,
            ("format", i) => set.format = [Format::Png, Format::Jpeg][i as usize],
            ("pointer", _) => set.picture_pointer = !set.picture_pointer,
            ("fps", i) => set.fps = [30, 60][i as usize],
            ("quality", i) => set.quality_high = i == 1,
            ("count", i) => set.countdown = i == 1,
            ("vpointer", _) => set.video_pointer = !set.video_pointer,
            ("theme", i) => set.theme = theme::all().nth(i as usize)?.name.to_owned(),
            _ => return None,
        }
        Some(Asked::Changed)
    }

    pub fn handle(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Back onto a screen that is there.
    pub fn stay_seen(&self) {
        if self.before.is_some() {
            return;
        }
        let (w, h) = (self.size.0 * self.scale, self.size.1 * self.scale);
        let c = self.corner();
        let q = r(c.x, c.y, w, h);
        let to = q.within(free_place(q.middle()));
        if to != q {
            unsafe {
                let _ = SetWindowPos(self.hwnd, None, to.x as i32, to.y as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    pub fn moving(&self) -> bool {
        self.dirty || self.state.moving
    }
    pub fn wake(&self) -> Option<Instant> {
        self.state.wake
    }

    pub fn paint(&mut self, set: &Settings, about: &About, t: &Theme, lively: bool) -> Result<()> {
        self.dirty = false;
        let mut state = std::mem::take(&mut self.state);
        let g = self.g.clone();
        let mut surface = std::mem::replace(&mut self.surface, Gfx::unseen(1, 1));
        let end = g.draw(&mut surface, || {
            g.place(self.scale, P::default());
            let mut ui = Ui::new(&g, t, &mut state, lively);
            match self.page {
                Page::Welcome => self.welcome(&mut ui),
                Page::All => self.all(&mut ui, set, about),
            }
        });
        self.surface = surface;
        self.state = state;
        self.roll(0.);
        end
    }

    /// Smaller, larger, away: on the right, as everywhere in Windows.
    fn window_buttons(&self, ui: &mut Ui) {
        let c = ui.t.ink;
        for (i, name) in ["close", "max", "min"].into_iter().enumerate() {
            let q = r(self.size.0 - (i + 1) as f32 * WINDOW_BUTTON, 0., WINDOW_BUTTON, STRIP);
            let id = (name, 0);
            ui.hit(id, q, Hand::Arrow, "");
            let (hot, down) = (ui.is_hot(id), ui.is_down(id));
            let red = name == "close" && hot;
            if red {
                ui.fill(q, 0., theme::Rgba::hex(0xc42b1c).a(if down { 0.85 } else { 1. }));
            } else if hot {
                ui.fill(q, 0., c.a(if down { 0.05 } else { 0.08 }));
            }
            let m = q.middle();
            let m = r(m.x.round() - 5., m.y.round() - 5., 10., 10.);
            match name {
                "close" => ui.glyph("x", m.grow(2.), if red { theme::WHITE } else { c }),
                "max" if self.before.is_some() => {
                    ui.frame(r(m.x, m.y + 2., 8., 8.), 1.5, 1., c);
                    ui.fill(r(m.x + 3., m.y, 6., 1.), 0., c);
                    ui.fill(r(m.x + 9., m.y + 1., 1., 6.), 0., c);
                }
                "max" => ui.frame(m, 1.5, 1., c),
                _ => ui.fill(r(m.x, m.y + 5., 10., 1.), 0., c),
            }
        }
    }

    fn welcome(&self, ui: &mut Ui) {
        let t = *ui.t;
        let (w, h) = self.size;
        ui.fill(r(0., 0., w, h), 0., t.page);
        self.window_buttons(ui);
        let a = ui.glide_from(("in", 0), 0., 1., 320., quint);
        let top = (h - 420.) / 2.;
        let n = 116.;
        key_cap(ui, r((w - n) / 2., top + 14. * (1. - a), n, n), 0.);
        if let Some(b) = &self.logo {
            let q = r((w + n) / 2. - 30., top + n - 30., 44., 44.);
            ui.g.image(b, q.grow(-22. * (1. - a)), None, a, false);
        }
        ui.middle_text("Let Print Screen open Blinkcap?", r(0., top + 158., w, 32.), 24., 600, t.ink);
        for (i, s) in [
            "Windows opens Snipping Tool with this key now.",
            "Blinkcap will also start with Windows and wait",
            "beside the clock. Turn it off in Settings or uninstall it,",
            "and Snipping Tool gets the key back.",
        ]
        .into_iter()
        .enumerate()
        {
            ui.middle_text(s, r(0., top + 200. + 21. * i as f32, w, 21.), 14., 400, t.page_small);
        }
        let mut y = top + 312.;
        for (id, s, main) in [(("yes", 0), "Use Print Screen", true), (("no", 0), "Not now", false)] {
            let q = r((w - 240.) / 2., y, 240., 42.);
            y += 50.;
            ui.hit(id, q, Hand::Finger, "");
            let (hot, down) = (ui.is_hot(id), ui.is_down(id));
            let k = if down { 0.2 } else if hot { 0.1 } else { 0. };
            if main {
                ui.fill(q, 21., t.page.over(k, t.ink));
            } else if k > 0. {
                ui.fill(q, 21., t.ink.a(k * 0.8));
            }
            ui.middle_text(s, q, 14., 600, if main { t.page } else { t.ink });
            if ui.s.focus == Some(id) {
                ui.frame(q.grow(3.), 24., 2., t.accent);
            }
        }
    }

    fn all(&mut self, ui: &mut Ui, set: &Settings, about: &About) {
        let t = *ui.t;
        let (w, h) = self.size;
        let left = ((w - WIDE) / 2.).round();
        let right = left + WIDE - SIDE;
        ui.fill(r(0., 0., w, h), 0., t.page);
        let view = self.view();
        let rolled = ui.glide(("roll", 0), self.rolled, 200., quint);
        ui.g.clip(view);
        ui.window = Some(view);
        let mut row = Rows {
            left: left + SIDE,
            right,
            y: view.y - rolled,
            line: false,
        };
        let from = row.y;
        self.rows(ui, &mut row, set, about);
        self.long = row.y - from + 10.;
        ui.window = None;
        ui.g.unclip();
        // Lines at the ends of the list only while something is behind them.
        let most = (self.long - view.h).max(0.);
        let edge = |k: f32| t.ink.a(0.1 * k.clamp(0., 1.));
        ui.fill(r(0., view.y, w, 1.), 0., edge(rolled / 12.));
        ui.fill(r(0., view.bottom(), w, 1.), 0., edge((most - rolled) / 12.));
        if most > 1. {
            let n = (view.h * view.h / self.long).max(36.);
            let y = view.y + (view.h - n) * rolled / most;
            let id = ("bar", 0);
            ui.hit(id, r(w - 14., y, 14., n), Hand::Arrow, "");
            let hot = ui.is_hot(id) || ui.s.down == Some(id);
            let n2 = ui.glide(id, if hot { 6. } else { 3. }, 150., quint);
            ui.fill(r(w - 4. - n2, y + 4., n2, n - 8.), n2 / 2., t.ink.a(if hot { 0.4 } else { 0.22 }));
        }
        self.head(ui, left, right, set, about);
        self.window_buttons(ui);
        // The themes, always at hand.
        let step = (WIDE - 2. * SIDE - 24.) / 11.;
        for (i, c) in theme::all().enumerate() {
            let q = r(left + SIDE + i as f32 * step, h - FOOT / 2. - 12., 24., 24.);
            let id = ("theme", i as u16);
            ui.hit(id, q.grow(5.), Hand::Finger, c.name);
            let on = c.name == set.theme;
            let to = if ui.is_down(id) { 10. } else if ui.is_hot(id) || on { 12. } else { 11. };
            let n = ui.glide(id, to, 150., quint);
            let m = q.middle();
            let q = r(m.x - n, m.y - n, 2. * n, 2. * n);
            ui.fill(q, n, c.shell);
            ui.frame(q, n, 0.75, t.ink.a(0.25));
            ui.fill(r(m.x - 4., m.y - 4., 8., 8.), 4., c.accent);
            if on || ui.s.focus == Some(id) {
                ui.frame(q.grow(4.), n + 4., 2., if on { t.ink } else { t.accent });
            }
        }
        ui.tip(r(0., 0., w, h));
    }

    fn head(&self, ui: &mut Ui, left: f32, right: f32, set: &Settings, about: &About) {
        let t = *ui.t;
        let on = set.print_screen == Some(true);
        let cap = r(left + SIDE, STRIP + 10., 70., 70.);
        ui.hit(("key", 1), cap, Hand::Finger, "");
        let down = ui.is_down(("key", 1)) || ui.is_down(("key", 0));
        let k = ui.glide(("cap", 0), if down || !on { 1. } else { 0. }, 160., quint);
        key_cap(ui, cap, k);
        let (name, more) = match (on, about.owner, about.registered) {
            (true, Owner::SnippingTool, _) => {
                ("Snipping Tool is in the way", "Windows still gives it the key. Turn this off and on.")
            }
            (true, _, false) => ("The key is taken", "Another program holds it. Close that program, then turn this off and on."),
            (true, ..) => ("Print Screen is yours", "Press it and the screen stands still."),
            _ => ("Print Screen is off", "Snipping Tool has the key now."),
        };
        let x = cap.right() + 18.;
        let wide = right - 60. - x;
        let two = ui.wide(more, 13., 400) > wide;
        let y = cap.y + if two { 4. } else { 12. };
        ui.text(name, r(x, y, 0., 26.), 19.5, 600, t.ink);
        ui.lines(more, p(x, y + 28.), wide, 13., 400, t.page_small);
        ui.toggle(("key", 0), on, p(right - 40., cap.y + 23.));
    }

    fn rows(&mut self, ui: &mut Ui, row: &mut Rows, set: &Settings, about: &About) {
        let t = *ui.t;
        let right = row.right;
        let y = row.next(ui, "Record right away", if about.video_key { "" } else { "Another program holds these keys." });
        let mut x = right;
        for s in ["PrtSc", "Shift"] {
            let w = ui.wide(s, 12.5, 500).ceil() + 18.;
            let q = r(x - w, y + 4., w, 26.);
            ui.fill(q.shift(p(0., 1.5)), 7., t.ink.a(0.22));
            ui.fill(q, 7., if t.is_dark() { t.ink.over(0.17, t.page) } else { t.page });
            ui.frame(q, 7., 0.75, t.ink.a(0.13));
            ui.middle_text(s, q, 12.5, 500, t.ink);
            x -= w + 6.;
        }
        let y = row.next(ui, "Show the thumbnail", "");
        let i = match set.thumbnail {
            Thumbnail::Off => 0,
            Thumbnail::Seconds => 1,
            Thumbnail::UntilClosed => 2,
        };
        ui.choice("thumb", &["Off", "6 seconds", "Until closed"], i, right, y);
        let more = if set.print_screen == Some(true) && !about.autostart {
            "After a restart, Print Screen works only once Blinkcap is open."
        } else {
            ""
        };
        let y = row.next(ui, "Start with Windows", more);
        ui.toggle(("auto", 0), about.autostart, p(right - 40., y + 5.));

        row.title(ui, "Screenshots");
        let y = row.next(ui, "After choosing an area", "");
        ui.choice("after", &["Show tools", "Finish at once"], (set.after == After::Finish) as usize, right, y);
        let y = row.next(ui, "Save every screenshot", "Off: only copied to the clipboard.");
        ui.toggle(("save", 0), set.save_pictures, p(right - 40., y + 5.));
        let y = row.next(ui, "Save to", "");
        ui.pick(("pictures", 0), &short(&set.pictures.clone().unwrap_or_else(paths::default_pictures)), false, right, y);
        let y = row.next(ui, "File type", "");
        ui.choice("format", &["PNG", "JPEG"], (set.format == Format::Jpeg) as usize, right, y);
        let y = row.next(ui, "Show the pointer", "");
        ui.toggle(("pointer", 0), set.picture_pointer, p(right - 40., y + 5.));

        row.title(ui, "Video");
        let y = row.next(ui, "Frames per second", "");
        ui.choice("fps", &["30", "60"], (set.fps >= 60) as usize, right, y);
        let y = row.next(ui, "Quality", "");
        ui.choice("quality", &["Small file", "High"], set.quality_high as usize, right, y);
        let y = row.next(ui, "Count down before recording", "");
        ui.choice("count", &["Off", "3 seconds"], set.countdown as usize, right, y);
        let y = row.next(ui, "Microphone", "");
        let name = set
            .microphone_id
            .as_ref()
            .and_then(|id| self.microphones.iter().find(|m| m.id == *id))
            .map_or("Windows default", |m| m.name.as_str());
        self.mics = ui.pick(("mics", 0), &cut(name, 32), true, right, y);
        let y = row.next(ui, "Save to", "");
        ui.pick(("videos", 0), &short(&set.videos.clone().unwrap_or_else(paths::default_videos)), false, right, y);
        let y = row.next(ui, "Show the pointer", "");
        ui.toggle(("vpointer", 0), set.video_pointer, p(right - 40., y + 5.));

        use update::State as S;
        let version = env!("CARGO_PKG_VERSION");
        let (say, button) = match &about.update {
            S::Off => ("This copy does not update itself.".to_owned(), None),
            S::Unknown => (String::new(), Some(("check", "Check now"))),
            S::Checking => ("Looking for a newer one.".to_owned(), None),
            S::Newest => ("This is the newest.".to_owned(), Some(("check", "Check now"))),
            S::Downloading { done, total } => (format!("Downloading, {}%", done * 100 / (*total).max(1)), None),
            S::Ready { version, .. } => (format!("{version} is ready."), Some(("restart", "Restart"))),
            S::DidNotStart { version } => (format!("{version} did not start here."), Some(("check", "Try again"))),
            S::Failed(why) => (why.clone(), Some(("check", "Try again"))),
        };
        row.title(ui, "Updates");
        let y = row.next(ui, &format!("Blinkcap {version}"), &say);
        if let Some((id, s)) = button {
            ui.pick((id, 0), s, false, right, y);
        }
        if about.update != S::Off {
            let y = row.next(ui, "Look for updates by itself", "The only thing Blinkcap uses the internet for.");
            ui.toggle(("updates", 0), set.check_updates, p(right - 40., y + 5.));
        }
    }
}

/// The key itself; `k` 1 is pressed in.
fn key_cap(ui: &Ui, q: R, k: f32) {
    let t = *ui.t;
    let u = q.w / 70.;
    let ink = |a| t.ink.over(a, t.page);
    let round = 16. * u;
    ui.fill(q.shift(p(0., 3. * u)), round, ink(if t.is_dark() { 0.02 } else { 0.32 }));
    ui.g.fade(q, round, ink(if t.is_dark() { 0.16 } else { 0.11 }), ink(if t.is_dark() { 0.09 } else { 0.2 }));
    ui.frame(q, round, 0.75, t.ink.a(0.16));
    let top = r(q.x + 6. * u, q.y + (4. + 3. * k) * u, 58. * u, 55. * u);
    let light = if t.is_dark() { (0.3 - 0.1 * k, 0.22 - 0.06 * k) } else { (0.07 * k, 0.03 + 0.08 * k) };
    ui.g.fade(top, 11. * u, ink(light.0), ink(light.1));
    ui.frame(top, 11. * u, 0.75, if t.is_dark() { t.ink.a(0.16) } else { t.ink.a(0.08) });
    ui.text("PrtSc", r(top.x + 8. * u, top.y + 5. * u, 0., 18. * u), 12.5 * u, 600, t.ink.a(1. - 0.45 * k));
}

/// Asks for a folder. It has a loop of its own, so it needs a thread of its own.
pub fn ask_folder(owner: isize, now: PathBuf) -> Option<PathBuf> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        if let Some(near) = now.ancestors().find(|a| a.is_dir())
            && let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(near.as_os_str()), None)
        {
            let _ = d.SetFolder(&i);
        }
        d.Show(Some(win::window(owner))).ok()?;
        let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0.cast()));
        path
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

struct Rows {
    left: f32,
    right: f32,
    y: f32,
    /// A line parts the next row from the one before.
    line: bool,
}

impl Rows {
    fn title(&mut self, ui: &Ui, name: &str) {
        self.y += 22.;
        ui.text(name, r(self.left, self.y, 0., 24.), 13., 600, ui.t.page_small);
        self.y += 28.;
        self.line = false;
    }

    /// A row with a name; returns where a control of 34 in height begins.
    fn next(&mut self, ui: &Ui, name: &str, more: &str) -> f32 {
        let (x, y) = (self.left, self.y);
        if std::mem::replace(&mut self.line, true) {
            ui.fill(r(x, y, self.right - x, 1.), 0., ui.t.ink.a(0.075));
        }
        if more.is_empty() {
            self.y += 52.;
            ui.text(name, r(x, y + 9., 0., 34.), 14., 400, ui.t.ink);
            return y + 9.;
        }
        ui.text(name, r(x, y + 9., 0., 20.), 14., 400, ui.t.ink);
        let high = ui.lines(&cut(more, 140), p(x, y + 30.), 285., 12.5, 400, ui.t.page_small);
        self.y += 42. + high;
        y + (42. + high - 34.) / 2.
    }
}

pub fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        s.chars().take(n - 1).chain(['…']).collect()
    }
}

/// The last two folders say enough.
fn short(path: &std::path::Path) -> String {
    let names: Vec<_> = path.iter().map(|n| n.to_string_lossy()).collect();
    let s = names[names.len().saturating_sub(2)..].join("\\").replace("\\\\", "\\");
    let n = s.chars().count();
    if n <= 34 {
        s
    } else {
        ['…'].into_iter().chain(s.chars().skip(n - 33)).collect()
    }
}
