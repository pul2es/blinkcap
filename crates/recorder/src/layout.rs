//! Sizes: what part of the screen is taken and where it lands in the picture.

use crate::{Quality, Rect};

impl Rect {
    pub(crate) fn width(&self) -> i32 {
        self.right - self.left
    }

    pub(crate) fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub(crate) fn common(&self, other: &Rect) -> Option<Rect> {
        let rect = Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (rect.width() > 0 && rect.height() > 0).then_some(rect)
    }
}

/// The most an encoder is asked for. H.264 counts in blocks of 16x16 pixels.
#[derive(Clone, Copy)]
pub struct Limit {
    side: u32,
    blocks: u32,
}

/// Level 5.2 of H.264, the highest that graphics cards and editors commonly take, allows 36 864
/// blocks a picture and 2 073 600 a second. The smaller ones are for cards that can do less.
pub fn hardware(fps: u32) -> [Limit; 3] {
    let most = Limit {
        side: 4096,
        blocks: (2_073_600 / fps).min(36_864),
    };
    let uhd = Limit {
        side: 3840,
        blocks: (240 * 135).min(most.blocks),
    };
    [most, uhd, SOFTWARE]
}

/// The encoder of Windows runs on the processor: more than Full HD would not keep up.
pub const SOFTWARE: Limit = Limit {
    side: 1920,
    blocks: 120 * 75,
};

fn blocks((width, height): (u32, u32)) -> u32 {
    width.div_ceil(16) * height.div_ceil(16)
}

/// Hardware encoders refuse very small pictures; those get black edges.
const LEAST: (u32, u32) = (160, 64);

fn even(value: f64) -> u32 {
    ((value / 2.0).round() as u32 * 2).max(2)
}

/// Size of the film for a source of this size.
pub fn canvas(width: u32, height: u32, limit: Limit) -> (u32, u32) {
    // An odd last column or row is left out rather than blurring the whole picture by scaling.
    let (width, height) = ((width & !1).max(2), (height & !1).max(2));
    let mut scale = (limit.side as f64 / width.max(height) as f64).min(1.0);
    loop {
        let fit = |side: u32| {
            if scale < 1.0 {
                even(side as f64 * scale)
            } else {
                side
            }
        };
        let size = (fit(width), fit(height));
        if blocks(size) <= limit.blocks {
            return (size.0.max(LEAST.0), size.1.max(LEAST.1));
        }
        // Whole blocks do not shrink evenly, so go down in small steps.
        scale *= 0.999;
    }
}

/// Which part of the source is used and where it goes in the film. A source that no longer has
/// the size of the film is centred, and made smaller if it does not fit, never larger.
pub fn place(source: Rect, canvas: (u32, u32)) -> (Rect, Rect) {
    let (width, height) = ((source.width() & !1).max(2), (source.height() & !1).max(2));
    let source = Rect {
        right: source.left + width,
        bottom: source.top + height,
        ..source
    };
    let (across, down) = (canvas.0 as i32, canvas.1 as i32);
    let scale = (across as f64 / width as f64)
        .min(down as f64 / height as f64)
        .min(1.0);
    let fit = |side: i32, room: i32| {
        let size = if scale < 1.0 {
            even(side as f64 * scale) as i32
        } else {
            side
        };
        // Rounding must not leave a black hairline.
        if room - size <= 2 && scale < 1.0 {
            room
        } else {
            size.min(room)
        }
    };
    let (w, h) = (fit(width, across), fit(height, down));
    let (left, top) = (((across - w) / 2) & !1, ((down - h) / 2) & !1);
    (
        source,
        Rect {
            left,
            top,
            right: left + w,
            bottom: top + h,
        },
    )
}

/// Mean bits per second. 25 Mbit/s for 2560x1440 at 60 fps; larger pictures and higher rates
/// have more in common with their neighbours, so they need less than in proportion.
pub fn bit_rate(size: (u32, u32), fps: u32, quality: Quality) -> u32 {
    let pixels = size.0 as f64 * size.1 as f64 / (2560.0 * 1440.0);
    let rate = 25e6 * pixels.powf(0.85) * (fps as f64 / 60.0).powf(0.7);
    match quality {
        Quality::High => rate.max(2e6) as u32,
        Quality::Small => (rate * 0.36).max(1e6) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn film_sizes() {
        let [most, uhd, _] = hardware(60);
        assert_eq!(canvas(1920, 1080, most), (1920, 1080));
        assert_eq!(canvas(641, 361, most), (640, 360));
        assert_eq!(canvas(5120, 1440, most), (4096, 1152));
        assert_eq!(canvas(2160, 3840, most), (2160, 3840));
        assert_eq!(canvas(5120, 2880, uhd), (3840, 2160));
        assert_eq!(canvas(3840, 2160, SOFTWARE), (1920, 1080));
        assert_eq!(canvas(31, 9, most), (160, 64));
    }

    #[test]
    fn hardware_takes_large_screens() {
        let [fast, ..] = hardware(60);
        let [slow, ..] = hardware(30);
        assert_eq!(canvas(4096, 2160, fast), (4096, 2160));
        assert_eq!(canvas(4096, 2304, slow), (4096, 2304));
        for (width, height) in [
            (4096, 2304),
            (3840, 2400),
            (5120, 2880),
            (6016, 3384),
            (2400, 3840),
        ] {
            let size = canvas(width, height, fast);
            assert!(
                blocks(size) * 60 <= 2_073_600 && blocks(size) > 33_500,
                "{size:?}"
            );
            let bend = size.0 as f64 / size.1 as f64 / (width as f64 / height as f64);
            assert!((bend - 1.0).abs() < 0.002, "{size:?}");
        }
    }

    #[test]
    fn places() {
        let film = (800, 600);
        assert_eq!(
            place(rect(10, 20, 811, 621), film),
            (rect(10, 20, 810, 620), rect(0, 0, 800, 600))
        );
        assert_eq!(
            place(rect(0, 0, 400, 300), film).1,
            rect(200, 150, 600, 450)
        );
        assert_eq!(place(rect(0, 0, 1600, 600), film).1, rect(0, 150, 800, 450));
        assert_eq!(
            place(rect(0, 0, 5120, 1440), (4096, 1152)).1,
            rect(0, 0, 4096, 1152)
        );
    }

    #[test]
    fn rates() {
        assert_eq!(bit_rate((2560, 1440), 60, Quality::High), 25_000_000);
        assert!(bit_rate((1920, 1080), 30, Quality::Small) < 5_000_000);
    }
}
