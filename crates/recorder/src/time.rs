//! Time of the recording. All times are in units of 100 ns; "real" ones are on the QPC clock,
//! which screen capture and WASAPI use too, "out" ones are positions in the finished film.

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub const SECOND: i64 = 10_000_000;
pub const RATE: i64 = 48_000;
/// Sound is mixed this long after it was heard, when packets of slow devices have arrived too.
pub const SOUND_DELAY: i64 = SECOND / 4;
/// Pictures reach us a few milliseconds after their time stamp.
pub const PICTURE_DELAY: i64 = SECOND / 125;
/// Further behind than this the computer slept or cannot keep up; that time is left out.
pub const TOO_LATE: i64 = 3 * SECOND;

pub fn now() -> i64 {
    let (mut count, mut per_second) = (0, 0);
    // Neither call can fail since Windows XP.
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut per_second);
    }
    (count as i128 * SECOND as i128 / per_second.max(1) as i128) as i64
}

/// Exact start of picture `n`. Never added up, so nothing drifts.
pub fn tick(n: i64, fps: u32) -> i64 {
    n * SECOND / fps as i64
}

/// Position of a time on a 48 kHz grid.
pub fn sample_at(time: i64) -> i64 {
    (time as i128 * RATE as i128 / SECOND as i128) as i64
}

/// Start of sample `n`.
pub fn time_of_sample(n: i64) -> i64 {
    (n as i128 * SECOND as i128 / RATE as i128) as i64
}

/// A stretch recorded without a pause. `length` is unknown while it still grows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    out: i64,
    real: i64,
    length: Option<i64>,
}

impl Piece {
    fn length_at(&self, now: i64) -> i64 {
        let grown = (now - self.real).max(0);
        self.length.map_or(grown, |length| length.min(grown))
    }
}

/// Samples to take from the sources, and how near they are to a cut (for a short fade).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stretch {
    /// First sample on the QPC clock; None where the film has no recorded time (its padded end).
    pub real: Option<i64>,
    pub count: usize,
    pub since_cut: i64,
    pub until_cut: i64,
}

/// What the recorder has to do now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Time was left out; ask again.
    Skipped,
    /// Write the picture of this real time.
    Write(i64),
    /// Nothing is due for this long.
    Wait(i64),
    Paused,
    /// All pictures are written, the last sound is still to come.
    Drain,
    Done,
}

/// Which real time each moment of the film shows. Pictures and sound both ask here,
/// so a pause takes exactly the same time out of both.
#[derive(Default)]
pub struct Timeline {
    pieces: Vec<Piece>,
    paused: bool,
    ended: bool,
    /// Where the next picture goes; everything before is in the file.
    written: i64,
    /// Time left out because the computer slept or could not keep up.
    missing: i64,
}

impl Timeline {
    pub fn begin(&mut self, now: i64) {
        // Paused or stopped before the first picture came: an empty piece keeps the start time.
        let length = (self.paused || self.ended).then_some(0);
        self.pieces = vec![Piece {
            out: 0,
            real: now,
            length,
        }];
    }

    pub fn pause(&mut self, now: i64) {
        if !self.ended {
            self.paused = true;
            self.close(now);
        }
    }

    pub fn resume(&mut self, now: i64) {
        if self.paused && !self.ended {
            self.paused = false;
            if !self.pieces.is_empty() {
                let out = self.position(now);
                self.pieces.push(Piece {
                    out,
                    real: now,
                    length: None,
                });
            }
        }
    }

    pub fn end(&mut self, now: i64) {
        self.close(now);
        self.ended = true;
    }

    /// Ends the running piece. If the computer has just slept, the recorder had no chance yet to
    /// leave that time out, so it is done here.
    fn close(&mut self, now: i64) {
        if self.cut(now) {
            return;
        }
        if let Some(last) = self.pieces.last_mut() {
            last.length = Some(last.length_at(now));
        }
    }

