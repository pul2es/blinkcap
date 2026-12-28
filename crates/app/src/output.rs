//! Where pictures go: the clipboard and files. A thread of its own does it, in
//! the order in which things were asked for.

use std::{
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};

use blinkcap_system::{files, settings::Format};
use windows::{
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
        Graphics::{Gdi::BITMAPINFOHEADER, Imaging::*},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                StructuredStorage::CreateStreamOnHGlobal,
                STATFLAG_NONAME, STREAM_SEEK_SET,
            },
            DataExchange::*,
            Memory::*,
            Ole::{CF_DIB, CF_UNICODETEXT},
            Threading::{CreateEventW, INFINITE, SetEvent},
        },
        UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
        },
    },
    core::{Error, w},
};
use windows_core::PCWSTR;

use crate::{gfx::Image, win};

pub enum Job {
    Copy {
        picture: Image,
        /// Marks may still come over it: it must not stay in the clipboard history.
        passing: bool,
    },
    Save {
        picture: Image,
        copy: bool,
        dir: PathBuf,
        format: Format,
        /// To tell whose file it is.
        number: u64,
    },
}

pub enum Told {
    CopyFailed(String),
    Saved { number: u64, file: PathBuf },
    SaveFailed { why: String, copied: bool },
}

/// How many are not done yet.
static OPEN: AtomicUsize = AtomicUsize::new(0);

/// Waits for them, but not for ever.
pub fn settle(limit: Duration) {
    let since = Instant::now();
    while OPEN.load(Ordering::SeqCst) > 0 && since.elapsed() < limit {
        thread::sleep(Duration::from_millis(5));
    }
}

/// Set when there is a job.
#[derive(Clone, Copy)]
struct Flag(isize);

impl Flag {
    fn handle(self) -> HANDLE {
        HANDLE(self.0 as *mut _)
    }
    fn raise(self) {
        let _ = unsafe { SetEvent(self.handle()) };
    }
}

