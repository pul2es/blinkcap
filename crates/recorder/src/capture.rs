//! Pictures of a monitor or a window from Windows.Graphics.Capture.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
    GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO,
    MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindow};
use windows::core::{Interface, Result, factory};

use crate::gpu::Gpu;
use crate::system::Signal;
use crate::{Rect, Target};

/// One picture waits for its moment, one comes after it, one is being used, one is being drawn.
const BUFFERS: i32 = 4;

/// What is recorded, found once at the start.
#[derive(Clone, Copy)]
pub enum Subject {
    Monitor {
        monitor: HMONITOR,
        part: Option<Rect>,
    },
    Window(HWND),
}

// Handles of monitors and windows are plain numbers valid on every thread.
unsafe impl Send for Subject {}

impl Subject {
    pub fn find(target: Target) -> std::result::Result<Self, String> {
        match target {
            Target::Monitor { handle } => {
                let monitor = HMONITOR(handle as _);
                monitor_rect(monitor).ok_or("This screen is not connected any more")?;
                Ok(Self::Monitor {
                    monitor,
                    part: None,
                })
            }
            Target::Region { rect } => {
                let monitor = unsafe { MonitorFromRect(&rect.into(), MONITOR_DEFAULTTONULL) };
                let whole = monitor_rect(monitor).ok_or("The chosen area is not on any screen")?;
                let part = rect
                    .common(&whole)
                    .filter(|part| part.width() >= 2 && part.height() >= 2);
                let part = part.ok_or("The chosen area is too small")?;
                let part = Rect {
                    left: part.left - whole.left,
                    top: part.top - whole.top,
                    right: part.right - whole.left,
                    bottom: part.bottom - whole.top,
                };
                Ok(Self::Monitor {
                    monitor,
                    part: Some(part),
                })
            }
            Target::Window { handle } => {
                let window = HWND(handle as _);
                if !unsafe { IsWindow(Some(window)) }.as_bool() {
                    Err("The window is closed".into())
                } else if unsafe { IsIconic(window) }.as_bool() {
                    Err("The window is minimised. Restore it first".into())
                } else {
                    Ok(Self::Window(window))
                }
            }
        }
    }

    pub fn is_there(&self) -> bool {
        match self {
            Self::Monitor { monitor, .. } => monitor_rect(*monitor).is_some(),
            Self::Window(window) => unsafe { IsWindow(Some(*window)) }.as_bool(),
        }
    }

    pub fn gone(&self) -> &'static str {
        match self {
            Self::Monitor { .. } => {
                "The screen was disconnected or changed, so the recording ended there."
            }
            Self::Window(_) => "The window was closed, so the recording ended there.",
        }
    }

    pub fn monitor(&self) -> HMONITOR {
        match self {
            Self::Monitor { monitor, .. } => *monitor,
            Self::Window(window) => unsafe { MonitorFromWindow(*window, MONITOR_DEFAULTTONEAREST) },
        }
    }

    /// The part of a captured picture that is wanted. None if a change of the resolution has put
    /// it outside: other parts of the screen are nobody's business.
    pub fn part(&self, (width, height): (i32, i32)) -> Option<Rect> {
        let whole = Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let part = match self {
            Self::Monitor {
                part: Some(part), ..
            } => part.common(&whole)?,
            _ => whole,
        };
        (part.width() >= 2 && part.height() >= 2).then_some(part)
    }

    fn item(&self) -> Result<GraphicsCaptureItem> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        match self {
            Self::Monitor { monitor, .. } => unsafe { interop.CreateForMonitor(*monitor) },
            Self::Window(window) => unsafe { interop.CreateForWindow(*window) },
        }
    }
}

fn monitor_rect(monitor: HMONITOR) -> Option<Rect> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(monitor, &mut info) }
        .as_bool()
        .then(|| info.rcMonitor.into())
}

pub struct Picture {
    /// When Windows composed it, on the QPC clock.
    time: i64,
    pub size: (i32, i32),
    frame: Direct3D11CaptureFrame,
}

impl Picture {
    pub fn texture(&self) -> Result<ID3D11Texture2D> {
        unsafe {
            self.frame
                .Surface()?
                .cast::<IDirect3DDxgiInterfaceAccess>()?
                .GetInterface()
        }
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        // Gives the buffer back at once.
        let _ = self.frame.Close();
    }
}

/// Where pictures wait for the moment of the film they belong to.
#[derive(Default)]
struct Inbox {
    pictures: Mutex<Vec<Picture>>,
    /// Real time of the next moment of the film.
    wanted: AtomicI64,
    closed: AtomicBool,
    arrived: AtomicU32,
}

impl Inbox {
    fn pictures(&self) -> MutexGuard<'_, Vec<Picture>> {
        self.pictures.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps the last picture before the wanted moment and the last one after it.
    fn put(&self, picture: Picture) {
        let wanted = self.wanted.load(Ordering::Acquire);
        let mut pictures = self.pictures();
        let early = picture.time <= wanted;
        pictures.retain(|old| (old.time <= wanted) != early);
        pictures.push(picture);
    }
}

