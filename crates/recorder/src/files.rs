//! Files: the growing film in the work folder, the finished one at its place, and what a crash left.

use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, MOVEFILE_COPY_ALLOWED, MoveFileExW,
};
use windows::core::HSTRING;

use crate::mp4::defragment;
use crate::system::explain;

/// Ends of the names of files that are not finished.
const GROWING: &str = ".recording.mp4";
const SAVING: &str = ".saving.mp4";
/// Room to leave on a disk.
const SPARE: u64 = 64 << 20;

/// A file smaller than this that cannot be read has only a beginning and no fragment.
const LEAST_FILM: u64 = 8 << 10;

/// Bytes this user may still write there. None if Windows does not know.
pub fn free_space(folder: &Path) -> Option<u64> {
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Name for the growing film. It carries the final name, so that a crash does not lose it.
pub fn growing(work_dir: &Path, file: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .unwrap_or("Recording".as_ref())
        .to_string_lossy()
        .into_owned();
    numbered(|number| work_dir.join(format!("{stem}{number}{GROWING}")))
        .find(|path| !path.exists())
        .unwrap_or_else(|| work_dir.join(format!("{stem}{GROWING}")))
}

/// "", " (2)", " (3)" and so on.
fn numbered(name: impl Fn(&str) -> PathBuf) -> impl Iterator<Item = PathBuf> {
    (1..10_000).map(move |number| {
        if number == 1 {
            name("")
        } else {
            name(&format!(" ({number})"))
        }
    })
}

/// Keeps a file from being taken for a left-over while it is not open elsewhere.
pub fn hold(path: &Path) -> Option<File> {
    File::open(path).ok()
}

/// Moves without ever replacing a file; returns where it ended up.
fn move_new(from: &Path, to: &Path) -> Result<PathBuf, String> {
    let folder = to.parent().unwrap_or(Path::new(""));
    let stem = to.file_stem().unwrap_or_default().to_string_lossy();
    for path in numbered(|number| folder.join(format!("{stem}{number}.mp4"))) {
        if path.exists() {
            continue;
        }
        match unsafe {
            MoveFileExW(
                &HSTRING::from(from),
                &HSTRING::from(path.as_path()),
                MOVEFILE_COPY_ALLOWED,
            )
        } {
            Ok(()) => return Ok(path),
            // Someone else was quicker with this name.
            Err(_) if path.exists() => {}
            Err(error) => return Err(explain("The recording cannot be put in its folder")(error)),
        }
    }
    Err("There are too many files with this name".into())
}

pub enum Saved {
    Normal(PathBuf),
    /// Still in fragments, with the reason. Most players open it, some editors do not.
    Fragments(PathBuf, String),
    /// Nothing was recorded.
    Empty,
}

/// Makes the finished film out of the growing one and removes that. On an error the growing
/// film stays where it is.
pub fn save(growing: &Path, file: &Path) -> Result<Saved, String> {
    let folder = file.parent().unwrap_or(Path::new(""));
    let made =
        fs::create_dir_all(folder).map_err(|error| format!("The folder cannot be made: {error}"));
    let size = fs::metadata(growing).map(|about| about.len()).unwrap_or(0);
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let half = folder.join(format!("{stem}{SAVING}"));
    made?;
    let why = if free_space(folder).is_some_and(|free| free < size + SPARE) {
        "there is not enough room on the disk".to_string()
    } else {
        let _ = fs::remove_file(&half);
        match defragment(growing, &half) {
            Ok(0) => {
                let _ = fs::remove_file(&half);
                return Ok(Saved::Empty);
            }
            Ok(_) => {
                let path = move_new(&half, file)?;
                let _ = fs::remove_file(growing);
                return Ok(Saved::Normal(path));
            }
            Err(error) => {
                let _ = fs::remove_file(&half);
                if size < LEAST_FILM {
                    return Ok(Saved::Empty);
                }
                error.to_string()
            }
        }
    };
    move_new(growing, file).map(|path| Saved::Fragments(path, why))
}

/// Turns recordings that a crash left in `work_dir` into normal MP4 files in `into` and returns
/// them. Files that a running recorder still uses are skipped. May take a while for long ones.
pub fn recover(work_dir: &Path, into: &Path) -> Vec<PathBuf> {
    let Ok(files) = fs::read_dir(work_dir) else {
        return Vec::new();
    };
    let left = files
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter_map(|path| {
            Some((
                path.file_name()?
                    .to_str()?
                    .strip_suffix(GROWING)?
                    .to_owned(),
                path,
            ))
        });
    let mut saved = Vec::new();
    for (stem, path) in left {
        // Opens only if nobody else has it open.
        if OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path)
            .is_err()
        {
            continue;
        }
        // The crash may have come while the film was being saved.
        let _ = fs::remove_file(into.join(format!("{stem}{SAVING}")));
        match save(&path, &into.join(format!("{stem}.mp4"))) {
            Ok(Saved::Normal(path) | Saved::Fragments(path, _)) => saved.push(path),
            Ok(Saved::Empty) => drop(fs::remove_file(&path)),
            Err(_) => {}
        }
    }
    saved
}
