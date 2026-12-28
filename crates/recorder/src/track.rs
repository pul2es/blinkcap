//! Sound without devices: puts packets of a source on the 48 kHz grid of the QPC clock and mixes.

use std::collections::VecDeque;

use crate::time::RATE;

pub type Frame = [f32; 2];

/// Taps on each side of the interpolation filter.
const REACH: usize = 12;
const PHASES: usize = 256;
/// A packet this much later than the last one ended means that nothing played in between.
const GAP: f64 = 0.015 * RATE as f64;
/// Off by this much on average: jump instead of bending the speed for minutes.
const LOST: f64 = 0.030 * RATE as f64;
/// How strongly an error is corrected: it would be gone in six seconds at the first speed.
const PULL: f64 = 1.0 / (6.0 * RATE as f64);
/// Unread sound beyond this is thrown away (nobody reads during a pause).
const KEEP: usize = 10 * RATE as usize;
/// 3 ms, so that a cut does not click.
const FADE: i64 = 144;

/// Sound of one source, waiting to be mixed.
#[derive(Default)]
pub struct Track {
    /// Grid position of the first waiting frame.
    start: i64,
    frames: VecDeque<Frame>,
}

impl Track {
    fn end(&self) -> i64 {
        self.start + self.frames.len() as i64
    }

    /// Adds frames at a grid position at or after the end; what is between becomes silence.
    fn put(&mut self, at: i64, frames: &[Frame]) {
        let late = (self.end() - at).max(0);
        if self.frames.is_empty() || at - self.end() > KEEP as i64 {
            self.frames.clear();
            self.start = at + late;
        }
        self.frames
            .resize((at + late - self.start) as usize, [0.0; 2]);
        self.frames.extend(frames.iter().skip(late as usize));
        let extra = self.frames.len().saturating_sub(KEEP);
        self.frames.drain(..extra);
        self.start += extra as i64;
    }

    /// Adds `out.len()` frames from `at` to `out` and forgets everything before their end.
    pub fn add_to(&mut self, at: i64, out: &mut [Frame]) {
        let skip = (at - self.start).clamp(0, self.frames.len() as i64);
        self.frames.drain(..skip as usize);
        self.start += skip;
        let silent = (self.start - at).clamp(0, out.len() as i64) as usize;
        let count = (out.len() - silent).min(self.frames.len());
        for (sum, frame) in out[silent..].iter_mut().zip(self.frames.drain(..count)) {
            sum[0] += frame[0];
            sum[1] += frame[1];
        }
        self.start += count as i64;
    }

    /// Lets the sound die away instead of breaking off when a source is turned off.
    pub fn fade_out(&mut self) {
        let count = self.frames.len().min(FADE as usize);
        for (index, frame) in self.frames.iter_mut().rev().take(count).enumerate() {
            *frame = frame.map(|value| value * index as f32 / count as f32);
        }
    }
}

/// Brings packets of a device onto the grid. The clock of a sound device runs a little faster or
/// slower than QPC; the time stamps of the packets show by how much, and the sound is resampled
/// by that hair so that it still fits the picture after hours.
pub struct Follower {
    kernel: Vec<[f32; 2 * REACH]>,
    input: Vec<Frame>,
    /// Where in `input` the next output frame is read.
    at: f64,
    /// Grid position of the next output frame; None before the first packet.
    next: Option<i64>,
    /// Smoothed distance from where the time stamps say we should read, in frames.
    error: f64,
    /// How much faster than QPC the device has turned out to run, as a share of 1.
    drift: f64,
    output: Vec<Frame>,
}

impl Follower {
    pub fn new() -> Self {
        let kernel = (0..=PHASES)
            .map(|phase| {
                std::array::from_fn(|tap| {
                    let x = tap as f64 - (REACH - 1) as f64 - phase as f64 / PHASES as f64;
                    let t = x * std::f64::consts::PI;
                    let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                    let window = (t / (2 * REACH) as f64).cos().max(0.0).powi(2);
                    (sinc * window) as f32
                })
            })
            .collect();
        Self {
            kernel,
            input: Vec::new(),
            at: 0.0,
            next: None,
            error: 0.0,
            drift: 0.0,
            output: Vec::new(),
        }
    }

    /// `time` is the grid position of the first frame, or None if the device did not know it.
    pub fn put(&mut self, time: Option<f64>, frames: &[Frame], track: &mut Track) {
        // How far the reading point is ahead of where the time stamp puts it.
        let error = match (self.next, time) {
            (Some(next), Some(time)) => {
                let ideal = self.input.len() as f64 + (next as f64 - time);
                Some(self.at - ideal)
            }
            _ => None,
        };
        if let Some(error) = error {
            self.error += (error - self.error) * 0.05;
            // A pause of the sound says nothing about the clock.
            if error.abs() <= GAP {
                let learnt = self.error * frames.len() as f64 * PULL * PULL / 4.0;
                self.drift = (self.drift - learnt).clamp(-0.001, 0.001);
            }
        }
        let gap = error.is_some_and(|error| error > GAP);
        if gap || self.error.abs() > LOST {
            self.finish(track);
        }
        let next = match (self.next, time) {
            (Some(next), _) => next,
            (None, Some(time)) => {
                // Silence before the first frame lets the filter look back.
                self.input.clear();
                self.input.resize(REACH, [0.0; 2]);
                let next = time.ceil();
                self.at = REACH as f64 + next - time;
                self.error = 0.0;
                next as i64
            }
            (None, None) => return,
        };
        self.input.extend_from_slice(frames);
        self.next = Some(next);
        self.write(track);
    }

