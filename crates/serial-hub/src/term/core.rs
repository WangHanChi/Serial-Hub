//! Terminal core: wraps `alacritty_terminal::Term`, feeds data, collects the terminal's automatic
//! replies, selection and scrolling.
//! Independent of the GUI, so it can be unit tested directly (spec §6.2).

use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
#[cfg(test)]
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Processor, Rgb, StdSyncHandler};
use parking_lot::Mutex;

use super::palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}

impl Size {
    pub const DEFAULT: Size = Size { cols: 80, rows: 24 };

    pub fn new(cols: usize, rows: usize) -> Self {
        Self { cols: cols.max(2), rows: rows.max(1) }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Default)]
struct Inbox {
    /// Data the terminal wants written back to the port (replies to `ESC[6n` etc.), tagged
    /// `[TERM]` (D8).
    replies: Vec<u8>,
    title: Option<Option<String>>,
    bell: bool,
    size: Option<Size>,
    cell_px: (u16, u16),
}

#[derive(Clone, Default)]
pub struct Listener(Arc<Mutex<Inbox>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let mut inbox = self.0.lock();
        match event {
            Event::PtyWrite(s) => inbox.replies.extend_from_slice(s.as_bytes()),
            Event::Title(t) => inbox.title = Some(Some(t)),
            Event::ResetTitle => inbox.title = Some(None),
            Event::Bell => inbox.bell = true,
            Event::TextAreaSizeRequest(f) => {
                let size = inbox.size.unwrap_or(Size::DEFAULT);
                let (cw, ch) = inbox.cell_px;
                let reply = f(WindowSize {
                    num_lines: size.rows as u16,
                    num_cols: size.cols as u16,
                    cell_width: cw,
                    cell_height: ch,
                });
                inbox.replies.extend_from_slice(reply.as_bytes());
            }
            Event::ColorRequest(index, f) => {
                let c = palette::DEFAULT.indexed_rgb(index);
                let reply = f(Rgb { r: c[0], g: c[1], b: c[2] });
                inbox.replies.extend_from_slice(reply.as_bytes());
            }
            // OSC 52 clipboard, mouse cursor etc. are ignored: the other end is a board and must not touch
            // the local clipboard.
            _ => {}
        }
    }
}

pub struct TermCore {
    term: Term<Listener>,
    parser: Processor<StdSyncHandler>,
    listener: Listener,
    size: Size,
}

impl TermCore {
    pub fn new(size: Size, scrollback: usize) -> Self {
        let listener = Listener::default();
        listener.0.lock().size = Some(size);
        let config = Config { scrolling_history: scrollback, ..Config::default() };
        let term = Term::new(config, &size, listener.clone());
        Self { term, parser: Processor::new(), listener, size }
    }

