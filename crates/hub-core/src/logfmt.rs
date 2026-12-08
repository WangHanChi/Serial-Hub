//! Text log formatter (spec §7). Pure logic with no file access, so it is easy to golden-test.
//!
//! ```text
//! [2026-11-29 12:00:01.123] U-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)
//! [2026-11-29 12:00:05.456] >>> [USER] printenv dfu_alt_info
//! [2026-11-29 12:01:10.002] --- [SYS] port disconnected, waiting to reconnect
//! ```
//!
//! - Each line starts with the time of its first byte (milliseconds); ANSI sequences are removed;
//!   both `\r\n` and a lone `\r` end a line.
//! - An RX line is recorded as it looks on the terminal (D11, see [`crate::linebuf`]): `\b` and
//!   `ESC[nD` move the cursor, characters overwrite at the cursor, `ESC[K`/`ESC[J` clear to the end
//!   of the line. Deleting in the middle of a line or U-Boot's countdown overwriting its digits are
//!   recorded as the final result on screen.
//! - TX is collected into one line per source (until a newline or 1 s idle); control characters
//!   are written as `^C`.
//! - When TX or an event must be written while an RX line is unfinished, that partial line is
//!   written first, then the TX; the RX that follows starts a new line and the newline right after
//!   it (usually the echoed Enter) is swallowed, so there is no extra blank line.
//! - While TX is still being collected, RX lines completed in the meantime are held back and
//!   written together with the TX line, sorted by time (D10): times in the file always go forward,
//!   and a key press is never written after the response it caused. Lines are held at most
//!   [`MAX_HOLD`].
//! - A line has at most [`RX_MAX_LINE`] cells (TX: [`crate::activity::TX_MAX_LINE`]); longer
//!   output continues on the next line (D20).

use std::time::Duration;

use jiff::Timestamp;

use crate::activity::{IDLE_FLUSH, TxAccumulator, TxLine};
use crate::ansi::{AnsiStripper, Token};
use crate::linebuf::{Edit, LineBuf};
use crate::source::Source;
use crate::timefmt;

/// When TX never ends (an arrow key held down), held RX lines are written in order after this long.
pub const MAX_HOLD: Duration = Duration::from_secs(3);
/// Likewise, at most this many lines are held.
const MAX_HELD_LINES: usize = 2000;
/// Maximum cells in an RX line, so a board that never sends a newline (binary data) cannot build
/// up a huge line (D20).
pub const RX_MAX_LINE: usize = 4096;

/// One output line of the formatter (without the newline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub ts: Timestamp,
    pub text: String,
}

impl LogLine {
    /// The line as written to the file: `[2026-11-29 12:00:01.123] text\n`.
    pub fn render(&self) -> String {
        format!("[{}] {}\n", timefmt::log_stamp(self.ts), self.text)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FormatOptions {
    /// Whether `[USER]` TX is logged (the board echoes it anyway, so it can be turned off).
    pub log_user_tx: bool,
    /// How long TX must be idle to end a line.
    pub tx_idle: Duration,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self { log_user_tx: true, tx_idle: IDLE_FLUSH }
    }
}

#[derive(Default)]
pub struct LogFormatter {
    pub opts: FormatOptions,
    ansi: AnsiStripper,
    /// The RX line not finished yet.
    line: LineBuf,
    line_ts: Option<Timestamp>,
    /// The previous byte was `\r`: a `\n` right after it belongs to the same newline.
    after_cr: bool,
    /// An RX line was just cut by TX or an event: swallow the next newline.
    swallow_newline: bool,
    tx: TxAccumulator,
    /// Lines held while TX is being collected; the `bool` says whether it is a TX line (within the
    /// same millisecond TX sorts first: cause before effect).
    held: Vec<(LogLine, bool)>,
    /// When holding started.
    held_since: Option<Timestamp>,
}

impl LogFormatter {
    pub fn new(opts: FormatOptions) -> Self {
        Self { opts, ..Default::default() }
    }

