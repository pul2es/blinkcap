//! What the user has set: `settings.json` in the data folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::paths;
use crate::store::{HELD, set_aside, while_held, write_atomic};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Whether Print Screen shall open Blinkcap. None: the user was not asked yet.
    pub print_screen: Option<bool>,
    pub autostart: bool,
    pub thumbnail: Thumbnail,
    pub after: After,
    /// None: `paths::default_pictures`.
    pub pictures: Option<PathBuf>,
    /// None: `paths::default_videos`.
    pub videos: Option<PathBuf>,
    pub save_pictures: bool,
    pub format: Format,
    pub picture_pointer: bool,
    /// 30 or 60.
    pub fps: u32,
    pub quality_high: bool,
    pub countdown: bool,
    pub video_pointer: bool,
    pub system_sound: bool,
    pub microphone: bool,
    /// None: the one that Windows uses.
    pub microphone_id: Option<String>,
    pub theme: String,
    pub mark_tool: String,
    pub mark_colour: String,
    pub check_updates: bool,
}

/// How long the small picture stays in the corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Thumbnail {
    Off,
    /// Six of them.
    #[default]
    Seconds,
    UntilClosed,
}

/// What comes after an area is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum After {
    /// The tools for marks.
    #[default]
    Tools,
    Finish,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Png,
    Jpeg,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
        }
    }
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            print_screen: None,
            autostart: false,
            thumbnail: Thumbnail::default(),
            after: After::default(),
            pictures: None,
            videos: None,
            save_pictures: true,
            format: Format::default(),
            picture_pointer: false,
            fps: 60,
            quality_high: true,
            countdown: true,
            video_pointer: true,
            system_sound: true,
            microphone: false,
            microphone_id: None,
            theme: "Graphite".into(),
            mark_tool: "arrow".into(),
            mark_colour: "#ff3b4e".into(),
            check_updates: true,
        }
    }
}

/// Another program held the file when it was read. It may be fine, so it is not written over.
static UNREAD: AtomicBool = AtomicBool::new(false);

/// Without a file, or for each value that makes no sense, the usual value.
pub fn load() -> Settings {
    load_from(&file())
}

pub fn save(settings: &Settings) -> io::Result<()> {
    let file = file();
    if UNREAD.load(Ordering::Relaxed) {
        match set_aside(&file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => UNREAD.store(false, Ordering::Relaxed),
        }
    }
    write_atomic(&file, &serde_json::to_vec_pretty(settings)?)
}

fn file() -> PathBuf {
    paths::data_dir().join("settings.json")
}

fn load_from(path: &Path) -> Settings {
    let bytes = match while_held(HELD, || fs::read(path)) {
        Ok(bytes) => bytes,
        Err(error) => {
            UNREAD.store(error.kind() != io::ErrorKind::NotFound, Ordering::Relaxed);
            return Settings::default();
        }
    };
    let Ok(stored) = serde_json::from_slice(&bytes) else {
        // If it cannot be moved now, `save` tries it again.
        UNREAD.store(set_aside(path).is_err(), Ordering::Relaxed);
        return Settings::default();
    };
    take(stored)
}

/// Tries the values one by one, each together with those that are good already.
fn take(stored: Map<String, Value>) -> Settings {
    let mut settings = Settings::default();
    let Ok(Value::Object(mut good)) = serde_json::to_value(&settings) else {
        return settings;
    };
    for (name, value) in stored {
        let Some(place) = good.get_mut(&name) else {
            continue;
        };
        let before = std::mem::replace(place, value);
        match Settings::deserialize(&good) {
            Ok(better) => settings = better,
            Err(_) => {
                good.insert(name, before);
            }
        }
    }
    if ![30, 60].contains(&settings.fps) {
        settings.fps = 60;
    }
    // A folder without a drive would depend on where the program was started.
    settings.pictures = settings.pictures.filter(|folder| folder.is_absolute());
    settings.videos = settings.videos.filter(|folder| folder.is_absolute());
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_value_costs_only_itself() {
        let stored = r##"{"fps": 45, "thumbnail": "Never", "after": "Finish", "countdown": "yes",
            "print_screen": false, "videos": "clips", "pictures": "C:\\Shots", "later": 1}"##;
        let expected = Settings {
            after: After::Finish,
            print_screen: Some(false),
            pictures: Some("C:\\Shots".into()),
            ..Settings::default()
        };
        assert_eq!(take(serde_json::from_str(stored).unwrap()), expected);
    }

    #[test]
    fn a_broken_file_is_kept_under_another_name() {
        let dir = std::env::temp_dir().join(format!("blinkcap-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mine = Settings {
            microphone: true,
            ..Settings::default()
        };
        write_atomic(&path, &serde_json::to_vec(&mine).unwrap()).unwrap();
        assert_eq!(load_from(&path), mine);

        fs::write(&path, "{\"fps\": 3").unwrap();
        assert_eq!(load_from(&path), Settings::default());
        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(left.len(), 1);
        assert_eq!(fs::read_to_string(&left[0]).unwrap(), "{\"fps\": 3");
        fs::remove_dir_all(dir).unwrap();
    }
}