pub struct Outputs {
    flag: Flag,
    jobs: Option<Sender<Job>>,
    pub told: Receiver<Told>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Outputs {
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let (jobs, get) = channel::<Job>();
        let (tell, told) = channel();
        let flag = Flag(
            unsafe { CreateEventW(None, false, false, None) }.map_or(0, |h| h.0 as isize),
        );
        let thread = thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            // The clipboard wants an owner.
            let owner = win::make(win::Sort::Alone, w!("Blinkcap clipboard")).ok();
            while let Some(job) = wait(&get, flag) {
                let say = |t| {
                    let _ = tell.send(t);
                    wake();
                };
                match job {
                    Job::Copy { picture, passing } => {
                        if let Err(e) = copy(owner, &picture, None, passing) {
                            say(Told::CopyFailed(e));
                        }
                    }
                    Job::Save {
                        picture,
                        copy: also,
                        dir,
                        format,
                        number,
                    } => {
                        let png = png(&picture);
                        let done = if also {
                            copy(owner, &picture, Some(&png), false)
                        } else {
                            Ok(())
                        };
                        let copied = also && done.is_ok();
                        let bytes = match format {
                            Format::Png => Ok(png),
                            Format::Jpeg => jpeg(&picture).map_err(|e| e.message()),
                        };
                        if let Err(e) = done {
                            say(Told::CopyFailed(e));
                        }
                        say(match bytes.and_then(|b| save(&dir, format, &b)) {
                            Ok(file) => Told::Saved { number, file },
                            Err(why) => Told::SaveFailed { why, copied },
                        });
                    }
                }
                OPEN.fetch_sub(1, Ordering::SeqCst);
            }
        });
        Self {
            flag,
            jobs: Some(jobs),
            told,
            thread: Some(thread),
        }
    }

    pub fn ask(&self, job: Job) {
        if let Some(j) = &self.jobs {
            OPEN.fetch_add(1, Ordering::SeqCst);
            let _ = j.send(job);
            self.flag.raise();
        }
    }

    /// Waits for what was asked for.
    pub fn finish(&mut self) {
        self.jobs = None;
        self.flag.raise();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The next job. Meanwhile the window of this thread answers: other programs tell the owner of the
/// clipboard when they empty it, and would hang otherwise.
fn wait(get: &Receiver<Job>, flag: Flag) -> Option<Job> {
    loop {
        match get.try_recv() {
            Ok(job) => return Some(job),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => {}
        }
        unsafe {
            MsgWaitForMultipleObjects(Some(&[flag.handle()]), false, INFINITE, QS_ALLINPUT);
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
        }
        while win::next().is_some() {}
    }
}

fn save(dir: &Path, format: Format, bytes: &[u8]) -> Result<PathBuf, String> {
    let make = || {
        let (path, mut file) = files::new_file(dir, &files::stem_now(), format.extension())?;
        if let Err(e) = file.write_all(bytes) {
            drop(file);
            // Half a picture is of no use.
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        Ok(path)
    };
    make().map_err(|e: std::io::Error| e.to_string())
}

/// Straight colours without the alpha if there is none.
pub fn png(i: &Image) -> Vec<u8> {
    let clear = i.bgra.chunks_exact(4).any(|c| c[3] != 255);
    let pixels: Vec<u8> = if clear {
        i.bgra
            .chunks_exact(4)
            .flat_map(|c| {
                let a = u32::from(c[3]).max(1);
                let s = |v: u8| (u32::from(v) * 255 / a).min(255) as u8;
                [s(c[2]), s(c[1]), s(c[0]), c[3]]
            })
            .collect()
    } else {
        i.bgra
            .chunks_exact(4)
            .flat_map(|c| [c[2], c[1], c[0]])
            .collect()
    };
    let mut out = vec![];
    let mut e = png::Encoder::new(&mut out, i.w, i.h);
    e.set_color(if clear {
        png::ColorType::Rgba
    } else {
        png::ColorType::Rgb
    });
    e.set_compression(png::Compression::Fast);
    e.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let _ = e
        .write_header()
        .and_then(|mut w| w.write_image_data(&pixels));
    out
}

/// Blue, green, red; what is clear becomes white.
fn on_white(i: &Image) -> impl Iterator<Item = [u8; 3]> {
    i.bgra
        .chunks_exact(4)
        .map(|c| [c[0], c[1], c[2]].map(|v| v.saturating_add(255 - c[3])))
}

fn jpeg(i: &Image) -> Result<Vec<u8>, Error> {
    unsafe {
        let f: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        let e = f.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
        e.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let (mut frame, mut bag) = (None, None);
        e.CreateNewFrame(&mut frame, &mut bag)?;
        let frame = frame.ok_or_else(Error::empty)?;
        if let Some(b) = &bag {
            use windows::Win32::System::{
                Com::StructuredStorage::PROPBAG2, Variant::VARIANT,
            };
            let mut name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let option = PROPBAG2 {
                pstrName: windows::core::PWSTR(name.as_mut_ptr()),
                ..Default::default()
            };
            let _ = b.Write(1, &option, &VARIANT::from(0.92f32));
        }
        frame.Initialize(bag.as_ref())?;
        frame.SetSize(i.w, i.h)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format)?;
        let line = (i.w * 3).div_ceil(4) * 4;
        let mut all = Vec::with_capacity((line * i.h) as usize);
        let mut pixels = on_white(i);
        for _ in 0..i.h {
            for c in pixels.by_ref().take(i.w as usize) {
                all.extend_from_slice(&c);
            }
            all.resize(all.len().next_multiple_of(4), 0);
        }
        frame.WritePixels(i.h, line, &all)?;
        frame.Commit()?;
        e.Commit()?;
        let mut about = Default::default();
        stream.Stat(&mut about, STATFLAG_NONAME)?;
        let mut out = vec![0; about.cbSize as usize];
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut n = 0;
        stream
            .Read(out.as_mut_ptr().cast(), out.len() as u32, Some(&mut n))
            .ok()?;
        out.truncate(n as usize);
        Ok(out)
    }
}

/// Cuts the corners as round as those of the window that was taken.
pub fn round_corners(i: &mut Image, radius: f32) {
    let n = radius.ceil() as u32;
    if i.w < 2 * n || i.h < 2 * n {
        return;
    }
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (radius - x as f32 - 0.5, radius - y as f32 - 0.5);
            let seen = (radius - dx.max(0.).hypot(dy.max(0.)) + 0.5).clamp(0., 1.);
            if seen < 1. {
                for (px, py) in [
                    (x, y),
                    (i.w - 1 - x, y),
                    (x, i.h - 1 - y),
                    (i.w - 1 - x, i.h - 1 - y),
                ] {
                    let at = ((py * i.w + px) * 4) as usize;
                    for v in &mut i.bgra[at..at + 4] {
                        *v = (f32::from(*v) * seen) as u8;
                    }
                }
            }
        }
    }
}

