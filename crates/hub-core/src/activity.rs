//! TX accumulator: groups data sent key by key into "one entry per line" per source (spec §7).
//!
//! - Typed input accumulates until a newline (`\r`, `\n`, `\r\n`) or 1 s without input.
//!   While the board's echoed line is still open (pausing mid-typing to think), idleness does not
//!   end the line; it waits for Enter (D12), but is still cut after [`TX_MAX_AGE`].
//! - Common keys are written as symbols (`←` `↑` `→` `↓`, `⌫`, `⇥`, `<Home>`…, see [`render`]);
//!   other control characters as `^C` (D10).
//! - Each source accumulates separately, so simultaneous input never mixes into one line.
//! - A line holds at most [`TX_MAX_LINE`] bytes and is cut beyond that (D20: sending a binary file
//!   must not build up a line of tens of megabytes).
//!
//! Shared by the activity panel and the text log.

use std::time::Duration;

use jiff::Timestamp;

use crate::source::Source;

/// Spec §7: after 1 s without input, what has accumulated becomes a line.
pub const IDLE_FLUSH: Duration = Duration::from_secs(1);
/// When the board's line never ends, typed input is cut into a line after this long (D12).
pub const TX_MAX_AGE: Duration = Duration::from_secs(30);
/// Maximum bytes in one TX line (D20).
pub const TX_MAX_LINE: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxLine {
    /// When the first byte of this line was sent.
    pub ts: Timestamp,
    pub source: Source,
    /// Readable text (control characters as `^X`), without the newline.
    pub text: String,
    /// Whether it ended with Enter (false: cut because of idleness or a flush).
    pub entered: bool,
}

struct Pending {
    source: Source,
    first: Timestamp,
    last: Timestamp,
    bytes: Vec<u8>,
    /// The previous byte was `\r`: a `\n` right after it belongs to the same newline.
    after_cr: bool,
}

#[derive(Default)]
pub struct TxAccumulator {
    pending: Vec<Pending>,
    /// The board's current line has text (a prompt or a half-finished echo).
    rx_line_open: bool,
    /// When the board last ended a line.
    last_rx_eol: Option<Timestamp>,
}

impl TxAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds TX data and returns the lines it completed.
    pub fn push(&mut self, ts: Timestamp, source: &Source, data: &[u8]) -> Vec<TxLine> {
        let mut done = Vec::new();
        let idx = match self.pending.iter().position(|p| &p.source == source) {
            Some(i) => i,
            None => {
                self.pending.push(Pending {
                    source: source.clone(),
                    first: ts,
                    last: ts,
                    bytes: Vec::new(),
                    after_cr: false,
                });
                self.pending.len() - 1
            }
        };
        let p = &mut self.pending[idx];
        for &b in data {
            if b == b'\n' && p.after_cr {
                p.after_cr = false;
                continue;
            }
            p.after_cr = b == b'\r';
            if b == b'\r' || b == b'\n' {
                done.push(TxLine {
                    ts: if p.bytes.is_empty() { ts } else { p.first },
                    source: p.source.clone(),
                    text: render(&p.bytes),
                    entered: true,
                });
                p.bytes.clear();
                continue;
            }
            // Cut when too long, but never in the middle of a UTF-8 character
            if p.bytes.len() >= TX_MAX_LINE && (b & 0xC0) != 0x80 {
                done.push(TxLine {
                    ts: p.first,
                    source: p.source.clone(),
                    text: render(&p.bytes),
                    entered: false,
                });
                p.bytes.clear();
            }
            if p.bytes.is_empty() {
                p.first = ts;
            }
            p.bytes.push(b);
        }
        p.last = ts;
        done
    }

    /// The board sent data. `line_open`: the current line has text; `line_ended`: the data
    /// contained a newline.
    pub fn note_rx(&mut self, ts: Timestamp, line_open: bool, line_ended: bool) {
        self.rx_line_open = line_open;
        if line_ended {
            self.last_rx_eol = Some(ts);
        }
    }

    /// Roughly infers the line state from raw RX bytes (for the activity panel; the text log knows
    /// the exact line state and calls [`note_rx`](Self::note_rx) directly).
    pub fn note_rx_bytes(&mut self, ts: Timestamp, data: &[u8]) {
        let is_eol = |b: &u8| *b == b'\r' || *b == b'\n';
        let visible = |b: &[u8]| b.iter().any(|b| *b >= 0x20 && *b != 0x7F);
        let (open, ended) = match data.iter().rposition(is_eol) {
            Some(i) => (visible(&data[i + 1..]), true),
            None => (self.rx_line_open || visible(data), false),
        };
        self.note_rx(ts, open, ended);
    }

    /// Cuts sources idle for at least `idle` into lines.
    ///
    /// While the board's line is open and it has not ended a line since this input started (a
    /// half-finished echo), the line waits for Enter; it is cut only after [`TX_MAX_AGE`] (D12).
    pub fn flush_idle(&mut self, now: Timestamp, idle: Duration) -> Vec<TxLine> {
        let mut done = Vec::new();
        let open = self.rx_line_open;
        let last_eol = self.last_rx_eol;
        for p in &mut self.pending {
            let quiet = now.duration_since(p.last).unsigned_abs();
            let age = now.duration_since(p.first).unsigned_abs();
            let mid_echo = open && last_eol.is_none_or(|e| e < p.first);
            if !p.bytes.is_empty() && quiet >= idle && (!mid_echo || age >= TX_MAX_AGE) {
                done.push(TxLine {
                    ts: p.first,
                    source: p.source.clone(),
                    text: render(&p.bytes),
                    entered: false,
                });
                p.bytes.clear();
                p.after_cr = false;
            }
        }
        done
    }

    /// Cuts everything (on port close or exit).
    pub fn flush_all(&mut self) -> Vec<TxLine> {
        let mut done = Vec::new();
        for p in &mut self.pending {
            if !p.bytes.is_empty() {
                done.push(TxLine {
                    ts: p.first,
                    source: p.source.clone(),
                    text: render(&p.bytes),
                    entered: false,
                });
                p.bytes.clear();
            }
        }
        done
    }

    /// Whether anything is still accumulating (the GUI uses this to schedule a repaint).
    pub fn has_pending(&self) -> bool {
        self.pending.iter().any(|p| !p.bytes.is_empty())
    }

    /// Whether a matching source still has something accumulating.
    pub fn has_pending_from(&self, f: impl Fn(&Source) -> bool) -> bool {
        self.pending.iter().any(|p| !p.bytes.is_empty() && f(&p.source))
    }
}