    pub fn rx(&mut self, ts: Timestamp, data: &[u8]) -> Vec<LogLine> {
        let mut toks = Vec::with_capacity(data.len());
        self.ansi.feed_tokens(data, |t| match t {
            Token::Byte(b) => toks.push(Rx::Byte(b)),
            Token::Csi { params, fin } => {
                if let Some(e) = Edit::from_csi(params, fin) {
                    toks.push(Rx::Edit(e));
                }
            }
        });
        let mut out = Vec::new();
        self.rx_lines(ts, &toks, &mut out);
        let ended = toks.iter().any(|t| matches!(t, Rx::Byte(b'\r' | b'\n')));
        self.tx.note_rx(ts, !self.line.is_blank(), ended);
        let lines = out.into_iter().map(|l| (l, false)).collect();
        self.route(ts, lines)
    }

    fn rx_lines(&mut self, ts: Timestamp, toks: &[Rx], out: &mut Vec<LogLine>) {
        for &t in toks {
            let b = match t {
                Rx::Byte(b) => b,
                // Cursor moves and clear-to-end only affect the current line, not line breaking
                Rx::Edit(e) => {
                    self.line.edit(e);
                    continue;
                }
            };
            if self.swallow_newline {
                match b {
                    b'\r' => {
                        self.after_cr = true;
                        continue;
                    }
                    b'\n' => {
                        self.swallow_newline = false;
                        self.after_cr = false;
                        continue;
                    }
                    _ => self.swallow_newline = false,
                }
                // A \r without \n: that \r was the swallowed newline
                if self.after_cr {
                    self.after_cr = false;
                }
            }
            match b {
                b'\r' => {
                    self.end_line(ts, out);
                    self.after_cr = true;
                }
                b'\n' => {
                    if self.after_cr {
                        self.after_cr = false;
                    } else {
                        self.end_line(ts, out);
                    }
                }
                0x08 => {
                    self.after_cr = false;
                    self.line.backspace();
                }
                _ => {
                    self.after_cr = false;
                    if self.line_ts.is_none() {
                        self.line_ts = Some(ts);
                    }
                    self.line.put_byte(b);
                    if self.line.width() >= RX_MAX_LINE && !self.line.mid_char() {
                        self.end_line(ts, out);
                    }
                }
            }
        }
    }

    pub fn tx(&mut self, ts: Timestamp, source: &Source, data: &[u8]) -> Vec<LogLine> {
        let done = self.tx.push(ts, source, data);
        let lines = self.tx_lines(done);
        self.route(ts, lines)
    }

    /// `--- [SYS] msg`
    pub fn sys(&mut self, ts: Timestamp, msg: &str) -> Vec<LogLine> {
        let lines = self.event(ts, format!("--- [SYS] {msg}"), false);
        self.route(ts, lines)
    }

    /// An action that is not data: `>>> [USER] 〔open port〕`. Not affected by `log_user_tx` (the
    /// board never echoes these).
    pub fn action(&mut self, ts: Timestamp, source: &Source, text: &str) -> Vec<LogLine> {
        let lines = self.event(ts, format!(">>> [{source}] 〔{text}〕"), true);
        self.route(ts, lines)
    }

    /// `--- [DFU] msg`
    pub fn dfu(&mut self, ts: Timestamp, msg: &str) -> Vec<LogLine> {
        let lines = self.event(ts, format!("--- [DFU] {msg}"), false);
        self.route(ts, lines)
    }

    /// Called periodically: turns TX that has been idle long enough into a line.
    pub fn tick(&mut self, now: Timestamp) -> Vec<LogLine> {
        let done = self.tx.flush_idle(now, self.opts.tx_idle);
        let lines = self.tx_lines(done);
        self.route(now, lines)
    }

