//! Takes the picture of every screen, and says which windows lie on them.

use std::mem::{size_of, size_of_val};

use windows::{
    Win32::{
        Devices::Display::*,
        Foundation::{HWND, LPARAM, POINT, RECT},
        Graphics::{
            Direct2D::{
                Common::{D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT},
                D2D1_BITMAP_PROPERTIES1, ID2D1Bitmap1,
            },
            Direct3D11::*,
            Dwm::*,
            Dxgi::{Common::*, *},
            Gdi::*,
        },
        System::Threading::GetCurrentProcessId,
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, Error, Interface, Result},
};

use crate::{
    geometry::{P, R, p, r},
    gfx::{Gfx, Image},
};

pub struct Display {
    pub place: R,
    pub scale: f32,
    pub monitor: HMONITOR,
    /// Missing when another graphics card draws it, or it stands on its side.
    output: Option<IDXGIOutput5>,
    /// Brightness of ordinary white while HDR is on, in scRGB.
    hdr: Option<f32>,
    device: [u16; 32],
}

impl Display {
    /// For scenes: a screen that is not there.
    pub fn staged(place: R, scale: f32) -> Self {
        Self {
            place,
            scale,
            monitor: HMONITOR::default(),
            output: None,
            hdr: None,
            device: [0; 32],
        }
    }

    /// The brightness of white can be changed at any time, and nobody is told.
    pub fn refresh(&mut self) {
        if self.hdr.is_some() {
            self.hdr = Some(white(&self.device).unwrap_or(1.));
        }
    }

    pub fn is_like(&self, o: &Self) -> bool {
        (self.place, self.scale, self.monitor, self.hdr.is_some())
            == (o.place, o.scale, o.monitor, o.hdr.is_some())
    }
}

fn of(q: RECT) -> R {
    r(
        q.left as f32,
        q.top as f32,
        (q.right - q.left) as f32,
        (q.bottom - q.top) as f32,
    )
}

pub fn displays(g: &Gfx) -> Vec<Display> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, to: LPARAM) -> BOOL {
        unsafe { (*(to.0 as *mut Vec<HMONITOR>)).push(m) };
        BOOL(1)
    }
    let mut all: Vec<HMONITOR> = vec![];
    let outputs = outputs(g).unwrap_or_default();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut all as isize));
        all.into_iter()
            .filter_map(|monitor| {
                let mut i = MONITORINFOEXW::default();
                i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
                GetMonitorInfoW(monitor, (&raw mut i).cast()).ok().ok()?;
                let (mut x, mut y) = (96, 96);
                let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
                let found = outputs.iter().find(|o| o.1.Monitor == monitor);
                let upright = found.is_some_and(|o| {
                    matches!(
                        o.1.Rotation,
                        DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED
                    )
                });
                let hdr = found
                    .is_some_and(|o| o.1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
                    .then(|| white(&i.szDevice).unwrap_or(1.));
                Some(Display {
                    place: of(i.monitorInfo.rcMonitor),
                    scale: x.max(48) as f32 / 96.,
                    monitor,
                    output: found.filter(|_| upright).map(|o| o.0.clone()),
                    hdr,
                    device: i.szDevice,
                })
            })
            .collect()
    }
}

fn outputs(g: &Gfx) -> Result<Vec<(IDXGIOutput5, DXGI_OUTPUT_DESC1)>> {
    unsafe {
        let ours = g.adapter.GetDesc()?.AdapterLuid;
        // A new factory: the old one does not know of screens that changed.
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(ours)?;
        let mut all = vec![];
        for i in 0.. {
            let Ok(o) = adapter.EnumOutputs(i) else { break };
            let d = o.cast::<IDXGIOutput6>()?.GetDesc1()?;
            all.push((o.cast()?, d));
        }
        Ok(all)
    }
}

/// How bright Windows shows ordinary white on an HDR screen; 1 is 80 nits.
fn white(device: &[u16; 32]) -> Option<f32> {
    unsafe {
        let (mut n, mut m) = (0, 0);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n, &mut m)
            .ok()
            .ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut n,
            paths.as_mut_ptr(),
            &mut m,
            modes.as_mut_ptr(),
            None,
        )
        .ok()
        .ok()?;
        paths.iter().take(n as usize).find_map(|path| {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            name.header.size = size_of_val(&name) as u32;
            name.header.adapterId = path.sourceInfo.adapterId;
            name.header.id = path.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut name.header) != 0
                || name.viewGdiDeviceName != *device
            {
                return None;
            }
            let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            level.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            level.header.size = size_of_val(&level) as u32;
            level.header.adapterId = path.targetInfo.adapterId;
            level.header.id = path.targetInfo.id;
            (DisplayConfigGetDeviceInfo(&mut level.header) == 0 && level.SDRWhiteLevel > 0)
                .then(|| level.SDRWhiteLevel as f32 / 1000.)
        })
    }
}