    /// Feeds bytes received from the port. Sequences split across calls are fine.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// Takes the replies the terminal produced that must be written back to the port.
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.listener.0.lock().replies)
    }

    /// Window title change: `Some(Some(t))` set, `Some(None)` reset, `None` unchanged.
    pub fn take_title(&mut self) -> Option<Option<String>> {
        self.listener.0.lock().title.take()
    }

    pub fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.listener.0.lock().bell)
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn resize(&mut self, size: Size, cell_px: (u16, u16)) {
        {
            let mut inbox = self.listener.0.lock();
            inbox.size = Some(size);
            inbox.cell_px = cell_px;
        }
        if size != self.size {
            self.size = size;
            self.term.resize(size);
        }
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn term(&self) -> &Term<Listener> {
        &self.term
    }

    /// Scrolls up `lines` lines (negative scrolls down).
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn history_size(&self) -> usize {
        self.term.grid().history_size()
    }

    /// Clears the screen and scrollback (the toolbar's "Clear").
    pub fn clear(&mut self) {
        self.feed(b"\x1b[H\x1b[2J");
        self.term.grid_mut().clear_history();
        self.term.selection = None;
    }

    // --- Selection ---------------------------------------------------------

    /// Converts screen cell coordinates (row `row`, column `col`, from 0, including the scroll
    /// offset) to grid coordinates.
    pub fn point_at(&self, row: usize, col: usize) -> Point {
        let offset = self.display_offset() as i32;
        let row = row.min(self.size.rows.saturating_sub(1));
        let col = col.min(self.size.cols.saturating_sub(1));
        Point::new(Line(row as i32 - offset), Column(col))
    }

    pub fn start_selection(
        &mut self,
        row: usize,
        col: usize,
        side_right: bool,
        kind: SelectionType,
    ) {
        let p = self.point_at(row, col);
        let side = if side_right { Side::Right } else { Side::Left };
        self.term.selection = Some(Selection::new(kind, p, side));
    }

    pub fn update_selection(&mut self, row: usize, col: usize, side_right: bool) {
        let p = self.point_at(row, col);
        let side = if side_right { Side::Right } else { Side::Left };
        if let Some(sel) = self.term.selection.as_mut() {
            sel.update(p, side);
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn has_selection(&self) -> bool {
        self.term.selection.as_ref().is_some_and(|s| !s.is_empty())
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    // --- Tests and debugging -----------------------------------------------

    #[cfg(test)]
    /// Text of each row of the current screen (without scrollback), trailing spaces removed;
    /// full-width characters appear once.
    pub fn screen_text(&self) -> Vec<String> {
        let grid = self.term.grid();
        (0..self.size.rows)
            .map(|r| {
                let row = &grid[Line(r as i32)];
                let mut s = String::new();
                for c in 0..self.size.cols {
                    let cell = &row[Column(c)];
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        continue;
                    }
                    s.push(cell.c);
                    if let Some(zw) = cell.zerowidth() {
                        s.extend(zw);
                    }
                }
                s.trim_end().to_string()
            })
            .collect()
    }

    /// Cursor position (row, column).
    pub fn cursor(&self) -> (usize, usize) {
        let p = self.term.grid().cursor.point;
        (p.line.0.max(0) as usize, p.column.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_and_newlines() {
        let mut t = TermCore::new(Size::new(20, 4), 100);
        t.feed(b"hello\r\nworld");
        assert_eq!(t.screen_text()[..2], ["hello", "world"]);
        assert_eq!(t.cursor(), (1, 5));
    }

    #[test]
    fn escape_split_across_feeds() {
        let mut t = TermCore::new(Size::new(20, 4), 100);
        for b in b"ab\x1b[2;3Hxy" {
            t.feed(&[*b]);
        }
        assert_eq!(t.screen_text()[..2], ["ab", "  xy"]);
    }

    #[test]
    fn cursor_position_report_is_replied() {
        let mut t = TermCore::new(Size::new(80, 24), 100);
        t.feed(b"\x1b[5;10H\x1b[6n");
        assert_eq!(t.take_replies(), b"\x1b[5;10R");
        assert!(t.take_replies().is_empty());
    }

    #[test]
    fn resize_is_seen_by_size_query() {
        let mut t = TermCore::new(Size::new(80, 24), 100);
        t.resize(Size::new(160, 50), (8, 16));
        // xterm's `resize` command moves the cursor to the far bottom right and asks for its position
        t.feed(b"\x1b7\x1b[999;999H\x1b[6n\x1b8");
        assert_eq!(t.take_replies(), b"\x1b[50;160R");
        // CSI 18 t: report the text area size in characters
        t.feed(b"\x1b[18t");
        assert_eq!(t.take_replies(), b"\x1b[8;50;160t");
    }

    #[test]
    fn wide_chars_take_two_cells() {
        let mut t = TermCore::new(Size::new(20, 2), 100);
        t.feed("中文ab".as_bytes());
        assert_eq!(t.screen_text()[0], "中文ab");
        assert_eq!(t.cursor(), (0, 6));
    }

    #[test]
    fn utf8_split_across_feeds() {
        let mut t = TermCore::new(Size::new(20, 2), 100);
        let s = "測試".as_bytes();
        t.feed(&s[..1]);
        t.feed(&s[1..4]);
        t.feed(&s[4..]);
        assert_eq!(t.screen_text()[0], "測試");
    }

    #[test]
    fn scrollback_and_selection() {
        let mut t = TermCore::new(Size::new(10, 3), 100);
        for i in 0..10 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        assert_eq!(t.history_size(), 8);
        t.scroll(2);
        assert_eq!(t.display_offset(), 2);
        t.scroll_to_bottom();
        assert_eq!(t.display_offset(), 0);
        t.start_selection(0, 0, false, SelectionType::Simple);
        t.update_selection(0, 4, true);
        assert_eq!(t.selection_text().as_deref(), Some("line8"));
        t.clear();
        assert!(t.screen_text().iter().all(|l| l.is_empty()));
        assert_eq!(t.history_size(), 0);
    }

    #[test]
    fn app_cursor_mode_is_tracked() {
        let mut t = TermCore::new(Size::new(20, 2), 100);
        assert!(!t.mode().contains(TermMode::APP_CURSOR));
        t.feed(b"\x1b[?1h");
        assert!(t.mode().contains(TermMode::APP_CURSOR));
    }
}
