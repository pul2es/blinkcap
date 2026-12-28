//! Reads the `d` of an SVG path.

use crate::geometry::{P, p};

pub trait Pen {
    fn start(&mut self, at: P);
    fn line(&mut self, to: P);
    fn curve(&mut self, a: P, b: P, to: P);
    fn arc(&mut self, radii: P, turn: f32, large: bool, sweep: bool, to: P);
    fn end(&mut self, close: bool);
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn skip(&mut self) {
        while self
            .text
            .get(self.at)
            .is_some_and(|c| c.is_ascii_whitespace() || *c == b',')
        {
            self.at += 1;
        }
    }
    fn letter(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.text.get(self.at)?;
        c.is_ascii_alphabetic().then(|| {
            self.at += 1;
            c
        })
    }
    fn number(&mut self) -> Option<f32> {
        self.skip();
        let from = self.at;
        let mut dot = false;
        while let Some(&c) = self.text.get(self.at) {
            let sign = c == b'-' || c == b'+';
            let after_e = self.at > from && self.text[self.at - 1].eq_ignore_ascii_case(&b'e');
            match c {
                b'0'..=b'9' => {}
                b'.' if !dot => dot = true,
                b'e' | b'E' if self.at > from => {}
                _ if sign && (self.at == from || after_e) => {}
                _ => break,
            }
            self.at += 1;
        }
        std::str::from_utf8(&self.text[from..self.at])
            .ok()?
            .parse()
            .ok()
    }
    /// One figure, for the flags of an arc can stand without a space.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.text.get(self.at)?;
        self.at += 1;
        Some(c == b'1')
    }
}

pub fn walk(d: &str, pen: &mut dyn Pen) {
    let mut read = Reader {
        text: d.as_bytes(),
        at: 0,
    };
    run(&mut read, pen);
    pen.end(false);
}

fn run(read: &mut Reader, pen: &mut dyn Pen) -> Option<()> {
    let (mut at, mut first) = (P::default(), P::default());
    let mut last: Option<(bool, P)> = None; // second control point; true: of a cubic curve
    let mut what = b'M';
    loop {
        match read.letter() {
            Some(c) => what = c,
            None if read.at >= read.text.len() => return Some(()),
            None => {}
        }
        let from = if what.is_ascii_lowercase() { at } else { P::default() };
        let point = |read: &mut Reader| Some(p(read.number()? + from.x, read.number()? + from.y));
        let mut held = None;
        match what.to_ascii_uppercase() {
            b'M' => {
                at = point(read)?;
                first = at;
                pen.start(at);
                what = if what == b'm' { b'l' } else { b'L' };
            }
            b'L' => {
                at = point(read)?;
                pen.line(at);
            }
            b'H' => {
                at.x = read.number()? + from.x;
                pen.line(at);
            }
            b'V' => {
                at.y = read.number()? + from.y;
                pen.line(at);
            }
            b'C' | b'S' => {
                let a = if what.eq_ignore_ascii_case(&b'C') {
                    point(read)?
                } else {
                    match last {
                        Some((true, c)) => at.add(at.sub(c)),
                        _ => at,
                    }
                };
                let b = point(read)?;
                at = point(read)?;
                pen.curve(a, b, at);
                held = Some((true, b));
            }
            b'Q' | b'T' => {
                let c = if what.eq_ignore_ascii_case(&b'Q') {
                    point(read)?
                } else {
                    match last {
                        Some((false, c)) => at.add(at.sub(c)),
                        _ => at,
                    }
                };
                let to = point(read)?;
                let third = |a: P| p(a.x + (c.x - a.x) * 2. / 3., a.y + (c.y - a.y) * 2. / 3.);
                pen.curve(third(at), third(to), to);
                at = to;
                held = Some((false, c));
            }
            b'A' => {
                let radii = p(read.number()?, read.number()?);
                let turn = read.number()?;
                let (large, sweep) = (read.flag()?, read.flag()?);
                at = point(read)?;
                pen.arc(radii, turn, large, sweep, at);
            }
            b'Z' => {
                pen.end(true);
                at = first;
                // What follows without an M begins at the same place.
                read.skip();
                if read
                    .text
                    .get(read.at)
                    .is_some_and(|c| !c.eq_ignore_ascii_case(&b'M'))
                {
                    pen.start(at);
                }
            }
            _ => return None,
        }
        last = held;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);
    impl Pen for Log {
        fn start(&mut self, a: P) {
            self.0.push(format!("M{},{}", a.x, a.y));
        }
        fn line(&mut self, a: P) {
            self.0.push(format!("L{},{}", a.x, a.y));
        }
        fn curve(&mut self, _: P, _: P, a: P) {
            self.0.push(format!("C{},{}", a.x, a.y));
        }
        fn arc(&mut self, r: P, _: f32, l: bool, s: bool, a: P) {
            self.0.push(format!("A{} {l} {s} {},{}", r.x, a.x, a.y));
        }
        fn end(&mut self, close: bool) {
            if close {
                self.0.push("Z".into());
            }
        }
    }

    #[test]
    fn tight_writing_is_read() {
        let mut log = Log::default();
        walk("M10-5.5l.5.5a8,8,0,0110.5-2ZH3", &mut log);
        let want = ["M10,-5.5", "L10.5,-5", "A8 false true 21,-7", "Z", "M10,-5.5", "L3,-5.5"];
        assert_eq!(log.0, want);
    }
}
