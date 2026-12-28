//! Sound of the computer (loopback) and of a microphone, one thread for each.
//! A device is open only while its sound is wanted, so the microphone sign of Windows is honest.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_NOT_FOUND, PROPERTYKEY};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
    IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, WAVEFORMATEX, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::{BSTR, Error, HSTRING, PCWSTR, Result, implement};

use crate::Microphone;
use crate::system::{Com, Signal};
use crate::time::{RATE, SECOND, now};
use crate::track::{Follower, Frame, Track};

/// WAVE_FORMAT_IEEE_FLOAT; the constant of the windows crate would need one more feature.
const FLOAT: u16 = 3;
/// A device keeps this much for us, far more than the 20 ms between two looks.
const BUFFER: i64 = SECOND / 2;
const LOOK: Duration = Duration::from_millis(20);
const RETRY: Duration = Duration::from_secs(2);
/// While Windows changes the default device there is none for a moment. That is not worth a word.
const GRACE: i64 = SECOND;

/// One source as the rest of the recorder sees it.
pub struct Source {
    pub microphone: bool,
    id: Option<String>,
    on: AtomicBool,
    quit: AtomicBool,
    /// The default device changed, or one came or went.
    changed: AtomicBool,
    /// The default microphone was recorded in place of the chosen one for some time.
    replaced: AtomicBool,
    wake: Signal,
    peak: AtomicU32,
    peak_time: AtomicI64,
    track: Mutex<Track>,
}

impl Source {
    pub fn new(microphone: bool, id: Option<String>, on: bool) -> Result<Self> {
        Ok(Self {
            microphone,
            id,
            on: AtomicBool::new(on),
            quit: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            replaced: AtomicBool::new(false),
            wake: Signal::new()?,
            peak: AtomicU32::new(0),
            peak_time: AtomicI64::new(0),
            track: Mutex::default(),
        })
    }

    pub fn turn(&self, on: bool) {
        self.on.store(on, Ordering::Release);
        self.wake.set();
    }

    pub fn quit(&self) {
        self.quit.store(true, Ordering::Release);
        self.wake.set();
    }

    pub fn was_replaced(&self) -> bool {
        self.replaced.load(Ordering::Acquire)
    }

    pub fn track(&self) -> MutexGuard<'_, Track> {
        self.track.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn level(&self) -> f32 {
        let age = (now() - self.peak_time.load(Ordering::Relaxed)).max(0) as f32 / SECOND as f32;
        f32::from_bits(self.peak.load(Ordering::Relaxed)) * (-age / 0.12).exp()
    }

    fn measure(&self, frames: &[Frame]) {
        let peak = frames
            .iter()
            .flatten()
            .fold(0.0f32, |peak, value| peak.max(value.abs()))
            .min(1.0);
        if peak >= self.level() {
            self.peak.store(peak.to_bits(), Ordering::Relaxed);
            self.peak_time.store(now(), Ordering::Relaxed);
        }
    }

    fn silence(&self) {
        self.peak.store(0, Ordering::Relaxed);
    }

    /// Body of the thread. `lost` is told once each time the sound cannot be had.
    pub fn run(self: &Arc<Self>, lost: impl Fn(String)) {
        let set_up = || -> Result<_> {
            let com = Com::new()?;
            let devices = devices()?;
            let listener: IMMNotificationClient = Listener {
                source: self.clone(),
            }
            .into();
            unsafe { devices.RegisterEndpointNotificationCallback(&listener)? };
            Ok((com, devices, listener))
        };
        let (_com, devices, listener) = match set_up() {
            Ok(parts) => parts,
            Err(error) => {
                if self.on.load(Ordering::Acquire) {
                    lost(why(self.microphone, &error));
                }
                return;
            }
        };
        self.listen(&devices, lost);
        let _ = unsafe { devices.UnregisterEndpointNotificationCallback(&listener) };
    }

    fn listen(&self, devices: &IMMDeviceEnumerator, lost: impl Fn(String)) {
        let mut follower = Follower::new();
        let mut device: Option<Device> = None;
        let mut frames = Vec::new();
        let (mut missing_since, mut told) = (None, false);
        let mut chosen_missing = false;
        while !self.quit.load(Ordering::Acquire) {
            if !self.on.load(Ordering::Acquire) {
                if device.take().is_some() {
                    let mut track = self.track();
                    follower.finish(&mut track);
                    track.fade_out();
                    drop(track);
                    self.silence();
                }
                (missing_since, told) = (None, false);
                self.wake.wait(None);
                continue;
            }
            // Someone who uses the default device wants the new default one, or the chosen one back.
            if self.changed.swap(false, Ordering::AcqRel)
                && device.as_ref().is_some_and(|device| device.default)
            {
                device = None;
            }
            let result = match &device {
                Some(device) => device.read(
                    |time, new: &[Frame]| {
                        self.measure(new);
                        follower.put(time, new, &mut self.track());
                    },
                    &mut frames,
                ),
                None => Device::open(devices, self.microphone, self.id.as_deref()).map(|new| {
                    // Another device has another clock.
                    follower.finish(&mut self.track());
                    follower = Follower::new();
                    device = Some(new);
                }),
            };
            let Err(error) = result else {
                (missing_since, told) = (None, false);
                // Another microphone hears other things, so this must not happen in silence.
                let replaced = self.id.is_some() && device.as_ref().is_some_and(|new| new.default);
                if replaced && !chosen_missing {
                    self.replaced.store(true, Ordering::Release);
                    lost(REPLACED.into());
                }
                chosen_missing = replaced;
                self.wake.wait(Some(LOOK));
                continue;
            };
            // Gone, changed its format, or refused. Try again, sooner while it is fresh.
            device = None;
            self.silence();
            let since = *missing_since.get_or_insert_with(now);
            if now() - since > GRACE && !told {
                told = true;
                lost(why(self.microphone, &error));
            }
            self.wake.wait(Some(if told {
                RETRY
            } else {
                Duration::from_millis(250)
            }));
        }
    }
}