    /// Writes out the rest and starts anew with the next packet.
    pub fn finish(&mut self, track: &mut Track) {
        if self.next.is_some() {
            self.input.resize(self.input.len() + REACH, [0.0; 2]);
            self.write(track);
        }
        self.next = None;
        self.error = 0.0;
    }

    fn write(&mut self, track: &mut Track) {
        let Some(next) = self.next else { return };
        // At most 0.2 % in all, which nobody hears.
        let step = 1.0 + self.drift - (self.error * PULL).clamp(-0.001, 0.001);
        self.output.clear();
        while self.at as usize + REACH < self.input.len() {
            let whole = self.at as usize;
            let phase = ((self.at - whole as f64) * PHASES as f64).round() as usize;
            let mut sum = [0.0; 2];
            for (weight, frame) in self.kernel[phase]
                .iter()
                .zip(&self.input[whole + 1 - REACH..])
            {
                sum[0] += weight * frame[0];
                sum[1] += weight * frame[1];
            }
            self.output.push(sum);
            self.at += step;
        }
        track.put(next, &self.output);
        self.next = Some(next + self.output.len() as i64);
        let used = (self.at as usize + 1)
            .saturating_sub(REACH)
            .min(self.input.len());
        self.input.drain(..used);
        self.at -= used as f64;
    }
}

/// Fades a stretch near a cut.
pub fn fade(frames: &mut [Frame], since_cut: i64, until_cut: i64) {
    if since_cut >= FADE && until_cut - frames.len() as i64 >= FADE {
        return;
    }
    for (index, frame) in frames.iter_mut().enumerate() {
        let near = since_cut
            .saturating_add(index as i64)
            .min(until_cut - 1 - index as i64);
        let gain = (near as f32 / FADE as f32).clamp(0.0, 1.0);
        *frame = frame.map(|value| value * gain);
    }
}

/// Adds the two sources. Where both together are too loud, the peaks are bent below full scale;
/// one source alone is never changed.
pub fn mix(one: f32, other: f32) -> f32 {
    let sum = one + other;
    let knee = one.abs().max(other.abs()).clamp(0.8, 1.0);
    let (over, room) = (sum.abs() - knee, 1.0 - knee);
    if over <= 0.0 {
        sum
    } else if room > 0.0 {
        (knee + room * (over / room).tanh()).copysign(sum)
    } else {
        1f32.copysign(sum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HZ: f64 = 440.0;

    fn tone(seconds: f64) -> f32 {
        (seconds * HZ * std::f64::consts::TAU).sin() as f32 * 0.5
    }

    /// A device whose clock is 300 ppm fast, with shaky time stamps, over five minutes.
    #[test]
    fn follows_a_wrong_clock() {
        let (mut follower, mut track) = (Follower::new(), Track::default());
        let device_rate = RATE as f64 * 1.0003;
        let (mut worst, mut read) = (0.0f32, 1000i64);
        let mut out = vec![[0.0; 2]; 480];
        for packet in 0..30_000i64 {
            let first = packet * 480;
            let frames: Vec<Frame> = (0..480)
                .map(|n| [tone((first + n) as f64 / device_rate); 2])
                .collect();
            let shake = [0.0, 7.0, -5.0, 3.0][packet as usize % 4];
            let time = 1000.0 + first as f64 / device_rate * RATE as f64 + shake;
            follower.put(Some(time), &frames, &mut track);
            while read + 2000 < time as i64 {
                out.fill([0.0; 2]);
                track.add_to(read, &mut out);
                if packet > 12_000 {
                    for (n, frame) in out.iter().enumerate() {
                        let wanted = tone((read - 1000 + n as i64) as f64 / RATE as f64);
                        worst = worst.max((frame[0] - wanted).abs());
                    }
                }
                read += 480;
            }
        }
        // 0.1 is about 0.07 ms of this tone; without correction the end would be 90 ms off.
        assert!(worst < 0.1, "off by {worst}");
    }

    #[test]
    fn silence_between_sounds() {
        let (mut follower, mut track) = (Follower::new(), Track::default());
        follower.put(Some(100.0), &[[0.5; 2]; 480], &mut track);
        follower.put(Some(48_100.0), &[[0.25; 2]; 480], &mut track);
        let mut out = vec![[0.0; 2]; 49_000];
        track.add_to(0, &mut out);
        assert_eq!(out[50], [0.0; 2]);
        assert!((out[300][0] - 0.5).abs() < 0.01);
        assert_eq!(out[20_000], [0.0; 2]);
        assert!((out[48_300][0] - 0.25).abs() < 0.01);
    }

    #[test]
    fn mixing() {
        assert_eq!((mix(0.97, 0.0), mix(0.0, -0.9)), (0.97, -0.9));
        assert_eq!(mix(0.3, 0.4), 0.3 + 0.4);
        assert!(mix(0.8, 0.8) < 1.0 && mix(0.8, 0.8) > mix(0.7, 0.3));
        assert_eq!(mix(-0.7, -0.6), -mix(0.7, 0.6));
        assert!((mix(0.95, 0.01) - 0.95).abs() < 0.011);
    }

    /// Sound that stops and starts again must not look like a wrong clock.
    #[test]
    fn a_gap_teaches_nothing() {
        let (mut follower, mut track) = (Follower::new(), Track::default());
        for n in 0..50 {
            follower.put(Some(n as f64 * 10_000.0), &[[0.1; 2]; 480], &mut track);
        }
        assert_eq!(follower.drift, 0.0);
    }
}
