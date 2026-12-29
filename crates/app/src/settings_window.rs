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
    theme::{self, Rgba, Theme, WHITE},
    ui::{Hand, Id, State, Ui, quint},
    win::{self, Said, Sort},
};

const WIDE: f32 = 460.;
const HIGH: f32 = 720.;
/// Room at the sides of the column.
const SIDE: f32 = 20.;
/// The strip with the buttons of the window.
const STRIP: f32 = 34.;
/// The coloured sky at the top.
const SKY: f32 = 250.;
const ROW: f32 = 44.;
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
    /// The choices for this setting are wanted under this place on the desktop.
    List(&'static str, R),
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
    /// Where the values with a list are.
    lists: Vec<(&'static str, R)>,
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
            lists: vec![],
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
        r(0., STRIP, self.size.0, self.size.1 - STRIP)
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
            ("bar", _) => return None,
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
            ("updates", _) => set.check_updates = !set.check_updates,
            ("pictures", _) => return Some(Asked::Folder { videos: false }),
            ("videos", _) => return Some(Asked::Folder { videos: true }),
            ("save", _) => set.save_pictures = !set.save_pictures,
            ("pointer", _) => set.picture_pointer = !set.picture_pointer,
            ("vpointer", _) => set.video_pointer = !set.video_pointer,
            (name, _) => {
                let q = self.lists.iter().find(|l| l.0 == name)?.1;
                return Some(Asked::List(name, q.times(self.scale).shift(self.corner())));
            }
        }
        Some(Asked::Changed)
    }

    /// What can be chosen for a setting, and what is chosen.
    pub fn list(&self, name: &str, set: &Settings) -> (Vec<String>, usize) {
        let (all, picked): (&[&str], usize) = match name {
            "thumb" => (&["Off", "6 seconds", "Until closed"], match set.thumbnail {
                Thumbnail::Off => 0,
                Thumbnail::Seconds => 1,
                Thumbnail::UntilClosed => 2,
            }),
            "after" => (&["Show tools", "Finish at once"], (set.after == After::Finish) as usize),
            "format" => (&["PNG", "JPEG"], (set.format == Format::Jpeg) as usize),
            "fps" => (&["30", "60"], (set.fps >= 60) as usize),
            "quality" => (&["Small file", "High"], set.quality_high as usize),
            "count" => (&["Off", "3 seconds"], set.countdown as usize),
            "mics" => {
                let names = self.microphones.iter().take(12).map(|m| cut(&m.name, 42));
                let all = std::iter::once("Windows default".to_owned()).chain(names).collect();
                let id = set.microphone_id.as_ref();
                let i = id.and_then(|id| self.microphones.iter().take(12).position(|m| m.id == *id));
                return (all, i.map_or(0, |i| i + 1));
            }
            _ => {
                let all: Vec<_> = theme::all().map(|t| t.name.to_owned()).collect();
                let i = all.iter().position(|n| *n == set.theme).unwrap_or(0);
                return (all, i);
            }
        };
        (all.iter().map(|s| (*s).to_owned()).collect(), picked)
    }

    pub fn choose(&self, name: &str, i: usize, set: &mut Settings) {
        match name {
            "thumb" => set.thumbnail = [Thumbnail::Off, Thumbnail::Seconds, Thumbnail::UntilClosed][i.min(2)],
            "after" => set.after = [After::Tools, After::Finish][i.min(1)],
            "format" => set.format = [Format::Png, Format::Jpeg][i.min(1)],
            "fps" => set.fps = [30, 60][i.min(1)],
            "quality" => set.quality_high = i == 1,
            "count" => set.countdown = i == 1,
            "mics" => set.microphone_id = i.checked_sub(1).and_then(|i| self.microphones.get(i)).map(|m| m.id.clone()),
            _ => {
                if let Some(t) = theme::all().nth(i) {
                    set.theme = t.name.to_owned();
                }
            }
        }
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
    fn window_buttons(&self, ui: &mut Ui, c: Rgba) {
        for (i, name) in ["close", "max", "min"].into_iter().enumerate() {
            let q = r(self.size.0 - (i + 1) as f32 * WINDOW_BUTTON, 0., WINDOW_BUTTON, STRIP);
            let id = (name, 0);
            ui.hit(id, q, Hand::Arrow, "");
            let (hot, down) = (ui.is_hot(id), ui.is_down(id));
            let red = name == "close" && hot;
            if red {
                ui.fill(q, 0., Rgba::hex(0xc42b1c).a(if down { 0.85 } else { 1. }));
            } else if hot {
                ui.fill(q, 0., c.a(if down { 0.05 } else { 0.08 }));
            }
            let m = q.middle();
            let m = r(m.x.round() - 5., m.y.round() - 5., 10., 10.);
            match name {
                "close" => ui.glyph("x", m.grow(2.), if red { WHITE } else { c }),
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
        let high = (h - 390.).clamp(200., 330.);
        sky(ui, r(0., 0., w, high));
        self.window_buttons(ui, WHITE);
        let a = ui.glide_from(("in", 0), 0., 1., 320., quint);
        let n = 128.;
        let cap = r((w - n) / 2., (high - n) / 2. + 8. + 14. * (1. - a), n, n);
        key_cap(ui, cap, 0.);
        if let Some(b) = &self.logo {
            let q = r(cap.right() - 30., cap.bottom() - 34., 48., 48.);
            ui.g.image(b, q.grow(-24. * (1. - a)), None, a, false);
        }
        let top = high - 126.;
        ui.middle_text("Let Print Screen open Blinkcap?", r(0., top + 156., w, 32.), 24., 600, t.ink);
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
        let left = ((w - WIDE) / 2.).round() + SIDE;
        let ground = ground(&t);
        ui.fill(r(0., 0., w, h), 0., ground);
        let view = self.view();
        let rolled = ui.glide(("roll", 0), self.rolled, 200., quint);
        ui.window = Some(view);
        let on = set.print_screen == Some(true);
        self.head(ui, r(0., -rolled, w, SKY), on, about);
        let mut rows = Rows {
            left,
            wide: WIDE - 2. * SIDE,
            y: SKY - rolled + 20.,
            lists: vec![],
        };
        self.rows(ui, &mut rows, set, about);
        self.long = rows.y + rolled + 6. - STRIP;
        self.lists = rows.lists;
        ui.window = None;
        // The strip of the window gets a ground of its own once the sky is gone.
        let k = ((rolled - SKY + 2. * STRIP) / STRIP).clamp(0., 1.);
        ui.fill(r(0., 0., w, STRIP), 0., ground.a(k));
        ui.fill(r(0., STRIP, w, 1.), 0., t.ink.a(0.08 * k));
        self.window_buttons(ui, t.ink.over(k, WHITE));
        let most = (self.long - view.h).max(0.);
        if most > 1. {
            let n = (view.h * view.h / self.long).max(36.);
            let y = view.y + (view.h - n) * rolled / most;
            let id = ("bar", 0);
            ui.hit(id, r(w - 14., y, 14., n), Hand::Arrow, "");
            let hot = ui.is_hot(id) || ui.s.down == Some(id);
            let n2 = ui.glide(id, if hot { 6. } else { 3. }, 150., quint);
            let c = t.ink.over(((rolled + y - SKY + n) / n).clamp(0., 1.), WHITE);
            ui.fill(r(w - 4. - n2, y + 4., n2, n - 8.), n2 / 2., c.a(if hot { 0.5 } else { 0.28 }));
        }
        ui.tip(r(0., 0., w, h));
    }

    fn head(&self, ui: &mut Ui, q: R, on: bool, about: &About) {
        sky(ui, q);
        let (name, more) = match (on, about.owner, about.registered) {
            (true, Owner::SnippingTool, _) => {
                ("Snipping Tool is in the way", "Windows still gives it the key. Turn this off and on.")
            }
            (true, _, false) => ("Print Screen is taken", "Close the program that holds it, then turn this off and on."),
            (true, ..) => ("Print Screen opens Blinkcap", ""),
            _ => ("Print Screen is off", "Snipping Tool has the key now."),
        };
        let up = if more.is_empty() { 0. } else { 8. };
        let m = q.middle();
        let cap = r(m.x - 58., q.y + 52. - up, 116., 116.);
        ui.hit(("key", 1), cap, Hand::Finger, "");
        let down = ui.is_down(("key", 1)) || ui.is_down(("key", 0));
        let k = ui.glide(("cap", 0), if down || !on { 1. } else { 0. }, 160., quint);
        key_cap(ui, cap, k);
        if ui.s.focus == Some(("key", 1)) {
            ui.frame(cap.grow(5.), 31., 2., WHITE);
        }
        ui.middle_text(name, r(q.x, cap.bottom() + 14., q.w, 28.), 20., 600, WHITE);
        ui.middle_text(more, r(q.x, cap.bottom() + 42., q.w, 20.), 13., 400, WHITE);
    }

    fn rows(&self, ui: &mut Ui, rows: &mut Rows, set: &Settings, about: &About) {
        use Control::*;
        let row = |name: &'static str, control| (name.to_owned(), String::new(), control);
        let list = |name: &'static str, id: &'static str| {
            let (all, i) = self.list(id, set);
            (name.to_owned(), String::new(), List(id, cut(&all[i], 32)))
        };
        let folder = |id, of: &Option<PathBuf>, usual: fn() -> PathBuf| {
            ("Save to".to_owned(), String::new(), Word(id, short(&of.clone().unwrap_or_else(usual))))
        };
        let on = set.print_screen == Some(true);
        let mut shift = row("Record right away", Keys);
        if !about.video_key {
            shift.1 = "Another program holds these keys.".into();
        }
        let mut auto = row("Start with Windows", Switch("auto", about.autostart));
        if on && !about.autostart {
            auto.1 = "After a restart, Print Screen works only once Blinkcap is open.".into();
        }
        rows.group(ui, "", &[
            row("Use Print Screen", Switch("key", on)),
            shift,
            list("Thumbnail", "thumb"),
            auto,
            list("Theme", "theme"),
        ]);
        let mut save = row("Save every screenshot", Switch("save", set.save_pictures));
        if !set.save_pictures {
            save.1 = "They are only copied to the clipboard.".into();
        }
        rows.group(ui, "Screenshots", &[
            list("After choosing an area", "after"),
            save,
            folder("pictures", &set.pictures, paths::default_pictures),
            list("File type", "format"),
            row("Show the pointer", Switch("pointer", set.picture_pointer)),
        ]);
        rows.group(ui, "Video", &[
            list("Frames per second", "fps"),
            list("Quality", "quality"),
            list("Count down", "count"),
            list("Microphone", "mics"),
            folder("videos", &set.videos, paths::default_videos),
            row("Show the pointer", Switch("vpointer", set.video_pointer)),
        ]);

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
        let mut all = vec![(
            format!("Blinkcap {version}"),
            say,
            button.map_or(Nothing, |(id, s)| Word(id, s.to_owned())),
        )];
        if about.update != S::Off {
            all.push((
                "Look for updates by itself".to_owned(),
                "The only thing Blinkcap uses the internet for.".to_owned(),
                Switch("updates", set.check_updates),
            ));
        }
        rows.group(ui, "Updates", &all);
    }
}

/// Behind the groups, which are lighter in every theme.
fn ground(t: &Theme) -> Rgba {
    if t.is_dark() { t.page } else { t.shell.over(0.4, t.page) }
}

fn sky(ui: &Ui, q: R) {
    let [top, foot, sun, red] = ui.t.sky();
    ui.g.fade(q, 0., top, foot);
    let k = q.h / 250.;
    ui.g.glow(q, p(q.x + q.w * 0.68, q.y + q.h * 1.15), q.w * 0.74, 185. * k, red);
    ui.g.glow(q, p(q.x + q.w * 0.2, q.y + q.h * 1.12), q.w * 0.66, 160. * k, sun);
}

/// The key itself; `k` 1 is pressed in. It is black, whatever the theme.
fn key_cap(ui: &Ui, q: R, k: f32) {
    let u = q.w / 116.;
    let round = 26. * u;
    ui.shadow(q, round);
    ui.g.fade(q, round, Rgba::hex(0x1c1c1f), Rgba::hex(0x09090a));
    ui.frame(q, round, 0.75, WHITE.a(0.1));
    let top = r(q.x + 9. * u, q.y + (5. + 6. * k) * u, 98. * u, 96. * u);
    let grey = |v: u32| Rgba::hex(v).over(1. - 0.35 * k, Rgba::hex(0x121214));
    ui.g.fade(top, 19. * u, grey(0x505056), grey(0x333338));
    ui.frame(top, 19. * u, 0.75, WHITE.a(0.2 - 0.1 * k));
    ui.text("PrtSc", r(top.x + 14. * u, top.y + 10. * u, 0., 26. * u), 18. * u, 500, WHITE.a(1. - 0.4 * k));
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

enum Control {
    Nothing,
    Switch(&'static str, bool),
    /// Opens a list.
    List(&'static str, String),
    Word(&'static str, String),
    Keys,
}

struct Rows {
    left: f32,
    wide: f32,
    y: f32,
    lists: Vec<(&'static str, R)>,
}

impl Rows {
    /// Rows on one ground: a name, a remark that may be empty, and what is set.
    fn group(&mut self, ui: &mut Ui, title: &str, all: &[(String, String, Control)]) {
        let t = *ui.t;
        const IN: f32 = 14.;
        if !title.is_empty() {
            ui.text(title, r(self.left + IN, self.y, 0., 18.), 13., 400, t.page_small);
            self.y += 26.;
        }
        // Remarks can take two lines, so their height comes first.
        let highs: Vec<f32> = all
            .iter()
            .map(|(_, more, _)| {
                if more.is_empty() {
                    return ROW;
                }
                let l = ui.g.layout(&cut(more, 140), 12.5, 400, Some(275.));
                40. + l.map_or(17., |l| Gfx::measure(&l).1)
            })
            .collect();
        let q = r(self.left, self.y, self.wide, highs.iter().sum());
        ui.fill(q, 14., if t.is_dark() { t.ink.over(0.065, t.page) } else { t.page });
        let right = q.right() - IN;
        for (i, ((name, more, control), high)) in all.iter().zip(highs).enumerate() {
            let (x, y) = (q.x + IN, self.y);
            if i > 0 {
                ui.fill(r(x, y, q.right() - x, 1.), 0., t.ink.a(0.07));
            }
            if more.is_empty() {
                ui.text(name, r(x, y, 0., high), 14., 400, t.ink);
            } else {
                ui.text(name, r(x, y + 9., 0., 20.), 14., 400, t.ink);
                ui.lines(&cut(more, 140), p(x, y + 30.), 275., 12.5, 400, t.small);
            }
            let m = y + (high / 2.).round();
            match control {
                Control::Nothing => {}
                Control::Switch(id, on) => ui.toggle((*id, 0), *on, p(right - 40., m - 12.)),
                Control::Word(id, s) => {
                    ui.value((*id, 0), s, false, right, m);
                }
                Control::List(id, s) => {
                    let q = ui.value((*id, 0), s, true, right, m);
                    self.lists.push((*id, q));
                }
                Control::Keys => {
                    let mut x = right;
                    for s in ["PrtSc", "Shift"] {
                        let w = ui.wide(s, 12., 400).ceil() + 16.;
                        let q = r(x - w, m - 12., w, 23.);
                        ui.fill(q.shift(p(0., 1.5)), 6., t.ink.a(0.2));
                        ui.fill(q, 6., if t.is_dark() { t.ink.over(0.18, t.page) } else { t.page });
                        ui.frame(q, 6., 0.75, t.ink.a(0.13));
                        ui.middle_text(s, q, 12., 400, t.ink);
                        x -= w + 5.;
                    }
                }
            }
            self.y += high;
        }
        self.y += 20.;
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
