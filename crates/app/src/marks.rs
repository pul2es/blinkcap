//! What is drawn on a picture: arrows, boxes, lines, words and blurred places.
//! All in pixels of the desktop.

use windows::{
    Win32::Graphics::Direct2D::{ID2D1Bitmap1, ID2D1Geometry, ID2D1PathGeometry},
    core::Interface,
};

use crate::{
    geometry::{P, R, p, r},
    gfx::{Gfx, Image},
    theme::Rgba,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Arrow,
    Box,
    Pen,
    Text,
    Blur,
}

/// Tool, name in the settings, icon, tip and key.
pub const TOOLS: [(Tool, &str, &str, &str, u16); 5] = [
    (Tool::Arrow, "arrow", "arrow-up-right-bold", "Arrow  A", b'A' as u16),
    (Tool::Box, "box", "square-bold", "Box  B", b'B' as u16),
    (Tool::Pen, "pen", "pencil-simple-fill", "Pen  P", b'P' as u16),
    (Tool::Text, "text", "text-t-bold", "Text  T", b'T' as u16),
    (Tool::Blur, "blur", "drop-half-bottom-fill", "Blur  U", b'U' as u16),
];

#[derive(Clone)]
pub enum Shape {
    Arrow(P, P),
    Box(R),
    Pen(Vec<P>),
    Text(P, String),
    Blur(R, Option<ID2D1Bitmap1>),
}

#[derive(Clone)]
pub struct Mark {
    pub shape: Shape,
    pub ink: Rgba,
    /// How far it was moved after it was drawn.
    pub by: P,
    /// Of the screen it was drawn on.
    pub scale: f32,
}

pub const TEXT: f32 = 22.;
const LINE: f32 = 4.;

pub fn on(ink: Rgba) -> Rgba {
    let dark = Rgba::hex(0x14161a);
    if ink.contrast(crate::theme::WHITE) < 2.4 {
        dark
    } else {
        crate::theme::WHITE
    }
}

fn arrow(a: P, b: P, k: f32) -> String {
    let far = a.far(b).max(1.);
    let (ux, uy) = ((b.x - a.x) / far, (b.y - a.y) / far);
    let head = (24. * k).min(far * 0.55);
    let n = |s: f32, o: f32| format!("{},{}", a.x + ux * s - uy * o, a.y + uy * s + ux * o);
    format!(
        "M{} L{} L{} L{} L{} L{} L{}Z",
        n(0., 1.3 * k),
        n(far - head * 0.82, 3.2 * k),
        n(far - head, head * 0.5),
        n(far, 0.),
        n(far - head, -head * 0.5),
        n(far - head * 0.82, -3.2 * k),
        n(0., -1.3 * k)
    )
}

fn stroke(points: &[P]) -> String {
    let Some(a) = points.first() else {
        return String::new();
    };
    let mut d = format!("M{},{}", a.x, a.y);
    for w in points.windows(2).skip(1) {
        d += &format!(
            "Q{},{} {},{}",
            w[0].x,
            w[0].y,
            (w[0].x + w[1].x) / 2.,
            (w[0].y + w[1].y) / 2.
        );
    }
    if let Some(z) = points.last() {
        d += &format!("L{},{}", z.x, z.y);
    }
    d
}

impl Mark {
    fn shape_of(&self, g: &Gfx) -> Option<ID2D1PathGeometry> {
        match &self.shape {
            Shape::Arrow(a, b) => g.path(&arrow(*a, *b, self.scale)).ok(),
            Shape::Pen(points) => g.path(&stroke(points)).ok(),
            _ => None,
        }
    }

    /// Where it lies, moved.
    pub fn place(&self, g: &Gfx) -> R {
        match &self.shape {
            Shape::Arrow(a, b) => R::between(*a, *b).grow(8. * self.scale),
            Shape::Box(q) | Shape::Blur(q, _) => *q,
            Shape::Pen(all) => {
                let first = all.first().copied().unwrap_or_default();
                let (mut a, mut b) = (first, first);
                for q in all {
                    a = p(a.x.min(q.x), a.y.min(q.y));
                    b = p(b.x.max(q.x), b.y.max(q.y));
                }
                R::between(a, b).grow(LINE * self.scale)
            }
            Shape::Text(at, s) => text_place(g, *at, s, self.scale),
        }
        .shift(self.by)
    }

    pub fn has(&self, g: &Gfx, at: P) -> bool {
        let near = 7. * self.scale;
        if !self.place(g).grow(near).has(at) {
            return false;
        }
        let q = at.sub(self.by);
        match &self.shape {
            Shape::Box(b) => !b.grow(-near).has(q) || b.w.min(b.h) < near * 2.,
            Shape::Text(..) | Shape::Blur(..) => self.place(g).has(at),
            Shape::Arrow(a, b) => near_line(q, *a, *b) < near,
            Shape::Pen(all) => {
                all.windows(2).any(|w| near_line(q, w[0], w[1]) < near)
                    || all.first().is_some_and(|a| a.far(q) < near)
            }
        }
    }

