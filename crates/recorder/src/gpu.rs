//! The graphics card: turns captured pictures into NV12 ones for the encoder.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFSample, IMFTrackedSample,
    MFCreateDXGISurfaceBuffer, MFCreateTrackedSample,
};
use windows::core::{Error, Interface, Ref, Result, implement};

use crate::system::Signal;
use crate::{Poster, Rect};

/// Pictures that may wait inside the encoder. Hardware encoders hold back a handful.
const MOST: usize = 16;
const POSTER: u32 = 480;

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
}

impl Gpu {
    pub fn new() -> Result<Self> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let (Some(device), Some(context)) = (device, context) else {
            return Err(E_FAIL.into());
        };
        // Capture, this crate and the encoder use the device from different threads.
        let _ = unsafe {
            context
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true)
        };
        Ok(Self { device, context })
    }

    pub fn texture(
        &self,
        size: (u32, u32),
        format: DXGI_FORMAT,
        bind: D3D11_BIND_FLAG,
    ) -> Result<ID3D11Texture2D> {
        let about = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind.0 as u32,
            ..Default::default()
        };
        create(|out| unsafe { self.device.CreateTexture2D(&about, None, Some(out)) })
    }

    /// Reads a part of a BGRA texture back and makes it small.
    pub fn poster(&self, texture: &ID3D11Texture2D, part: Rect) -> Result<Poster> {
        let (width, height) = (part.width() as u32, part.height() as u32);
        let mut about = describe(texture);
        about.Width = width;
        about.Height = height;
        about.Usage = D3D11_USAGE_STAGING;
        about.BindFlags = 0;
        about.MiscFlags = 0;
        about.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let copy: ID3D11Texture2D =
            create(|out| unsafe { self.device.CreateTexture2D(&about, None, Some(out)) })?;
        let part = D3D11_BOX {
            left: part.left as u32,
            top: part.top as u32,
            front: 0,
            right: part.right as u32,
            bottom: part.bottom as u32,
            back: 1,
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .CopySubresourceRegion(&copy, 0, 0, 0, 0, texture, 0, Some(&part));
            self.context
                .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        let pitch = mapped.RowPitch as usize;
        // The last row need not fill the whole pitch.
        let length = pitch * (height as usize - 1) + width as usize * 4;
        let pixels = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, length) };
        let poster = shrink(pixels, pitch, width, height);
        unsafe { self.context.Unmap(&copy, 0) };
        Ok(poster)
    }
}

/// Averages boxes of pixels.
fn shrink(pixels: &[u8], pitch: usize, width: u32, height: u32) -> Poster {
    let long = width.max(height);
    let fit = |side: u32| {
        if long > POSTER {
            (side * POSTER / long).max(1)
        } else {
            side
        }
    };
    let (w, h) = (fit(width), fit(height));
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let rows = y * height / h..((y + 1) * height).div_ceil(h);
        for x in 0..w {
            let columns = x * width / w..((x + 1) * width).div_ceil(w);
            let mut sum = [0u32; 3];
            for row in rows.clone() {
                for column in columns.clone() {
                    let at = row as usize * pitch + column as usize * 4;
                    for (sum, &value) in sum.iter_mut().zip(&pixels[at..at + 3]) {
                        *sum += value as u32;
                    }
                }
            }
            let count = (rows.len() * columns.len()) as u32;
            bgra.extend(sum.map(|sum| (sum / count) as u8));
            bgra.push(255);
        }
    }
    Poster {
        width: w,
        height: h,
        bgra,
    }
}

/// Calls a D3D function that gives its result through a pointer.
pub fn create<T>(make: impl FnOnce(&mut Option<T>) -> Result<()>) -> Result<T> {
    let mut made = None;
    make(&mut made)?;
    made.ok_or_else(|| Error::from(E_FAIL))
}

pub fn describe(texture: &ID3D11Texture2D) -> D3D11_TEXTURE2D_DESC {
    let mut about = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut about) };
    about
}

