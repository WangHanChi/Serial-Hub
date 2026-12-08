//! Key mapping (spec §6.4). Pure functions, easy to test case by case.

use alacritty_terminal::term::TermMode;
use egui::{Key, Modifiers};
use hub_core::config::{BackspaceKey, LineEnding};

#[derive(Debug, Clone, Copy)]
pub struct KeyConfig {
    pub enter: LineEnding,
    pub backspace: BackspaceKey,
    /// macOS: Cmd does copy and paste, Ctrl+C always sends 0x03.
    pub macos: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    Send(Vec<u8>),
    Copy,
    Paste,
    /// Not a key for the terminal (printable characters come as Text events).
    Ignore,
}

/// xterm modifier parameter: 1 + Shift(1) + Alt(2) + Ctrl(4).
fn modifier_param(m: Modifiers) -> u8 {
    1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8
}

fn letter(key: Key) -> Option<u8> {
    use Key::*;
    let l = match key {
        A => b'a',
        B => b'b',
        C => b'c',
        D => b'd',
        E => b'e',
        F => b'f',
        G => b'g',
        H => b'h',
        I => b'i',
        J => b'j',
        K => b'k',
        L => b'l',
        M => b'm',
        N => b'n',
        O => b'o',
        P => b'p',
        Q => b'q',
        R => b'r',
        S => b's',
        T => b't',
        U => b'u',
        V => b'v',
        W => b'w',
        X => b'x',
        Y => b'y',
        Z => b'z',
        _ => return None,
    };
    Some(l)
}

/// Handles one key press. `has_selection`: the terminal has a selection (Ctrl+C copies instead of
/// sending 0x03).
pub fn on_key(
    key: Key,
    m: Modifiers,
    mode: TermMode,
    has_selection: bool,
    cfg: &KeyConfig,
) -> KeyAction {
    // AltGr on Windows shows up as Ctrl+Alt; the characters it produces come as Text events.
    if m.ctrl && m.alt && !cfg.macos {
        return KeyAction::Ignore;
    }
    // Cmd combinations on macOS are app shortcuts and are not sent to the board.
    if cfg.macos && m.mac_cmd {
        return KeyAction::Ignore;
    }

    if m.ctrl && m.shift {
        match key {
            Key::C => return KeyAction::Copy,
            Key::V => return KeyAction::Paste,
            _ => {}
        }
    }
    if m.ctrl && key == Key::C && !cfg.macos && has_selection {
        return KeyAction::Copy;
    }

    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let mp = modifier_param(m);
    let csi = |s: &str| KeyAction::Send(format!("\x1b[{s}").into_bytes());
    let ss3 = |c: char| KeyAction::Send(format!("\x1bO{c}").into_bytes());
    // Arrows, Home, End: without modifiers CSI or SS3 by cursor mode; with modifiers CSI 1;m X.
    let cursor_key = |c: char| {
        if mp > 1 {
            csi(&format!("1;{mp}{c}"))
        } else if app_cursor {
            ss3(c)
        } else {
            csi(&c.to_string())
        }
    };
    let tilde = |n: u8| if mp > 1 { csi(&format!("{n};{mp}~")) } else { csi(&format!("{n}~")) };

    match key {
        Key::ArrowUp => return cursor_key('A'),
        Key::ArrowDown => return cursor_key('B'),
        Key::ArrowRight => return cursor_key('C'),
        Key::ArrowLeft => return cursor_key('D'),
        Key::Home => return cursor_key('H'),
        Key::End => return cursor_key('F'),
        Key::Insert => return tilde(2),
        Key::Delete => return tilde(3),
        Key::PageUp => return tilde(5),
        Key::PageDown => return tilde(6),
        Key::F1 => return if mp > 1 { csi(&format!("1;{mp}P")) } else { ss3('P') },
        Key::F2 => return if mp > 1 { csi(&format!("1;{mp}Q")) } else { ss3('Q') },
        Key::F3 => return if mp > 1 { csi(&format!("1;{mp}R")) } else { ss3('R') },
        Key::F4 => return if mp > 1 { csi(&format!("1;{mp}S")) } else { ss3('S') },
        Key::F5 => return tilde(15),
        Key::F6 => return tilde(17),
        Key::F7 => return tilde(18),
        Key::F8 => return tilde(19),
        Key::F9 => return tilde(20),
        Key::F10 => return tilde(21),
        Key::F11 => return tilde(23),
        Key::F12 => return tilde(24),
        Key::Enter => {
            let mut v = Vec::new();
            if m.alt {
                v.push(0x1b);
            }
            v.extend_from_slice(cfg.enter.bytes());
            return KeyAction::Send(v);
        }
        Key::Backspace => {
            let b = if m.ctrl {
                // Ctrl+Backspace sends the other code, so boards set to DEL can still get BS
                match cfg.backspace {
                    BackspaceKey::Del => 0x08,
                    BackspaceKey::Bs => 0x7F,
                }
            } else {
                cfg.backspace.byte()
            };
            return KeyAction::Send(if m.alt { vec![0x1b, b] } else { vec![b] });
        }
        Key::Tab => {
            return KeyAction::Send(if m.shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() });
        }
        Key::Escape => return KeyAction::Send(vec![0x1b]),
        _ => {}
    }

    if m.ctrl {
        // Ctrl+letter = letter & 0x1F
        if let Some(l) = letter(key) {
            let mut v = Vec::new();
            if m.alt {
                v.push(0x1b);
            }
            v.push(l & 0x1F);
            return KeyAction::Send(v);
        }
        let b = match key {
            Key::Space | Key::Num2 => Some(0x00),
            Key::OpenBracket | Key::Num3 => Some(0x1B),
            Key::Backslash | Key::Num4 => Some(0x1C),
            Key::CloseBracket | Key::Num5 => Some(0x1D),
            Key::Num6 => Some(0x1E),
            Key::Minus | Key::Slash | Key::Num7 => Some(0x1F),
            Key::Num8 => Some(0x7F),
            _ => None,
        };
        if let Some(b) = b {
            return KeyAction::Send(vec![b]);
        }
    }
    if m.alt && !m.ctrl {
        // Alt+letter = ESC + letter (meta key)
        if let Some(l) = letter(key) {
            let l = if m.shift { l.to_ascii_uppercase() } else { l };
            return KeyAction::Send(vec![0x1b, l]);
        }
    }
    KeyAction::Ignore
}