struct Clipboard;

impl Clipboard {
    /// Another program can hold it for a moment.
    fn open(owner: Option<HWND>) -> Result<Self, String> {
        let mut why = String::new();
        for i in 0..12 {
            match unsafe { OpenClipboard(owner) } {
                Ok(()) => return Ok(Self),
                Err(e) => why = e.message(),
            }
            thread::sleep(std::time::Duration::from_millis(10 + 10 * i));
        }
        Err(why)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

fn put(format: u32, bytes: &[u8]) -> Result<(), String> {
    unsafe {
        let m = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.message())?;
        let to = GlobalLock(m);
        if to.is_null() {
            let _ = GlobalFree(Some(m));
            return Err("there is not enough memory".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to.cast(), bytes.len());
        let _ = GlobalUnlock(m);
        if let Err(e) = SetClipboardData(format, Some(HANDLE(m.0))) {
            let _ = GlobalFree(Some(m));
            return Err(e.message());
        }
        Ok(())
    }
}

fn copy(owner: Option<HWND>, i: &Image, ready: Option<&[u8]>, passing: bool) -> Result<(), String> {
    // For trying the app without taking what the user has copied.
    if cfg!(debug_assertions) && std::env::var_os("BLINKCAP_NO_CLIPBOARD").is_some() {
        return Ok(());
    }
    // All is made before the clipboard is taken from other programs.
    let made;
    let png_bytes = match ready {
        Some(b) => b,
        None => {
            made = png(i);
            &made
        }
    };
    let head = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: i.w as i32,
        biHeight: i.h as i32,
        biPlanes: 1,
        biBitCount: 32,
        biSizeImage: i.w * i.h * 4,
        ..Default::default()
    };
    let mut dib = Vec::with_capacity(40 + i.bgra.len());
    dib.extend_from_slice(unsafe {
        std::slice::from_raw_parts((&raw const head).cast::<u8>(), size_of_val(&head))
    });
    let flat: Vec<u8> = on_white(i).flat_map(|c| [c[0], c[1], c[2], 255]).collect();
    for line in flat.chunks_exact(i.w as usize * 4).rev() {
        dib.extend_from_slice(line);
    }
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let _held = Clipboard::open(owner)?;
    unsafe { EmptyClipboard() }.map_err(|e| e.message())?;
    put(png_format, png_bytes)?;
    put(CF_DIB.0.into(), &dib)?;
    // Never to other computers. Older Windows does not know the words and takes no notice.
    let no = 0u32.to_ne_bytes();
    let named = |name| unsafe { RegisterClipboardFormatW(name) };
    let _ = put(named(w!("CanUploadToCloudClipboard")), &no);
    if passing {
        let _ = put(named(w!("CanIncludeInClipboardHistory")), &no);
    }
    Ok(())
}

pub fn clipboard_text() -> Option<String> {
    let _held = Clipboard::open(None).ok()?;
    unsafe {
        let h = GetClipboardData(CF_UNICODETEXT.0.into()).ok()?;
        let m = HGLOBAL(h.0);
        let p = GlobalLock(m).cast::<u16>();
        if p.is_null() {
            return None;
        }
        let s = PCWSTR(p).to_string().ok();
        let _ = GlobalUnlock(m);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_are_clear_and_sides_are_not() {
        let mut i = Image {
            w: 40,
            h: 30,
            bgra: vec![200; 40 * 30 * 4],
        };
        i.bgra.chunks_exact_mut(4).for_each(|c| c[3] = 255);
        round_corners(&mut i, 8.);
        assert_eq!(i.bgra[3], 0);
        assert_eq!(i.bgra[(29 * 40 + 39) * 4 + 3], 0);
        assert_eq!(i.bgra[20 * 4 + 3], 255);
        assert_eq!(on_white(&i).next(), Some([255; 3]));
        assert!(png(&i).starts_with(b"\x89PNG"));
    }
}
