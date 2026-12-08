//! Streaming ANSI escape stripper (spec §7 text log).
//!
//! Sequences split across calls are still removed correctly. `\t`, `\n`, `\r` and `\b` are kept
//! (line breaks and backspace are left to the caller);
//! other C0 controls and DEL are dropped. Bytes above 0x7F are kept as is (part of UTF-8) and are
//! not treated as 8-bit C1.
//!
//! The text log needs cursor moves and clear-to-end (D11), so [`AnsiStripper::feed_tokens`] also
//! hands out complete CSI sequences.

/// At most this many CSI parameter bytes are kept; the rest is dropped (the sequence still ends
/// normally).
const MAX_CSI: usize = 32;

/// What [`AnsiStripper::feed_tokens`] hands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token<'a> {
    /// A byte that is kept (text, `\t`, `\n`, `\r`, `\b`).
    Byte(u8),
    /// A complete CSI: parameters and intermediates (after `ESC [` and before the final byte), and the
    /// final byte.
    Csi { params: &'a [u8], fin: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Ground,
    Esc,
    /// ESC followed by intermediates (such as `ESC ( 0`).
    EscIntermediate,
    Csi,
    /// OSC: ends at BEL or ST (`ESC \`).
    Osc,
    OscEsc,
    /// DCS, SOS, PM, APC: end at ST.
    Str,
    StrEsc,
}

#[derive(Debug, Clone, Default)]
pub struct AnsiStripper {
    state: State,
    csi: Vec<u8>,
}

impl AnsiStripper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inside a control sequence that has not ended yet.
    pub fn in_sequence(&self) -> bool {
        self.state != State::Ground
    }

    /// Strips control sequences and appends the result to `out`.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) {
        self.feed_tokens(input, |t| {
            if let Token::Byte(b) = t {
                out.push(b);
            }
        });
    }

    /// Strips control sequences like [`feed`](Self::feed), but hands kept bytes and complete CSI
    /// sequences to `f` in order.
    pub fn feed_tokens(&mut self, input: &[u8], mut f: impl FnMut(Token<'_>)) {
        for &b in input {
            self.state = match self.state {
                State::Ground => match b {
                    0x1B => State::Esc,
                    b'\t' | b'\n' | b'\r' | 0x08 => {
                        f(Token::Byte(b));
                        State::Ground
                    }
                    0x00..=0x1F | 0x7F => State::Ground,
                    _ => {
                        f(Token::Byte(b));
                        State::Ground
                    }
                },
                State::Esc => match b {
                    b'[' => {
                        self.csi.clear();
                        State::Csi
                    }
                    b']' => State::Osc,
                    b'P' | b'X' | b'^' | b'_' => State::Str,
                    0x20..=0x2F => State::EscIntermediate,
                    0x1B => State::Esc,
                    _ => State::Ground,
                },
                State::EscIntermediate => match b {
                    0x20..=0x2F => State::EscIntermediate,
                    0x1B => State::Esc,
                    _ => State::Ground,
                },
                State::Csi => match b {
                    0x40..=0x7E => {
                        f(Token::Csi { params: &self.csi, fin: b });
                        State::Ground
                    }
                    0x1B => State::Esc,
                    _ => {
                        if self.csi.len() < MAX_CSI {
                            self.csi.push(b);
                        }
                        State::Csi
                    }
                },
                State::Osc => match b {
                    0x07 => State::Ground,
                    0x1B => State::OscEsc,
                    _ => State::Osc,
                },
                State::OscEsc => match b {
                    b'\\' => State::Ground,
                    0x1B => State::OscEsc,
                    _ => State::Osc,
                },
                State::Str => match b {
                    0x1B => State::StrEsc,
                    _ => State::Str,
                },
                State::StrEsc => match b {
                    b'\\' => State::Ground,
                    0x1B => State::StrEsc,
                    _ => State::Str,
                },
            };
        }
    }
}

/// Strips a whole buffer at once (when no state has to be kept across calls).
pub fn strip(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    AnsiStripper::new().feed(input, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_common_sequences() {
        assert_eq!(strip(b"\x1b[1;31mred\x1b[0m plain"), b"red plain");
        assert_eq!(strip(b"\x1b]0;user@host: ~\x07$ "), b"$ ");
        assert_eq!(strip(b"\x1b]2;title\x1b\\ok"), b"ok");
        assert_eq!(strip(b"\x1b(0lqk\x1b(B"), b"lqk");
        assert_eq!(strip(b"\x1b7\x1b[999;999H\x1b[6n\x1b8"), b"");
        assert_eq!(strip(b"\x1bPzz\x1b\\x"), b"x");
        assert_eq!(strip(b"a\x07b\x00c\x7fd"), b"abcd");
    }

    #[test]
    fn keeps_line_controls_and_utf8() {
        assert_eq!(strip(b"a\tb\r\nc\x08d"), b"a\tb\r\nc\x08d");
        assert_eq!(strip("中文\x1b[0m測試".as_bytes()), "中文測試".as_bytes());
    }

    #[test]
    fn tokens_include_complete_csi_even_when_split() {
        let input = b"ab\x1b[12;3Hc\x1b[K\x08";
        for split in 0..input.len() {
            let mut s = AnsiStripper::new();
            let mut got = Vec::new();
            for part in [&input[..split], &input[split..]] {
                s.feed_tokens(part, |t| {
                    got.push(match t {
                        Token::Byte(b) => format!("{}", b as char),
                        Token::Csi { params, fin } => {
                            format!("<{}{}>", String::from_utf8_lossy(params), fin as char)
                        }
                    })
                });
            }
            assert_eq!(got.concat(), "ab<12;3H>c<K>\x08", "split at {split}");
        }
    }

    #[test]
    fn sequences_split_across_feeds() {
        let input = b"x\x1b[38;5;196my\x1b]0;t\x1b\\z";
        for split in 0..input.len() {
            let mut s = AnsiStripper::new();
            let mut out = Vec::new();
            s.feed(&input[..split], &mut out);
            s.feed(&input[split..], &mut out);
            assert_eq!(out, b"xyz", "split at {split}");
        }
    }
}