/// An NV12 picture. It may be in several samples at once: a still screen is sent again and again
/// without being converted again.
struct Slot {
    texture: ID3D11Texture2D,
    view: ID3D11VideoProcessorOutputView,
    uses: Arc<AtomicUsize>,
    returned: IMFAsyncCallback,
}

/// Counts a sample that the encoder has let go of.
#[implement(IMFAsyncCallback)]
struct Returned {
    uses: Arc<AtomicUsize>,
    free: Arc<Signal>,
}

impl IMFAsyncCallback_Impl for Returned_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> Result<()> {
        // "Not implemented" stands for the usual behaviour.
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }

    fn Invoke(&self, _result: Ref<IMFAsyncResult>) -> Result<()> {
        self.uses.fetch_sub(1, Ordering::AcqRel);
        self.free.set();
        Ok(())
    }
}

struct Processor {
    input: (u32, u32),
    list: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

/// Crops, scales and converts BGRA to NV12 in BT.709 limited range.
pub struct Converter {
    gpu: Arc<Gpu>,
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    size: (u32, u32),
    processor: Option<Processor>,
    slots: Vec<Slot>,
    current: Option<usize>,
    free: Arc<Signal>,
}

impl Converter {
    pub fn new(gpu: Arc<Gpu>, size: (u32, u32)) -> Result<Self> {
        Ok(Self {
            device: gpu.device.cast()?,
            context: gpu.context.cast()?,
            gpu,
            size,
            processor: None,
            slots: Vec::new(),
            current: None,
            free: Arc::new(Signal::new()?),
        })
    }

