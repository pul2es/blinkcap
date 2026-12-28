//! Names of pictures and videos.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::settings::Format;

/// The local time.
pub fn now() -> SYSTEMTIME {
    // SAFETY: the call only returns a value.
    unsafe { GetLocalTime() }
}

/// "Blinkcap-2026-12-29-14-07-31": sorts by time, and has no spaces or colons, which some programs
/// for cutting video cannot open.
pub fn stem_now() -> String {
    stem(&now())
}

/// "Blinkcap-2026-12-29-14-07-31.png"
pub fn picture_name(now: &SYSTEMTIME, format: Format) -> String {
    format!("{}.{}", stem(now), format.extension())
}

/// Makes the folder and a new, empty file in it. If the name is taken, " (2)" and so on follows;
/// a file that is there is never touched.
pub fn new_file(dir: &Path, stem: &str, ext: &str) -> io::Result<(PathBuf, File)> {
    fs::create_dir_all(dir)?;
    let mut number = 1;
    loop {
        let name = match number {
            1 => format!("{stem}.{ext}"),
            _ => format!("{stem} ({number}).{ext}"),
        };
        let path = dir.join(name);
        // Reading too, since a writer of MP4 goes back to what it has written.
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(error),
        }
    }
}

fn stem(now: &SYSTEMTIME) -> String {
    format!("Blinkcap-{}", stamp(now))
}

pub(crate) fn stamp(t: &SYSTEMTIME) -> String {
    format!(
        "{:04}-{:02}-{:02}-{:02}-{:02}-{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = std::env::temp_dir().join(format!("blinkcap-files-{}", std::process::id()));
        let time = SYSTEMTIME {
            wYear: 2026,
            wMonth: 2,
            wDay: 3,
            wHour: 4,
            wMinute: 5,
            wSecond: 6,
            ..Default::default()
        };
        let name = picture_name(&time, Format::Jpeg);
        assert_eq!(name, "Blinkcap-2026-02-03-04-05-06.jpg");

        let names: Vec<_> = (0..3)
            .map(|_| new_file(&dir, "a", "png").unwrap().0)
            .collect();
        assert_eq!(
            names,
            ["a.png", "a (2).png", "a (3).png"].map(|n| dir.join(n))
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
