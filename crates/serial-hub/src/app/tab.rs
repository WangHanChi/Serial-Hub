//! Per-board tab state: terminal, activity, line input, hex view, file sending.

use std::collections::VecDeque;
use std::sync::Arc;

use crossbeam_channel::Receiver;
use hub_core::activity::{IDLE_FLUSH, TxAccumulator, TxLine};
use hub_core::board::{Board, BoardError, IoEvent};
use hub_core::source::Source;
use jiff::Timestamp;

use super::sendfile::SendFileJob;
use crate::term::view::TerminalView;

/// At most this much is read from the RX buffer per frame, so a burst cannot freeze the screen.
const FEED_PER_FRAME: usize = 1024 * 1024;
/// Maximum entries kept in the activity panel.
const ACTIVITY_MAX: usize = 2000;
/// Maximum entries in the line input history.
const HISTORY_MAX: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    User,
    Term,
    Sys,
    Dfu,
}

#[derive(Debug, Clone)]
pub struct ActivityItem {
    pub ts: Timestamp,
    pub kind: ActivityKind,
    /// A tag such as `[USER]` or `[SYS]` (without brackets).
    pub tag: String,
    pub text: String,
}

impl ActivityItem {
    /// As copied to the clipboard: `12:00:05 [USER] printenv`.
    pub fn copy_text(&self) -> String {
        format!("{} [{}] {}", hub_core::timefmt::clock(self.ts), self.tag, self.text)
    }

    fn from_tx(l: TxLine) -> Self {
        let text = if l.text.is_empty() && l.entered { "⏎".to_string() } else { l.text };
        Self { ts: l.ts, kind: ActivityKind::of(&l.source), tag: l.source.to_string(), text }
    }
}

impl ActivityKind {
    fn of(source: &Source) -> Self {
        match source {
            Source::User => ActivityKind::User,
            Source::Term => ActivityKind::Term,
            Source::Sys => ActivityKind::Sys,
        }
    }
}

/// The line input at the bottom (spec §6.1): type a whole line before sending; ↑↓ recall history.
#[derive(Default)]
pub struct LineInput {
    pub text: String,
    pub history: Vec<String>,
    /// Position while browsing history; `None` while editing a new line.
    pub browsing: Option<usize>,
    /// What was being typed before browsing history started.
    pub draft: String,
}

impl LineInput {
    pub fn push_history(&mut self, line: &str) {
        if !line.is_empty() && self.history.last().map(String::as_str) != Some(line) {
            self.history.push(line.to_string());
            if self.history.len() > HISTORY_MAX {
                self.history.remove(0);
            }
        }
        self.browsing = None;
        self.draft.clear();
    }

    pub fn older(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let i = match self.browsing {
            None => {
                self.draft = std::mem::take(&mut self.text);
                self.history.len() - 1
            }
            Some(i) => i.saturating_sub(1),
        };
        self.browsing = Some(i);
        self.text = self.history[i].clone();
    }

    pub fn newer(&mut self) {
        match self.browsing {
            None => {}
            Some(i) if i + 1 < self.history.len() => {
                self.browsing = Some(i + 1);
                self.text = self.history[i + 1].clone();
            }
            Some(_) => {
                self.browsing = None;
                self.text = std::mem::take(&mut self.draft);
            }
        }
    }
}

pub struct BoardTab {
    pub board: Arc<Board>,
    pub view: TerminalView,
    cursor: u64,
    events: Receiver<IoEvent>,
    acc: TxAccumulator,
    pub activity: VecDeque<ActivityItem>,
    pub hex_mode: bool,
    pub line: LineInput,
    pub send_file: Option<SendFileJob>,
    /// Contents of the toolbar's baud field (any value can be typed).
    pub baud_text: String,
    /// The last failed operation, shown in the status bar.
    pub last_error: Option<String>,
}

impl BoardTab {
    pub fn new(board: Arc<Board>, font_size: f32, ctx: &egui::Context) -> Self {
        let cfg = board.config();
        let events = board.subscribe_events();
        // Start from what is already in the buffer (so boot messages are not missed if the GUI starts
        // later than the board)
        let cursor = board.read(0, 0).start;
        let tab = Self {
            view: TerminalView::new(cfg.terminal.scrollback, font_size),
            board,
            cursor,
            events,
            acc: TxAccumulator::new(),
            activity: VecDeque::new(),
            hex_mode: false,
            line: LineInput::default(),
            send_file: None,
            baud_text: cfg.serial.baud.to_string(),
            last_error: None,
        };
        tab.bind(ctx);
        tab
    }