    /// On port close or exit: writes out pending TX and any partial RX line.
    pub fn finish(&mut self, now: Timestamp) -> Vec<LogLine> {
        let done = self.tx.flush_all();
        let mut lines = self.tx_lines(done);
        if let Some(l) = self.take_partial() {
            lines.push((l, false));
        }
        self.swallow_newline = false;
        self.after_cr = false;
        self.route(now, lines)
    }

    /// TX that will be logged is still being collected.
    fn holding(&self) -> bool {
        let log_user = self.opts.log_user_tx;
        self.tx.has_pending_from(|s| log_user || *s != Source::User)
    }

    /// Newly produced lines: held while TX is being collected, otherwise output together with the
    /// held lines, sorted by time.
    fn route(&mut self, now: Timestamp, lines: Vec<(LogLine, bool)>) -> Vec<LogLine> {
        if self.held.is_empty() && !self.holding() {
            return lines.into_iter().map(|(l, _)| l).collect();
        }
        if !lines.is_empty() {
            self.held_since.get_or_insert(now);
            self.held.extend(lines);
        }
        let too_long = self.held_since.is_some_and(|t| {
            now.duration_since(t).unsigned_abs() >= MAX_HOLD || self.held.len() >= MAX_HELD_LINES
        });
        if self.holding() && !too_long {
            return Vec::new();
        }
        if self.holding() {
            // Held too long: cut the TX collected so far into a line, then write everything
            let done = self.tx.flush_all();
            let more = self.tx_lines(done);
            self.held.extend(more);
        }
        self.held_since = None;
        let mut all = std::mem::take(&mut self.held);
        all.sort_by_key(|(l, is_tx)| (l.ts, !*is_tx));
        all.into_iter().map(|(l, _)| l).collect()
    }

    fn tx_lines(&mut self, lines: Vec<TxLine>) -> Vec<(LogLine, bool)> {
        let mut out = Vec::new();
        for l in lines {
            if l.source == Source::User && !self.opts.log_user_tx {
                continue;
            }
            // A bare Enter (e.g. to stop the U-Boot countdown) is written as ⏎, as in the activity panel
            let body = if l.text.is_empty() && l.entered { "⏎" } else { l.text.as_str() };
            let text = format!(">>> [{}] {body}", l.source);
            out.extend(self.event(l.ts, text, true));
        }
        out
    }

    /// A TX line or event; a partial RX line that started before it is cut first (spec §7).
    /// A partial line that started after it (such as a new prompt printed after Ctrl+C) is not
    /// cut and keeps collecting.
    fn event(&mut self, ts: Timestamp, text: String, is_tx: bool) -> Vec<(LogLine, bool)> {
        let mut out = Vec::new();
        if self.line_ts.is_some_and(|lt| lt <= ts)
            && let Some(l) = self.take_partial()
        {
            out.push((l, false));
            self.swallow_newline = true;
        }
        out.push((LogLine { ts, text }, is_tx));
        out
    }

    fn take_partial(&mut self) -> Option<LogLine> {
        if self.line.is_blank() {
            self.line.take();
            self.line_ts = None;
            return None;
        }
        let ts = self.line_ts.take()?;
        Some(LogLine { ts, text: self.line.take() })
    }

    fn end_line(&mut self, ts: Timestamp, out: &mut Vec<LogLine>) {
        let line_ts = self.line_ts.take().unwrap_or(ts);
        out.push(LogLine { ts: line_ts, text: self.line.take() });
    }
}

/// RX after ANSI stripping: a plain byte, or a cursor edit the log has to apply.
#[derive(Debug, Clone, Copy)]
enum Rx {
    Byte(u8),
    Edit(Edit),
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::DateTime;
    use jiff::tz::TimeZone;

    /// Local time → Timestamp (the log shows local time).
    fn at(s: &str) -> Timestamp {
        let dt: DateTime = s.parse().unwrap();
        dt.to_zoned_datetime(TimeZone::system()).unwrap().timestamp()
    }

