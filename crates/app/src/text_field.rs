//! A small text field: the words of a text mark.

use windows::Win32::{
    Graphics::DirectWrite::{DWRITE_HIT_TEST_METRICS, IDWriteTextLayout},
    UI::Input::KeyboardAndMouse::*,
};

use crate::geometry::{R, r};

#[derive(Default)]
pub struct Field {
    text: String,
    /// In bytes, always between two characters.
    at: usize,
}

const LONGEST: usize = 2000;

impl Field {
    pub fn text(&self) -> &str {
        &self.text
    }

    fn insert(&mut self, s: &str) {
        if self.text.len() + s.len() <= LONGEST {
            self.text.insert_str(self.at, s);
            self.at += s.len();
        }
    }

    pub fn put(&mut self, c: char) {
        if !c.is_control() {
            self.insert(c.encode_utf8(&mut [0; 4]));
        }
    }

    fn before(&self) -> usize {
        self.text[..self.at].char_indices().next_back().map_or(0, |c| c.0)
    }
    fn after(&self) -> usize {
        self.text[self.at..].chars().next().map_or(self.at, |c| self.at + c.len_utf8())
    }

    pub fn key(&mut self, k: VIRTUAL_KEY, ctrl: bool) {
        match k {
            VK_BACK => {
                let from = if ctrl {
                    let s = self.text[..self.at].trim_end();
                    s.rfind(char::is_whitespace).map_or(0, |i| i + s[i..].chars().next().map_or(1, char::len_utf8))
                } else {
                    self.before()
                };
                self.text.replace_range(from..self.at, "");
                self.at = from;
            }
            VK_DELETE => {
                let to = self.after();
                self.text.replace_range(self.at..to, "");
            }
            VK_LEFT => self.at = self.before(),
            VK_RIGHT => self.at = self.after(),
            VK_HOME => self.at = self.text[..self.at].rfind('\n').map_or(0, |i| i + 1),
            VK_END => {
                self.at = self.text[self.at..].find('\n').map_or(self.text.len(), |i| self.at + i);
            }
            VK_RETURN => self.insert("\n"),
            VK_V if ctrl => {
                if let Some(s) = crate::output::clipboard_text() {
                    self.insert(&s.replace("\r\n", "\n").replace('\t', "    "));
                }
            }
            _ => {}
        }
    }

    pub fn caret(&self, l: &IDWriteTextLayout) -> R {
        let units = self.text[..self.at].encode_utf16().count() as u32;
        let (mut x, mut y, mut m) = (0., 0., DWRITE_HIT_TEST_METRICS::default());
        match unsafe { l.HitTestTextPosition(units, false, &mut x, &mut y, &mut m) } {
            Ok(()) => r(x, y, 0., m.height),
            Err(_) => R::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_of_many_bytes_are_whole() {
        let mut f = Field::default();
        "oʻzЯ".chars().for_each(|c| f.put(c));
        f.key(VK_LEFT, false);
        f.key(VK_BACK, false);
        f.key(VK_LEFT, false);
        f.key(VK_DELETE, false);
        assert_eq!(f.text(), "oЯ");
    }

    #[test]
    fn a_word_goes_at_once() {
        let mut f = Field::default();
        "one two".chars().for_each(|c| f.put(c));
        f.key(VK_BACK, true);
        assert_eq!(f.text(), "one ");
    }
}
