//! Direct3D, Direct2D, DirectWrite and DirectComposition, made once for the
//! thread of the interface.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use windows::{
    Win32::{
        Foundation::{HMODULE, HWND},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::*,
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
        System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
    },
    core::{BOOL, Interface, Result, w},
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{
    geometry::{P, R},
    theme::Rgba,
};

macro_rules! icons {
    ($($name:literal)*) => { &[$(($name, include_str!(concat!("../assets/icons/", $name, ".svg")))),*] };
}
const ICONS: &[(&str, &str)] = icons![
    "camera" "video-camera" "monitor" "gear-six" "x" "arrow-up-right" "square" "pencil-simple"
    "text-t" "drop-half" "arrow-counter-clockwise" "check" "copy" "folder-open" "speaker-high"
    "speaker-slash" "microphone-slash" "power" "caret-down"
    "record-fill" "play-fill" "pause-fill" "speaker-high-fill" "microphone-fill" "trash-fill"
];
const GLYPH: &str = include_str!("../assets/tray.svg");

pub struct Gfx {
    pub d3d: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub adapter: IDXGIAdapter,
    pub d2d: ID2D1Factory1,
    pub dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    dcomp: IDCompositionDevice,
    write: IDWriteFactory5,
    /// The typeface of Windows 11; the older one where it is missing.
    modern: bool,
    formats: RefCell<HashMap<(u32, i32), IDWriteTextFormat>>,
    icons: RefCell<HashMap<&'static str, ID2D1PathGeometry>>,
}

/// What a window shows.
pub struct Surface {
    /// None: painted into memory, for looking at scenes.
    chain: Option<IDXGISwapChain1>,
    target: Option<ID2D1Bitmap1>,
    pub w: u32,
    pub h: u32,
    _tree: Option<(IDCompositionTarget, IDCompositionVisual)>,
}

/// Pixels in memory: blue, green, red, alpha, premultiplied.
#[derive(Clone)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

const FORMAT: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT {
    format: DXGI_FORMAT_B8G8R8A8_UNORM,
    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
};

fn usual() -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: FORMAT,
        dpiX: 96.,
        dpiY: 96.,
        ..Default::default()
    }
}

pub fn rect(q: R) -> D2D_RECT_F {
    D2D_RECT_F {
        left: q.x,
        top: q.y,
        right: q.right(),
        bottom: q.bottom(),
    }
}

pub fn round(q: R, radius: f32) -> D2D1_ROUNDED_RECT {
    let radius = radius.min(q.w / 2.).min(q.h / 2.).max(0.);
    D2D1_ROUNDED_RECT {
        rect: rect(q),
        radiusX: radius,
        radiusY: radius,
    }
}

pub fn colour(c: Rgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.0,
        g: c.1,
        b: c.2,
        a: c.3,
    }
}

pub fn v(q: P) -> Vector2 {
    Vector2 { X: q.x, Y: q.y }
}