    fn render(lines: &[LogLine]) -> String {
        lines.iter().map(|l| l.render()).collect()
    }

    /// The five lines of the spec §7 example, character for character.
    #[test]
    fn spec_example() {
        let mut f = LogFormatter::new(FormatOptions::default());
        let mut out = Vec::new();
        out.extend(f.rx(
            at("2026-11-29T12:00:01.123"),
            b"U-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)\r\n",
        ));
        out.extend(f.tx(at("2026-11-29T12:00:05.456"), &Source::User, b"printenv dfu_alt_info\r"));
        out.extend(f.rx(
            at("2026-11-29T12:00:05.470"),
            b"dfu_alt_info=loader raw 0 0x10000 mmcpart 1;fdt part 2 1;...\r\n",
        ));
        out.extend(f.sys(at("2026-11-29T12:01:10.002"), "port disconnected, waiting to reconnect"));
        out.extend(f.dfu(at("2026-11-29T12:03:00.000"), "rootfs flashed, 3.1 GB, 412 s"));
        assert_eq!(
            render(&out),
            "[2026-11-29 12:00:01.123] U-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)\n\
             [2026-11-29 12:00:05.456] >>> [USER] printenv dfu_alt_info\n\
             [2026-11-29 12:00:05.470] dfu_alt_info=loader raw 0 0x10000 mmcpart 1;fdt part 2 1;...\n\
             [2026-11-29 12:01:10.002] --- [SYS] port disconnected, waiting to reconnect\n\
             [2026-11-29 12:03:00.000] --- [DFU] rootfs flashed, 3.1 GB, 412 s\n"
        );
    }

    /// Feeding the same RX in chunks of every size must give the same result.
    fn rx_any_split(data: &[u8]) -> String {
        let t = at("2026-11-29T12:00:00.000");
        let whole = {
            let mut f = LogFormatter::default();
            let mut out = f.rx(t, data);
            out.extend(f.finish(t));
            render(&out)
        };
        for n in 1..data.len() {
            let mut f = LogFormatter::default();
            let mut out = Vec::new();
            for c in data.chunks(n) {
                out.extend(f.rx(t, c));
            }
            out.extend(f.finish(t));
            assert_eq!(render(&out), whole, "differs with {n}-byte chunks");
        }
        whole
    }

    #[test]
    fn ansi_crlf_and_utf8_split_across_chunks() {
        let s = rx_any_split("\x1b[1;32m綠色\x1b[0m文字\r\n第二行\r\n".as_bytes());
        assert_eq!(s, "[2026-11-29 12:00:00.000] 綠色文字\n[2026-11-29 12:00:00.000] 第二行\n");
    }

    #[test]
    fn lone_cr_is_a_newline_and_backspace_edits() {
        let s = rx_any_split(
            b"50%\r100%\r\nHit any key to stop autoboot:  3 \x08\x08\x08 2 \x08\x08\x08 0 \r\n",
        );
        assert_eq!(
            s,
            "[2026-11-29 12:00:00.000] 50%\n\
             [2026-11-29 12:00:00.000] 100%\n\
             [2026-11-29 12:00:00.000] Hit any key to stop autoboot:  0 \n"
        );
    }

    /// The user types `ls⏎` key by key while the board echoes: the log has a single
    /// `>>> [USER] ls`, the echoed line is whole, and there are no extra blank lines.
    #[test]
    fn typing_with_echo() {
        let mut f = LogFormatter::default();
        let t = |ms: u32| at(&format!("2026-11-29T12:00:00.{ms:03}"));
        let mut out = Vec::new();
        out.extend(f.rx(t(0), b"# "));
        out.extend(f.tx(t(100), &Source::User, b"l"));
        out.extend(f.rx(t(101), b"l"));
        out.extend(f.tx(t(200), &Source::User, b"s"));
        out.extend(f.rx(t(201), b"s"));
        out.extend(f.tx(t(300), &Source::User, b"\r"));
        out.extend(f.rx(t(301), b"\r\nbin  etc  usr\r\n# "));
        out.extend(f.finish(t(400)));
        assert_eq!(
            render(&out),
            "[2026-11-29 12:00:00.000] # ls\n\
             [2026-11-29 12:00:00.100] >>> [USER] ls\n\
             [2026-11-29 12:00:00.301] bin  etc  usr\n\
             [2026-11-29 12:00:00.301] # \n"
        );
    }

