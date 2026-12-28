//! HDR screens. Their pictures are linear with 1.0 = 80 nits; ordinary windows are shown at a
//! brightness chosen in Windows. Asking capture for 8 bits there gives washed out, clipped
//! pictures, so the linear ones are taken and divided by that brightness: ordinary windows look
//! exactly as on an ordinary screen, and brighter light is held at full brightness in its hue.

use std::sync::Arc;

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_SDR_WHITE_LEVEL,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFOEXW};
use windows::core::{Interface, PCSTR, Result, s};

use crate::gpu::{Gpu, create, describe};

const SHADER: &str = "
Texture2D<float4> picture : register(t0);
cbuffer Numbers : register(b0) { float scale; float3 unused; };

float4 corner(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1);
}

float4 colour(float4 at : SV_Position) : SV_Target {
    float3 c = max(picture.Load(int3(at.xy, 0)).rgb, 0) * scale;
    c /= max(1, max(c.r, max(c.g, c.b)));
    c = c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1 / 2.4) - 0.055;
    return float4(c, 1);
}";

pub struct ToneMap {
    gpu: Arc<Gpu>,
    corner: ID3D11VertexShader,
    colour: ID3D11PixelShader,
    numbers: ID3D11Buffer,
    target: Option<(ID3D11Texture2D, ID3D11RenderTargetView)>,
}

impl ToneMap {
    /// `scale` brings the white of ordinary windows to 1.0.
    pub fn new(gpu: Arc<Gpu>, scale: f32) -> Result<Self> {
        let device = &gpu.device;
        let corner = compile(s!("corner"), s!("vs_4_0"))?;
        let colour = compile(s!("colour"), s!("ps_4_0"))?;
        let values = [scale, 0.0, 0.0, 0.0];
        let about = D3D11_BUFFER_DESC {
            ByteWidth: size_of_val(&values) as u32,
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: values.as_ptr() as _,
            ..Default::default()
        };
        Ok(Self {
            corner: create(|out| unsafe {
                device.CreateVertexShader(bytes(&corner), None, Some(out))
            })?,
            colour: create(|out| unsafe {
                device.CreatePixelShader(bytes(&colour), None, Some(out))
            })?,
            numbers: create(|out| unsafe { device.CreateBuffer(&about, Some(&data), Some(out)) })?,
            target: None,
            gpu,
        })
    }

    pub fn apply(&mut self, picture: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
        let size = (describe(picture).Width, describe(picture).Height);
        let device = &self.gpu.device;
        let (texture, target) = match self.target.take() {
            Some(old) if (describe(&old.0).Width, describe(&old.0).Height) == size => old,
            _ => {
                let bind = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
                let texture = self.gpu.texture(size, DXGI_FORMAT_B8G8R8A8_UNORM, bind)?;
                let target = create(|out| unsafe {
                    device.CreateRenderTargetView(&texture, None, Some(out))
                })?;
                (texture, target)
            }
        };
        let source =
            create(|out| unsafe { device.CreateShaderResourceView(picture, None, Some(out)) })?;
        let whole = D3D11_VIEWPORT {
            Width: size.0 as f32,
            Height: size.1 as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        let context = &self.gpu.context;
        unsafe {
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.corner, None);
            context.PSSetShader(&self.colour, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.numbers.clone())]));
            context.PSSetShaderResources(0, Some(&[Some(source)]));
            context.RSSetViewports(Some(&[whole]));
            context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            context.Draw(3, 0);
            // Lets go of the captured picture, which has to go back to Windows.
            context.ClearState();
        }
        self.target = Some((texture.clone(), target));
        Ok(texture)
    }
}

fn compile(entry: PCSTR, model: PCSTR) -> Result<ID3DBlob> {
    create(|out| unsafe {
        D3DCompile(
            SHADER.as_ptr() as _,
            SHADER.len(),
            None,
            None,
            None,
            entry,
            model,
            0,
            0,
            out,
            None,
        )
    })
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
    }
}

/// The scale for [`ToneMap`] if this monitor shows HDR now.
pub fn hdr_scale(monitor: HMONITOR) -> Option<f32> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let adapters = (0..).map_while(|index| unsafe { factory.EnumAdapters1(index) }.ok());
    let hdr = adapters
        .flat_map(|adapter| {
            (0..).map_while(move |index| unsafe { adapter.EnumOutputs(index) }.ok())
        })
        .filter_map(|output| unsafe { output.cast::<IDXGIOutput6>().ok()?.GetDesc1() }.ok())
        .any(|about| {
            about.Monitor == monitor
                && about.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
        });
    // 1000 stands for 80 nits. 200 nits is a usual setting if Windows does not tell.
    hdr.then(|| 1000.0 / white_level(monitor).unwrap_or(2500).max(1000) as f32)
}

fn white_level(monitor: HMONITOR) -> Option<u32> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe {
        GetMonitorInfoW(monitor, &mut info as *mut _ as _)
            .ok()
            .ok()?;
        let (mut paths, mut modes) = (0, 0);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            .ok()
            .ok()?;
        let mut path = vec![Default::default(); paths as usize];
        let mut mode = vec![Default::default(); modes as usize];
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path.as_mut_ptr(),
            &mut modes,
            mode.as_mut_ptr(),
            None,
        )
        .ok()
        .ok()?;
        path.iter().take(paths as usize).find_map(|path| {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut name.header) != 0
                || name.viewGdiDeviceName != info.szDevice
            {
                return None;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            (DisplayConfigGetDeviceInfo(&mut white.header) == 0).then_some(white.SDRWhiteLevel)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;

    /// White of an ordinary window at 200 nits, mid grey, and a red highlight of 800 nits.
    #[test]
    fn ordinary_white_stays_white() -> Result<()> {
        let gpu = Arc::new(Gpu::new()?);
        let bind = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
        let picture = gpu.texture((8, 8), DXGI_FORMAT_R16G16B16A16_FLOAT, bind)?;
        let view: ID3D11RenderTargetView =
            create(|out| unsafe { gpu.device.CreateRenderTargetView(&picture, None, Some(out)) })?;
        let mut tone = ToneMap::new(gpu.clone(), 0.4)?;
        for (light, wanted) in [
            ([2.5, 2.5, 2.5], [255, 255, 255]),
            ([0.535; 3], [128; 3]),
            ([10.0, 1.0, 1.0], [89, 89, 255]),
        ] {
            unsafe {
                gpu.context
                    .ClearRenderTargetView(&view, &[light[0], light[1], light[2], 1.0])
            };
            let result = tone.apply(&picture)?;
            let poster = gpu.poster(
                &result,
                Rect {
                    left: 0,
                    top: 0,
                    right: 8,
                    bottom: 8,
                },
            )?;
            for (got, wanted) in poster.bgra[..3].iter().zip(wanted) {
                assert!(
                    got.abs_diff(wanted) <= 1,
                    "{:?} instead of {wanted:?}",
                    &poster.bgra[..3]
                );
            }
        }
        Ok(())
    }
}
