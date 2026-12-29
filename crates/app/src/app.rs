//! The whole app: one loop that hears, acts and paints.

use std::{
    os::windows::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use blinkcap_recorder::{Event, Microphone, Options, Quality, Recording, Recovered, Rect, Target};
use blinkcap_system::{
    autostart, files, paths,
    print_screen::{self, Owner},
    settings::{self, Settings, Thumbnail},
    single_instance::{Command, Guard},
    update::{self, Started, Updater},
};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Dwm::DwmFlush,
        },
        System::{
            Com::CoTaskMemFree,
            Ole::{OleInitialize, OleUninitialize},
        },
        UI::{
            Input::KeyboardAndMouse::{
                HOT_KEY_MODIFIERS, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
                VK_ESCAPE, VK_SNAPSHOT,
            },
            Shell::{
                FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
                SHFILEOPSTRUCTW, SHFileOperationW, SHOpenFolderAndSelectItems, SHParseDisplayName,
                ShellExecuteW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};

use crate::{
    geometry::{P, R, p},
    gfx::{Gfx, Image},
    menu::{Chosen, Item, Menu},
    output::{Job, Outputs, Told},
    overlay::{Overlay, Want},
    record_bar::{Pressed, RecordBar, clock},
    settings_window::{self, About, Page, SettingsWindow},
    theme::{self, Theme},
    thumb::{self, Thumb},
    toast::Toast,
    tray::Tray,
    win::{self, Said, Sort, WM_WAKE},
};

/// What other threads report.
enum News {
    Recorder(Event),
    Microphones(Vec<Microphone>),
    KeyTaken(std::io::Result<()>),
    KeyBack(std::io::Result<()>),
    Folder { videos: bool, path: PathBuf },
    Update(update::State),
    Recovered(Vec<Recovered>),
}

/// One at a time, and each does what is wanted by then.
static KEY: Mutex<()> = Mutex::new(());
static KEY_WANTED: AtomicBool = AtomicBool::new(false);

const SLIM_AFTER: Duration = Duration::from_secs(4);

const PICTURE: i32 = 1;
const VIDEO: i32 = 2;
const ESCAPE: i32 = 3;

/// Wakes the main loop; can be sent to other threads.
#[derive(Clone)]
struct Bell {
    to: Sender<News>,
    window: isize,
}

impl Bell {
    fn ring(&self) {
        unsafe {
            let _ = PostMessageW(
                Some(win::window(self.window)),
                WM_WAKE,
                Default::default(),
                Default::default(),
            );
        }
    }
    fn tell(&self, news: News) {
        let _ = self.to.send(news);
        self.ring();
    }
}

struct Plan {
    target: Target,
    area: R,
}

#[derive(PartialEq)]
enum MenuOf {
    Tray,
    /// A choice in the settings.
    List(&'static str),
}

pub struct App {
    g: Rc<Gfx>,
    main: HWND,
    set: Settings,
    theme: Theme,
    theme_from: Option<(Theme, Instant)>,
    lively: bool,
    overlay: Overlay,
    outputs: Outputs,
    thumbs: Vec<Thumb>,
    number: u64,
    /// Where the small pictures are.
    near: P,
    bar: Option<RecordBar>,
    recording: Option<Recording>,
    plan: Option<Plan>,
    window: Option<SettingsWindow>,
    menu: Option<(Menu, MenuOf)>,
    toast: Option<Toast>,
    tray: Tray,
    guard: Option<Guard>,
    updater: Updater,
    bell: Bell,
    news: Receiver<News>,
    registered: bool,
    video_key: bool,
    /// The first question was answered with yes.
    greet: bool,
    /// The film goes into the Recycle Bin when it is finished.
    discarding: bool,
    autostart: bool,
    update: update::State,
    microphones: Vec<Microphone>,
    leaving: bool,
    /// Since when nothing of the app is seen; None once it has made itself small.
    idle: Option<Instant>,
    /// The graphics card went away: begin anew, with this.
    again: Option<&'static str>,
}

pub fn run(guard: Guard, first: Option<Command>, quiet: bool, started: Started) -> Result<()> {
    unsafe { OleInitialize(None) }?;
    win::register();
    let main = win::make(Sort::Hidden, w!("Blinkcap"))?;
    let mut app = App::new(main, guard)?;
    app.begin(first, quiet, started);
    app.work();
    let again = app.again;
    app.close_all();
    drop(app);
    unsafe {
        let _ = DestroyWindow(main);
        OleUninitialize();
    }
    if let Some(arg) = again
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = std::process::Command::new(exe).args(["--quiet", arg]).spawn();
    }
    Ok(())
}

impl App {
    fn new(main: HWND, guard: Guard) -> Result<Self> {
        let g = Gfx::new()?;
        let set = settings::load();
        let (to, news) = channel();
        let bell = Bell {
            to,
            window: main.0 as isize,
        };
        let ring = bell.clone();
        let tell = bell.clone();
        Ok(Self {
            overlay: Overlay::new(g.clone())?,
            theme: theme::named(&set.theme),
            theme_from: None,
            lively: win::lively(),
            outputs: Outputs::new(move || ring.ring()),
            thumbs: vec![],
            number: 0,
            near: P::default(),
            bar: None,
            recording: None,
            plan: None,
            window: None,
            menu: None,
            toast: None,
            tray: Tray::new(main),
            guard: Some(guard),
            updater: Updater::start(set.check_updates, move |s| tell.tell(News::Update(s))),
            bell,
            news,
            registered: false,
            video_key: false,
            greet: false,
            discarding: false,
            autostart: autostart::is_on(),
            update: update::State::Off,
            microphones: vec![],
            leaving: false,
            idle: Some(Instant::now()),
            again: None,
            g,
            main,
            set,
        })
    }

    fn begin(&mut self, first: Option<Command>, quiet: bool, started: Started) {
        if let Some(guard) = &mut self.guard {
            guard.listen(self.main);
        }
        self.update = self.updater.state();
        self.register_video();
        if self.set.print_screen == Some(true) {
            self.want_key(true);
        }
        update::started_well(&started);
        clean_passing();
        let (bell, videos) = (self.bell.clone(), self.videos());
        thread::spawn(move || {
            let found = blinkcap_recorder::recover_all(&paths::work_dir(), &videos);
            if !found.is_empty() {
                bell.tell(News::Recovered(found));
            }
        });
        if let Started::UpdateFailed(why) = started {
            self.say(&why, true);
        }
        match first {
            Some(c) => self.command(c),
            None if quiet => {}
            None if self.set.print_screen.is_none() => self.settings(Page::Welcome),
            None => self.settings(Page::All),
        }
    }

    fn pictures(&self) -> PathBuf {
        self.set.pictures.clone().unwrap_or_else(paths::default_pictures)
    }
    fn videos(&self) -> PathBuf {
        self.set.videos.clone().unwrap_or_else(paths::default_videos)
    }

    fn say(&mut self, text: &str, bad: bool) {
        self.toast = Toast::new(&self.g, text, bad).ok();
    }

    fn keep(&mut self) {
        if let Err(e) = settings::save(&self.set) {
            self.say(&format!("Couldn't save the settings: {e}"), true);
        }
    }

    // ---- the loop ----

    fn work(&mut self) {
        loop {
            let mut m = MSG::default();
            unsafe {
                // Not all at once, so that no flood of them can stop the pictures.
                for _ in 0..200 {
                    if !PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        break;
                    }
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
            while let Some((from, said)) = win::next() {
                self.hear(from, said);
            }
            while let Ok(t) = self.outputs.told.try_recv() {
                self.told(t);
            }
            while let Ok(n) = self.news.try_recv() {
                self.learn(n);
            }
            self.tick();
            if self.again.is_some() {
                return self.finish_film();
            }
            if self.leaving && self.recording.is_none() {
                return;
            }
            match self.paint() {
                Ok(true) => unsafe {
                    // Up to the next picture of the screen.
                    if DwmFlush().is_err() {
                        thread::sleep(Duration::from_millis(8));
                    }
                },
                Ok(false) => self.rest(),
                Err(e) => self.lost(&e),
            }
        }
    }

    fn lost(&mut self, e: &Error) {
        crate::note(&format!("painting failed: {e}"));
        if self.g.is_lost() {
            self.again = Some("--again");
        } else {
            self.overlay.close();
            thread::sleep(Duration::from_millis(100));
        }
    }

    /// While it only waits for the key it needs next to nothing.
    fn slim(&mut self) {
        let quiet = !self.overlay.is_open()
            && self.thumbs.is_empty()
            && self.bar.is_none()
            && self.recording.is_none()
            && self.window.is_none()
            && self.menu.is_none()
            && self.toast.is_none();
        if !quiet {
            self.idle = Some(Instant::now());
        } else if self.idle.is_some_and(|i| i.elapsed() >= SLIM_AFTER) {
            self.idle = None;
            self.g.slim();
        }
    }

    fn rest(&mut self) {
        self.slim();
        let next = [
            self.overlay.wake(),
            self.bar.as_ref().and_then(RecordBar::wake),
            self.window.as_ref().and_then(SettingsWindow::wake),
            self.menu.as_ref().and_then(|m| m.0.panel.state.wake),
            self.toast.as_ref().map(Toast::wake),
            self.idle.map(|i| i + SLIM_AFTER),
        ]
        .into_iter()
        .chain(self.thumbs.iter().map(Thumb::wake))
        .flatten()
        .min();
        let wait = next.map_or(u32::MAX, |n| {
            n.saturating_duration_since(Instant::now()).as_millis() as u32 + 1
        });
        unsafe {
            MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }

    fn tick(&mut self) {
        if self.overlay.landed() {
            self.land();
        }
        if self.bar.as_mut().is_some_and(RecordBar::counted) {
            self.start_recording();
        }
        if let (Some(b), Some(r)) = (&mut self.bar, &self.recording)
            && b.ending.is_none()
            && b.counting.is_none()
            && b.stale()
        {
            b.tick(r.elapsed(), r.is_paused(), r.levels());
        }
        for t in self.thumbs.iter().filter(|t| t.gone()) {
            forget_file(t);
        }
        let n = self.thumbs.len();
        self.thumbs.retain(|t| !t.gone());
        if self.thumbs.len() != n {
            self.stack();
        }
        if self.toast.as_ref().is_some_and(Toast::gone) {
            self.toast = None;
        }
    }

    /// True while something moves.
    fn paint(&mut self) -> Result<bool> {
        let mut all_new = false;
        let t = match self.theme_from {
            Some((from, since)) => {
                let k = since.elapsed().as_secs_f32() / 0.2;
                all_new = true;
                if k >= 1. || !self.lively {
                    self.theme_from = None;
                    self.theme
                } else {
                    from.blend(self.theme, k)
                }
            }
            None => self.theme,
        };
        let lively = self.lively;
        let mut moving = self.theme_from.is_some();
        if self.overlay.moving() {
            self.overlay.paint(&self.set, &t, lively)?;
            moving |= self.overlay.moving();
        }
        for x in &mut self.thumbs {
            if x.moving() || all_new {
                x.step(&t, lively)?;
                moving |= x.moving();
            }
        }
        if let Some(b) = &mut self.bar
            && (b.moving() || all_new)
        {
            b.panel.dirty |= all_new;
            b.step(&self.set, &t, lively)?;
            moving |= b.moving();
        }
        if self.window.as_ref().is_some_and(|s| s.moving() || all_new) {
            let about = self.about();
            let Some(s) = &mut self.window else {
                return Ok(moving);
            };
            s.paint(&self.set, &about, &t, lively)?;
            moving |= s.moving();
        }
        if let Some((m, _)) = &mut self.menu
            && (m.panel.wants_frame() || all_new)
        {
            m.step(&t, lively)?;
            moving |= m.panel.wants_frame();
        }
        if let Some(x) = &mut self.toast
            && x.moving()
        {
            x.step(&t, lively)?;
            moving |= x.moving();
        }
        Ok(moving)
    }

    fn about(&self) -> About {
        About {
            update: self.update.clone(),
            owner: if print_screen::snipping_setting() == Some(0) {
                Owner::Free
            } else {
                Owner::SnippingTool
            },
            registered: self.registered,
            video_key: self.video_key,
            autostart: self.autostart,
        }
    }

    // ---- hearing ----

    fn hear(&mut self, from: isize, said: Said) {
        match said {
            Said::Hotkey(PICTURE) => return self.print_screen(false),
            Said::Hotkey(VIDEO) => return self.print_screen(true),
            Said::Hotkey(_) => return self.stop_counting(),
            Said::Command(c) => return self.command(c),
            Said::Tray(e) => {
                if matches!(e, WM_CONTEXTMENU | WM_USER | 0x401) {
                    self.tray_menu();
                }
                return;
            }
            Said::TaskbarMade => return self.tray.add(),
            Said::Ending => {
                self.stop_recording();
                self.leaving = true;
                return;
            }
            Said::Wake => return,
            Said::Screens if from == self.main.0 as isize => {
                if self.overlay.is_stale() {
                    let _ = self.overlay.rebuild();
                    self.settle();
                }
                self.stack();
                if let Some(b) = &mut self.bar {
                    b.stay_seen();
                }
                if let Some(w) = &self.window {
                    w.stay_seen();
                }
                self.lively = win::lively();
                return;
            }
            Said::Scale if self.overlay.owns(from) => {
                if self.overlay.is_stale() {
                    let _ = self.overlay.rebuild();
                    self.settle();
                }
                return;
            }
            _ => {}
        }
        if self.overlay.owns(from) {
            if let Some(want) = self.overlay.hear(said, &mut self.set) {
                self.want(want);
            }
        } else if self.menu.as_ref().is_some_and(|m| m.0.panel.owns(from)) {
            if let Some((m, _)) = &mut self.menu {
                match m.hear(said) {
                    Some(Chosen::Close) => self.menu = None,
                    Some(Chosen::Item(i)) => self.chosen(i),
                    None => {}
                }
            }
        } else if self.window.as_ref().is_some_and(|w| w.owns(from)) {
            let about = self.about();
            if let Some(w) = &mut self.window
                && let Some(a) = w.hear(said, &mut self.set, &about)
            {
                self.asked(a);
            }
        } else if self.bar.as_ref().is_some_and(|b| b.panel.owns(from)) {
            self.on_bar(said);
        } else if let Some(i) = self.thumbs.iter().position(|t| t.panel.owns(from)) {
            self.on_thumb(i, said);
        }
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::Capture => self.open(false),
            Command::Record => self.open(true),
            Command::Settings => self.settings(Page::All),
            Command::Quit => self.quit(),
        }
    }

    fn print_screen(&mut self, video: bool) {
        if self.bar.as_ref().is_some_and(|b| b.counting.is_some()) {
            self.stop_counting();
        } else if self.recording.is_some() {
            self.stop_recording();
        } else {
            self.open(video);
        }
    }

    fn open(&mut self, video: bool) {
        if self.bar.is_some() || self.overlay.is_open() {
            return;
        }
        let since = Instant::now();
        self.menu = None;
        self.toast = None;
        self.settle();
        if let Err(e) = self.overlay.open(video, &self.set) {
            self.overlay.close();
            crate::note(&format!("the screen could not be taken: {e}"));
            if self.g.is_lost() {
                self.again = Some(if video { "--record" } else { "--capture" });
                return;
            }
            return self.say("Windows did not let Blinkcap see the screen.", true);
        }
        if std::env::var_os("BLINKCAP_TRACE").is_some() {
            crate::note(&format!("open in {:.1} ms", since.elapsed().as_secs_f32() * 1000.));
        }
    }

    fn want(&mut self, want: Want) {
        match want {
            Want::Nothing => {}
            Want::Keep => self.keep(),
            Want::Copy(picture) => self.outputs.ask(Job::Copy {
                picture,
                passing: true,
            }),
            Want::Failed => {
                if self.g.is_lost() {
                    self.again = Some("--again");
                }
                self.say("Windows could not make this picture. Try a smaller area.", true);
            }
            Want::Settings => self.settings(Page::All),
            Want::Done { picture, area } => self.picture(picture, area),
            Want::Record {
                area,
                window,
                whole,
            } => self.record(area, window, whole),
        }
    }

    // ---- pictures ----

    fn picture(&mut self, picture: Image, area: R) {
        self.number += 1;
        let passing = !self.set.save_pictures;
        let seen = self.set.thumbnail != Thumbnail::Off;
        if passing && !seen {
            self.outputs.ask(Job::Copy {
                picture,
                passing: false,
            });
            return self.overlay.close();
        }
        self.outputs.ask(Job::Save {
            picture: picture.clone(),
            copy: true,
            dir: if passing { passing_dir() } else { self.pictures() },
            format: self.set.format,
            number: self.number,
        });
        if !seen || !self.small(&picture, None, area.middle()) {
            return self.overlay.close();
        }
        if let Some(t) = self.thumbs.last_mut() {
            t.passing = passing;
            let to = t.picture_place();
            if !self.lively || self.overlay.fly(&picture, area, to).is_err() {
                self.land();
            }
        }
    }

    /// Makes the small picture; it waits for `land`.
    fn small(&mut self, picture: &Image, length: Option<String>, near: P) -> bool {
        let scale = crate::panel::scale_at(near);
        let stay = self.set.thumbnail == Thumbnail::UntilClosed;
        self.near = near;
        match Thumb::new(&self.g, self.number, picture, length, near, scale, stay) {
            Ok(t) => self.thumbs.push(t),
            Err(_) => return false,
        }
        let here = self.thumbs.iter().filter(|t| !t.is_leaving()).count();
        if here > 4
            // The only copy in a file stays.
            && let Some(old) = self.thumbs.iter_mut().find(|t| !t.is_leaving() && !t.passing)
        {
            old.leave();
        }
        self.stack();
        true
    }

    /// The newest stands lowest.
    fn stack(&mut self) {
        let mut lift = 0.;
        for t in self.thumbs.iter_mut().rev().filter(|t| !t.is_leaving()) {
            t.lift(self.near, lift);
            lift += t.height();
        }
    }

    fn land(&mut self) {
        let mut t = self.theme;
        if let Some((from, since)) = self.theme_from {
            t = from.blend(self.theme, (since.elapsed().as_secs_f32() / 0.2).min(1.));
        }
        for x in self.thumbs.iter_mut().filter(|t| t.waiting) {
            x.landed();
            // Painted before the flying picture goes, so that nothing blinks.
            let _ = x.step(&t, self.lively);
        }
        self.overlay.close();
    }

    /// Ends a flight at once.
    fn settle(&mut self) {
        if !self.overlay.is_open() {
            self.land();
        }
    }

    fn told(&mut self, t: Told) {
        match t {
            Told::CopyFailed(why) => {
                self.overlay.not_copied();
                self.say(&format!("Couldn't copy the screenshot: {why}"), true);
            }
            Told::Saved { number, file } => {
                match self.thumbs.iter_mut().find(|t| t.number == number) {
                    Some(t) => {
                        t.file = Some(file);
                        t.panel.dirty = true;
                    }
                    // Closed already, and the file was only for dragging.
                    None if file.starts_with(passing_dir()) => {
                        let _ = std::fs::remove_file(file);
                    }
                    None => {}
                }
            }
            Told::SaveFailed { why, copied } => {
                let more = if copied { " It is in the clipboard." } else { "" };
                self.say(&format!("Couldn't save the screenshot: {why}.{more}"), true);
            }
        }
    }

    fn on_thumb(&mut self, i: usize, said: Said) {
        let t = &mut self.thumbs[i];
        let asked = match said {
            Said::Move(at) => t.mouse(Some(at)),
            Said::Leave => t.mouse(None),
            Said::Down(at) => {
                t.down(at);
                None
            }
            Said::Up(at) => t.up(at),
            Said::Lost => {
                t.let_go();
                None
            }
            _ => None,
        };
        let file = t.file.clone();
        match (asked, file) {
            (Some(thumb::Asked::Close), _) => {
                t.leave();
                self.stack();
            }
            (Some(thumb::Asked::Copy), _) => {
                if let Some(picture) = t.picture.clone() {
                    self.outputs.ask(Job::Copy {
                        picture,
                        passing: false,
                    });
                    self.say("Copied", false);
                }
            }
            (Some(thumb::Asked::Folder), Some(f)) => {
                t.given = true;
                show_in_folder(&f);
            }
            (Some(thumb::Asked::Open), Some(f)) => {
                t.given = true;
                self.launch(&f);
            }
            (Some(thumb::Asked::Drag(from)), Some(f)) => {
                let home = t.panel.place;
                // Painted without the buttons first.
                let _ = t.step(&self.theme, self.lively);
                match thumb::drag(&mut t.panel, &f, from) {
                    Ok(true) => {
                        t.given = true;
                        t.leave();
                        self.stack();
                    }
                    Ok(false) => t.home(home),
                    Err(e) => {
                        t.home(home);
                        self.say(&format!("Couldn't drag the file: {}", e.message()), true);
                    }
                }
            }
            _ => {}
        }
    }

    fn launch(&mut self, what: &Path) {
        let done = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &HSTRING::from(what.as_os_str()),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        if done.0 as usize <= 32 {
            self.say(&format!("Windows could not open {}", what.display()), true);
        }
    }

    // ---- recording ----

    fn record(&mut self, area: R, window: Option<isize>, whole: bool) {
        if self.bar.is_some() || self.recording.is_some() {
            return;
        }
        let q = area.whole();
        let target = match window {
            Some(handle) => Target::Window { handle },
            None if whole => Target::Monitor {
                handle: self.overlay.monitor_at(area.middle()),
            },
            None => Target::Region {
                rect: Rect {
                    left: q.x as i32,
                    top: q.y as i32,
                    right: q.right() as i32,
                    bottom: q.bottom() as i32,
                },
            },
        };
        let scale = self.overlay.screen_at(area.middle()).map_or(1., |s| s.1);
        let corners = window.is_none() && !whole;
        let count = self.set.countdown;
        match RecordBar::new(&self.g, q, corners, scale, count) {
            Ok(b) => self.bar = Some(b),
            Err(e) => return self.say(&format!("Couldn't start recording: {}", e.message()), true),
        }
        self.plan = Some(Plan { target, area });
        if count {
            // Only while the numbers are there.
            let _ = unsafe {
                RegisterHotKey(Some(self.main), ESCAPE, HOT_KEY_MODIFIERS(0), VK_ESCAPE.0.into())
            };
        } else {
            self.start_recording();
        }
    }

    fn free_escape(&self) {
        let _ = unsafe { UnregisterHotKey(Some(self.main), ESCAPE) };
    }

    fn stop_counting(&mut self) {
        if self.bar.as_ref().is_some_and(|b| b.counting.is_some()) {
            self.free_escape();
            self.bar = None;
            self.plan = None;
        }
    }

    fn start_recording(&mut self) {
        self.free_escape();
        let Some(plan) = &self.plan else { return };
        let bell = self.bell.clone();
        let options = Options {
            target: plan.target,
            fps: self.set.fps,
            quality: if self.set.quality_high {
                Quality::High
            } else {
                Quality::Small
            },
            pointer: self.set.video_pointer,
            system_sound: self.set.system_sound,
            microphone: self.set.microphone,
            microphone_id: self.set.microphone_id.clone(),
            file: self.videos().join(format!("{}.mp4", files::stem_now())),
            work_dir: paths::work_dir(),
        };
        match Recording::start(options, move |e| bell.tell(News::Recorder(e))) {
            Ok(r) => self.recording = Some(r),
            Err(why) => {
                self.bar = None;
                self.plan = None;
                self.say(&format!("Couldn't start recording: {why}"), true);
            }
        }
    }

    fn stop_recording(&mut self) {
        if let Some(r) = &self.recording {
            r.stop();
        }
        if let Some(b) = &mut self.bar {
            b.ending.get_or_insert("Saving");
            b.panel.dirty = true;
        }
    }

    fn on_bar(&mut self, said: Said) {
        let Some(b) = &mut self.bar else { return };
        let pressed = match said {
            Said::Move(at) => {
                b.mouse(Some(at));
                None
            }
            Said::Leave => {
                b.mouse(None);
                None
            }
            Said::Down(at) => {
                b.down(at);
                None
            }
            Said::Up(at) => b.up(at),
            Said::Lost => {
                b.let_go();
                None
            }
            _ => None,
        };
        let (Some(pressed), Some(r)) = (pressed, &self.recording) else {
            return;
        };
        if b.ending.is_some() {
            return;
        }
        match pressed {
            Pressed::Pause if r.is_paused() => r.resume(),
            Pressed::Pause => r.pause(),
            Pressed::Sound => {
                self.set.system_sound = !self.set.system_sound;
                r.set_system_sound(self.set.system_sound);
                self.keep();
            }
            Pressed::Mic => {
                self.set.microphone = !self.set.microphone;
                r.set_microphone(self.set.microphone);
                self.keep();
            }
            Pressed::Discard => {
                // Finished first, so that it can be taken out of the Recycle Bin and played.
                b.ending = Some("Wait");
                b.panel.dirty = true;
                self.discarding = true;
                r.stop();
            }
            Pressed::Stop => self.stop_recording(),
        }
    }

    fn learn(&mut self, n: News) {
        match n {
            News::Recorder(e) => self.film(e),
            News::Microphones(all) => {
                if let Some(w) = &mut self.window {
                    w.microphones = all.clone();
                    w.dirty = true;
                }
                self.microphones = all;
            }
            News::KeyTaken(done) => {
                // A lot can have happened since it was asked for.
                if self.set.print_screen == Some(true) {
                    self.registered = done.is_ok() && self.register();
                    if std::mem::take(&mut self.greet) && done.is_ok() {
                        if self.registered {
                            self.say("Ready. Press Print Screen.", false);
                        } else {
                            self.say("Another program holds Print Screen. Close it, then try again in Settings.", true);
                        }
                    }
                }
                if let Err(e) = done {
                    self.say(&format!("Windows did not hand over Print Screen: {e}"), true);
                }
                self.refresh();
            }
            News::KeyBack(done) => {
                if let Err(e) = done {
                    self.say(&format!("Couldn't give Print Screen back: {e}"), true);
                }
                self.refresh();
            }
            News::Folder { videos, path } => {
                if videos {
                    self.set.videos = Some(path);
                } else {
                    self.set.pictures = Some(path);
                }
                self.keep();
                self.refresh();
            }
            News::Update(s) => {
                self.update = s;
                self.refresh();
            }
            News::Recovered(all) => {
                // One line for all; what went wrong matters more.
                let bad = all.iter().find_map(|r| match r {
                    Recovered::Waiting { file, why } | Recovered::Damaged { file, why } => Some(format!(
                        "A recording that was cut short could not be saved: {why}. It is kept in {}",
                        file.parent().unwrap_or(file).display()
                    )),
                    Recovered::Saved { note: Some(n), .. } => Some(n.clone()),
                    Recovered::Saved { .. } => None,
                });
                if let Some(s) = bad {
                    return self.say(&s, true);
                }
                let s = match all.len() {
                    1 => "A recording that was cut short is saved in your videos.".to_owned(),
                    n => format!("{n} recordings that were cut short are saved in your videos."),
                };
                self.say(&s, false);
            }
        }
    }

    fn refresh(&mut self) {
        if let Some(w) = &mut self.window {
            w.dirty = true;
        }
    }

    fn film(&mut self, e: Event) {
        match e {
            Event::Started => {
                if let Some(b) = &mut self.bar {
                    b.panel.dirty = true;
                }
            }
            Event::SoundLost { microphone, why } => {
                let what = if microphone { "microphone" } else { "computer sound" };
                self.say(&format!("Recording without the {what}: {why}"), true);
            }
            Event::Stopped {
                file,
                length,
                poster,
                note,
            } => {
                let near = self.end_recording();
                if std::mem::take(&mut self.discarding) {
                    return if recycle(&file) {
                        self.say("The recording is in the Recycle Bin.", false);
                    } else {
                        self.say(&format!("Couldn't move the recording to the Recycle Bin. It is still {}", file.display()), true);
                    };
                }
                let quiet = note.is_none();
                if let Some(note) = note {
                    self.say(&note, true);
                }
                let seen = self.set.thumbnail != Thumbnail::Off && !self.leaving;
                match poster.filter(|_| seen) {
                    Some(x) => {
                        self.number += 1;
                        self.settle();
                        let picture = Image {
                            w: x.width,
                            h: x.height,
                            bgra: x.bgra,
                        };
                        if self.small(&picture, Some(clock(length)), near)
                            && let Some(t) = self.thumbs.last_mut()
                        {
                            t.file = Some(file);
                            t.landed();
                        }
                    }
                    None if quiet => self.say("The recording is saved.", false),
                    None => {}
                }
            }
            // The app never asks for this: it stops and uses the Recycle Bin.
            Event::Discarded => {
                self.end_recording();
            }
            Event::Failed { why, saved } => {
                self.end_recording();
                if std::mem::take(&mut self.discarding)
                    && let Some(f) = &saved
                    && recycle(f)
                {
                    return self.say("The recording is in the Recycle Bin.", false);
                }
                let more = match saved {
                    Some(f) if f.starts_with(paths::work_dir()) => {
                        " What was recorded is kept and saved at the next start."
                    }
                    Some(_) => " What was recorded until then is saved.",
                    None => "",
                };
                self.say(&format!("Recording stopped: {why}.{more}"), true);
            }
        }
    }

    /// Before the app starts anew: a film that is being written is finished first.
    fn finish_film(&mut self) {
        self.stop_recording();
        let since = Instant::now();
        while self.recording.is_some() && since.elapsed() < Duration::from_secs(20) {
            while let Ok(n) = self.news.try_recv() {
                self.learn(n);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn end_recording(&mut self) -> P {
        self.bar = None;
        self.recording = None;
        self.plan.take().map_or(win::mouse(), |x| x.area.middle())
    }

    // ---- Print Screen ----

    fn register(&self) -> bool {
        unsafe {
            let _ = UnregisterHotKey(Some(self.main), PICTURE);
            RegisterHotKey(
                Some(self.main),
                PICTURE,
                MOD_NOREPEAT,
                VK_SNAPSHOT.0.into(),
            )
            .is_ok()
        }
    }

    /// Windows tells every program of the change, and one that hangs holds that up.
    fn want_key(&mut self, on: bool) {
        KEY_WANTED.store(on, Ordering::SeqCst);
        let bell = self.bell.clone();
        thread::spawn(move || {
            let _turn = KEY.lock().unwrap_or_else(PoisonError::into_inner);
            bell.tell(if KEY_WANTED.load(Ordering::SeqCst) {
                News::KeyTaken(print_screen::take())
            } else {
                News::KeyBack(print_screen::give_back())
            });
        });
    }

    fn register_video(&mut self) {
        self.video_key = unsafe {
            RegisterHotKey(
                Some(self.main),
                VIDEO,
                MOD_SHIFT | MOD_NOREPEAT,
                VK_SNAPSHOT.0.into(),
            )
            .is_ok()
        };
    }

    fn use_key(&mut self, on: bool) {
        self.set.print_screen = Some(on);
        if !on {
            let _ = unsafe { UnregisterHotKey(Some(self.main), PICTURE) };
            self.registered = false;
        }
        self.want_key(on);
        self.keep();
    }

    fn start_with_windows(&mut self, on: bool) {
        if let Err(e) = autostart::set(on) {
            self.say(&format!("Windows did not take the change: {e}"), true);
        }
        self.autostart = autostart::is_on();
        self.set.autostart = self.autostart;
        self.keep();
        self.refresh();
    }

    // ---- settings and menus ----

    fn settings(&mut self, page: Page) {
        if self.window.is_none() {
            self.autostart = autostart::is_on();
            match SettingsWindow::new(&self.g, page) {
                Ok(mut w) => {
                    w.microphones = self.microphones.clone();
                    let about = self.about();
                    // Painted before it is seen.
                    let _ = w.paint(&self.set, &about, &self.theme, self.lively);
                    self.window = Some(w);
                }
                Err(e) => return crate::note(&format!("no settings window: {e}")),
            }
            let bell = self.bell.clone();
            thread::spawn(move || bell.tell(News::Microphones(blinkcap_recorder::microphones())));
        }
        if let Some(w) = &self.window {
            w.show();
        }
    }

    fn asked(&mut self, a: settings_window::Asked) {
        use settings_window::Asked as A;
        match a {
            A::Close => self.window = None,
            A::Changed => {
                if self.theme.name != self.set.theme {
                    self.theme_from = Some((self.theme, Instant::now()));
                    self.theme = theme::named(&self.set.theme);
                }
                self.updater.set_automatic(self.set.check_updates);
                self.keep();
            }
            A::PrintScreen(on) => {
                let welcome = self.window.as_ref().is_some_and(|w| w.page == Page::Welcome);
                self.greet = welcome && on;
                self.use_key(on);
                if welcome && on {
                    // Said in the question itself.
                    self.start_with_windows(true);
                    self.window = None;
                } else if welcome {
                    self.window = None;
                    self.settings(Page::All);
                }
            }
            A::Autostart(on) => self.start_with_windows(on),
            A::Folder { videos } => {
                let Some(owner) = self.window.as_ref().map(SettingsWindow::handle) else {
                    return;
                };
                let now = if videos { self.videos() } else { self.pictures() };
                let bell = self.bell.clone();
                thread::spawn(move || {
                    if let Some(path) = settings_window::ask_folder(owner, now) {
                        bell.tell(News::Folder { videos, path });
                    }
                });
            }
            A::CheckNow => self.updater.check_now(),
            A::Restart => self.apply_update(),
            A::List(name, q) => {
                let Some(w) = &self.window else { return };
                let (all, picked) = w.list(name, &self.set);
                let themes: Vec<_> = if name == "theme" { theme::all().map(|t| (t.shell, t.accent)).collect() } else { vec![] };
                let items = all
                    .into_iter()
                    .enumerate()
                    .map(|(number, label)| Item {
                        icon: None,
                        label,
                        key: "",
                        number,
                        on: number == picked,
                        dot: themes.get(number).copied(),
                    })
                    .collect();
                let wide = if name == "mics" { 340. } else { 190. };
                self.show_menu(items, p(q.right(), q.bottom()), false, wide, MenuOf::List(name));
            }
        }
    }

    fn apply_update(&mut self) {
        if self.recording.is_some() || self.bar.is_some() {
            return self.say("Stop the recording first.", true);
        }
        let tray = &self.tray;
        let main = self.main;
        let error = self.updater.apply(&mut self.guard, || {
            tray.remove();
            for id in [PICTURE, VIDEO, ESCAPE] {
                let _ = unsafe { UnregisterHotKey(Some(main), id) };
            }
        });
        // Still here, so nothing was changed.
        self.tray.add();
        self.registered = self.set.print_screen == Some(true) && self.register();
        self.register_video();
        if let Some(g) = &mut self.guard {
            g.listen(main);
        }
        self.say(&format!("Couldn't update Blinkcap: {error}"), true);
    }

    fn show_menu(&mut self, items: Vec<Item>, at: P, up: bool, wide: f32, of: MenuOf) {
        let tray = of == MenuOf::Tray;
        if let Ok(mut m) = Menu::new(&self.g, items, at, up, wide, tray)
            && m.step(&self.theme, self.lively).is_ok()
        {
            m.take_keys();
            self.menu = Some((m, of));
        }
    }

    fn tray_menu(&mut self) {
        if self.overlay.is_open() {
            return;
        }
        let key = self.registered;
        let shift = if self.video_key { "Shift PrtSc" } else { "" };
        let one = |icon, label: &str, key, number| Item {
            icon: Some(icon),
            label: label.to_owned(),
            key,
            number,
            on: false,
            dot: None,
        };
        let items = if self.bar.is_some() {
            vec![one("stop-fill", "Stop recording", shift, 5)]
        } else {
            vec![
                one("camera-fill", "Screenshot", if key { "PrtSc" } else { "" }, 0),
                one("video-camera-fill", "Record video", shift, 1),
                one("folder-simple-fill", "Open folder", "", 2),
                one("gear-six-fill", "Settings", "", 3),
                one("power-bold", "Quit", "", 4),
            ]
        };
        self.show_menu(items, win::mouse(), true, 240., MenuOf::Tray);
    }

    fn chosen(&mut self, i: usize) {
        let of = self.menu.take().map(|m| m.1);
        if let Some(MenuOf::List(name)) = of {
            if let Some(w) = &self.window {
                w.choose(name, i, &mut self.set);
                self.asked(settings_window::Asked::Changed);
            }
            return self.refresh();
        }
        match i {
            0 | 1 => self.open(i == 1),
            2 => {
                let dir = self.pictures();
                let _ = std::fs::create_dir_all(&dir);
                self.launch(&dir);
            }
            3 => self.settings(Page::All),
            4 => self.quit(),
            _ => {
                self.stop_counting();
                self.stop_recording();
            }
        }
    }

    fn quit(&mut self) {
        self.stop_counting();
        self.stop_recording();
        self.leaving = true;
    }

    /// Everything that was asked for is still done.
    fn close_all(&mut self) {
        self.tray.remove();
        self.overlay.close();
        self.window = None;
        self.outputs.finish();
        if self.set.print_screen == Some(true) && self.again.is_none() {
            // Without the app nobody would answer the key. The next start takes it again.
            let _turn = KEY.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = unsafe { UnregisterHotKey(Some(self.main), PICTURE) };
            let _ = print_screen::give_back();
        }
        while let Ok(t) = self.outputs.told.try_recv() {
            self.told(t);
        }
        for t in &self.thumbs {
            forget_file(t);
        }
        // Only if nothing is left that another program may be reading.
        let _ = std::fs::remove_dir(passing_dir());
    }
}

/// For pictures that are not saved but can be dragged.
fn passing_dir() -> PathBuf {
    paths::data_dir().join("passing")
}

fn clean_passing() {
    let _ = std::fs::remove_dir_all(passing_dir());
}

fn forget_file(t: &Thumb) {
    if let Some(f) = t.file.as_ref().filter(|_| t.passing) {
        // A program that got it by dragging may still read it; the next start tidies up.
        if !t.given {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// False if it is still there.
fn recycle(file: &Path) -> bool {
    let mut from: Vec<u16> = file.as_os_str().encode_wide().collect();
    // A list, which ends with two zeros.
    from.extend([0, 0]);
    let mut what = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut what) == 0 && !what.fAnyOperationsAborted.as_bool() }
}

fn show_in_folder(file: &Path) {
    unsafe {
        let mut item = std::ptr::null_mut();
        if SHParseDisplayName(&HSTRING::from(file.as_os_str()), None, &mut item, 0, None).is_ok() {
            let _ = SHOpenFolderAndSelectItems(item, None, 0);
            CoTaskMemFree(Some(item.cast()));
        }
    }
}