    #[test]
    fn ctrl_c_is_caret_notation_after_idle() {
        let mut f = LogFormatter::default();
        let mut out = f.tx(at("2026-11-29T12:00:00.000"), &Source::User, b"\x03");
        assert!(out.is_empty());
        assert!(f.tick(at("2026-11-29T12:00:00.900")).is_empty());
        out.extend(f.tick(at("2026-11-29T12:00:01.000")));
        assert_eq!(render(&out), "[2026-11-29 12:00:00.000] >>> [USER] ^C\n");
    }

    /// A command sent while an RX line is unfinished (e.g. from the line input box): the partial
    /// line is ended first, then the TX; the following RX starts a new line with no blank line.
    #[test]
    fn command_breaks_partial_rx_line() {
        let mut f = LogFormatter::default();
        let t = |ms: u32| at(&format!("2026-11-29T12:00:00.{ms:03}"));
        let mut out = Vec::new();
        out.extend(f.rx(t(0), b"=> "));
        out.extend(f.tx(t(10), &Source::User, b"version\r"));
        out.extend(f.rx(t(20), b"version\r\nU-Boot 2025.01\r\n=> "));
        out.extend(f.finish(t(30)));
        assert_eq!(
            render(&out),
            "[2026-11-29 12:00:00.000] => \n\
             [2026-11-29 12:00:00.010] >>> [USER] version\n\
             [2026-11-29 12:00:00.020] version\n\
             [2026-11-29 12:00:00.020] U-Boot 2025.01\n\
             [2026-11-29 12:00:00.020] => \n"
        );
    }

    /// Actions such as port open/close and DTR/RTS (D15) are written as `〔…〕` and sorted by time
    /// with typed TX.
    #[test]
    fn actions_are_tx_lines_in_time_order() {
        let mut f = LogFormatter::default();
        let t = |ms: u32| at(&format!("2026-11-29T12:00:00.{ms:03}"));
        let mut out = Vec::new();
        out.extend(f.rx(t(0), b"=> "));
        out.extend(f.tx(t(10), &Source::User, b"ver"));
        out.extend(f.action(t(20), &Source::User, "Break"));
        out.extend(f.action(t(30), &Source::User, "DTR=1 RTS=-"));
        out.extend(f.tx(t(40), &Source::User, b"sion\r"));
        out.extend(f.finish(t(50)));
        assert_eq!(
            render(&out),
            "[2026-11-29 12:00:00.000] => \n\
             [2026-11-29 12:00:00.010] >>> [USER] version\n\
             [2026-11-29 12:00:00.020] >>> [USER] 〔Break〕\n\
             [2026-11-29 12:00:00.030] >>> [USER] 〔DTR=1 RTS=-〕\n"
        );
    }

    /// Hiding `[USER]` TX does not hide the user's actions or TX from other sources.
    #[test]
    fn user_tx_can_be_hidden_but_actions_and_other_sources_stay() {
        let mut f = LogFormatter::new(FormatOptions { log_user_tx: false, ..Default::default() });
        let t = at("2026-11-29T12:00:00.000");
        let mut out = Vec::new();
        out.extend(f.rx(t, b"# "));
        out.extend(f.tx(t, &Source::User, b"ls\r"));
        out.extend(f.rx(t, b"ls\r\n"));
        out.extend(f.tx(t, &Source::Sys, b"date\r"));
        out.extend(f.action(t, &Source::User, "open port"));
        let s = render(&out);
        assert!(!s.contains("[USER] ls"), "{s}");
        // No USER line was written, so the RX line is not cut: the echo follows the prompt
        assert!(s.contains("] # ls\n"), "{s}");
        assert!(s.contains(">>> [SYS] date"), "{s}");
        assert!(s.contains(">>> [USER] 〔open port〕"), "{s}");
    }

