//! "One terminal line" for the text log (D11): records the line the board is editing as the
//! terminal shows it.
//!
//! Line editors (U-Boot, busybox, bash) move the cursor left with `\b` or `ESC [ n D`, and edit
//! in the middle by
//! "moving back, reprinting the rest, clearing leftovers, moving back again".
//! Treating `\b` as delete would log a mid-line delete (`123456`, ←←←, delete `3`) wrongly.
//!
//! This models a row of cells with a cursor:
//! - `\b`, `ESC[nD`, `ESC[nC`, `ESC[nG` move the cursor; characters overwrite at the cursor
//!   (appending past the end).
//! - `ESC[K`, `ESC[J` (clear to end of line/screen) cut after the cursor; `ESC[nP` deletes,
//!   `ESC[n@` inserts blanks, `ESC[nX` erases.
//! - Overwriting characters with spaces (how U-Boot deletes) counts as "erased"; erased cells at
//!   the end of the line are not logged.
//! - Full-width characters take 2 cells.
//!
//! Full-screen operations such as clearing the whole line (`ESC[2K`) or moving to another row
//! are ignored: the log keeps the original content.

use crate::textwidth::char_width;

/// How far the cursor may move or be placed past the end of the line (so `ESC[99999C` cannot eat
/// memory).
const MAX_GAP: usize = 256;
/// Limit for CSI parameters.
const MAX_N: usize = 1000;

/// CSI edits the log handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Left(usize),
    Right(usize),
    /// Move to column n (from 1).
    Column(usize),
    /// Clear to end of line (`ESC[K`, `ESC[0K`, `ESC[J`, `ESC[0J`).
    EraseToEnd,
    /// Delete n cells at the cursor; the rest shifts left.
    Delete(usize),
    /// Insert n blanks at the cursor.
    Insert(usize),
    /// Erase n cells at the cursor to blanks without moving.
    EraseChars(usize),
}

