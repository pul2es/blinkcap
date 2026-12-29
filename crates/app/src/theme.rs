//! Six colours for a theme; every other tone is mixed from them.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

impl Rgba {
    pub const fn hex(v: u32) -> Self {
        Self(
            ((v >> 16) & 255) as f32 / 255.,
            ((v >> 8) & 255) as f32 / 255.,
            (v & 255) as f32 / 255.,
            1.,
        )
    }
    pub fn parse(s: &str) -> Option<Self> {
        u32::from_str_radix(s.strip_prefix('#')?, 16)
            .ok()
            .map(Self::hex)
    }
    pub fn a(self, a: f32) -> Self {
        Self(self.0, self.1, self.2, self.3 * a)
    }
    /// `t` of this, the rest of `under`.
    pub fn over(self, t: f32, under: Rgba) -> Self {
        let m = |a: f32, b: f32| a * t + b * (1. - t);
        Self(
            m(self.0, under.0),
            m(self.1, under.1),
            m(self.2, under.2),
            m(self.3, under.3),
        )
    }
    fn light(self) -> f32 {
        let l = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * l(self.0) + 0.7152 * l(self.1) + 0.0722 * l(self.2)
    }
    pub fn contrast(self, o: Rgba) -> f32 {
        let (a, b) = (self.light(), o.light());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

pub const WHITE: Rgba = Rgba::hex(0xffffff);
pub const RED: Rgba = Rgba::hex(0xff453a);
/// What the marks can be drawn in.
pub const INKS: [&str; 6] = [
    "#ff3b4e", "#ffb020", "#22c07a", "#2f8cff", "#ffffff", "#14161a",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    pub page: Rgba,
    pub ink: Rgba,
    pub shell: Rgba,
    pub shell_ink: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    /// Surface of what floats.
    pub float: Rgba,
    /// Small text on `float`, and on `page`.
    pub small: Rgba,
    pub page_small: Rgba,
    pub shadow: f32,
}

type Row = (&'static str, [u32; 6]);
const ROWS: [Row; 12] = [
    ("Graphite", [0x19191b, 0xececee, 0x202022, 0xececee, 0x5b9cf0, 0x0b1c33]),
    ("Ink", [0x141a26, 0xe4eaf6, 0x1a2130, 0xe4eaf6, 0x82b1ff, 0x0a1a35]),
    ("Pine", [0x121b17, 0xe3eee8, 0x18241f, 0xe3eee8, 0x6fcf9f, 0x06240f]),
    ("Plum", [0x1d1622, 0xf1e8f5, 0x271d2d, 0xf1e8f5, 0xd59cf0, 0x2c0b3b]),
    ("Snow", [0xffffff, 0x1f2126, 0xf1f2f4, 0x1f2126, 0x2468c4, 0xffffff]),
    ("Sky", [0xffffff, 0x0c2c4a, 0xcbe3f8, 0x0c2c4a, 0x0d68b5, 0xffffff]),
    ("Lilac", [0xfefdff, 0x2b1f55, 0xdfd8fa, 0x2b1f55, 0x6845c7, 0xffffff]),
    ("Rose", [0xfffcfd, 0x4a1025, 0xfbd9e3, 0x4a1025, 0xc22b5c, 0xffffff]),
    ("Peach", [0xfffdfb, 0x4a2412, 0xffdbc5, 0x4a2412, 0xb5460f, 0xffffff]),
    ("Butter", [0xfffefa, 0x2f2604, 0xfaeab2, 0x2f2604, 0x856200, 0xffffff]),
    ("Sage", [0xfcfefc, 0x17371f, 0xd3e7d2, 0x17371f, 0x2b7843, 0xffffff]),
    ("Lagoon", [0xfbfefe, 0x0a3838, 0xc3eae7, 0x0a3838, 0x08706f, 0xffffff]),
];

fn tone(hue: f32, strong: f32, light: f32) -> Rgba {
    let a = strong * light.min(1. - light);
    let f = |n: f32| {
        let k = (n + hue / 30.).rem_euclid(12.);
        light - a * (k - 3.).min(9. - k).clamp(-1., 1.)
    };
    Rgba(f(0.), f(8.), f(4.), 1.)
}

/// `ink` at the strength `t` on `ground`, stronger if it could not be read.
fn readable(ink: Rgba, ground: Rgba, mut t: f32) -> Rgba {
    while t < 1. && ink.over(t, ground).contrast(ground) < 4.5 {
        t += 0.02;
    }
    ink.over(t.min(1.), ground)
}

fn build((name, c): &Row) -> Theme {
    let [page, ink, shell, shell_ink, accent, on_accent] = c.map(Rgba::hex);
    let dark = page.contrast(WHITE) > page.contrast(Rgba::hex(0));
    let float = if dark { ink.over(0.07, page) } else { page };
    let t = if dark { 0.64 } else { 0.70 };
    Theme {
        name,
        page,
        ink,
        shell,
        shell_ink,
        accent,
        on_accent,
        float,
        small: readable(ink, float, t),
        page_small: readable(ink, page, t),
        shadow: if dark { 0.5 } else { 0.22 },
    }
}

pub fn all() -> impl Iterator<Item = Theme> {
    ROWS.iter().map(build)
}

pub fn named(name: &str) -> Theme {
    all()
        .find(|t| t.name == name)
        .unwrap_or_else(|| build(&ROWS[0]))
}

impl Theme {
    pub fn is_dark(&self) -> bool {
        self.page.contrast(WHITE) > self.page.contrast(Rgba::hex(0))
    }

    /// Always black, for what lies on films and pictures.
    pub fn black(&self) -> Theme {
        let ground = Rgba::hex(0);
        Theme {
            page: ground,
            float: ground,
            ink: WHITE,
            small: Rgba::hex(0xa8a8ae),
            shadow: 0.3,
            ..*self
        }
    }

    /// The evening sky at the top of the settings: two tones from above to below, and two lights.
    /// The sky has the hue of the accent, the lights are always warm.
    pub fn sky(&self) -> [Rgba; 4] {
        let Rgba(a, b, c, _) = self.accent;
        let (most, least) = (a.max(b).max(c), a.min(b).min(c));
        let d = (most - least).max(0.001);
        let hue = 60.
            * if most == a {
                ((b - c) / d).rem_euclid(6.)
            } else if most == b {
                (c - a) / d + 2.
            } else {
                (a - b) / d + 4.
            };
        // Orange and yellow would be a brown sky; wine and plum are what comes before them.
        let hue = if (10. ..80.).contains(&hue) { hue - 60. } else { hue };
        [tone(hue + 4., 0.54, 0.36), tone(hue + 14., 0.42, 0.34), Rgba::hex(0xf3a06b), Rgba::hex(0xc4567a)]
    }

    /// All tones on the way to another theme.
    pub fn blend(self, to: Theme, t: f32) -> Theme {
        let m = |a: Rgba, b: Rgba| b.over(t, a);
        Theme {
            name: to.name,
            page: m(self.page, to.page),
            ink: m(self.ink, to.ink),
            shell: m(self.shell, to.shell),
            shell_ink: m(self.shell_ink, to.shell_ink),
            accent: m(self.accent, to.accent),
            on_accent: m(self.on_accent, to.on_accent),
            float: m(self.float, to.float),
            small: m(self.small, to.small),
            page_small: m(self.page_small, to.page_small),
            shadow: self.shadow + (to.shadow - self.shadow) * t,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_can_be_read_in_every_theme() {
        for t in all() {
            assert!(t.small.contrast(t.float) >= 4.45, "{}", t.name);
            assert!(t.page_small.contrast(t.page) >= 4.45, "{}", t.name);
            assert!(t.on_accent.contrast(t.accent) >= 4.45, "{}", t.name);
        }
    }
}