    /// Cuts the film at the last written picture if that is too long ago.
    fn cut(&mut self, now: i64) -> bool {
        let late = self.position(now) - self.written;
        let Some(index) = self.find(self.written).filter(|_| late > TOO_LATE) else {
            return false;
        };
        self.pieces.truncate(index + 1);
        let piece = &mut self.pieces[index];
        piece.length = Some(self.written - piece.out);
        self.missing += late;
        true
    }

    /// Leaves out the time since the last written picture if that is too much to catch up with.
    fn skip(&mut self, now: i64) -> bool {
        let running = self
            .pieces
            .last()
            .is_some_and(|piece| piece.length.is_none());
        let skipped = running && self.cut(now);
        if skipped {
            self.pieces.push(Piece {
                out: self.written,
                real: now,
                length: None,
            });
        }
        skipped
    }

    /// Tells that all pictures before `out` are written.
    pub fn wrote(&mut self, out: i64) {
        self.written = out;
    }

    pub fn missing(&self) -> i64 {
        self.missing
    }

    pub fn step(&mut self, now: i64) -> Step {
        if self.skip(now) {
            return Step::Skipped;
        }
        match self.real(self.written) {
            Some(real) if now >= real + PICTURE_DELAY => Step::Write(real),
            Some(real) => Step::Wait(real + PICTURE_DELAY - now),
            None if !self.ended => Step::Paused,
            // Even a recording stopped at once has one picture; a file without any is none.
            None if self.written == 0 => Step::Write(now),
            None if self.position(now - SOUND_DELAY) < self.position(i64::MAX / 4) => Step::Drain,
            None => Step::Done,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// How much film there was at the real time `now`.
    pub fn position(&self, now: i64) -> i64 {
        self.pieces.iter().map(|piece| piece.length_at(now)).sum()
    }

    fn find(&self, out: i64) -> Option<usize> {
        self.pieces.iter().rposition(|piece| piece.out <= out)
    }

    /// The real time shown at `out`; None if the recording has not got there (paused or ended).
    pub fn real(&self, out: i64) -> Option<i64> {
        let piece = self.pieces[self.find(out)?];
        let into = out - piece.out;
        piece
            .length
            .is_none_or(|length| into < length)
            .then_some(piece.real + into)
    }

    /// Splits `count` film samples from `from` at the cuts.
    pub fn stretches(&self, from: i64, count: usize) -> Vec<Stretch> {
        let mut result = Vec::new();
        let (mut at, end) = (from, from + count as i64);
        while at < end {
            // The first piece that owns this sample; empty pieces own none.
            let owner = self
                .pieces
                .iter()
                .enumerate()
                .rfind(|(_, piece)| first_sample(piece.out) <= at);
            let Some((index, piece)) = owner else { break };
            let start = first_sample(piece.out);
            let stop = piece
                .length
                .map_or(i64::MAX, |length| first_sample(piece.out + length));
            let next = self
                .pieces
                .get(index + 1)
                .map(|next| first_sample(next.out));
            if at >= stop {
                let count = (next.unwrap_or(end).min(end) - at) as usize;
                result.push(Stretch {
                    real: None,
                    count,
                    since_cut: 0,
                    until_cut: 0,
                });
                break;
            }
            let count = (stop.min(end) - at) as usize;
            result.push(Stretch {
                real: Some(sample_at(piece.real) + at - start),
                count,
                since_cut: if index == 0 { i64::MAX } else { at - start },
                until_cut: stop.saturating_sub(at),
            });
            at += count as i64;
        }
        result
    }
}

/// First sample at or after a time.
fn first_sample(out: i64) -> i64 {
    ((out as i128 * RATE as i128 + SECOND as i128 - 1) / SECOND as i128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_are_exact() {
        assert_eq!(tick(60, 60), SECOND);
        assert_eq!(tick(1, 60), 166_666);
        assert_eq!(tick(216_000, 60), 3600 * SECOND);
    }

    #[test]
    fn pause_leaves_both_tracks_together() {
        let mut line = Timeline::default();
        line.begin(1000 * SECOND);
        line.pause(1002 * SECOND);
        assert_eq!(line.position(1005 * SECOND), 2 * SECOND);
        assert_eq!(line.real(2 * SECOND), None);
        line.resume(1010 * SECOND);
        assert_eq!(line.real(SECOND), Some(1001 * SECOND));
        assert_eq!(line.real(2 * SECOND), Some(1010 * SECOND));
        assert_eq!(line.position(1011 * SECOND), 3 * SECOND);

        let parts = line.stretches(2 * RATE - 10, 30);
        assert_eq!(
            (parts[0].real, parts[0].count, parts[0].until_cut),
            (Some(1002 * RATE - 10), 10, 10)
        );
        assert_eq!(
            (parts[1].real, parts[1].count, parts[1].since_cut),
            (Some(1010 * RATE), 20, 0)
        );

        line.end(1011 * SECOND);
        assert_eq!(line.position(1050 * SECOND), 3 * SECOND);
        assert_eq!(line.stretches(3 * RATE, 5)[0].real, None);
    }

    /// Runs the recorder's loop on a made-up clock until the end; returns the pictures.
    fn run(line: &mut Timeline, mut now: i64, mut pictures: i64) -> i64 {
        for _ in 0..10_000 {
            match line.step(now) {
                Step::Skipped => {}
                Step::Write(_) => {
                    pictures += 1;
                    line.wrote(tick(pictures, 60));
                }
                Step::Wait(time) => now += time,
                Step::Drain => now += SOUND_DELAY / 4,
                Step::Paused => panic!("a stopped recording waits"),
                Step::Done => return pictures,
            }
        }
        panic!("no end after {pictures} pictures");
    }

    #[test]
    fn stopped_before_the_first_picture() {
        let mut line = Timeline::default();
        line.end(5);
        line.begin(10);
        assert_eq!(run(&mut line, 10, 0), 1);

        let mut line = Timeline::default();
        line.pause(1);
        line.begin(10);
        assert_eq!(line.step(20), Step::Paused);
        line.end(30);
        assert_eq!(run(&mut line, 30, 0), 1);
    }

    /// Two seconds of film, then eight hours of sleep.
    fn slept() -> (Timeline, i64) {
        let mut line = Timeline::default();
        line.begin(0);
        line.wrote(2 * SECOND);
        (line, 8 * 3600 * SECOND)
    }

    #[test]
    fn sleep_is_left_out() {
        let (mut line, now) = slept();
        assert_eq!(line.step(now), Step::Skipped);
        assert_eq!(line.missing(), now - 2 * SECOND);
        assert_eq!(line.position(now + SECOND), 3 * SECOND);
        assert_eq!(line.real(2 * SECOND), Some(now));
        line.end(now + SECOND);
        assert_eq!(run(&mut line, now + SECOND, 120), 180);
    }

    #[test]
    fn stop_or_pause_right_after_sleep() {
        let (mut line, now) = slept();
        line.end(now);
        assert_eq!(run(&mut line, now, 120), 120);

        let (mut line, now) = slept();
        line.pause(now);
        assert_eq!(line.position(now), 2 * SECOND);
        assert_eq!(line.step(now), Step::Paused);
        line.resume(now + SECOND);
        line.end(now + 2 * SECOND);
        assert_eq!(run(&mut line, now + 2 * SECOND, 120), 180);
    }

    /// A long pause is not lateness, even with a last picture still to be written.
    #[test]
    fn long_pause_loses_nothing() {
        let mut line = Timeline::default();
        line.begin(0);
        line.wrote(tick(119, 60));
        line.pause(2 * SECOND);
        line.resume(900 * SECOND);
        line.end(901 * SECOND);
        assert_eq!(run(&mut line, 901 * SECOND, 119), 180);
        assert_eq!(line.missing(), 0);
    }
}