    /// Makes this the current picture.
    pub fn convert(&mut self, texture: &ID3D11Texture2D, source: Rect, target: Rect) -> Result<()> {
        let about = describe(texture);
        let input = (about.Width, about.Height);
        if self
            .processor
            .as_ref()
            .is_none_or(|processor| processor.input != input)
        {
            self.processor = Some(self.prepare(input)?);
        }
        let index = self.free_slot()?;
        let Some(Processor {
            list, processor, ..
        }) = &self.processor
        else {
            return Err(E_FAIL.into());
        };
        let view = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let input: ID3D11VideoProcessorInputView = create(|out| unsafe {
            self.device
                .CreateVideoProcessorInputView(texture, list, &view, Some(out))
        })?;
        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input)),
            ..Default::default()
        }];
        let result = unsafe {
            self.context.VideoProcessorSetStreamSourceRect(
                processor,
                0,
                true,
                Some(&source.into()),
            );
            self.context
                .VideoProcessorSetStreamDestRect(processor, 0, true, Some(&target.into()));
            self.context
                .VideoProcessorBlt(processor, &self.slots[index].view, 0, &streams)
        };
        // The structure of Windows does not let go of the view by itself.
        unsafe { std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface) };
        result?;
        self.current = Some(index);
        Ok(())
    }

    /// Black, for when there is no picture at all yet.
    pub fn blank(&mut self) -> Result<()> {
        let bind = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
        let black = self
            .gpu
            .texture(self.size, DXGI_FORMAT_B8G8R8A8_UNORM, bind)?;
        let whole = Rect {
            left: 0,
            top: 0,
            right: self.size.0 as i32,
            bottom: self.size.1 as i32,
        };
        let view: ID3D11RenderTargetView = create(|out| unsafe {
            self.gpu
                .device
                .CreateRenderTargetView(&black, None, Some(out))
        })?;
        unsafe {
            self.gpu
                .context
                .ClearRenderTargetView(&view, &[0.0, 0.0, 0.0, 1.0])
        };
        self.convert(&black, whole, whole)
    }

    pub fn has_picture(&self) -> bool {
        self.current.is_some()
    }

    /// The current picture as a sample for the encoder.
    pub fn sample(&self) -> Result<IMFSample> {
        let slot = self
            .current
            .map(|index| &self.slots[index])
            .ok_or_else(|| Error::from(E_FAIL))?;
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &slot.texture, 0, false)?;
            // Without a length the software encoder takes the picture for empty.
            buffer.SetCurrentLength(self.size.0 * self.size.1 * 3 / 2)?;
            let tracked: IMFTrackedSample = MFCreateTrackedSample()?;
            let sample: IMFSample = tracked.cast()?;
            sample.AddBuffer(&buffer)?;
            slot.uses.fetch_add(1, Ordering::AcqRel);
            if let Err(error) = tracked.SetAllocator(&slot.returned, None) {
                slot.uses.fetch_sub(1, Ordering::AcqRel);
                return Err(error);
            }
            Ok(sample)
        }
    }

    fn free_slot(&mut self) -> Result<usize> {
        loop {
            // The current picture is kept: it may be needed again.
            let free = |(index, slot): (usize, &Slot)| {
                (Some(index) != self.current && slot.uses.load(Ordering::Acquire) == 0)
                    .then_some(index)
            };
            if let Some(index) = self.slots.iter().enumerate().find_map(free) {
                return Ok(index);
            }
            if self.slots.len() < MOST {
                self.slots.push(self.new_slot()?);
                return Ok(self.slots.len() - 1);
            }
            // The encoder is behind. An encoder that has died is noticed by the time limit.
            if !self.free.wait(Some(std::time::Duration::from_secs(5))) {
                return Err(Error::new(E_FAIL, "the video encoder does not answer"));
            }
        }
    }

    fn new_slot(&self) -> Result<Slot> {
        let Some(Processor { list, .. }) = &self.processor else {
            return Err(E_FAIL.into());
        };
        // Some encoders want their own flag, some drivers do not know it for NV12.
        let texture = self
            .gpu
            .texture(
                self.size,
                DXGI_FORMAT_NV12,
                D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER,
            )
            .or_else(|_| {
                self.gpu
                    .texture(self.size, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)
            })?;
        let about = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let view = create(|out| unsafe {
            self.device
                .CreateVideoProcessorOutputView(&texture, list, &about, Some(out))
        })?;
        let uses = Arc::new(AtomicUsize::new(0));
        let returned = Returned {
            uses: uses.clone(),
            free: self.free.clone(),
        }
        .into();
        Ok(Slot {
            texture,
            view,
            uses,
            returned,
        })
    }

    fn prepare(&self, input: (u32, u32)) -> Result<Processor> {
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let about = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: self.size.0,
            OutputHeight: self.size.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        let black = D3D11_VIDEO_COLOR {
            Anonymous: D3D11_VIDEO_COLOR_0 {
                RGBA: D3D11_VIDEO_COLOR_RGBA {
                    R: 0.0,
                    G: 0.0,
                    B: 0.0,
                    A: 1.0,
                },
            },
        };
        unsafe {
            let list = self.device.CreateVideoProcessorEnumerator(&about)?;
            let processor = self.device.CreateVideoProcessor(&list, 0)?;
            let context = &self.context;
            // Otherwise the driver may sharpen or denoise as it does for films.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            context.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            context.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            context.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
            Ok(Processor {
                input,
                list,
                processor,
            })
        }
    }
}

impl From<Rect> for RECT {
    fn from(rect: Rect) -> Self {
        RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }
}

impl From<RECT> for Rect {
    fn from(rect: RECT) -> Self {
        Rect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poster_size_and_mean() {
        let row = [[0u8, 0, 0, 0], [200, 100, 50, 0]].concat().repeat(480);
        let poster = shrink(&row.repeat(600), row.len(), 960, 600);
        assert_eq!(
            (poster.width, poster.height, poster.bgra.len()),
            (480, 300, 480 * 300 * 4)
        );
        assert_eq!(poster.bgra[..4], [100, 50, 25, 255]);
    }
}