impl Gfx {
    pub fn new() -> Result<Rc<Self>> {
        unsafe {
            let (mut d3d, mut ctx) = (None, None);
            let mut make = |kind| {
                D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut d3d),
                    None,
                    Some(&mut ctx),
                )
            };
            make(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| make(D3D_DRIVER_TYPE_WARP))?;
            let (d3d, ctx) = (d3d.expect("a device"), ctx.expect("a context"));
            let dxgi: IDXGIDevice1 = d3d.cast()?;
            let d2d: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = d2d
                .CreateDevice(&dxgi)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = dc.CreateSolidColorBrush(&colour(Rgba(0., 0., 0., 1.)), None)?;
            let round = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES1 {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.,
                    ..Default::default()
                },
                None,
            )?;
            let write: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            write.GetSystemFontCollection(false, &mut fonts, false)?;
            let (mut at, mut there) = (0, BOOL(0));
            if let Some(f) = fonts {
                f.FindFamilyName(w!("Segoe UI Variable Text"), &mut at, &mut there)?;
            }
            Ok(Rc::new(Self {
                adapter: dxgi.GetAdapter()?,
                dcomp: DCompositionCreateDevice(&dxgi)?,
                d3d,
                ctx,
                d2d,
                dc,
                brush,
                round: round.into(),
                write,
                modern: there.as_bool(),
                formats: RefCell::default(),
                icons: RefCell::default(),
            }))
        }
    }

    pub fn surface(&self, hwnd: HWND, w: u32, h: u32) -> Result<Surface> {
        if crate::win::on_stage() {
            return Ok(Self::unseen(w.max(1), h.max(1)));
        }
        unsafe {
            let factory: IDXGIFactory2 = self.adapter.GetParent()?;
            let chain = factory.CreateSwapChainForComposition(
                &self.d3d,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: w.max(1),
                    Height: h.max(1),
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    ..Default::default()
                },
                None,
            )?;
            let target = self.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = self.dcomp.CreateVisual()?;
            visual.SetContent(&chain)?;
            target.SetRoot(&visual)?;
            self.dcomp.Commit()?;
            Ok(Surface {
                chain: Some(chain),
                target: None,
                w: w.max(1),
                h: h.max(1),
                _tree: Some((target, visual)),
            })
        }
    }

    /// Gives back what the graphics driver and Windows hold ready for speed only.
    /// The next picture brings back the little of it that is needed.
    pub fn slim(&self) {
        unsafe {
            self.dc.SetTarget(None);
            if let Ok(d) = self.dc.GetDevice() {
                d.ClearResources(0);
            }
            self.ctx.ClearState();
            self.ctx.Flush();
            if let Ok(d) = self.d3d.cast::<IDXGIDevice3>() {
                d.Trim();
            }
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    /// The graphics card went away, or its driver was changed.
    pub fn is_lost(&self) -> bool {
        unsafe { self.d3d.GetDeviceRemovedReason() }.is_err()
    }

    pub fn resize(&self, s: &mut Surface, w: u32, h: u32) -> Result<()> {
        if (s.w, s.h) == (w.max(1), h.max(1)) {
            return Ok(());
        }
        unsafe {
            self.dc.SetTarget(None);
            s.target = None;
            (s.w, s.h) = (w.max(1), h.max(1));
            match &s.chain {
                Some(c) => c.ResizeBuffers(
                    0,
                    s.w,
                    s.h,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                ),
                None => Ok(()),
            }
        }
    }

    /// Paints a whole new frame on a clear ground and hands it to the compositor.
    pub fn draw(&self, s: &mut Surface, paint: impl FnOnce()) -> Result<()> {
        unsafe {
            if s.target.is_none() {
                s.target = Some(match &s.chain {
                    Some(c) => {
                        let back: IDXGISurface = c.GetBuffer(0)?;
                        self.dc.CreateBitmapFromDxgiSurface(
                            &back,
                            Some(&D2D1_BITMAP_PROPERTIES1 {
                                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET
                                    | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                                ..usual()
                            }),
                        )?
                    }
                    None => self.blank(s.w, s.h, D2D1_BITMAP_OPTIONS_TARGET)?,
                });
            }
            if let Some(t) = &s.target {
                self.dc.SetTarget(t);
            }
            self.dc.BeginDraw();
            self.place(1., P::default());
            self.dc.Clear(None);
            paint();
            let end = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None);
            end?;
            match &s.chain {
                Some(c) => c.Present(0, DXGI_PRESENT(0)).ok(),
                None => Ok(()),
            }
        }
    }

    /// Paints into memory.
    pub fn render(&self, w: u32, h: u32, paint: impl FnOnce()) -> Result<Image> {
        unsafe {
            let target = self.blank(w, h, D2D1_BITMAP_OPTIONS_TARGET)?;
            self.dc.SetTarget(&target);
            self.dc.BeginDraw();
            self.place(1., P::default());
            self.dc.Clear(None);
            paint();
            let end = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None);
            end?;
            self.read(&target, w, h)
        }
    }

    fn blank(&self, w: u32, h: u32, options: D2D1_BITMAP_OPTIONS) -> Result<ID2D1Bitmap1> {
        unsafe {
            self.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                None,
                0,
                &D2D1_BITMAP_PROPERTIES1 {
                    bitmapOptions: options,
                    ..usual()
                },
            )
        }
    }

    fn read(&self, from: &ID2D1Bitmap1, w: u32, h: u32) -> Result<Image> {
        unsafe {
            let read = self.blank(
                w,
                h,
                D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            )?;
            read.CopyFromBitmap(None, from, None)?;
            let map = read.Map(D2D1_MAP_OPTIONS_READ)?;
            let line = w as usize * 4;
            let mut bgra = Vec::with_capacity(line * h as usize);
            for y in 0..h as usize {
                bgra.extend_from_slice(std::slice::from_raw_parts(
                    map.bits.add(y * map.pitch as usize),
                    line,
                ));
            }
            read.Unmap()?;
            Ok(Image { w, h, bgra })
        }
    }

    /// Painted into memory only.
    pub fn unseen(w: u32, h: u32) -> Surface {
        Surface {
            chain: None,
            target: None,
            w,
            h,
            _tree: None,
        }
    }

    pub fn look(&self, s: &Surface) -> Option<Image> {
        self.read(s.target.as_ref()?, s.w, s.h).ok()
    }

    pub fn bitmap(&self, i: &Image) -> Result<ID2D1Bitmap1> {
        unsafe {
            self.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: i.w,
                    height: i.h,
                },
                Some(i.bgra.as_ptr().cast()),
                i.w * 4,
                &usual(),
            )
        }
    }

    /// Everything after this is `scale` times larger and begins at `at` (pixels).
    pub fn place(&self, scale: f32, at: P) {
        unsafe {
            self.dc.SetTransform(&Matrix3x2 {
                M11: scale,
                M12: 0.,
                M21: 0.,
                M22: scale,
                M31: at.x,
                M32: at.y,
            });
        }
    }

    pub fn transform(&self) -> Matrix3x2 {
        let mut m = Matrix3x2::default();
        unsafe { self.dc.GetTransform(&mut m) };
        m
    }

    pub fn set_transform(&self, m: Matrix3x2) {
        unsafe { self.dc.SetTransform(&m) };
    }

    pub fn fill(&self, q: R, radius: f32, c: Rgba) {
        unsafe {
            self.brush.SetColor(&colour(c));
            if radius <= 0. {
                self.dc.FillRectangle(&rect(q), &self.brush);
            } else {
                self.dc.FillRoundedRectangle(&round(q, radius), &self.brush);
            }
        }
    }

    /// The line lies inside the edge.
    pub fn frame(&self, q: R, radius: f32, width: f32, c: Rgba) {
        unsafe {
            self.brush.SetColor(&colour(c));
            let q = q.grow(-width / 2.);
            self.dc.DrawRoundedRectangle(
                &round(q, radius - width / 2.),
                &self.brush,
                width,
                None,
            );
        }
    }

    /// Everything of `outer` but `hole`.
    pub fn around(&self, outer: R, hole: R, radius: f32, c: Rgba) {
        unsafe {
            let Ok(a) = self.d2d.CreateRectangleGeometry(&rect(outer)) else {
                return;
            };
            let Ok(b) = self.d2d.CreateRoundedRectangleGeometry(&round(hole, radius)) else {
                return;
            };
            let (Ok(a), Ok(b)) = (a.cast::<ID2D1Geometry>(), b.cast::<ID2D1Geometry>()) else {
                return;
            };
            if let Ok(both) = self
                .d2d
                .CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &[Some(a), Some(b)])
            {
                self.fill_shape(&both.into(), c);
            }
        }
    }

    pub fn fill_shape(&self, shape: &ID2D1Geometry, c: Rgba) {
        unsafe {
            self.brush.SetColor(&colour(c));
            self.dc.FillGeometry(shape, &self.brush, None);
        }
    }

    pub fn draw_shape(&self, shape: &ID2D1Geometry, width: f32, c: Rgba) {
        unsafe {
            self.brush.SetColor(&colour(c));
            self.dc
                .DrawGeometry(shape, &self.brush, width, &self.round);
        }
    }

    pub fn image(&self, b: &ID2D1Bitmap1, to: R, from: Option<R>, alpha: f32, sharp: bool) {
        unsafe {
            let from = from.map(rect);
            self.dc.DrawBitmap(
                b,
                Some(&rect(to)),
                alpha,
                if sharp {
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                } else {
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
                },
                from.as_ref().map(|f| f as *const _),
                None,
            );
        }
    }

    /// The picture fills `to`, its corners cut round.
    pub fn round_image(&self, b: &ID2D1Bitmap1, to: R, radius: f32, alpha: f32) {
        unsafe {
            let Ok(shape) = self.d2d.CreateRoundedRectangleGeometry(&round(to, radius)) else {
                return;
            };
            let size = b.GetSize();
            let k = (to.w / size.width).max(to.h / size.height);
            let Ok(brush) = self.dc.CreateBitmapBrush(
                b,
                Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                }),
                Some(&D2D1_BRUSH_PROPERTIES {
                    opacity: alpha,
                    transform: Matrix3x2 {
                        M11: k,
                        M12: 0.,
                        M21: 0.,
                        M22: k,
                        M31: to.x + (to.w - size.width * k) / 2.,
                        M32: to.y + (to.h - size.height * k) / 2.,
                    },
                }),
            ) else {
                return;
            };
            self.dc.FillGeometry(&shape, &brush, None);
        }
    }

    /// The part of the picture that lies on `q`, cut round, when the whole of it is painted
    /// `k` times larger with its corner at `at`.
    #[allow(clippy::too_many_arguments)]
    pub fn cut_image(&self, b: &ID2D1Bitmap1, k: f32, at: P, q: R, radius: f32, alpha: f32, sharp: bool) {
        unsafe {
            let Ok(brush) = self.dc.CreateBitmapBrush(
                b,
                Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: if sharp {
                        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                    } else {
                        D2D1_INTERPOLATION_MODE_LINEAR
                    },
                }),
                Some(&D2D1_BRUSH_PROPERTIES {
                    opacity: alpha,
                    transform: Matrix3x2 {
                        M11: k,
                        M12: 0.,
                        M21: 0.,
                        M22: k,
                        M31: at.x,
                        M32: at.y,
                    },
                }),
            ) else {
                return;
            };
            self.dc.FillRoundedRectangle(&round(q, radius), &brush);
        }
    }

    /// What glass over this picture lets through: a quarter of its size, very soft, with
    /// stronger colours. Not while something is painted.
    pub fn frost(&self, b: &ID2D1Bitmap1, soft: f32) -> Result<ID2D1Bitmap1> {
        unsafe {
            let size = b.GetSize();
            let (w, h) = ((size.width / 4.).ceil().max(1.), (size.height / 4.).ceil().max(1.));
            let blank = || self.blank(w as u32, h as u32, D2D1_BITMAP_OPTIONS_TARGET);
            let (small, out) = (blank()?, blank()?);
            let on = |target: &ID2D1Bitmap1, paint: &dyn Fn()| {
                self.dc.SetTarget(target);
                self.dc.BeginDraw();
                self.place(1., P::default());
                self.dc.Clear(None);
                paint();
                let end = self.dc.EndDraw(None, None);
                self.dc.SetTarget(None);
                end
            };
            on(&small, &|| self.image(b, R { x: 0., y: 0., w, h }, None, 1., false))?;
            let blur = self.dc.CreateEffect(&CLSID_D2D1GaussianBlur)?;
            blur.SetInput(0, &small, true);
            blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &(soft / 4.).to_ne_bytes(),
            )?;
            blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &D2D1_BORDER_MODE_HARD.0.to_ne_bytes(),
            )?;
            let strong = self.dc.CreateEffect(&CLSID_D2D1Saturation)?;
            strong.SetInput(0, &blur.GetOutput()?, true);
            strong.SetValue(
                D2D1_SATURATION_PROP_SATURATION.0 as u32,
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &1.6f32.to_ne_bytes(),
            )?;
            let seen = strong.GetOutput()?;
            on(&out, &|| {
                self.dc.DrawImage(
                    &seen,
                    None,
                    None,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
            })?;
            Ok(out)
        }
    }

    /// From one colour at the top to another at the bottom.
    pub fn fade(&self, q: R, radius: f32, top: Rgba, bottom: Rgba) {
        unsafe {
            let stops = [(0., top), (1., bottom)].map(|(position, c)| D2D1_GRADIENT_STOP {
                position,
                color: colour(c),
            });
            let rt: &ID2D1RenderTarget = &self.dc;
            let Ok(stops) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else {
                return;
            };
            let ends = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: v(P { x: q.x, y: q.y }),
                endPoint: v(P { x: q.x, y: q.bottom() }),
            };
            if let Ok(brush) = self.dc.CreateLinearGradientBrush(&ends, None, &stops) {
                self.dc.FillRoundedRectangle(&round(q, radius), &brush);
            }
        }
    }

    pub fn clip(&self, q: R) {
        unsafe {
            self.dc
                .PushAxisAlignedClip(&rect(q), D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }

    pub fn unclip(&self) {
        unsafe { self.dc.PopAxisAlignedClip() }
    }

    fn format(&self, size: f32, weight: i32) -> Result<IDWriteTextFormat> {
        let key = ((size * 10.) as u32, weight);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Ok(f.clone());
        }
        let f = unsafe {
            let f = self.write.CreateTextFormat(
                match (self.modern, size > 19.) {
                    (true, true) => w!("Segoe UI Variable Display"),
                    (true, false) => w!("Segoe UI Variable Text"),
                    _ => w!("Segoe UI"),
                },
                None,
                DWRITE_FONT_WEIGHT(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f
        };
        self.formats.borrow_mut().insert(key, f.clone());
        Ok(f)
    }

    pub fn layout(
        &self,
        s: &str,
        size: f32,
        weight: i32,
        wrap: Option<f32>,
    ) -> Result<IDWriteTextLayout> {
        unsafe {
            let text: Vec<u16> = s.encode_utf16().collect();
            let l = self.write.CreateTextLayout(
                &text,
                &self.format(size, weight)?,
                wrap.unwrap_or(4000.),
                4000.,
            )?;
            if wrap.is_some() {
                l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            }
            // Figures of one width, so that a running clock does not shake.
            let t = self.write.CreateTypography()?;
            t.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            l.SetTypography(
                &t,
                DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: text.len() as u32,
                },
            )?;
            Ok(l)
        }
    }

    pub fn measure(l: &IDWriteTextLayout) -> (f32, f32) {
        let mut m = DWRITE_TEXT_METRICS::default();
        match unsafe { l.GetMetrics(&mut m) } {
            Ok(()) => (m.widthIncludingTrailingWhitespace, m.height),
            Err(_) => (0., 0.),
        }
    }

    pub fn draw_layout(&self, l: &IDWriteTextLayout, at: P, c: Rgba) {
        unsafe {
            self.brush.SetColor(&colour(c));
            self.dc.DrawTextLayout(
                v(at),
                l,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
    }

    /// A shape out of the text of an SVG path, on the grid of 256.
    fn icon_shape(&self, name: &'static str) -> Option<ID2D1PathGeometry> {
        if let Some(i) = self.icons.borrow().get(name) {
            return Some(i.clone());
        }
        let svg = if name == "face" {
            GLYPH
        } else {
            ICONS.iter().find(|i| i.0 == name)?.1
        };
        let all: String = svg
            .split(" d=\"")
            .skip(1)
            .filter_map(|s| s.split('"').next())
            .collect::<Vec<_>>()
            .join(" ");
        let g = self.path(&all).ok()?;
        self.icons.borrow_mut().insert(name, g.clone());
        Some(g)
    }

    pub fn icon(&self, name: &'static str, q: R, c: Rgba) {
        let Some(g) = self.icon_shape(name) else {
            return;
        };
        let was = self.transform();
        let k = q.w / 256.;
        self.set_transform(
            Matrix3x2 {
                M11: k,
                M12: 0.,
                M21: 0.,
                M22: k,
                M31: q.x,
                M32: q.y,
            } * was,
        );
        if let Ok(g) = g.cast() {
            self.fill_shape(&g, c);
        }
        self.set_transform(was);
    }

    pub fn path(&self, d: &str) -> Result<ID2D1PathGeometry> {
        unsafe {
            let g: ID2D1PathGeometry = self.d2d.CreatePathGeometry()?.cast()?;
            let sink = g.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            crate::svg::walk(d, &mut Sink { sink: &sink, open: false });
            sink.Close()?;
            Ok(g)
        }
    }

}

struct Sink<'a> {
    sink: &'a ID2D1GeometrySink,
    open: bool,
}

impl crate::svg::Pen for Sink<'_> {
    fn start(&mut self, at: P) {
        self.end(false);
        unsafe { self.sink.BeginFigure(v(at), D2D1_FIGURE_BEGIN_FILLED) };
        self.open = true;
    }
    fn line(&mut self, to: P) {
        unsafe { self.sink.AddLine(v(to)) };
    }
    fn curve(&mut self, a: P, b: P, to: P) {
        unsafe {
            self.sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: v(a),
                point2: v(b),
                point3: v(to),
            });
        }
    }
    fn arc(&mut self, radii: P, turn: f32, large: bool, sweep: bool, to: P) {
        unsafe {
            self.sink.AddArc(&D2D1_ARC_SEGMENT {
                point: v(to),
                size: D2D_SIZE_F {
                    width: radii.x,
                    height: radii.y,
                },
                rotationAngle: turn,
                sweepDirection: if sweep {
                    D2D1_SWEEP_DIRECTION_CLOCKWISE
                } else {
                    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                },
                arcSize: if large {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
        }
    }
    fn end(&mut self, close: bool) {
        if std::mem::take(&mut self.open) {
            unsafe {
                self.sink.EndFigure(if close {
                    D2D1_FIGURE_END_CLOSED
                } else {
                    D2D1_FIGURE_END_OPEN
                });
            }
        }
    }
}