    #[test]
    fn bare_enter_is_shown() {
        let mut f = LogFormatter::default();
        let out = f.tx(at("2026-11-29T12:00:00.000"), &Source::User, b"\r");
        assert_eq!(render(&out), "[2026-11-29 12:00:00.000] >>> [USER] ⏎\n");
    }

    /// Real bytes (from a .bin) of a user pressing ↑↑ for history and then Ctrl+C on a real
    /// board (busybox sh). Arrow keys become symbols, and times in the whole log go forward: the
    /// key line comes before the response it caused.
    #[test]
    fn history_keys_on_real_board_are_readable_and_in_time_order() {
        let mut f = LogFormatter::default();
        let t = |ms: u32| at(&format!("2026-12-02T12:06:{:02}.{:03}", ms / 1000, ms % 1000));
        let mut out = Vec::new();
        out.extend(f.rx(t(29952), b"\r\nroot@evm:~$ "));
        out.extend(f.tx(t(35680), &Source::User, b"\x1b[A"));
        out.extend(f.rx(t(35685), b"\x07\x07\rroot@evm:~$ hel\x1b[J"));
        out.extend(f.tx(t(36450), &Source::User, b"\x1b[A"));
        out.extend(f.rx(t(36452), b"\rroot@evm:~$ hello\x1b[J"));
        out.extend(f.tick(t(37460)));
        out.extend(f.tx(t(39064), &Source::User, b"\x03"));
        out.extend(f.rx(t(39065), b"^C\r\n\r\nroot@evm:~$ "));
        out.extend(f.tick(t(40070)));
        out.extend(f.finish(t(41000)));
        // As on the terminal: `hello^C` on one line
        assert_eq!(
            render(&out),
            "[2026-12-02 12:06:29.952] \n\
             [2026-12-02 12:06:29.952] root@evm:~$ \n\
             [2026-12-02 12:06:35.680] >>> [USER] ↑↑\n\
             [2026-12-02 12:06:35.685] root@evm:~$ hel\n\
             [2026-12-02 12:06:36.452] root@evm:~$ hello^C\n\
             [2026-12-02 12:06:39.064] >>> [USER] ^C\n\
             [2026-12-02 12:06:39.065] \n\
             [2026-12-02 12:06:39.065] root@evm:~$ \n"
        );
    }

    /// Reported by a user: type 123456, move back behind the 3 with ← and delete it. The board
    /// moves the cursor with `\b` and reprints the rest; the log must record the result on
    /// screen. The RX bytes are what the demo fake board (modeled on U-Boot's cread_line) sent.
    #[test]
    fn editing_in_the_middle_of_a_line_uboot() {
        let mut f = LogFormatter::default();
        let t = |ms: u32| at(&format!("2026-12-02T13:00:0{}.{:03}", ms / 1000, ms % 1000));
        let steps: [(&[u8], &[u8]); 8] = [
            (b"123456", b"123456"),
            (b"\x1b[D\x1b[D\x1b[D", b"\x08\x08\x08"),
            (b"\x7f", b"\x08456 \x08\x08\x08\x08"),
            (b"x", b"x456\x08\x08\x08"),
            (b"\x1b[H", b"\x08\x08\x08"),
            (b"\x1b[3~", b"2x456 \x08\x08\x08\x08\x08\x08"),
            (b"\x1b[F", b"2x456"),
            (b"\r", b"\r\nUnknown command '2x456' - try 'help'\r\n=> "),
        ];
        let mut out = f.rx(t(0), b"=> ");
        for (i, (tx, rx)) in steps.iter().enumerate() {
            let ms = 100 + i as u32 * 100;
            out.extend(f.tx(t(ms), &Source::User, tx));
            out.extend(f.rx(t(ms + 5), rx));
        }
        out.extend(f.finish(t(2000)));
        assert_eq!(
            render(&out),
            "[2026-12-02 13:00:00.000] => 2x456\n\
             [2026-12-02 13:00:00.100] >>> [USER] 123456←←←⌫x<Home>⌦<End>\n\
             [2026-12-02 13:00:00.805] Unknown command '2x456' - try 'help'\n\
             [2026-12-02 13:00:00.805] => \n"
        );
    }