pub fn shoot(g: &Gfx, d: &Display) -> Result<ID2D1Bitmap1> {
    match d.output.as_ref().map(|o| duplicate(g, o, d)) {
        Some(Ok(b)) => Ok(b),
        other => {
            if std::env::var_os("BLINKCAP_TRACE").is_some() {
                crate::note(&format!("the slow way: {:?}", other.map(|r| r.err())));
            }
            g.bitmap(&blit(d.place)?)
        }
    }
}

/// The quick way: the picture never leaves the graphics card.
fn duplicate(g: &Gfx, output: &IDXGIOutput5, d: &Display) -> Result<ID2D1Bitmap1> {
    unsafe {
        let formats: &[DXGI_FORMAT] = if d.hdr.is_some() {
            &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM]
        } else {
            &[DXGI_FORMAT_B8G8R8A8_UNORM]
        };
        let dup = output.DuplicateOutput1(&g.d3d, 0, formats)?;
        let (mut info, mut got) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        // Sometimes the first one is black: nothing was presented into it yet. The next follows
        // with the next change on the screen, and if there is none soon, `shoot` takes the slow way.
        let mut wait = 100;
        let mut tries = 0;
        loop {
            dup.AcquireNextFrame(wait, &mut info, &mut got)?;
            if info.LastPresentTime != 0 {
                break;
            }
            got = None;
            dup.ReleaseFrame()?;
            tries += 1;
            if tries == 4 {
                return Err(Error::empty());
            }
            wait = 20;
        }
        let from: ID3D11Texture2D = got.ok_or_else(Error::empty)?.cast()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        from.GetDesc(&mut desc);
        if (desc.Width, desc.Height) != (d.place.w as u32, d.place.h as u32) {
            return Err(Error::empty());
        }
        desc.MiscFlags = 0;
        let half = desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        if half {
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        } else {
            desc.Usage = D3D11_USAGE_DEFAULT;
            desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            desc.CPUAccessFlags = 0;
        }
        let mut copy = None;
        g.d3d.CreateTexture2D(&desc, None, Some(&mut copy))?;
        let copy = copy.ok_or_else(Error::empty)?;
        g.ctx.CopyResource(&copy, &from);
        let _ = dup.ReleaseFrame();
        if half {
            return g.bitmap(&calm(g, &copy, desc.Width, desc.Height, d.hdr.unwrap_or(1.))?);
        }
        g.dc.CreateBitmapFromDxgiSurface(
            &copy.cast::<IDXGISurface>()?,
            Some(&D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    // The desktop has no alpha worth reading.
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.,
                dpiY: 96.,
                ..Default::default()
            }),
        )
    }
}

fn half(h: u16) -> f32 {
    let (sign, e, m) = (h >> 15, (h >> 10) & 31, (h & 1023) as f32);
    let v = match e {
        0 => m * 2f32.powi(-24),
        31 => f32::MAX,
        _ => (1. + m / 1024.) * 2f32.powi(e as i32 - 15),
    };
    if sign == 1 { -v } else { v }
}

/// HDR to ordinary colours: ordinary white stays white, what is brighter is cut.
fn calm(g: &Gfx, t: &ID3D11Texture2D, w: u32, h: u32, white: f32) -> Result<Image> {
    let table: Vec<u8> = (0..=u16::MAX)
        .map(|i| {
            let v = (half(i) / white).clamp(0., 1.);
            let s = if v <= 0.0031308 {
                v * 12.92
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            };
            (s * 255. + 0.5) as u8
        })
        .collect();
    unsafe {
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        g.ctx.Map(t, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let line = std::slice::from_raw_parts(
                map.pData.cast::<u8>().add(y * map.RowPitch as usize).cast::<[u16; 4]>(),
                w as usize,
            );
            for c in line {
                let at = |i: usize| table[c[i] as usize];
                bgra.extend_from_slice(&[at(2), at(1), at(0), 255]);
            }
        }
        g.ctx.Unmap(t, 0);
        Ok(Image { w, h, bgra })
    }
}

/// A picture in memory that GDI can draw on.
struct Sheet {
    dc: HDC,
    map: HBITMAP,
    was: HGDIOBJ,
    bits: *mut u8,
    size: usize,
}

impl Sheet {
    fn new(w: i32, h: i32) -> Result<Self> {
        unsafe {
            let i = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let map = CreateDIBSection(None, &i, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let was = SelectObject(dc, map.into());
            Ok(Self {
                dc,
                map,
                was,
                bits: bits.cast(),
                size: (w * h * 4) as usize,
            })
        }
    }
    fn bytes(&mut self) -> &mut [u8] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.size)
        }
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.was);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.map.into());
        }
    }
}

/// The slow way, which works on every screen.
pub fn blit(q: R) -> Result<Image> {
    let (w, h) = (q.w as i32, q.h as i32);
    let mut sheet = Sheet::new(w, h)?;
    unsafe {
        let screen = GetDC(None);
        let done = BitBlt(
            sheet.dc,
            0,
            0,
            w,
            h,
            Some(screen),
            q.x as i32,
            q.y as i32,
            SRCCOPY,
        );
        ReleaseDC(None, screen);
        done?;
    }
    let mut bgra = sheet.bytes().to_vec();
    bgra.chunks_exact_mut(4).for_each(|c| c[3] = 255);
    Ok(Image {
        w: w as u32,
        h: h as u32,
        bgra,
    })
}

