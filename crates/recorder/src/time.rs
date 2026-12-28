//! Time of the recording. All times are in units of 100 ns; "real" ones are on the QPC clock,
//! which screen capture and WASAPI use too, "out" ones are positions in the finished film.

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub const SECOND: i64 = 10_000_000;
pub const RATE: i64 = 48_000;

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

/// Which real time each moment of the film shows. Pictures and sound both ask here,
/// so a pause takes exactly the same time out of both.
#[derive(Default)]
pub struct Timeline {
    pieces: Vec<Piece>,
    paused: bool,
    ended: bool,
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

    fn close(&mut self, now: i64) {
        if let Some(last) = self.pieces.last_mut() {
            last.length = Some(last.length_at(now));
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

    /// Leaves out the time from `out` until now: the computer slept, or could not keep up.
    /// Only a running recording can skip.
    pub fn skip(&mut self, out: i64, now: i64) -> bool {
        let running = self
            .pieces
            .last()
            .is_some_and(|piece| piece.length.is_none());
        let Some(index) = self.find(out).filter(|_| running) else {
            return false;
        };
        self.pieces.truncate(index + 1);
        let piece = &mut self.pieces[index];
        piece.length = Some(out - piece.out);
        self.pieces.push(Piece {
            out,
            real: now,
            length: None,
        });
        true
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

    #[test]
    fn sleep_is_left_out() {
        let mut line = Timeline::default();
        line.begin(0);
        assert!(line.skip(4 * SECOND, 900 * SECOND));
        assert_eq!(line.position(901 * SECOND), 5 * SECOND);
        assert_eq!(line.real(4 * SECOND), Some(900 * SECOND));
        line.pause(901 * SECOND);
        assert!(!line.skip(5 * SECOND, 2000 * SECOND));
    }

    #[test]
    fn stopped_before_the_first_picture() {
        let mut line = Timeline::default();
        line.end(5);
        line.begin(10);
        assert_eq!(line.position(100), 0);
        assert_eq!(line.real(0), None);
    }
}