    /// Wakes this context to repaint on new data or state changes (spec §11: no CPU use when idle).
    pub fn bind(&self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.board.set_notify(Some(Arc::new(move || ctx.request_repaint())));
    }

    /// Feeds new data to the terminal and updates the activity list. Also runs while the window is
    /// hidden (spec §8).
    /// Returns true if data is left and another repaint is needed.
    pub fn pump(&mut self) -> bool {
        let chunk = self.board.read(self.cursor, FEED_PER_FRAME);
        if chunk.lost > 0 {
            let note = format!(
                "\r\n\x1b[33m[skipped {} bytes: the screen could not keep up]\x1b[0m\r\n",
                chunk.lost
            );
            self.view.feed(note.as_bytes());
        }
        let more = chunk.next < self.board.cursor();
        self.view.feed(&chunk.data);
        self.cursor = chunk.next;

        for ev in self.events.try_iter().collect::<Vec<_>>() {
            match ev {
                IoEvent::Tx { ts, source, data } => {
                    for l in self.acc.push(ts, &source, &data) {
                        self.add_activity(ActivityItem::from_tx(l));
                    }
                }
                IoEvent::Sys { ts, msg } => self.add_activity(ActivityItem {
                    ts,
                    kind: ActivityKind::Sys,
                    tag: "SYS".into(),
                    text: msg,
                }),
                IoEvent::Dfu { ts, msg } => self.add_activity(ActivityItem {
                    ts,
                    kind: ActivityKind::Dfu,
                    tag: "DFU".into(),
                    text: msg,
                }),
                IoEvent::Action { ts, source, text } => {
                    // Cut pending input from the same source first, so the order matches the log
                    for l in self.acc.flush_all() {
                        self.add_activity(ActivityItem::from_tx(l));
                    }
                    self.add_activity(ActivityItem {
                        ts,
                        kind: ActivityKind::of(&source),
                        tag: source.to_string(),
                        text: format!("〔{text}〕"),
                    });
                }
                // While the board's echoed line is open, typing is not cut by idleness (D12)
                IoEvent::Rx { ts, data } => self.acc.note_rx_bytes(ts, &data),
                IoEvent::Opened { .. } | IoEvent::Closed { .. } => {}
            }
        }
        for l in self.acc.flush_idle(Timestamp::now(), IDLE_FLUSH) {
            self.add_activity(ActivityItem::from_tx(l));
        }
        more
    }

    /// Typed input not yet cut into a line (check again in a second).
    pub fn has_pending_activity(&self) -> bool {
        self.acc.has_pending()
    }

    fn add_activity(&mut self, item: ActivityItem) {
        self.activity.push_back(item);
        while self.activity.len() > ACTIVITY_MAX {
            self.activity.pop_front();
        }
    }

    /// Sends user input; with local echo it is also shown on the terminal.
    pub fn send_user(&mut self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        if self.board.config().terminal.local_echo {
            let echo = String::from_utf8_lossy(&data).replace('\r', "\r\n");
            self.view.feed(echo.as_bytes());
        }
        self.report(self.board.write(data, Source::User).map(|_| ()));
    }

    /// Sends a line of text with the board's line ending.
    pub fn send_line(&mut self, line: &str) {
        let mut data = line.as_bytes().to_vec();
        data.extend_from_slice(self.board.config().terminal.enter.bytes());
        self.send_user(data);
    }

    /// Records the result of an operation: failures are shown in the status bar.
    pub fn report<T>(&mut self, r: Result<T, BoardError>) -> Option<T> {
        match r {
            Ok(v) => {
                self.last_error = None;
                Some(v)
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                None
            }
        }
    }

    pub fn report_any<T>(&mut self, r: anyhow::Result<T>) -> Option<T> {
        match r {
            Ok(v) => {
                self.last_error = None;
                Some(v)
            }
            Err(e) => {
                self.last_error = Some(format!("{e:#}"));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_navigation_keeps_draft() {
        let mut l = LineInput::default();
        l.push_history("printenv");
        l.push_history("version");
        l.push_history("version"); // consecutive duplicates are stored once
        assert_eq!(l.history, ["printenv", "version"]);
        l.text = "pri".into();
        l.older();
        assert_eq!(l.text, "version");
        l.older();
        assert_eq!(l.text, "printenv");
        l.older();
        assert_eq!(l.text, "printenv", "stops at the oldest");
        l.newer();
        assert_eq!(l.text, "version");
        l.newer();
        assert_eq!(l.text, "pri", "back to what was being typed");
        assert!(l.browsing.is_none());
    }
}
