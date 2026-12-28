//! Where Blinkcap keeps its files. None of the folders has to exist yet.

use std::env;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::GUID;

const NAME: &str = "Blinkcap";

/// `%LOCALAPPDATA%\Blinkcap`. `BLINKCAP_DATA` names another folder, for tests.
pub fn data_dir() -> PathBuf {
    let folder = |name| env::var_os(name).filter(|value| !value.is_empty());
    if let Some(data) = folder("BLINKCAP_DATA") {
        return std::path::absolute(&data).unwrap_or_else(|_| data.into());
    }
    // Windows always sets it. The temporary folder can be written to in any case.
    folder("LOCALAPPDATA")
        .map_or_else(env::temp_dir, PathBuf::from)
        .join(NAME)
}

/// For recordings that are not finished.
pub fn work_dir() -> PathBuf {
    data_dir().join("work")
}

pub fn crash_file() -> PathBuf {
    data_dir().join("crash.txt")
}

pub fn default_pictures() -> PathBuf {
    known(&FOLDERID_Pictures, "Pictures").join(NAME)
}

pub fn default_videos() -> PathBuf {
    known(&FOLDERID_Videos, "Videos").join(NAME)
}

/// The user may have moved the folder, so Windows is asked.
fn known(id: &GUID, usual: &str) -> PathBuf {
    // SAFETY: the text is read before it is freed, and it is freed once.
    let known = unsafe {
        SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)
            .ok()
            .and_then(|text| {
                let folder = text.to_string().ok();
                CoTaskMemFree(Some(text.as_ptr().cast()));
                folder
            })
    };
    known.map_or_else(
        || {
            env::var_os("USERPROFILE")
                .map_or_else(env::temp_dir, |home| Path::new(&home).join(usual))
        },
        PathBuf::from,
    )
}