    /// Reported by a user: typing `a` and pausing for over a second split `# a` and the rest of
    /// the echo into two lines that did not match the screen. Bytes are from the user's demo
    /// .bin. A pause mid-typing does not cut the line; the whole line is written on Enter.
    #[test]
    fn pause_while_typing_keeps_the_echo_line_whole() {
        let mut f = LogFormatter::default();
        let t = |ms: u32| at(&format!("2026-12-02T13:49:{:02}.{:03}", ms / 1000, ms % 1000));
        let mut out = Vec::new();
        out.extend(f.rx(t(35717), b"-sh: ls: not found\r\n# "));
        out.extend(f.tx(t(36734), &Source::User, b"a"));
        out.extend(f.rx(t(36735), b"a"));
        out.extend(f.tick(t(37800)));
        for (i, (tx, rx)) in [
            (&b"bc123456"[..], &b"bc123456"[..]),
            (b"\x1b[D\x1b[D\x1b[D", b"\x08\x08\x08"),
            (b"\x7f", b"\x08456 \x08\x08\x08\x08"),
        ]
        .iter()
        .enumerate()
        {
            let ms = 38017 + i as u32 * 400;
            out.extend(f.tx(t(ms), &Source::User, tx));
            out.extend(f.rx(t(ms + 1), rx));
            out.extend(f.tick(t(ms + 1500)));
        }
        out.extend(f.tx(t(41867), &Source::User, b"\r"));
        out.extend(f.rx(t(41868), b"\r\n-sh: abc12456: not found\r\n# "));
        out.extend(f.finish(t(43000)));
        assert_eq!(
            render(&out),
            "[2026-12-02 13:49:35.717] -sh: ls: not found\n\
             [2026-12-02 13:49:35.717] # abc12456\n\
             [2026-12-02 13:49:36.734] >>> [USER] abc123456←←←⌫\n\
             [2026-12-02 13:49:41.868] -sh: abc12456: not found\n\
             [2026-12-02 13:49:41.868] # \n"
        );
    }

    /// The same edit on busybox ash (real board): backspace is `\b` + the rest + `ESC[J` + moving
    /// back.
    #[test]
    fn editing_in_the_middle_of_a_line_busybox() {
        let s = rx_any_split(
            b"# 123456\x08\x08\x08\x08456\x1b[J\x08\x08\x08\r\n-sh: 12456: not found\r\n",
        );
        assert_eq!(
            s,
            "[2026-11-29 12:00:00.000] # 12456\n\
             [2026-11-29 12:00:00.000] -sh: 12456: not found\n"
        );
        // The user's second example: ←← then Delete on the demo fake board
        let s = rx_any_split(b"# aaaaaaaaaaaa123\x08\x083 \x08\x08\r\n");
        assert_eq!(s, "[2026-11-29 12:00:00.000] # aaaaaaaaaaaa13\n");
    }