/// The device object of WinRT is agile, the windows crate only does not say so.
struct Shareable(IDirect3DDevice);

unsafe impl Send for Shareable {}

impl Shareable {
    fn get(&self) -> &IDirect3DDevice {
        &self.0
    }
}

pub struct Capture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    item: GraphicsCaptureItem,
    tokens: (i64, i64),
    inbox: Arc<Inbox>,
    pub size: (i32, i32),
}

impl Capture {
    /// `interval` is the time between two pictures of the film; `wake` is set when something happens
    /// that cannot wait: the first picture, or the end of the window.
    pub fn new(
        gpu: &Gpu,
        subject: &Subject,
        pointer: bool,
        hdr: bool,
        interval: i64,
        wake: Arc<Signal>,
    ) -> Result<Self> {
        let device: IDXGIDevice = gpu.device.cast()?;
        let device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device)? }.cast()?;
        let format = if hdr {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };
        let item = subject.item()?;
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, format, BUFFERS, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        session.SetIsCursorCaptureEnabled(pointer)?;
        // Both are refinements that older versions of Windows do not have.
        let _ = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
            .and_then(|answer| answer.join())
            .and_then(|_| session.SetIsBorderRequired(false));
        let _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan {
            Duration: interval / 4,
        });

        let inbox = Arc::new(Inbox::default());
        inbox.wanted.store(i64::MAX, Ordering::Release);
        let arrived = pool.FrameArrived(&{
            let (inbox, wake) = (inbox.clone(), wake.clone());
            let pool_size = Mutex::new(size);
            let device = Shareable(device);
            TypedEventHandler::<Direct3D11CaptureFramePool, _>::new(move |pool, _| {
                let Some(pool) = pool.as_ref() else {
                    return Ok(());
                };
                // Nothing to fetch is an error here, but only means that it was fetched before.
                let Ok(frame) = pool.TryGetNextFrame() else {
                    return Ok(());
                };
                let content = frame.ContentSize()?;
                let mut size = pool_size.lock().unwrap_or_else(PoisonError::into_inner);
                // A window that grew is cut off in this picture; the next ones get room.
                let shown = (
                    content.Width.min(size.Width),
                    content.Height.min(size.Height),
                );
                let picture = Picture {
                    time: frame.SystemRelativeTime()?.Duration,
                    size: shown,
                    frame,
                };
                if content != *size && content.Width > 0 && content.Height > 0 {
                    pool.Recreate(device.get(), format, BUFFERS, SizeInt32 { ..content })?;
                    *size = content;
                }
                if shown.0 > 0 && shown.1 > 0 {
                    inbox.put(picture);
                    if inbox.arrived.fetch_add(1, Ordering::AcqRel) == 0 {
                        wake.set();
                    }
                }
                Ok(())
            })
        })?;
        let closed = item.Closed(&{
            let inbox = inbox.clone();
            TypedEventHandler::new(move |_, _| {
                inbox.closed.store(true, Ordering::Release);
                wake.set();
                Ok(())
            })
        })?;
        session.StartCapture()?;
        Ok(Self {
            pool,
            session,
            item,
            tokens: (arrived, closed),
            inbox,
            size: (size.Width, size.Height),
        })
    }

    /// The newest picture that was on the screen at `time`, if there is one not seen yet.
    pub fn take(&self, time: i64) -> Option<Picture> {
        let mut pictures = self.inbox.pictures();
        let best = (0..pictures.len())
            .filter(|&at| pictures[at].time <= time)
            .max_by_key(|&at| pictures[at].time)?;
        let picture = pictures.swap_remove(best);
        pictures.retain(|other| other.time > picture.time);
        Some(picture)
    }

    /// Tells which moment comes next, so that the right pictures are kept.
    pub fn want(&self, time: i64) {
        self.inbox.wanted.store(time, Ordering::Release);
    }

    pub fn has_begun(&self) -> bool {
        self.inbox.arrived.load(Ordering::Acquire) > 0
    }

    pub fn is_closed(&self) -> bool {
        self.inbox.closed.load(Ordering::Acquire)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.pool.RemoveFrameArrived(self.tokens.0);
        let _ = self.item.RemoveClosed(self.tokens.1);
        let _ = self.session.Close();
        let _ = self.pool.Close();
        // The handler may outlive us for a moment; the pictures must not.
        self.inbox.pictures().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_never_becomes_the_whole_screen() {
        let part = Rect {
            left: 2000,
            top: 100,
            right: 2400,
            bottom: 1200,
        };
        let subject = Subject::Monitor {
            monitor: HMONITOR::default(),
            part: Some(part),
        };
        assert_eq!(subject.part((2560, 1440)), Some(part));
        let cut = Rect {
            bottom: 1000,
            ..part
        };
        assert_eq!(subject.part((2560, 1000)), Some(cut));
        assert_eq!(subject.part((1920, 1080)), None);
        assert_eq!(subject.part((2001, 1080)), None);
    }
}