const REPLACED: &str =
    "the one you chose is not connected, so the default one is recorded until it is back";

fn why(microphone: bool, error: &Error) -> String {
    let what = if microphone {
        "microphone"
    } else {
        "sound of the computer"
    };
    if error.code() == E_ACCESSDENIED {
        format!(
            "Windows does not let this program use the {what}. See Settings, Privacy & security"
        )
    } else if error.code() == ERROR_NOT_FOUND.to_hresult() {
        if microphone {
            "No microphone is connected".into()
        } else {
            "No speakers or headphones are connected".into()
        }
    } else {
        format!(
            "The {what} cannot be recorded: {} (0x{:08X})",
            error.message().trim_end_matches(['.', ' ']),
            error.code().0
        )
    }
}

struct Device {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    mono: bool,
    default: bool,
}

impl Device {
    fn open(devices: &IMMDeviceEnumerator, microphone: bool, id: Option<&str>) -> Result<Self> {
        let flow = if microphone { eCapture } else { eRender };
        // A chosen microphone that is not there is replaced by the default one.
        let chosen = id.and_then(|id| unsafe {
            let device = devices.GetDevice(&HSTRING::from(id)).ok()?;
            (device.GetState().ok()? == DEVICE_STATE_ACTIVE).then_some(device)
        });
        let default = chosen.is_none();
        let device = match chosen {
            Some(device) => device,
            None => unsafe { devices.GetDefaultAudioEndpoint(flow, eConsole)? },
        };
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let own = client.GetMixFormat()?;
            let mono = microphone && (*own).nChannels == 1;
            CoTaskMemFree(Some(own as _));
            // Windows converts rate and channels; one channel is doubled here to be sure of both sides.
            let channels: u16 = if mono { 1 } else { 2 };
            let format = WAVEFORMATEX {
                wFormatTag: FLOAT,
                nChannels: channels,
                nSamplesPerSec: RATE as u32,
                nAvgBytesPerSec: RATE as u32 * channels as u32 * 4,
                nBlockAlign: channels * 4,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let mut flags =
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if !microphone {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &format, None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self {
                client,
                capture,
                mono,
                default,
            })
        }
    }

    /// Hands over everything that has arrived. The time is a position on the 48 kHz QPC grid.
    fn read(
        &self,
        mut put: impl FnMut(Option<f64>, &[Frame]),
        frames: &mut Vec<Frame>,
    ) -> Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut count, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0);
                self.capture
                    .GetBuffer(&mut data, &mut count, &mut flags, None, Some(&mut time))?;
                let count = count as usize;
                frames.clear();
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    frames.resize(count, [0.0; 2]);
                } else if self.mono {
                    frames.extend(
                        std::slice::from_raw_parts(data as *const f32, count)
                            .iter()
                            .map(|&value| [value; 2]),
                    );
                } else {
                    frames
                        .extend_from_slice(std::slice::from_raw_parts(data as *const Frame, count));
                }
                self.capture.ReleaseBuffer(count as u32)?;
                let known = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0 && time != 0;
                put(
                    known.then(|| time as f64 * RATE as f64 / SECOND as f64),
                    frames,
                );
            }
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// Hears of changed devices. Called on threads of Windows, so it only leaves a mark.
#[implement(IMMNotificationClient)]
struct Listener {
    source: Arc<Source>,
}

impl IMMNotificationClient_Impl for Listener_Impl {
    fn OnDeviceStateChanged(&self, id: &PCWSTR, state: DEVICE_STATE) -> Result<()> {
        // The chosen microphone is back. Anything else only ends the wait of someone without a
        // device; a working one is not touched.
        let chosen = self.source.id.as_deref();
        if state == DEVICE_STATE_ACTIVE
            && chosen.is_some_and(|chosen| unsafe { id.to_string() }.is_ok_and(|id| id == chosen))
        {
            self.source.changed.store(true, Ordering::Release);
        }
        self.source.wake.set();
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _id: &PCWSTR) -> Result<()> {
        if role == eConsole
            && flow
                == if self.source.microphone {
                    eCapture
                } else {
                    eRender
                }
        {
            self.source.changed.store(true, Ordering::Release);
            self.source.wake.set();
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

fn devices() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// The microphones that are connected now, the default one first.
pub fn microphones() -> Vec<Microphone> {
    // Own thread: the caller may live in another kind of COM apartment.
    std::thread::spawn(|| {
        let _com = Com::new()?;
        let devices = devices()?;
        let default = unsafe { devices.GetDefaultAudioEndpoint(eCapture, eConsole) }
            .and_then(|device| id(&device));
        let list = unsafe { devices.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)? };
        let mut found = Vec::new();
        for index in 0..unsafe { list.GetCount()? } {
            // One broken driver must not hide the others.
            let one = || -> Result<Microphone> {
                let device = unsafe { list.Item(index)? };
                let value = unsafe {
                    device
                        .OpenPropertyStore(STGM_READ)?
                        .GetValue(&PKEY_Device_FriendlyName)?
                };
                Ok(Microphone {
                    id: id(&device)?,
                    name: BSTR::try_from(&value)?.to_string(),
                })
            };
            found.extend(one());
        }
        if let Ok(default) = default {
            found.sort_by_key(|microphone| microphone.id != default);
        }
        Result::Ok(found)
    })
    .join()
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default()
}

fn id(device: &IMMDevice) -> Result<String> {
    unsafe {
        let text = device.GetId()?;
        let id = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as _));
        Ok(id)
    }
}