    /// Other output while typing (kernel messages): held until Enter, then written by time.
    #[test]
    fn rx_lines_during_typing_are_sorted_with_the_tx_line() {
        let mut f = LogFormatter::default();
        let t = |ms: u32| at(&format!("2026-11-29T12:00:0{}.{:03}", ms / 1000, ms % 1000));
        let mut out = Vec::new();
        out.extend(f.rx(t(0), b"# "));
        out.extend(f.tx(t(100), &Source::User, b"l"));
        out.extend(f.rx(t(101), b"l"));
        out.extend(f.rx(t(500), b"\r\n[  12.3] usb 1-1: new device\r\n"));
        assert!(out.is_empty(), "TX not finished, RX lines should be held: {out:?}");
        out.extend(f.tx(t(900), &Source::User, b"s\r"));
        out.extend(f.rx(t(901), b"s\r\nbin\r\n# "));
        out.extend(f.finish(t(1000)));
        assert_eq!(
            render(&out),
            "[2026-11-29 12:00:00.000] # l\n\
             [2026-11-29 12:00:00.100] >>> [USER] ls\n\
             [2026-11-29 12:00:00.500] [  12.3] usb 1-1: new device\n\
             [2026-11-29 12:00:00.901] s\n\
             [2026-11-29 12:00:00.901] bin\n\
             [2026-11-29 12:00:00.901] # \n"
        );
    }

    /// With an arrow key held down (TX never idle), RX lines are not held forever and times
    /// still go forward.
    #[test]
    fn held_lines_are_released_after_max_hold() {
        let mut f = LogFormatter::default();
        let base = at("2026-11-29T12:00:00.000");
        let t = |ms: i64| base + jiff::SignedDuration::from_millis(ms);
        let mut out = Vec::new();
        let mut first_output_at = None;
        for i in 0..20 {
            let ms = i * 250;
            out.extend(f.tx(t(ms), &Source::User, b"\x1b[B"));
            out.extend(f.rx(t(ms + 10), b"row\r\n"));
            out.extend(f.tick(t(ms + 20)));
            if first_output_at.is_none() && !out.is_empty() {
                first_output_at = Some(ms);
            }
        }
        out.extend(f.finish(t(6000)));
        let first = first_output_at.expect("lines should be written before TX ends");
        assert!(first <= MAX_HOLD.as_millis() as i64 + 250, "held for {first} ms");
        assert!(out.windows(2).all(|w| w[0].ts <= w[1].ts), "{}", render(&out));
        assert_eq!(out.iter().filter(|l| l.text == "row").count(), 20);
        let keys: String = out.iter().filter_map(|l| l.text.strip_prefix(">>> [USER] ")).collect();
        assert_eq!(keys, "↓".repeat(20));
    }

    #[test]
    fn blank_lines_are_kept() {
        let s = rx_any_split(b"a\r\n\r\nb\r\n");
        assert_eq!(
            s,
            "[2026-11-29 12:00:00.000] a\n[2026-11-29 12:00:00.000] \n[2026-11-29 12:00:00.000] b\n"
        );
    }

    #[test]
    fn endless_lines_are_cut_at_the_limit() {
        let mut f = LogFormatter::new(FormatOptions::default());
        let t0 = at("2026-11-29T12:00:00");
        // RX that never ends a line; "中" takes 2 cells and must not be split
        let mut rx = vec![b'x'; RX_MAX_LINE - 1];
        rx.extend_from_slice("中中".as_bytes());
        let lines = f.rx(t0, &rx);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text.chars().count(), RX_MAX_LINE - 1 + 1);
        assert!(lines[0].text.ends_with('中'));
        let rest = f.finish(t0);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].text, "中");

        // TX that never ends a line (sending a binary file)
        let tx = vec![b'a'; crate::activity::TX_MAX_LINE * 2 + 10];
        // Cut lines are held per D10 (at most MAX_HOLD) and written at the end
        let mut lines = f.tx(t0, &Source::User, &tx);
        lines.extend(f.finish(t0));
        let body = |l: &LogLine| l.text.split("] ").nth(1).unwrap().len();
        let max = crate::activity::TX_MAX_LINE;
        assert_eq!(lines.iter().map(body).collect::<Vec<_>>(), [max, max, 10]);
    }
}