/// The mouse pointer as it was when the screen froze.
pub struct Pointer {
    icon: HICON,
    at: P,
}

impl Pointer {
    pub fn now() -> Option<Self> {
        unsafe {
            let mut i = CURSORINFO {
                cbSize: size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            GetCursorInfo(&mut i).ok()?;
            if i.flags != CURSOR_SHOWING {
                return None;
            }
            let icon = CopyIcon(HICON(i.hCursor.0)).ok()?;
            let mut about = ICONINFO::default();
            GetIconInfo(icon, &mut about).ok()?;
            let _ = DeleteObject(about.hbmMask.into());
            let _ = DeleteObject(about.hbmColor.into());
            Some(Self {
                icon,
                at: p(
                    (i.ptScreenPos.x - about.xHotspot as i32) as f32,
                    (i.ptScreenPos.y - about.yHotspot as i32) as f32,
                ),
            })
        }
    }

    /// Draws it on a picture whose corner is at `corner` of the desktop.
    pub fn draw(&self, on: &mut Image, corner: P) -> Result<()> {
        let mut sheet = Sheet::new(on.w as i32, on.h as i32)?;
        sheet.bytes().copy_from_slice(&on.bgra);
        unsafe {
            DrawIconEx(
                sheet.dc,
                (self.at.x - corner.x) as i32,
                (self.at.y - corner.y) as i32,
                self.icon,
                0,
                0,
                0,
                None,
                DI_NORMAL,
            )?;
        }
        for (to, from) in on.bgra.chunks_exact_mut(4).zip(sheet.bytes().chunks_exact(4)) {
            // GDI spoils the alpha of what it touches.
            if to[..3] != from[..3] {
                to[..3].copy_from_slice(&from[..3]);
                to[3] = 255;
            }
        }
        Ok(())
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        let _ = unsafe { DestroyIcon(self.icon) };
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Win {
    pub handle: isize,
    pub place: R,
    pub radius: f32,
    pub name: String,
}

/// The windows that can be seen, the topmost first.
pub fn windows() -> Vec<Win> {
    unsafe extern "system" fn each(h: HWND, to: LPARAM) -> BOOL {
        if let Some(w) = look(h) {
            unsafe { (*(to.0 as *mut Vec<Win>)).push(w) };
        }
        BOOL(1)
    }
    let mut all = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
    }
    all
}

fn look(h: HWND) -> Option<Win> {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return None;
        }
        let mut whose = 0;
        GetWindowThreadProcessId(h, Some(&mut whose));
        let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
        if whose == GetCurrentProcessId() && !ex.contains(WS_EX_APPWINDOW) {
            return None;
        }
        // Clicks go through it, so it is only decoration.
        if ex.contains(WS_EX_TRANSPARENT) {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return None;
        }
        let mut text = [0u16; 256];
        let n = GetClassNameW(h, &mut text) as usize;
        let class = String::from_utf16_lossy(&text[..n]);
        if matches!(class.as_str(), "Progman" | "WorkerW") {
            return None;
        }
        let mut q = RECT::default();
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut q).cast(),
            size_of::<RECT>() as u32,
        )
        .or_else(|_| GetWindowRect(h, &mut q))
        .ok()?;
        let place = of(q);
        if place.w < 12. || place.h < 12. {
            return None;
        }
        let n = GetWindowTextW(h, &mut text) as usize;
        let name = String::from_utf16_lossy(&text[..n]);
        let name = match class.as_str() {
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" => "Taskbar".to_owned(),
            _ => name.trim().to_owned(),
        };
        // Invisible helpers cover whole screens and have no name.
        if name.is_empty() && ex.contains(WS_EX_LAYERED) {
            return None;
        }
        let mut corner = 0i32;
        let _ = DwmGetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw mut corner).cast(),
            size_of::<i32>() as u32,
        );
        let style = WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32);
        let scale = crate::win::scale_of(h);
        let radius = match DWM_WINDOW_CORNER_PREFERENCE(corner) {
            DWMWCP_DONOTROUND => 0.,
            DWMWCP_ROUNDSMALL => 4.,
            DWMWCP_ROUND => 8.,
            _ if IsZoomed(h).as_bool() || !style.contains(WS_CAPTION) => 0.,
            _ => 8.,
        };
        Some(Win {
            handle: h.0 as isize,
            place,
            radius: radius * scale,
            name,
        })
    }
}

/// Sets the pointer a pixel aside, for choosing exactly with the arrow keys.
pub fn nudge(by: P) {
    let mut q = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut q);
        let _ = SetCursorPos(q.x + by.x as i32, q.y + by.y as i32);
    }
}
