//! Paints the app into files, with a made up desktop and no window at all.
//! For looking at every state without touching the real screen.

use std::{io, path::Path, rc::Rc, time::Duration};

use blinkcap_system::{print_screen::Owner, settings::Settings, update};

use crate::{
    freeze::Win,
    geometry::{P, R, p, r},
    gfx::{Gfx, Image},
    menu::{Item, Menu},
    output,
    overlay::Overlay,
    record_bar::RecordBar,
    settings_window::{About, Page, SettingsWindow},
    theme::{self, Rgba},
    thumb::Thumb,
    toast::Toast,
    ui::Hand,
    win::{self, Said},
};

type Done = Result<(), Box<dyn std::error::Error>>;

fn desktop(g: &Gfx) -> windows::core::Result<Image> {
    g.render(1920, 1080, || {
        let c = Rgba::hex;
        g.fill(r(0., 0., 1920., 1080.), 0., c(0x35506b));
        g.fill(r(0., 600., 1920., 480.), 0., c(0x2a4159));
        g.fill(r(220., 130., 980., 640.), 8., c(0xf7f7f9));
        g.fill(r(220., 130., 980., 40.), 8., c(0xe6e8ee));
        for i in 0..14 {
            let w = 620. - (i * 53 % 260) as f32;
            g.fill(r(270., 220. + 36. * i as f32, w, 12.), 6., c(0xb9bfca));
        }
        g.fill(r(940., 220., 210., 160.), 10., c(0xef8a5a));
        g.fill(r(1060., 420., 620., 460.), 8., c(0x1d2127));
        for i in 0..10 {
            let w = 420. - (i * 71 % 240) as f32;
            g.fill(r(1100., 480. + 34. * i as f32, w, 10.), 5., c(0x5f8f7a));
        }
        g.fill(r(0., 1032., 1920., 48.), 0., c(0x1b2430));
    })
}

fn windows() -> Vec<Win> {
    let one = |handle, place, name: &str| Win {
        handle,
        place,
        radius: 8.,
        name: name.to_owned(),
    };
    vec![
        one(1, r(1060., 420., 620., 460.), "Terminal"),
        one(2, r(220., 130., 980., 640.), "Notes on birds"),
    ]
}

struct Stage<'a> {
    dir: &'a Path,
    g: Rc<Gfx>,
    set: Settings,
}

impl Stage<'_> {
    fn write(&self, name: &str, i: Option<Image>) -> io::Result<()> {
        let i = i.ok_or_else(|| io::Error::other("nothing was painted"))?;
        std::fs::write(self.dir.join(format!("{name}.png")), output::png(&i))
    }

    /// The panel on a ground, as it would be seen.
    fn write_panel(&self, name: &str, i: Option<Image>, ground: u32) -> Done {
        let i = i.ok_or("nothing was painted")?;
        let b = self.g.bitmap(&i)?;
        let out = self.g.render(i.w, i.h, || {
            let all = r(0., 0., i.w as f32, i.h as f32);
            self.g.fill(all, 0., Rgba::hex(ground));
            self.g.image(&b, all, None, 1., true);
        })?;
        Ok(self.write(name, Some(out))?)
    }

    fn overlay(&mut self, name: &str, o: &mut Overlay) -> Done {
        let t = theme::named(&self.set.theme);
        o.paint(&self.set, &t, false)?;
        // Once more: what is under the mouse is known only after the first time.
        o.paint(&self.set, &t, false)?;
        Ok(self.write(name, o.look())?)
    }
}

