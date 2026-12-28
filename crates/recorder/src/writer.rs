//! H.264 and AAC into a fragmented MP4, which can be read up to its last fragment even if the
//! program dies.

use std::path::Path;

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{Error, HSTRING, Interface, Result};

use crate::gpu::Gpu;
use crate::time::{RATE, tick, time_of_sample};
use crate::track::Frame;

const SOUND_BYTES: u32 = 192_000 / 8;

pub struct Settings {
    pub size: (u32, u32),
    pub fps: u32,
    pub bit_rate: u32,
    pub hardware: bool,
}

pub struct Writer {
    sink: IMFSinkWriter,
    video: u32,
    sound: u32,
    size: (u32, u32),
    fps: u32,
    // The sink writer uses it, but does not say that it keeps it.
    _manager: IMFDXGIDeviceManager,
}

impl Writer {
    pub fn new(path: &Path, gpu: &Gpu, settings: &Settings) -> Result<Self> {
        unsafe {
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(|| Error::from(E_FAIL))?;
            manager.ResetDevice(&gpu.device, token)?;

            let options = attributes()?;
            options.SetUINT32(
                &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                settings.hardware as u32,
            )?;
            options.SetGUID(
                &MF_TRANSCODE_CONTAINERTYPE,
                &MFTranscodeContainerType_FMPEG4,
            )?;
            options.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &manager)?;
            // The writer would hold us back when one track is ahead; our own pool of pictures
            // already limits how much can wait.
            options.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let sink = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &options)?;

            let video = sink.AddStream(&video_type(&MFVideoFormat_H264, settings)?)?;
            sink.SetInputMediaType(
                video,
                &video_type(&MFVideoFormat_NV12, settings)?,
                &encoding(settings)?,
            )?;
            let sound = sink.AddStream(&sound_type(&MFAudioFormat_AAC, SOUND_BYTES)?)?;
            sink.SetInputMediaType(
                sound,
                &sound_type(&MFAudioFormat_PCM, RATE as u32 * 4)?,
                None,
            )?;
            sink.BeginWriting()?;
            Ok(Self {
                sink,
                video,
                sound,
                size: settings.size,
                fps: settings.fps,
                _manager: manager,
            })
        }
    }

    fn encoder(&self) -> Option<IMFTransform> {
        let sink = self.sink.cast::<IMFSinkWriterEx>().ok()?;
        (0..)
            .map_while(|index| {
                let (mut kind, mut transform) = (Default::default(), None);
                unsafe {
                    sink.GetTransformForStream(self.video, index, Some(&mut kind), &mut transform)
                }
                .ok()?;
                Some((kind, transform?))
            })
            .find_map(|(kind, transform)| (kind == MFT_CATEGORY_VIDEO_ENCODER).then_some(transform))
    }

    /// Whether the graphics card does the encoding, not the processor.
    pub fn is_hardware(&self) -> bool {
        self.encoder().is_some_and(|encoder| unsafe {
            encoder
                .GetAttributes()
                .and_then(|about| about.GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute))
                .is_ok()
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    /// Picture `n` of the film. The times come from the number, so every picture is equally long.
    pub fn picture(&self, n: i64, sample: &IMFSample) -> Result<()> {
        let start = tick(n, self.fps);
        unsafe {
            sample.SetSampleTime(start)?;
            sample.SetSampleDuration(tick(n + 1, self.fps) - start)?;
            self.sink.WriteSample(self.video, sample)
        }
    }

    /// Sound from sample `at` on.
    pub fn sound(&self, at: i64, frames: &[Frame]) -> Result<()> {
        // The encoder of Windows takes whole numbers only.
        let bytes: Vec<u8> = frames
            .iter()
            .flatten()
            .flat_map(|&value| ((value.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())
            .collect();
        let start = time_of_sample(at);
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut place = std::ptr::null_mut();
            buffer.Lock(&mut place, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), place, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(start)?;
            sample.SetSampleDuration(time_of_sample(at + frames.len() as i64) - start)?;
            self.sink.WriteSample(self.sound, &sample)
        }
    }

    pub fn finish(self) -> Result<()> {
        unsafe { self.sink.Finalize() }
    }
}

fn attributes() -> Result<IMFAttributes> {
    let mut made = None;
    unsafe { MFCreateAttributes(&mut made, 4)? };
    made.ok_or_else(|| E_FAIL.into())
}

fn pair(high: u32, low: u32) -> u64 {
    (high as u64) << 32 | low as u64
}

fn video_type(format: &windows::core::GUID, settings: &Settings) -> Result<IMFMediaType> {
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, format)?;
        kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(settings.size.0, settings.size.1))?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, pair(settings.fps, 1))?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        kind.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        kind.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        if *format == MFVideoFormat_H264 {
            kind.SetUINT32(&MF_MT_AVG_BITRATE, settings.bit_rate)?;
            kind.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            kind.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, settings.fps)?;
        }
        Ok(kind)
    }
}

fn sound_type(format: &windows::core::GUID, bytes_per_second: u32) -> Result<IMFMediaType> {
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        kind.SetGUID(&MF_MT_SUBTYPE, format)?;
        kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE as u32)?;
        kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        kind.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second)?;
        if *format == MFAudioFormat_PCM {
            kind.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        }
        Ok(kind)
    }
}

/// Wishes for the encoder; one that does not know some of them ignores those.
fn encoding(settings: &Settings) -> Result<IMFAttributes> {
    let wishes = attributes()?;
    let most = settings.bit_rate.saturating_mul(2);
    unsafe {
        wishes.SetUINT32(
            &CODECAPI_AVEncCommonRateControlMode,
            eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32,
        )?;
        wishes.SetUINT32(&CODECAPI_AVEncCommonMeanBitRate, settings.bit_rate)?;
        wishes.SetUINT32(&CODECAPI_AVEncCommonMaxBitRate, most)?;
        // A key picture every second makes jumping in an editor quick. No B pictures: their
        // times would need an offset that some programs show as a late start.
        wishes.SetUINT32(&CODECAPI_AVEncMPVGOPSize, settings.fps)?;
        wishes.SetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount, 0)?;
        if !settings.hardware {
            // Speed before size on the processor.
            wishes.SetUINT32(&CODECAPI_AVEncCommonQualityVsSpeed, 20)?;
        }
    }
    Ok(wishes)
}
