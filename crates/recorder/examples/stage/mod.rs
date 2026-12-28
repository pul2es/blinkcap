//! A small window for trying the recorder without anyone's real screen: a bar that crosses once a
//! second on a moving ground, and at each full second a white flash with a very quiet beep.
//! It never takes the focus.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, Result, w};

const FLASH: f64 = 0.05;
pub const HZ: f64 = 3000.0;
const LOUDNESS: f64 = 0.006;

pub fn seconds() -> f64 {
    let (mut count, mut rate) = (0, 1);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut rate);
    }
    count as f64 / rate as f64
}

#[derive(Default)]
struct State {
    window: AtomicIsize,
    end: AtomicBool,
    still: AtomicBool,
    quiet: AtomicBool,
}

pub struct Stage {
    state: Arc<State>,
    threads: Vec<JoinHandle<()>>,
}

impl Stage {
    pub fn open(
        at: (i32, i32),
        size: (i32, i32),
        sound: bool,
        busy: bool,
    ) -> std::result::Result<Self, String> {
        let state = Arc::new(State::default());
        let (ready, opened) = mpsc::channel();
        let show = state.clone();
        let mut threads = vec![thread::spawn(move || {
            if let Err(error) = picture(&show, at, size, busy, &ready) {
                let _ = ready.send(Err(error.to_string()));
            }
        })];
        opened.recv().map_err(|error| error.to_string())??;
        if sound {
            let play = state.clone();
            threads.push(thread::spawn(move || {
                if let Err(error) = beep(&play) {
                    eprintln!("no test sound: {error}");
                }
            }));
        }
        Ok(Self { state, threads })
    }

    pub fn window(&self) -> isize {
        self.state.window.load(Ordering::Acquire)
    }

    pub fn still(&self, still: bool) {
        self.state.still.store(still, Ordering::Release);
    }

    pub fn quiet(&self, quiet: bool) {
        self.state.quiet.store(quiet, Ordering::Release);
    }

    pub fn resize(&self, width: i32, height: i32) {
        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        let _ = unsafe { SetWindowPos(HWND(self.window() as _), None, 0, 0, width, height, flags) };
    }

    pub fn show(&self, command: SHOW_WINDOW_CMD) {
        let _ = unsafe { ShowWindowAsync(HWND(self.window() as _), command) };
    }

    pub fn close(&mut self) {
        self.state.end.store(true, Ordering::Release);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.close();
    }
}

extern "system" fn handle(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

type Ready = mpsc::Sender<std::result::Result<(), String>>;

fn picture(
    state: &State,
    at: (i32, i32),
    size: (i32, i32),
    busy: bool,
    ready: &Ready,
) -> Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = w!("BlinkcapStage");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(handle),
            hInstance: module.into(),
            lpszClassName: class,
            ..Default::default()
        });
        // Capture refuses tool windows and those that Alt+Tab would not show.
        let style = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_APPWINDOW;
        let window = CreateWindowExW(
            style,
            class,
            w!("Blinkcap stage"),
            WS_POPUP,
            at.0,
            at.1,
            size.0,
            size.1,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        state.window.store(window.0 as isize, Ordering::Release);

        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let (Some(device), Some(context)) = (device, context) else {
            return Ok(());
        };
        let context: ID3D11DeviceContext1 = context.cast()?;
        let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
        let about = DXGI_SWAP_CHAIN_DESC1 {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let chain = factory.CreateSwapChainForHwnd(&device, window, &about, None, None)?;
        // Without a queue of waiting pictures the flash is on time.
        device.cast::<IDXGIDevice1>()?.SetMaximumFrameLatency(1)?;
        let mut room = size;
        let mut seed = 1u32;
        let _ = ready.send(Ok(()));
        while !state.end.load(Ordering::Acquire) {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            let mut client = RECT::default();
            GetClientRect(window, &mut client)?;
            if (client.right, client.bottom) != room && client.right > 0 {
                room = (client.right, client.bottom);
                chain.ResizeBuffers(0, 0, 0, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
            if state.still.load(Ordering::Acquire) || IsIconic(window).as_bool() {
                thread::sleep(std::time::Duration::from_millis(10));
                continue;
            }
            let buffer: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut view = None;
            device.CreateRenderTargetView(&buffer, None, Some(&mut view))?;
            let Some(view) = view else { return Ok(()) };
            let time = seconds();
            let part = time.fract();
            let ground = if part < FLASH {
                [1.0; 4]
            } else {
                [0.1, 0.25 + 0.1 * part as f32, 0.4, 1.0]
            };
            context.ClearRenderTargetView(&view, &ground);
            let left = (part * room.0 as f64) as i32;
            let bar = RECT {
                left,
                top: room.1 / 4,
                right: left + room.0 / 40 + 2,
                bottom: room.1 * 3 / 4,
            };
            context.ClearView(&view, &[1.0, 0.8, 0.0, 1.0], Some(&[bar]));
            if busy {
                // Something hard to encode: tiles that jump about in random colours.
                for tile in 0..600 {
                    let mut random = || {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (seed >> 16) as f32 / 65_536.0
                    };
                    let (x, y) = (
                        (random() * room.0 as f32) as i32,
                        (random() * room.1 as f32) as i32,
                    );
                    let side = 8 + tile % 40;
                    let colour = [random(), random(), random(), 1.0];
                    context.ClearView(
                        &view,
                        &colour,
                        Some(&[RECT {
                            left: x,
                            top: y,
                            right: x + side,
                            bottom: y + side,
                        }]),
                    );
                }
            }
            chain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        DestroyWindow(window)
    }
}

/// Plays so that the beep leaves the device at the full second.
fn beep(state: &State) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let client: IAudioClient = devices
            .GetDefaultAudioEndpoint(eRender, eConsole)?
            .Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 384_000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None)?;
        let room = client.GetBufferSize()?;
        let out: IAudioRenderClient = client.GetService()?;
        let clock: IAudioClock = client.GetService()?;
        let clock_rate = clock.GetFrequency()? as f64;
        let mut running = false;
        let mut written = 0u64;
        while !state.end.load(Ordering::Acquire) {
            let quiet = state.quiet.load(Ordering::Acquire);
            if quiet == running {
                if quiet {
                    client.Stop()?
                } else {
                    client.Start()?
                }
                running = !quiet;
            }
            let count = room - client.GetCurrentPadding()?;
            if running && count > 0 {
                let (mut position, mut time) = (0, 0);
                clock.GetPosition(&mut position, Some(&mut time))?;
                let start = if position == 0 {
                    seconds() + 0.02
                } else {
                    time as f64 / 1e7 - position as f64 / clock_rate
                };
                let samples = std::slice::from_raw_parts_mut(
                    out.GetBuffer(count)? as *mut [f32; 2],
                    count as usize,
                );
                for (index, sample) in samples.iter_mut().enumerate() {
                    let time = start + (written + index as u64) as f64 / 48_000.0;
                    let on = position > 0 && time.fract() < FLASH;
                    let value = if on {
                        (time.fract() * HZ * std::f64::consts::TAU).sin() * LOUDNESS
                    } else {
                        0.0
                    };
                    *sample = [value as f32; 2];
                }
                out.ReleaseBuffer(count, 0)?;
                written += count as u64;
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }
        client.Stop()
    }
}