/// Bytes → readable text (D10): UTF-8 is shown as is, keys become recognizable symbols.
///
/// | Bytes sent | Shown as |
/// | --- | --- |
/// | Arrow keys `ESC [ A`…`D` (also the `ESC O A` form) | `↑` `↓` `→` `←` |
/// | Backspace (`0x7F` or `0x08`) | `⌫` |
/// | Tab | `⇥` |
/// | Delete `ESC [ 3 ~` | `⌦` |
/// | A lone Esc | `⎋` |
/// | Home, End, PgUp, PgDn, Ins, F1–F12, Shift+Tab | `<Home>`, `<F5>`, `<Shift+⇥>`… |
/// | Arrow keys etc. with modifiers | `<Ctrl+←>` |
/// | Other control characters | `^C` (spec §7) |
/// | Unknown ESC sequences | `^[[…` verbatim |
///
/// The start and end markers of bracketed paste (`ESC [ 200 ~`, `ESC [ 201 ~`) are not shown,
/// only the pasted text.
pub fn render(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let s = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < s.len() {
        let b = s[i];
        if b == 0x1B {
            match key_sequence(&s[i + 1..]) {
                Some((len, key)) => {
                    out.push_str(&key);
                    i += 1 + len;
                }
                None => {
                    // Unknown: write ^[ and the following characters, as the spec says
                    out.push_str("^[");
                    i += 1;
                    if let Some(len) = escape_len(&s[i..]) {
                        out.push_str(&text[i..i + len]);
                        i += len;
                    }
                }
            }
            continue;
        }
        if b >= 0x80 {
            // A multi-byte UTF-8 character: copy it whole (`text` is valid UTF-8 and i is at a
            // character boundary)
            let c = text[i..].chars().next().unwrap_or('\u{FFFD}');
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        match b {
            b'\t' => out.push('⇥'),
            0x7F | 0x08 => out.push('⌫'),
            0x00..=0x1F => {
                out.push('^');
                out.push((b'@' + b) as char);
            }
            _ => out.push(b as char),
        }
        i += 1;
    }
    out
}

/// `rest` is the bytes after ESC. A known key returns `(bytes consumed, text shown)`.
fn key_sequence(rest: &[u8]) -> Option<(usize, String)> {
    match rest.first() {
        // Nothing after it, or not followed by `[`/`O`: a lone Esc
        None => Some((0, "⎋".into())),
        Some(b'[') => {
            let len = escape_len(rest)?;
            let body = std::str::from_utf8(&rest[1..len]).ok()?;
            let (params, fin) = body.split_at(body.len() - 1);
            csi_key(params, fin).map(|k| (len, k))
        }
        Some(b'O') => {
            let fin = *rest.get(1)?;
            let k = ss3_name(fin)?;
            Some((2, plain(k)))
        }
        Some(_) => Some((0, "⎋".into())),
    }
}

/// Length of a complete sequence after ESC (CSI up to its final byte, SS3 two bytes); None if
/// incomplete.
fn escape_len(rest: &[u8]) -> Option<usize> {
    match rest.first()? {
        b'[' => {
            let end = rest[1..].iter().position(|b| (0x40..=0x7E).contains(b))?;
            Some(end + 2)
        }
        b'O' => rest.get(1).map(|_| 2),
        _ => None,
    }
}

fn csi_key(params: &str, fin: &str) -> Option<String> {
    let mut it = params.split(';');
    let first = it.next().unwrap_or("");
    let modifier: u8 = match it.next() {
        Some(m) => m.parse().ok()?,
        None => 1,
    };
    if it.next().is_some() {
        return None;
    }
    let name = match fin {
        "~" => match first {
            "200" | "201" if modifier == 1 => return Some(String::new()),
            "1" | "7" => "Home",
            "2" => "Ins",
            "3" => "⌦",
            "4" | "8" => "End",
            "5" => "PgUp",
            "6" => "PgDn",
            "15" => "F5",
            "17" => "F6",
            "18" => "F7",
            "19" => "F8",
            "20" => "F9",
            "21" => "F10",
            "23" => "F11",
            "24" => "F12",
            _ => return None,
        },
        "Z" if params.is_empty() => return Some("<Shift+⇥>".into()),
        f => {
            // `ESC [ A`, or `ESC [ 1 ; 5 A` with a modifier
            if !(first.is_empty() || first == "1") {
                return None;
            }
            ss3_name(f.as_bytes()[0])?
        }
    };
    Some(with_modifier(name, modifier))
}

fn ss3_name(fin: u8) -> Option<&'static str> {
    Some(match fin {
        b'A' => "↑",
        b'B' => "↓",
        b'C' => "→",
        b'D' => "←",
        b'H' => "Home",
        b'F' => "End",
        b'P' => "F1",
        b'Q' => "F2",
        b'R' => "F3",
        b'S' => "F4",
        _ => return None,
    })
}

