//! Blinkcap: screenshots and screen recording for Windows.
#![windows_subsystem = "windows"]
#![allow(clippy::chunks_exact_to_as_chunks)]

mod app;
mod freeze;
mod geometry;
mod gfx;
mod hands;
mod marks;
mod menu;
mod output;
mod overlay;
mod panel;
mod record_bar;
mod scenes;
mod settings_window;
mod svg;
mod text_field;
mod theme;
mod thumb;
mod toast;
mod tray;
mod ui;
mod win;

use std::{ffi::OsString, io::Write as _};

use blinkcap_system::{
    paths,
    single_instance::{self, Command},
    update,
};

/// Written to `crash.txt` in the data folder; nothing is ever sent.
pub fn note(what: &str) {
    let path = paths::crash_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // It must not grow for ever.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 200_000) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let when = blinkcap_system::files::stem_now();
        let _ = writeln!(f, "{when} {} {what}", env!("CARGO_PKG_VERSION"));
    }
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = blinkcap_system::run_command(args.clone()) {
        std::process::exit(code);
    }
    std::panic::set_hook(Box::new(|i| {
        note(&i.to_string());
        // The app ends with its main thread, and then nobody would answer the key.
        if std::thread::current().name() == Some("main") {
            let _ = blinkcap_system::print_screen::give_back();
        }
    }));
    if args.first().is_some_and(|a| a == "--scenes") {
        let dir = args.get(1).cloned().unwrap_or_else(|| "scenes".into());
        if let Err(e) = scenes::paint(dir.as_ref()) {
            note(&format!("scenes: {e}"));
            std::process::exit(1);
        }
        return;
    }
    // The same as in the installer, so that a pinned icon and the window are one.
    let _ = unsafe {
        windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(windows::core::w!(
            "Blinkcap"
        ))
    };
    let started = update::how_started(args.clone());
    let has = |name: &str| args.iter().any(|a| a == name);
    let first = if has("--capture") {
        Some(Command::Capture)
    } else if has("--record") {
        Some(Command::Record)
    } else {
        None
    };
    let quiet = has("--quiet") || started != update::Started::Normally;
    let Some(guard) = single_instance::first() else {
        if !quiet {
            single_instance::send(first.unwrap_or(Command::Settings));
        }
        update::started_well(&started);
        return;
    };
    if let Err(e) = app::run(guard, first, quiet, started) {
        note(&format!("could not start: {e}"));
        std::process::exit(1);
    }
}