pub fn paint(dir: &Path) -> Done {
    std::fs::create_dir_all(dir)?;
    win::STAGE.store(true, std::sync::atomic::Ordering::Relaxed);
    let g = Gfx::new()?;
    let picture = desktop(&g)?;
    let mut s = Stage {
        dir,
        g: g.clone(),
        set: Settings::default(),
    };

    let mut o = Overlay::new(g.clone())?;
    let mut set = Settings::default();
    let mut go = |o: &mut Overlay, all: &[Said]| {
        for x in all {
            o.hear(*x, &mut set);
        }
    };
    let drag = |a: P, b: P| [Said::Move(a), Said::Down(a), Said::Move(b), Said::Up(b)];

    o.stage(&picture, windows(), p(700., 500.), false)?;
    s.overlay("aim-window", &mut o)?;
    o.stage(&picture, windows(), p(1700., 200.), false)?;
    s.overlay("aim-screen", &mut o)?;
    o.stage(&picture, windows(), p(300., 200.), false)?;
    go(&mut o, &[Said::Down(p(300., 200.)), Said::Move(p(900., 640.))]);
    s.overlay("aim-drag", &mut o)?;
    go(&mut o, &[Said::Up(p(900., 640.))]);
    s.overlay("marks-empty", &mut o)?;
    let key = |c: char| Said::Key {
        code: c as u16,
        ctrl: false,
        shift: false,
        again: false,
    };
    go(&mut o, &drag(p(420., 560.), p(600., 440.)));
    go(&mut o, &[key('B')]);
    go(&mut o, &drag(p(330., 230.), p(620., 300.)));
    go(&mut o, &[key('P')]);
    go(&mut o, &[Said::Down(p(700., 330.))]);
    for i in 0..60 {
        let a = i as f32 / 8.;
        go(&mut o, &[Said::Move(p(700. + 2. * i as f32, 330. + 24. * a.sin()))]);
    }
    go(&mut o, &[Said::Up(p(820., 330.)), key('U')]);
    go(&mut o, &drag(p(330., 390.), p(560., 420.)));
    go(&mut o, &[key('T'), Said::Down(p(640., 560.)), Said::Up(p(640., 560.))]);
    for c in "Look here, ў ғ қ".chars() {
        go(&mut o, &[Said::Char(c)]);
    }
    s.overlay("marks", &mut o)?;
    // The colours come out under the mouse.
    let well = |i: i32| p(639. + 28. * i as f32, 680.);
    go(&mut o, &[Said::Move(well(0))]);
    s.overlay("marks-inks", &mut o)?;
    go(&mut o, &[Said::Move(well(2)), Said::Down(well(2)), Said::Up(well(2))]);
    s.overlay("marks-green", &mut o)?;
    go(&mut o, &[Said::Down(p(500., 610.)), Said::Up(p(500., 610.))]);
    s.set.theme = "Lilac".into();
    s.overlay("marks-light", &mut o)?;
    let done = o.done(&s.set);
    if let crate::overlay::Want::Done { picture, .. } = done {
        s.write("picture", Some(picture))?;
    }
    s.set.theme = "Graphite".into();
    o.stage(&picture, windows(), p(1300., 600.), true)?;
    s.overlay("video-aim", &mut o)?;
    go(&mut o, &[Said::Down(p(1300., 600.)), Said::Up(p(1300., 600.))]);
    s.overlay("video", &mut o)?;

    let about = |update| About {
        update,
        owner: Owner::Free,
        registered: true,
        video_key: true,
        autostart: true,
    };
    for (theme, tail) in [("Graphite", ""), ("Peach", "-light")] {
        s.set.theme = theme.into();
        s.set.print_screen = Some(true);
        let t = theme::named(theme);
        for (page, high, name) in [
            (Page::Welcome, 0., "welcome"),
            (Page::All, 0., "settings"),
            (Page::All, 1260., "settings-long"),
        ] {
            let mut w = SettingsWindow::unseen(&g, page, 1.5, high);
            for _ in 0..2 {
                w.paint(&s.set, &about(update::State::Newest), &t, false)?;
            }
            s.write(&format!("{name}{tail}"), w.look())?;
        }
        let ground = if tail.is_empty() { 0x35506b } else { 0xdfe6ee };
        for (paused, small, name) in [(false, false, "bar"), (true, false, "bar-paused"), (false, true, "bar-small")] {
            let mut b = RecordBar::new(&g, r(300., 200., 600., 400.), false, 2., false)?;
            for i in 0..12 {
                b.tick(Duration::from_secs(83), paused, (0.5 + 0.45 * (i as f32 * 2.1).sin(), 0.3));
            }
            if small {
                b.be_small();
            }
            s.set.microphone = !paused;
            b.step(&s.set, &t, false)?;
            s.write_panel(&format!("{name}{tail}"), b.panel.look(), ground)?;
        }
        let small = Image {
            w: picture.w,
            h: picture.h,
            bgra: picture.bgra.clone(),
        };
        for (length, over, name) in [
            (None, false, "thumb"),
            (None, true, "thumb-over"),
            (Some("1:23".to_owned()), true, "thumb-video"),
        ] {
            let mut x = Thumb::new(&g, 1, &small, length, P::default(), 2., true)?;
            x.file = Some("x".into());
            x.landed();
            if over {
                x.mouse(Some(x.panel.place.middle()));
            }
            x.step(&t, false)?;
            s.write_panel(&format!("{name}{tail}"), x.panel.look(), ground)?;
        }
        let items = [
            ("camera-fill", "Screenshot", "PrtSc"),
            ("video-camera-fill", "Record video", "Shift PrtSc"),
            ("folder-simple-fill", "Open folder", ""),
            ("gear-six-fill", "Settings", ""),
            ("power-bold", "Quit", ""),
        ];
        let items = items
            .iter()
            .enumerate()
            .map(|(number, (icon, label, key))| Item {
                icon: Some(icon),
                label: (*label).to_owned(),
                key,
                number,
                on: false,
                dot: None,
            })
            .collect();
        let mut m = Menu::new(&g, items, P::default(), false, 240., true)?;
        m.step(&t, false)?;
        let at = m.panel.place;
        m.hear(Said::Move(p(at.x + 60., at.y + 60.)));
        m.step(&t, false)?;
        s.write_panel(&format!("menu{tail}"), m.panel.look(), ground)?;
        let all = theme::all().enumerate().map(|(number, x)| Item {
            icon: None,
            label: x.name.to_owned(),
            key: "",
            number,
            on: x.name == theme,
            dot: Some((x.shell, x.accent)),
        });
        let mut m = Menu::new(&g, all.collect(), P::default(), false, 190., false)?;
        m.step(&t, false)?;
        s.write_panel(&format!("themes{tail}"), m.panel.look(), ground)?;
        let mut x = Toast::new(&g, "Couldn't save the screenshot: the disk is full. It is in the clipboard.", true)?;
        x.step(&t, false)?;
        s.write_panel(&format!("toast{tail}"), x.panel.look(), ground)?;
    }
    let _ = (Hand::Arrow, R::default());
    Ok(())
}