/// A single symbol (← ⌦) is written as is; names (Home, F5) get angle brackets so they do not
/// run into the typed text around them.
fn plain(name: &str) -> String {
    if name.chars().count() == 1 { name.into() } else { format!("<{name}>") }
}

/// xterm modifier parameter: the value minus 1 is a bit mask (1 Shift, 2 Alt, 4 Ctrl, 8 Meta).
fn with_modifier(name: &str, modifier: u8) -> String {
    let m = modifier.saturating_sub(1);
    if m == 0 {
        return plain(name);
    }
    let mut s = String::from("<");
    for (bit, label) in [(4, "Ctrl+"), (2, "Alt+"), (1, "Shift+"), (8, "Meta+")] {
        if m & bit != 0 {
            s.push_str(label);
        }
    }
    s.push_str(name);
    s.push('>');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: i64) -> Timestamp {
        Timestamp::from_millisecond(1_700_000_000_000 + ms).unwrap()
    }

    #[test]
    fn typing_char_by_char_becomes_one_line() {
        let mut a = TxAccumulator::new();
        assert!(a.push(t(0), &Source::User, b"l").is_empty());
        assert!(a.push(t(100), &Source::User, b"s").is_empty());
        let done = a.push(t(200), &Source::User, b"\r");
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].text, "ls");
        assert_eq!(done[0].ts, t(0));
        assert!(done[0].entered);
        assert!(!a.has_pending());
    }

    #[test]
    fn crlf_is_one_line_break_and_empty_enter_is_kept() {
        let mut a = TxAccumulator::new();
        let done = a.push(t(0), &Source::Sys, b"printenv\r\n\r");
        let texts: Vec<&str> = done.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["printenv", ""]);
    }

    #[test]
    fn control_chars_use_caret_notation() {
        let mut a = TxAccumulator::new();
        a.push(t(0), &Source::User, b"\x03");
        let done = a.flush_idle(t(1500), IDLE_FLUSH);
        assert_eq!(done[0].text, "^C");
        assert!(!done[0].entered);
        assert_eq!(render(b"\x04\x1a\x00"), "^D^Z^@");
    }

    /// Reported by a user: arrow keys and Backspace showed up in the log as unreadable `^[[D`, `^?`.
    #[test]
    fn keys_are_readable_symbols() {
        assert_eq!(render(b"helli\x7f\x7f"), "helli⌫⌫");
        assert_eq!(render(b"\x1b[C\x1b[C\x1b[D\x1b[A\x1b[B"), "→→←↑↓");
        assert_eq!(render(b"\x1bOA\x1bOD"), "↑←", "application cursor mode");
        assert_eq!(render(b"po\t\ter\x08"), "po⇥⇥er⌫");
        assert_eq!(render(b"x\x1b[3~"), "x⌦");
        assert_eq!(render(b"\x1b[H\x1b[4~\x1b[5~\x1b[6~\x1b[2~"), "<Home><End><PgUp><PgDn><Ins>");
        assert_eq!(render(b"\x1bOP\x1b[15~\x1b[24~"), "<F1><F5><F12>");
        assert_eq!(render(b"\x1b[1;5D\x1b[1;2A\x1b[3;5~"), "<Ctrl+←><Shift+↑><Ctrl+⌦>");
        assert_eq!(render(b"\x1b[Z"), "<Shift+⇥>");
        assert_eq!(render(b"\x1b"), "⎋");
        assert_eq!(render(b"\x1bx"), "⎋x");
        assert_eq!(render(b"\x1b[200~\xe8\xb2\xbc\xe4\xb8\x8a\x1b[201~"), "貼上");
        // Unknown sequences use the spec's ^[ notation and nothing is swallowed
        assert_eq!(render(b"\x1b[?25h!"), "^[[?25h!");
        assert_eq!(render(b"\x1b[9;9;9A"), "^[[9;9;9A");
        // Incomplete sequences (cut by idleness)
        assert_eq!(render(b"\x1b["), "^[[");
        assert_eq!(render(b"\x1bO"), "^[O");
    }

    #[test]
    fn idle_flush_waits_one_second() {
        let mut a = TxAccumulator::new();
        a.push(t(0), &Source::User, b"abc");
        assert!(a.flush_idle(t(900), IDLE_FLUSH).is_empty());
        assert_eq!(a.flush_idle(t(1000), IDLE_FLUSH)[0].text, "abc");
    }

    /// Pausing mid-typing: the echoed line is still open, so idleness does not cut it; the idle rule
    /// applies again once the board ends the line.
    #[test]
    fn pause_while_typing_does_not_split_the_line() {
        let mut a = TxAccumulator::new();
        a.note_rx_bytes(t(0), b"-sh: ls: not found\r\n# ");
        a.push(t(1000), &Source::User, b"a");
        a.note_rx_bytes(t(1001), b"a");
        assert!(a.flush_idle(t(5000), IDLE_FLUSH).is_empty(), "half-finished echo");
        a.push(t(6000), &Source::User, b"bc");
        let done = a.push(t(7000), &Source::User, b"\r");
        assert_eq!(done[0].text, "abc");
        assert_eq!(done[0].ts, t(1000));
        // Ctrl+C: the board answers ^C and a newline, then the 1 s idle rule applies
        a.push(t(10_000), &Source::User, b"\x03");
        a.note_rx_bytes(t(10_001), b"^C\r\n# ");
        assert_eq!(a.flush_idle(t(11_000), IDLE_FLUSH)[0].text, "^C");
        // No output from the board (the line is empty): the 1 s idle rule applies
        let mut b = TxAccumulator::new();
        b.push(t(0), &Source::Sys, b"\x03");
        assert_eq!(b.flush_idle(t(1000), IDLE_FLUSH)[0].text, "^C");
        // Never a newline: accumulate at most TX_MAX_AGE
        let mut c = TxAccumulator::new();
        c.note_rx_bytes(t(0), b"# ");
        c.push(t(0), &Source::User, b"x");
        c.push(t(29_500), &Source::User, b"y");
        assert!(c.flush_idle(t(30_400), IDLE_FLUSH).is_empty());
        assert_eq!(c.flush_idle(t(30_500), IDLE_FLUSH)[0].text, "xy");
    }

    #[test]
    fn sources_do_not_mix() {
        let mut a = TxAccumulator::new();
        a.push(t(0), &Source::User, b"ab");
        a.push(t(10), &Source::Sys, b"reset\r").iter().for_each(|l| assert_eq!(l.text, "reset"));
        a.push(t(20), &Source::Term, b"x");
        let done = a.push(t(30), &Source::User, b"c\r");
        assert_eq!(done[0].text, "abc");
        assert_eq!(a.flush_all()[0].source, Source::Term);
    }

    #[test]
    fn utf8_split_across_pushes() {
        let mut a = TxAccumulator::new();
        let s = "中文".as_bytes();
        a.push(t(0), &Source::User, &s[..2]);
        let done = a.push(t(1), &Source::User, &[&s[2..], b"\r"].concat());
        assert_eq!(done[0].text, "中文");
    }

    #[test]
    fn long_input_is_cut_without_splitting_utf8() {
        let mut a = TxAccumulator::new();
        let mut data = vec![b'a'; TX_MAX_LINE - 1];
        data.extend_from_slice("中".as_bytes());
        data.extend_from_slice(b"b");
        let done = a.push(t(0), &Source::User, &data);
        assert_eq!(done.len(), 1);
        assert!(done[0].text.ends_with('中'), "must not cut inside a character");
        assert!(!done[0].entered);
        assert_eq!(a.flush_all()[0].text, "b");
    }
}