impl Edit {
    /// Parses CSI parameters and final byte; other sequences (colors, moving to another row,
    /// private modes) return None.
    pub fn from_csi(params: &[u8], fin: u8) -> Option<Edit> {
        if !params.iter().all(|b| b.is_ascii_digit() || *b == b';') {
            return None;
        }
        let first = params.split(|b| *b == b';').next().unwrap_or(&[]);
        let raw: Option<usize> =
            if first.is_empty() { None } else { std::str::from_utf8(first).ok()?.parse().ok() };
        let n = raw.unwrap_or(1).clamp(1, MAX_N);
        let mode = raw.unwrap_or(0);
        Some(match fin {
            b'D' => Edit::Left(n),
            b'C' => Edit::Right(n),
            b'G' => Edit::Column(n),
            b'K' | b'J' if mode == 0 => Edit::EraseToEnd,
            b'P' => Edit::Delete(n),
            b'@' => Edit::Insert(n),
            b'X' => Edit::EraseChars(n),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cell {
    Ch(char),
    /// The right half of a full-width character.
    Wide2,
    /// An erased cell: shown as a space, not output at the end of the line.
    Erased,
}

#[derive(Debug, Default, Clone)]
pub struct LineBuf {
    cells: Vec<Cell>,
    cur: usize,
    /// A UTF-8 character not fully received yet.
    utf8: Vec<u8>,
    utf8_need: usize,
}

impl LineBuf {
    pub fn new() -> Self {
        Self::default()
    }

    /// The line looks empty right now.
    /// Cells the line takes right now.
    pub fn width(&self) -> usize {
        self.cells.len()
    }

    /// Waiting for the remaining bytes of a UTF-8 character.
    pub fn mid_char(&self) -> bool {
        !self.utf8.is_empty()
    }

    pub fn is_blank(&self) -> bool {
        self.utf8.is_empty() && self.cells.iter().all(|c| *c == Cell::Erased)
    }

    /// A printable byte (including Tab and each byte of UTF-8). Control characters are the caller's job.
    pub fn put_byte(&mut self, b: u8) {
        if b < 0x80 {
            self.flush_utf8();
            self.put(b as char);
            return;
        }
        if b & 0xC0 == 0x80 {
            if self.utf8.is_empty() {
                self.put('\u{FFFD}');
                return;
            }
            self.utf8.push(b);
            if self.utf8.len() == self.utf8_need {
                let c = std::str::from_utf8(&self.utf8)
                    .ok()
                    .and_then(|s| s.chars().next())
                    .unwrap_or('\u{FFFD}');
                self.utf8.clear();
                self.put(c);
            }
            return;
        }
        self.flush_utf8();
        self.utf8_need = match b {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => {
                self.put('\u{FFFD}');
                return;
            }
        };
        self.utf8.push(b);
    }

    /// `\b`: move the cursor one cell left (without deleting).
    pub fn backspace(&mut self) {
        self.flush_utf8();
        self.cur = self.cur.saturating_sub(1);
    }

    pub fn edit(&mut self, e: Edit) {
        self.flush_utf8();
        let len = self.cells.len();
        let limit = len + MAX_GAP;
        match e {
            Edit::Left(n) => self.cur = self.cur.saturating_sub(n),
            Edit::Right(n) => self.cur = (self.cur + n).min(limit),
            Edit::Column(n) => self.cur = (n - 1).min(limit),
            Edit::EraseToEnd => {
                if self.cur < len {
                    self.split_wide(self.cur);
                    self.cells.truncate(self.cur);
                }
            }
            Edit::Delete(n) => {
                if self.cur < len {
                    let end = (self.cur + n).min(len);
                    self.split_wide(self.cur);
                    if end < len {
                        self.split_wide(end);
                    }
                    self.cells.drain(self.cur..end);
                }
            }
            Edit::Insert(n) => {
                if self.cur < len {
                    self.split_wide(self.cur);
                    let at = self.cur;
                    self.cells.splice(at..at, std::iter::repeat_n(Cell::Erased, n));
                }
            }
            Edit::EraseChars(n) => {
                for i in self.cur..(self.cur + n).min(len) {
                    self.split_wide(i);
                    self.cells[i] = Cell::Erased;
                }
            }
        }
    }

    /// Takes the text of the line (erased cells at the end excluded) and clears it.
    pub fn take(&mut self) -> String {
        self.flush_utf8();
        let end = self.cells.iter().rposition(|c| *c != Cell::Erased).map_or(0, |i| i + 1);
        let mut s = String::with_capacity(end);
        for c in &self.cells[..end] {
            match c {
                Cell::Ch(ch) => s.push(*ch),
                Cell::Erased => s.push(' '),
                Cell::Wide2 => {}
            }
        }
        self.cells.clear();
        self.cur = 0;
        s
    }

    fn flush_utf8(&mut self) {
        if !self.utf8.is_empty() {
            self.utf8.clear();
            self.put('\u{FFFD}');
        }
    }

    fn put(&mut self, c: char) {
        let w = char_width(c).clamp(1, 2);
        let len = self.cells.len();
        let old = self.cells.get(self.cur).copied();
        for i in self.cur..(self.cur + w).min(len) {
            self.split_wide(i);
        }
        while self.cells.len() < self.cur + w {
            self.cells.push(Cell::Erased);
        }
        // Overwriting with a space is erasing (U-Boot deletes by printing a space and moving back)
        let erasing = c == ' ' && old.is_some_and(|o| o != Cell::Ch(' '));
        self.cells[self.cur] = if erasing { Cell::Erased } else { Cell::Ch(c) };
        if w == 2 {
            self.cells[self.cur + 1] = Cell::Wide2;
        }
        self.cur += w;
    }

    /// If cell i is half of a full-width character, erase the whole character (the other half
    /// becomes an erased cell).
    fn split_wide(&mut self, i: usize) {
        match self.cells.get(i) {
            Some(Cell::Wide2) => {
                if i > 0 {
                    self.cells[i - 1] = Cell::Erased;
                }
                self.cells[i] = Cell::Erased;
            }
            Some(Cell::Ch(_)) if self.cells.get(i + 1) == Some(&Cell::Wide2) => {
                self.cells[i + 1] = Cell::Erased;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds bytes in order; `\b` and CSI (only the forms used here) are interpreted as a terminal would.
    fn feed(s: &[u8]) -> String {
        let mut l = LineBuf::new();
        let mut i = 0;
        while i < s.len() {
            match s[i] {
                0x08 => l.backspace(),
                0x1B if s.get(i + 1) == Some(&b'[') => {
                    let end = s[i + 2..].iter().position(|b| (0x40..=0x7E).contains(b)).unwrap();
                    let params = &s[i + 2..i + 2 + end];
                    if let Some(e) = Edit::from_csi(params, s[i + 2 + end]) {
                        l.edit(e);
                    }
                    i += 3 + end;
                    continue;
                }
                b => l.put_byte(b),
            }
            i += 1;
        }
        l.take()
    }

    #[test]
    fn plain_text_and_backspace_erase_at_end() {
        assert_eq!(feed(b"=> "), "=> ", "the space after the prompt must be kept");
        assert_eq!(feed(b"1234\x08 \x08"), "123", "backspace echo of U-Boot and most shells");
        assert_eq!(feed(b"1234\x08 \x085"), "1235");
        assert_eq!(feed(b"helli\x08\x1b[J\x08\x1b[J"), "hel", "busybox backspace echo");
    }

    /// U-Boot cread_line: `123456`, ←←←, then Backspace deletes `3`.
    #[test]
    fn uboot_delete_in_the_middle() {
        // ← is \b; Backspace is \b, reprint the rest, a space to clear the last cell, move back
        let s = b"=> 123456\x08\x08\x08\x08456 \x08\x08\x08\x08";
        assert_eq!(feed(s), "=> 12456");
        // Insert x in the middle: print x and the rest, then move back
        assert_eq!(feed(b"=> 1256\x08\x08x56\x08\x08"), "=> 12x56");
    }

    /// busybox ash: Backspace is \b, reprint the rest, ESC[J, move back; ESC[nD to move left by several.
    #[test]
    fn busybox_delete_in_the_middle() {
        assert_eq!(feed(b"# 123456\x08\x08\x08\x08456\x1b[J\x08\x08\x08"), "# 12456");
        assert_eq!(feed(b"# 1234567890\x1b[6D\x1b[P"), "# 123467890", "ESC[P deletes");
    }

    #[test]
    fn countdown_overwrite_keeps_trailing_space() {
        assert_eq!(
            feed(b"Hit any key to stop autoboot:  3 \x08\x08\x08 2 \x08\x08\x08 0 "),
            "Hit any key to stop autoboot:  0 "
        );
    }

    #[test]
    fn wide_chars_take_two_cells() {
        // bash deleting a full-width character: two left, two spaces, two left
        assert_eq!(feed("中文字\x08\x08  \x08\x08".as_bytes()), "中文");
        // Overwriting half of a full-width character erases the whole character
        assert_eq!(feed("中文\x08x".as_bytes()), "中 x");
        assert_eq!(feed("ab中文\x1b[3G\x1b[K".as_bytes()), "ab");
    }

    #[test]
    fn cursor_moves_and_misc_edits() {
        assert_eq!(feed(b"abc\x1b[2Dx"), "axc");
        assert_eq!(feed(b"abc\x1b[5Cx"), "abc     x");
        assert_eq!(feed(b"abcdef\x1b[1G\x1b[2Pxy"), "xyef");
        assert_eq!(feed(b"abcdef\x1b[3G\x1b[2@"), "ab  cdef");
        assert_eq!(feed(b"abcdef\x1b[3G\x1b[2X"), "ab  ef");
        assert_eq!(feed(b"abc\x1b[K"), "abc", "clearing to the end at the end changes nothing");
        // Ignored sequences: clear whole line, colors, private modes
        assert_eq!(Edit::from_csi(b"2", b'K'), None);
        assert_eq!(Edit::from_csi(b"1;31", b'm'), None);
        assert_eq!(Edit::from_csi(b"?25", b'l'), None);
        assert_eq!(Edit::from_csi(b"99999", b'C'), Some(Edit::Right(MAX_N)));
    }

    #[test]
    fn utf8_and_invalid_bytes() {
        assert_eq!(feed("示範板".as_bytes()), "示範板");
        assert_eq!(feed(b"a\xffb"), "a\u{FFFD}b");
        assert_eq!(feed(b"a\xe4\xb8b"), "a\u{FFFD}b", "incomplete character");
        let mut l = LineBuf::new();
        l.put_byte(0xE4);
        assert!(!l.is_blank());
        l.put_byte(0xB8);
        l.put_byte(0xAD);
        assert_eq!(l.take(), "中");
        assert!(l.is_blank());
    }

    #[test]
    fn huge_cursor_move_is_bounded() {
        let s = feed(b"a\x1b[1000C\x1b[1000C\x1b[1000Cb");
        assert!(s.len() <= 2 + MAX_GAP, "{}", s.len());
    }
}
