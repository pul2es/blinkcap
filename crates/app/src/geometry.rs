//! Points and rectangles. On the desktop they are physical pixels of the
//! whole virtual desktop, inside a panel they are logical ones.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct P {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn p(x: f32, y: f32) -> P {
    P { x, y }
}

pub const fn r(x: f32, y: f32, w: f32, h: f32) -> R {
    R { x, y, w, h }
}

impl P {
    pub fn far(self, o: P) -> f32 {
        (self.x - o.x).hypot(self.y - o.y)
    }
    pub fn add(self, o: P) -> P {
        p(self.x + o.x, self.y + o.y)
    }
    pub fn sub(self, o: P) -> P {
        p(self.x - o.x, self.y - o.y)
    }
}

impl R {
    pub fn between(a: P, b: P) -> R {
        r(
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        )
    }
    pub fn right(self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }
    pub fn has(self, q: P) -> bool {
        q.x >= self.x && q.y >= self.y && q.x < self.right() && q.y < self.bottom()
    }
    pub fn grow(self, by: f32) -> R {
        r(
            self.x - by,
            self.y - by,
            (self.w + 2. * by).max(0.),
            (self.h + 2. * by).max(0.),
        )
    }
    pub fn shift(self, by: P) -> R {
        r(self.x + by.x, self.y + by.y, self.w, self.h)
    }
    pub fn times(self, k: f32) -> R {
        r(self.x * k, self.y * k, self.w * k, self.h * k)
    }
    pub fn meet(self, o: R) -> R {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        r(
            x,
            y,
            (self.right().min(o.right()) - x).max(0.),
            (self.bottom().min(o.bottom()) - y).max(0.),
        )
    }
    pub fn area(self) -> f32 {
        self.w * self.h
    }
    pub fn middle(self) -> P {
        p(self.x + self.w / 2., self.y + self.h / 2.)
    }
    /// Whole pixels.
    pub fn whole(self) -> R {
        let (x, y) = (self.x.round(), self.y.round());
        r(x, y, self.right().round() - x, self.bottom().round() - y)
    }
    /// Moved into `o`, as far as it fits.
    pub fn within(self, o: R) -> R {
        R {
            x: self.x.min(o.right() - self.w).max(o.x),
            y: self.y.min(o.bottom() - self.h).max(o.y),
            ..self
        }
    }
    pub fn blend(self, to: R, t: f32) -> R {
        let m = |a: f32, b: f32| a + (b - a) * t;
        r(
            m(self.x, to.x),
            m(self.y, to.y),
            m(self.w, to.w),
            m(self.h, to.h),
        )
    }
}

/// Pulls the sides named in `sides` ("n", "se", ...) by `d`; never smaller than `least`.
pub fn pull(o: R, sides: &str, d: P, least: f32) -> R {
    let mut q = o;
    if sides.contains('w') {
        let dx = d.x.min(o.w - least);
        q.x += dx;
        q.w -= dx;
    }
    if sides.contains('e') {
        q.w = (o.w + d.x).max(least);
    }
    if sides.contains('n') {
        let dy = d.y.min(o.h - least);
        q.y += dy;
        q.h -= dy;
    }
    if sides.contains('s') {
        q.h = (o.h + d.y).max(least);
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pulled_side_stops_before_the_other() {
        let o = r(10., 10., 100., 50.);
        assert_eq!(pull(o, "w", p(200., 0.), 20.), r(90., 10., 20., 50.));
        assert_eq!(pull(o, "se", p(-200., 5.), 20.), r(10., 10., 20., 55.));
    }

    #[test]
    fn meeting_of_strangers_is_empty() {
        assert_eq!(r(0., 0., 5., 5.).meet(r(9., 9., 5., 5.)).area(), 0.);
    }
}