/// Paste: newlines become the board's Enter, with bracketed paste markers when the terminal mode
/// asks for them.
pub fn paste_bytes(text: &str, mode: TermMode, cfg: &KeyConfig) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\n");
    let enter = cfg.enter.bytes();
    let mut body = Vec::with_capacity(normalized.len());
    for (i, line) in normalized.split('\n').enumerate() {
        if i > 0 {
            body.extend_from_slice(enter);
        }
        body.extend_from_slice(line.as_bytes());
    }
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // The content must not carry the end marker, or the board would leave paste mode early
        let mut out = b"\x1b[200~".to_vec();
        let s = String::from_utf8_lossy(&body).replace("\x1b[201~", "");
        out.extend_from_slice(s.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: KeyConfig =
        KeyConfig { enter: LineEnding::Cr, backspace: BackspaceKey::Del, macos: false };
    const MAC: KeyConfig = KeyConfig { macos: true, ..LINUX };

    fn none() -> Modifiers {
        Modifiers::NONE
    }
    fn ctrl() -> Modifiers {
        Modifiers { ctrl: true, command: true, ..Modifiers::NONE }
    }
    fn send(v: &[u8]) -> KeyAction {
        KeyAction::Send(v.to_vec())
    }
    fn k(key: Key, m: Modifiers) -> KeyAction {
        on_key(key, m, TermMode::empty(), false, &LINUX)
    }

    #[test]
    fn enter_follows_board_setting() {
        assert_eq!(k(Key::Enter, none()), send(b"\r"));
        let lf = KeyConfig { enter: LineEnding::Lf, ..LINUX };
        assert_eq!(on_key(Key::Enter, none(), TermMode::empty(), false, &lf), send(b"\n"));
        let crlf = KeyConfig { enter: LineEnding::Crlf, ..LINUX };
        assert_eq!(on_key(Key::Enter, none(), TermMode::empty(), false, &crlf), send(b"\r\n"));
    }

    #[test]
    fn backspace_follows_board_setting() {
        assert_eq!(k(Key::Backspace, none()), send(&[0x7F]));
        let bs = KeyConfig { backspace: BackspaceKey::Bs, ..LINUX };
        assert_eq!(on_key(Key::Backspace, none(), TermMode::empty(), false, &bs), send(&[0x08]));
    }

    #[test]
    fn arrows_follow_cursor_mode() {
        assert_eq!(k(Key::ArrowUp, none()), send(b"\x1b[A"));
        assert_eq!(k(Key::ArrowDown, none()), send(b"\x1b[B"));
        assert_eq!(k(Key::ArrowRight, none()), send(b"\x1b[C"));
        assert_eq!(k(Key::ArrowLeft, none()), send(b"\x1b[D"));
        let app = TermMode::APP_CURSOR;
        assert_eq!(on_key(Key::ArrowUp, none(), app, false, &LINUX), send(b"\x1bOA"));
        assert_eq!(on_key(Key::ArrowLeft, none(), app, false, &LINUX), send(b"\x1bOD"));
        assert_eq!(on_key(Key::Home, none(), app, false, &LINUX), send(b"\x1bOH"));
        // With modifiers always CSI 1;m X
        assert_eq!(k(Key::ArrowRight, ctrl()), send(b"\x1b[1;5C"));
        let shift = Modifiers { shift: true, ..Modifiers::NONE };
        assert_eq!(k(Key::ArrowUp, shift), send(b"\x1b[1;2A"));
    }

    #[test]
    fn editing_and_function_keys_use_xterm_sequences() {
        assert_eq!(k(Key::Home, none()), send(b"\x1b[H"));
        assert_eq!(k(Key::End, none()), send(b"\x1b[F"));
        assert_eq!(k(Key::PageUp, none()), send(b"\x1b[5~"));
        assert_eq!(k(Key::PageDown, none()), send(b"\x1b[6~"));
        assert_eq!(k(Key::Insert, none()), send(b"\x1b[2~"));
        assert_eq!(k(Key::Delete, none()), send(b"\x1b[3~"));
        assert_eq!(k(Key::F1, none()), send(b"\x1bOP"));
        assert_eq!(k(Key::F4, none()), send(b"\x1bOS"));
        assert_eq!(k(Key::F5, none()), send(b"\x1b[15~"));
        assert_eq!(k(Key::F10, none()), send(b"\x1b[21~"));
        assert_eq!(k(Key::F12, none()), send(b"\x1b[24~"));
        assert_eq!(k(Key::Delete, ctrl()), send(b"\x1b[3;5~"));
    }

    #[test]
    fn ctrl_letters() {
        assert_eq!(k(Key::A, ctrl()), send(&[0x01]));
        assert_eq!(k(Key::C, ctrl()), send(&[0x03]));
        assert_eq!(k(Key::D, ctrl()), send(&[0x04]));
        assert_eq!(k(Key::Z, ctrl()), send(&[0x1A]));
        assert_eq!(k(Key::OpenBracket, ctrl()), send(&[0x1B]));
        assert_eq!(k(Key::Backslash, ctrl()), send(&[0x1C]));
        assert_eq!(k(Key::Space, ctrl()), send(&[0x00]));
    }

    #[test]
    fn ctrl_c_copies_only_with_selection_on_windows_linux() {
        assert_eq!(on_key(Key::C, ctrl(), TermMode::empty(), true, &LINUX), KeyAction::Copy);
        assert_eq!(on_key(Key::C, ctrl(), TermMode::empty(), false, &LINUX), send(&[0x03]));
        // macOS: Ctrl+C always sends 0x03
        let mac_ctrl = Modifiers { ctrl: true, ..Modifiers::NONE };
        assert_eq!(on_key(Key::C, mac_ctrl, TermMode::empty(), true, &MAC), send(&[0x03]));
        // macOS: Cmd combinations are not sent to the board
        let cmd = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
        assert_eq!(on_key(Key::C, cmd, TermMode::empty(), true, &MAC), KeyAction::Ignore);
    }

    #[test]
    fn ctrl_shift_c_v_copy_paste() {
        let cs = Modifiers { ctrl: true, shift: true, command: true, ..Modifiers::NONE };
        assert_eq!(k(Key::C, cs), KeyAction::Copy);
        assert_eq!(k(Key::V, cs), KeyAction::Paste);
    }

    #[test]
    fn tab_escape_and_printables() {
        assert_eq!(k(Key::Tab, none()), send(b"\t"));
        let shift = Modifiers { shift: true, ..Modifiers::NONE };
        assert_eq!(k(Key::Tab, shift), send(b"\x1b[Z"));
        assert_eq!(k(Key::Escape, none()), send(&[0x1B]));
        // Plain characters come as Text events
        assert_eq!(k(Key::A, none()), KeyAction::Ignore);
        let alt = Modifiers { alt: true, ..Modifiers::NONE };
        assert_eq!(k(Key::B, alt), send(b"\x1bb"));
        // AltGr (Ctrl+Alt) comes as Text events
        let altgr = Modifiers { ctrl: true, alt: true, ..Modifiers::NONE };
        assert_eq!(k(Key::Q, altgr), KeyAction::Ignore);
    }

    #[test]
    fn paste_converts_newlines_and_brackets() {
        assert_eq!(paste_bytes("ls\nuname -a\r\n", TermMode::empty(), &LINUX), b"ls\runame -a\r");
        let b = paste_bytes("a\nb", TermMode::BRACKETED_PASTE, &LINUX);
        assert_eq!(b, b"\x1b[200~a\rb\x1b[201~");
        let evil = paste_bytes("x\x1b[201~rm", TermMode::BRACKETED_PASTE, &LINUX);
        assert_eq!(evil, b"\x1b[200~xrm\x1b[201~");
    }
}
