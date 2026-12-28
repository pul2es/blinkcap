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

pub const SIZE: (f32, f32) = (640., 462.);
const TABS: [&str; 4] = ["General", "Screenshots", "Recording", "Look"];

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Welcome,
    Tab(usize),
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
        let (w, h) = ((SIZE.0 * scale).round(), (SIZE.1 * scale).round());
        let mut me = Self {
            surface: g.surface(hwnd, w as u32, h as u32)?,
            g: g.clone(),
            hwnd,
            scale,
            page,
            state: State::default(),
            dirty: true,
            logo: logo(g),
            microphones: vec![],
        };
        me.state.forget();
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
        win::set_strip(hwnd, (42. * scale) as i32, (44. * scale) as i32);
        Ok(me)
    }

    pub fn unseen(g: &Rc<Gfx>, page: Page, scale: f32) -> Self {
        let mut me = Self {
            surface: Gfx::unseen((SIZE.0 * scale) as u32, (SIZE.1 * scale) as u32),
            g: g.clone(),
            hwnd: HWND::default(),
            scale,
            page,
            state: State::default(),
            dirty: true,
            logo: logo(g),
            microphones: vec![],
        };
        me.state.forget();
        me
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
        let (w, h) = ((SIZE.0 * scale).round(), (SIZE.1 * scale).round());
        let _ = self.g.resize(&mut self.surface, w as u32, h as u32);
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, 0, 0, w as i32, h as i32, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        win::set_strip(self.hwnd, (42. * scale) as i32, (44. * scale) as i32);
        self.dirty = true;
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
                self.state.press(self.local(at));
                self.dirty = true;
                None
            }
            Said::Up(at) => {
                self.dirty = true;
                let id = self.state.release(self.local(at))?;
                self.click(id, set, about)
            }
            Said::Close => Some(Asked::Close),
            Said::Scale => {
                self.rescale();
                None
            }
            Said::Key { code, shift, ctrl, again } => {
                self.dirty = true;
                match VIRTUAL_KEY(code) {
                    VK_ESCAPE => Some(Asked::Close),
                    VK_TAB if ctrl => {
                        if let Page::Tab(i) = self.page {
                            self.turn((i + if shift { 3 } else { 1 }) % 4);
                        }
                        None
                    }
                    VK_TAB => {
                        self.state.step_focus(shift);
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

    fn turn(&mut self, i: usize) {
        self.page = Page::Tab(i);
        let mouse = self.state.mouse;
        self.state.forget();
        self.state.mouse = mouse;
        self.dirty = true;
    }

    fn click(&mut self, id: Id, set: &mut Settings, about: &About) -> Option<Asked> {
        match id {
            ("close", _) => return Some(Asked::Close),
            ("tab", i) => {
                self.turn(i as usize);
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
                let q = r(SIZE.0 - 42. - 230., 42. + 12. + 64. * 4. + 15., 230., 34.);
                return Some(Asked::Microphones(q.times(self.scale).shift(c)));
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
        let (w, h) = (SIZE.0 * self.scale, SIZE.1 * self.scale);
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
        let mut quiet = vec![];
        let end = g.draw(&mut surface, || {
            g.place(self.scale, P::default());
            let mut ui = Ui::new(&g, t, &mut state, lively);
            match self.page {
                Page::Welcome => self.welcome(&mut ui),
                Page::Tab(i) => quiet = self.tabs(&mut ui, i, set, about),
            }
        });
        self.surface = surface;
        self.state = state;
        win::set_quiet(quiet);
        end
    }

    fn close_button(&self, ui: &mut Ui) {
        let q = r(SIZE.0 - 42., 4., 34., 34.);
        let id = ("close", 0);
        ui.hit(id, q, Hand::Arrow, "");
        let hot = ui.is_hot(id);
        if hot {
            ui.fill(q, 8., theme::Rgba::hex(0xd8354f));
        }
        ui.glyph("x", q.grow(-9.), if hot { theme::WHITE } else { ui.t.shell_ink });
    }

    fn welcome(&self, ui: &mut Ui) {
        let t = *ui.t;
        ui.fill(r(0., 0., SIZE.0, SIZE.1), 0., t.shell);
        ui.fill(r(8., 42., SIZE.0 - 16., SIZE.1 - 50.), 11., t.page);
        self.close_button(ui);
        let a = ui.glide_from(("in", 0), 0., 1., 260., quint);
        if let Some(b) = &self.logo {
            let n = 112. * (0.9 + 0.1 * a);
            ui.g.image(b, r(320. - n / 2., 130. - n / 2., n, n), None, a, false);
        }
        ui.middle_text("Let Print Screen open Blinkcap?", r(0., 208., SIZE.0, 32.), 24., 700, t.ink);
        let small = t.page_small;
        ui.middle_text("Windows opens Snipping Tool with this key now.", r(0., 250., SIZE.0, 22.), 14., 400, small);
        ui.middle_text(
            "Blinkcap will also start with Windows and wait beside the clock.",
            r(0., 272., SIZE.0, 22.),
            14.,
            400,
            small,
        );
        ui.middle_text(
            "Turn it off in Settings, or uninstall it, and Snipping Tool gets the key back.",
            r(0., 294., SIZE.0, 22.),
            14.,
            400,
            small,
        );
        let yes = crate::ui::Button {
            icon: None,
            ..crate::ui::Button::word(("yes", 0), "check", "Use Print Screen")
        }
        .kind(crate::ui::Kind::Main);
        let w = ui.wide(yes.label, 14., 500).ceil() + 36.;
        let no = ui.wide("Not now", 14., 500).ceil() + 28.;
        let x = (SIZE.0 - w - no - 8.) / 2.;
        for (id, s, x, w, main) in [(("yes", 0), yes.label, x, w, true), (("no", 0), "Not now", x + w + 8., no, false)] {
            let q = r(x, 346., w, 38.);
            ui.hit(id, q, Hand::Finger, "");
            let (hot, down) = (ui.is_hot(id), ui.is_down(id));
            let k = if down { 0.2 } else if hot { 0.1 } else { 0. };
            if main {
                ui.fill(q, 9., t.on_accent.over(k, t.accent));
            } else {
                ui.fill(q, 9., t.ink.a(0.08 + k * 0.5));
            }
            ui.middle_text(s, q, 14., 500, if main { t.on_accent } else { t.ink });
            if ui.s.focus == Some(id) {
                ui.frame(q.grow(3.), 12., 2., t.accent);
            }
        }
    }

    /// Returns the parts of the strip that are clicked, in pixels.
    fn tabs(&self, ui: &mut Ui, on: usize, set: &Settings, about: &About) -> Vec<(i32, i32)> {
        let t = *ui.t;
        ui.fill(r(0., 0., SIZE.0, SIZE.1), 0., t.shell);
        let sheet = r(8., 42., SIZE.0 - 16., SIZE.1 - 50.);
        let mut quiet = vec![];
        let mut x = 26.;
        let mut on_place = r(0., 0., 0., 0.);
        let mut names = vec![];
        for (i, name) in TABS.iter().enumerate() {
            let w = ui.wide(name, 14., 500).ceil() + 30.;
            let q = r(x, 7., w, 35.);
            if i == on {
                on_place = q;
            }
            ui.hit(("tab", i as u16), q, Hand::Finger, "");
            quiet.push(((q.x * self.scale) as i32, (q.right() * self.scale) as i32));
            names.push((i, *name, q));
            x += w;
        }
        // One outline for the open tab and the sheet.
        let (a, b) = (on_place.x, on_place.right());
        let outline = format!(
            "M{l},{y0} H{a0} A10,10,0,0,0,{a},{y1} V17 A10,10,0,0,1,{a1},7 H{b1} A10,10,0,0,1,{b},17 V{y1} A10,10,0,0,0,{b0},{y0} H{re} A11,11,0,0,1,{r},{y2} V{y3} A11,11,0,0,1,{re},{z} H{l} A11,11,0,0,1,{ll},{y3} V{y2} A11,11,0,0,1,{l},{y0} Z",
            l = sheet.x + 11.,
            ll = sheet.x,
            y0 = sheet.y,
            a0 = a - 10.,
            y1 = sheet.y - 10.,
            a1 = a + 10.,
            b1 = b - 10.,
            b0 = b + 10.,
            re = sheet.right() - 11.,
            r = sheet.right(),
            y2 = sheet.y + 11.,
            y3 = sheet.bottom() - 11.,
            z = sheet.bottom(),
        );
        if let Ok(shape) = ui.g.path(&outline) {
            ui.g.fill_shape(&shape.into(), t.page);
        }
        for (i, name, q) in names {
            let id = ("tab", i as u16);
            let c = if i == on {
                t.ink
            } else if ui.is_hot(id) {
                t.shell_ink
            } else {
                t.shell_ink.over(0.74, t.shell)
            };
            ui.middle_text(name, q, 14., 500, c);
            if ui.s.focus == Some(id) {
                ui.frame(q.grow(-4.), 7., 2., t.accent);
            }
        }
        self.close_button(ui);
        ui.s.alpha = ui.glide_from(("page", 0), 0., 1., 150., quint);
        let mut row = Rows { y: sheet.y + 12. };
        let right = SIZE.0 - 42.;
        match on {
            0 => {
                let key = match (set.print_screen, about.owner, about.registered) {
                    (Some(true), Owner::SnippingTool, _) => "Windows still gives the key to Snipping Tool. Turn this off and on.",
                    (Some(true), _, false) => "Another program holds this key.",
                    (Some(true), ..) => "Turn this off and Snipping Tool gets the key back.",
                    _ => "Snipping Tool has the key now.",
                };
                let y = row.next(ui, "Print Screen opens Blinkcap", key);
                ui.toggle(("key", 0), set.print_screen == Some(true), p(right - 40., y + 5.));
                let y = row.next(ui, "Start with Windows", if set.print_screen == Some(true) && !about.autostart {
                    "After a restart, Print Screen works only once Blinkcap is open."
                } else {
                    "Waits quietly beside the clock."
                });
                ui.toggle(("auto", 0), about.autostart, p(right - 40., y + 5.));
                let y = row.next(
                    ui,
                    "Record right away",
                    if about.video_key {
                        "Goes straight to video. Press again to stop."
                    } else {
                        "Another program holds these keys."
                    },
                );
                let w = ui.wide("Shift  PrtSc", 13., 500);
                ui.fill(r(right - w - 20., y + 3., w + 20., 28.), 7., t.ink.a(0.07));
                ui.text("Shift  PrtSc", r(right - w - 10., y + 3., 0., 28.), 13., 500, t.ink.over(0.78, t.page));
                let y = row.next(ui, "Show the thumbnail", "Drag it into any program.");
                let i = match set.thumbnail {
                    Thumbnail::Off => 0,
                    Thumbnail::Seconds => 1,
                    Thumbnail::UntilClosed => 2,
                };
                ui.choice("thumb", &["Off", "6 seconds", "Until closed"], i, right, y);
                use update::State as S;
                let version = env!("CARGO_PKG_VERSION");
                let (say, button) = match &about.update {
                    S::Off => (format!("Version {version}. This copy does not update itself."), None),
                    S::Unknown => (format!("Version {version}"), Some(("check", "Check now"))),
                    S::Checking => (format!("Version {version}. Looking for a newer one."), None),
                    S::Newest => (format!("Version {version} is the newest."), Some(("check", "Check now"))),
                    S::Downloading { done, total } => {
                        (format!("Downloading, {}%", done * 100 / (*total).max(1)), None)
                    }
                    S::Ready { version, .. } => (format!("Version {version} is ready."), Some(("restart", "Restart"))),
                    S::DidNotStart { version } => {
                        (format!("Version {version} did not start here."), Some(("check", "Try again")))
                    }
                    S::Failed(why) => (why.clone(), Some(("check", "Try again"))),
                };
                let y = row.next(ui, "Updates", &say);
                if let Some((id, s)) = button {
                    ui.pick((id, 0), s, false, right, y);
                }
                if about.update != S::Off {
                    let y = row.next(ui, "Look for updates by itself", "The only thing Blinkcap uses the internet for.");
                    ui.toggle(("updates", 0), set.check_updates, p(right - 40., y + 5.));
                }
            }
            1 => {
                let y = row.next(ui, "After choosing an area", "");
                ui.choice("after", &["Show tools", "Finish at once"], (set.after == After::Finish) as usize, right, y);
                let y = row.next(ui, "Save to", &short(&set.pictures.clone().unwrap_or_else(paths::default_pictures)));
                ui.pick(("pictures", 0), "Change", false, right, y);
                let y = row.next(ui, "Save every screenshot", "Off: only copied to the clipboard.");
                ui.toggle(("save", 0), set.save_pictures, p(right - 40., y + 5.));
                let y = row.next(ui, "File type", "");
                ui.choice("format", &["PNG", "JPEG"], (set.format == Format::Jpeg) as usize, right, y);
                let y = row.next(ui, "Show the pointer", "");
                ui.toggle(("pointer", 0), set.picture_pointer, p(right - 40., y + 5.));
            }
            2 => {
                let y = row.next(ui, "Frames per second", "");
                ui.choice("fps", &["30", "60"], (set.fps >= 60) as usize, right, y);
                let y = row.next(ui, "Quality", "");
                ui.choice("quality", &["Small file", "High"], set.quality_high as usize, right, y);
                let y = row.next(ui, "Count down before recording", "");
                ui.choice("count", &["Off", "3 seconds"], set.countdown as usize, right, y);
                let y = row.next(ui, "Show the pointer", "");
                ui.toggle(("vpointer", 0), set.video_pointer, p(right - 40., y + 5.));
                let y = row.next(ui, "Microphone", "");
                let name = set
                    .microphone_id
                    .as_ref()
                    .and_then(|id| self.microphones.iter().find(|m| m.id == *id))
                    .map_or("Windows default", |m| m.name.as_str());
                ui.pick(("mics", 0), &cut(name, 34), true, right, y);
                let y = row.next(ui, "Save to", &short(&set.videos.clone().unwrap_or_else(paths::default_videos)));
                ui.pick(("videos", 0), "Change", false, right, y);
            }
            _ => {
                let w = (SIZE.0 - 84. - 30.) / 4.;
                for (i, c) in theme::all().enumerate() {
                    let q = r(42. + (i % 4) as f32 * (w + 10.), sheet.y + 26. + (i / 4) as f32 * 82., w, 72.);
                    let id = ("theme", i as u16);
                    ui.hit(id, q, Hand::Finger, "");
                    let down = ui.is_down(id);
                    let k = ui.glide(id, if down { 0.97 } else { 1. }, 150., quint);
                    let q = q.grow(-q.w * (1. - k) / 2.);
                    ui.fill(q, 10., c.shell);
                    ui.frame(q, 10., 1., t.ink.a(if ui.is_hot(id) { 0.3 } else { 0.12 }));
                    if c.name == set.theme || ui.s.focus == Some(id) {
                        ui.frame(q.grow(4.), 14., 2., t.accent);
                    }
                    ui.text(c.name, r(q.x + 11., q.y + 8., 0., 22.), 14., 500, c.shell_ink);
                    ui.fill(r(q.x + 11., q.bottom() - 18., 26., 8.), 4., c.accent);
                }
            }
        }
        ui.s.alpha = 1.;
        quiet
    }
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
    y: f32,
}

impl Rows {
    /// A line with a name; returns where a control of 34 in height begins.
    fn next(&mut self, ui: &Ui, name: &str, more: &str) -> f32 {
        let y = self.y;
        self.y += 64.;
        if more.is_empty() {
            ui.text(name, r(42., y + 15., 0., 34.), 14., 500, ui.t.ink);
        } else if ui.wide(more, 12.5, 400) > 440. {
            ui.text(name, r(42., y + 4., 0., 20.), 14., 500, ui.t.ink);
            ui.lines(&cut(more, 140), p(42., y + 25.), 420., 12.5, 400, ui.t.page_small);
        } else {
            ui.text(name, r(42., y + 12., 0., 20.), 14., 500, ui.t.ink);
            ui.text(more, r(42., y + 33., 0., 18.), 12.5, 400, ui.t.page_small);
        }
        y + 15.
    }
}

pub fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        s.chars().take(n - 1).chain(['…']).collect()
    }
}

/// The end of a long path says more than its beginning.
fn short(path: &std::path::Path) -> String {
    let s = path.display().to_string();
    let n = s.chars().count();
    if n <= 56 {
        s
    } else {
        ['…'].into_iter().chain(s.chars().skip(n - 55)).collect()
    }
}