    /// `origin`: what of the desktop lies at the corner of what is drawn on.
    pub fn draw(&self, g: &Gfx, origin: P) {
        let k = self.scale;
        let at = self.by.sub(origin);
        g.place(1., at);
        match &self.shape {
            Shape::Arrow(..) => {
                if let Some(s) = self.shape_of(g).and_then(|s| s.cast::<ID2D1Geometry>().ok()) {
                    g.fill_shape(&s, self.ink);
                    g.draw_shape(&s, 2.4 * k, self.ink);
                }
            }
            Shape::Pen(all) => {
                if all.len() < 2 {
                    if let Some(a) = all.first() {
                        g.fill(R::between(*a, *a).grow(LINE * k / 2.), LINE * k / 2., self.ink);
                    }
                } else if let Some(s) = self.shape_of(g).and_then(|s| s.cast::<ID2D1Geometry>().ok())
                {
                    g.draw_shape(&s, LINE * k, self.ink);
                }
            }
            Shape::Box(q) => g.frame(q.grow(LINE * k / 2.), 8. * k, LINE * k, self.ink),
            Shape::Text(q, s) => {
                g.fill(text_place(g, *q, s, k), 7. * k, self.ink);
                if let Ok(l) = g.layout(s, TEXT * k, 600, None) {
                    g.draw_layout(&l, p(q.x, q.y), on(self.ink));
                }
            }
            Shape::Blur(q, Some(b)) => g.image(b, *q, None, 1., true),
            Shape::Blur(..) => {}
        }
        g.place(1., P::default());
    }
}

/// The ground under words whose text begins at `at`.
pub fn text_place(g: &Gfx, at: P, s: &str, k: f32) -> R {
    let (w, h) = g
        .layout(if s.is_empty() { " " } else { s }, TEXT * k, 600, None)
        .map_or((0., 0.), |l| Gfx::measure(&l));
    r(at.x - 9. * k, at.y - 1. * k, w.max(2.) + 18. * k, h + 2. * k)
}

fn near_line(q: P, a: P, b: P) -> f32 {
    let e = b.sub(a);
    let long = e.x * e.x + e.y * e.y;
    let t = if long == 0. {
        0.
    } else {
        (((q.x - a.x) * e.x + (q.y - a.y) * e.y) / long).clamp(0., 1.)
    };
    q.far(p(a.x + e.x * t, a.y + e.y * t))
}

/// Few large squares of mean colour, slightly falsified. Nothing of what was
/// there can be worked out again, unlike with a real blur.
pub fn hide(from: &Image, square: f32) -> Image {
    let square = square.max(4.);
    let w = ((from.w as f32 / square).round() as u32).max(1);
    let h = ((from.h as f32 / square).round() as u32).max(1);
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    let mut noise = 0x9e37_79b9_u32 ^ (from.w << 16) ^ from.h;
    for y in 0..h {
        let rows = (y * from.h / h)..((y + 1) * from.h / h).max(y * from.h / h + 1);
        for x in 0..w {
            let line = (x * from.w / w)..((x + 1) * from.w / w).max(x * from.w / w + 1);
            let (mut sum, mut n) = ([0u64; 3], 0u64);
            for py in rows.clone() {
                for px in line.clone() {
                    let i = ((py * from.w + px) * 4) as usize;
                    for (s, v) in sum.iter_mut().zip(&from.bgra[i..i + 3]) {
                        *s += u64::from(*v);
                    }
                    n += 1;
                }
            }
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let off = (noise % 13) as i64 - 6;
            for s in sum {
                bgra.push(((s / n.max(1)) as i64 + off).clamp(0, 255) as u8);
            }
            bgra.push(255);
        }
    }
    Image { w, h, bgra }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_text_is_gone() {
        // Black and white columns, as fine as letters, end as nearly one grey.
        let (w, h) = (160, 32);
        let bgra = (0..w * h)
            .flat_map(|i| {
                let v = if (i % w) / 2 % 2 == 0 { 0 } else { 255 };
                [v, v, v, 255]
            })
            .collect();
        let out = hide(&Image { w, h, bgra }, 16.);
        assert_eq!((out.w, out.h), (10, 2));
        assert!(out.bgra.chunks(4).all(|c| (110..=145).contains(&c[0])));
    }

    #[test]
    fn a_tiny_place_can_be_hidden() {
        let one = Image { w: 1, h: 1, bgra: vec![9, 9, 9, 255] };
        assert_eq!(hide(&one, 16.).bgra.len(), 4);
    }
}
