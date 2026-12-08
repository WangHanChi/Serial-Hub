//! Display-less tests of the terminal widget: runs the real `TerminalView::ui` in egui's headless
//! context,
//! simulates key events and checks the bytes to be written to the port (spec §6.4).

use egui::{Event, Key, Modifiers, OutputCommand, Pos2, RawInput, Rect, Vec2};
use hub_core::config::{BackspaceKey, LineEnding};

use super::keys::KeyConfig;
use super::view::{TerminalView, ViewOutput};

const CFG: KeyConfig =
    KeyConfig { enter: LineEnding::Cr, backspace: BackspaceKey::Del, macos: false };

struct Harness {
    ctx: egui::Context,
    view: TerminalView,
    screen: Vec2,
}

impl Harness {
    fn new() -> Self {
        let mut h = Self {
            ctx: egui::Context::default(),
            view: TerminalView::new(1000, 14.0),
            screen: Vec2::new(800.0, 480.0),
        };
        // Focus is taken in the first frame; keys are handled from the second
        h.frame(vec![], Modifiers::NONE);
        h.frame(vec![], Modifiers::NONE);
        h
    }

    fn frame_full(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
    ) -> (ViewOutput, egui::FullOutput) {
        let mut all = vec![Event::ModifiersChanged(modifiers)];
        all.extend(events);
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            events: all,
            ..Default::default()
        };
        let mut out = None;
        let view = &mut self.view;
        let mut full = self.ctx.run_ui(raw, |ui| {
            out = Some(view.ui(ui, &CFG, true));
        });
        // No real GPU: drop font texture updates (or epaint's debug checks panic)
        full.textures_delta.clear();
        (out.unwrap(), full)
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) -> ViewOutput {
        self.frame_full(events, modifiers).0
    }
}

fn key(k: Key, modifiers: Modifiers) -> Event {
    Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn ctrl() -> Modifiers {
    Modifiers { ctrl: true, command: true, ..Modifiers::NONE }
}

#[test]
fn typing_a_command() {
    let mut h = Harness::new();
    let out = h.frame(
        vec![Event::Text("ls -l".into()), key(Key::Enter, Modifiers::NONE)],
        Modifiers::NONE,
    );
    assert_eq!(out.user_bytes, b"ls -l\r");
    assert!(out.term_bytes.is_empty());
}

#[test]
fn tab_and_arrows_go_to_the_board_not_focus_navigation() {
    let mut h = Harness::new();
    let out = h.frame(
        vec![
            key(Key::Tab, Modifiers::NONE),
            key(Key::ArrowUp, Modifiers::NONE),
            key(Key::Escape, Modifiers::NONE),
        ],
        Modifiers::NONE,
    );
    assert_eq!(out.user_bytes, b"\t\x1b[A\x1b");
    // Still focused in the next frame
    let out = h.frame(vec![Event::Text("x".into())], Modifiers::NONE);
    assert_eq!(out.user_bytes, b"x");
}

#[test]
fn ctrl_c_sends_etx_without_selection_and_copies_with_selection() {
    let mut h = Harness::new();
    // egui-winit turns Ctrl+C into Event::Copy
    let out = h.frame(vec![Event::Copy], ctrl());
    assert_eq!(out.user_bytes, [0x03]);

    h.view.feed(b"hello world");
    h.view.core_mut().start_selection(
        0,
        0,
        false,
        alacritty_terminal::selection::SelectionType::Simple,
    );
    h.view.core_mut().update_selection(0, 4, true);
    let (out, full) = h.frame_full(vec![Event::Copy], ctrl());
    assert!(out.user_bytes.is_empty(), "no 0x03 while there is a selection");
    let copied = full
        .platform_output
        .commands
        .iter()
        .any(|c| matches!(c, OutputCommand::CopyText(t) if t == "hello"));
    assert!(copied, "{:?}", full.platform_output.commands);
}

#[test]
fn ctrl_v_is_a_control_char_and_shift_insert_pastes() {
    let mut h = Harness::new();
    let out = h.frame(vec![Event::Paste("ignored".into())], ctrl());
    assert_eq!(out.user_bytes, [0x16]);
    let shift = Modifiers { shift: true, ..Modifiers::NONE };
    let out = h.frame(vec![Event::Paste("a\nb".into())], shift);
    assert_eq!(out.user_bytes, b"a\rb");
}

#[test]
fn ime_commit_is_sent() {
    let mut h = Harness::new();
    let out = h.frame(vec![Event::Ime(egui::ImeEvent::Commit("中文".into()))], Modifiers::NONE);
    assert_eq!(out.user_bytes, "中文".as_bytes());
}

#[test]
fn terminal_replies_are_separate_from_user_input() {
    let mut h = Harness::new();
    h.view.feed(b"\x1b[3;7H\x1b[6n");
    let out = h.frame(vec![], Modifiers::NONE);
    assert_eq!(out.term_bytes, b"\x1b[3;7R");
    assert!(out.user_bytes.is_empty());
}

#[test]
fn window_size_decides_rows_and_columns() {
    let mut h = Harness::new();
    let small = h.view.core().size();
    h.screen = Vec2::new(1600.0, 960.0);
    let out = h.frame(vec![], Modifiers::NONE);
    let big = h.view.core().size();
    assert_eq!(out.resized, Some(big));
    assert!(
        big.cols >= small.cols * 2 - 1 && big.rows >= small.rows * 2 - 1,
        "{small:?} → {big:?}"
    );
    // When the board asks for the size it gets the new size
    h.view.feed(b"\x1b[18t");
    let out = h.frame(vec![], Modifiers::NONE);
    assert_eq!(out.term_bytes, format!("\x1b[8;{};{}t", big.rows, big.cols).into_bytes());
}

#[test]
fn typing_scrolls_back_to_bottom() {
    let mut h = Harness::new();
    for i in 0..200 {
        h.view.feed(format!("line {i}\r\n").as_bytes());
    }
    h.view.core_mut().scroll(50);
    assert_eq!(h.view.core().display_offset(), 50);
    h.frame(vec![Event::Text("a".into())], Modifiers::NONE);
    assert_eq!(h.view.core().display_offset(), 0);
}

/// Reported by a user: Enter reset the input method (Chewing) to Chinese mode.
/// egui treats Enter/Space as a "click", so the widget requested focus again, and requesting
/// focus interrupts the input method.
#[test]
fn enter_and_space_do_not_interrupt_the_input_method() {
    let mut h = Harness::new();
    for ev in [
        key(Key::Enter, Modifiers::NONE),
        key(Key::Space, Modifiers::NONE),
        Event::Text("a".into()),
    ] {
        let (out, full) = h.frame_full(vec![ev], Modifiers::NONE);
        let ime =
            full.platform_output.ime.expect("the input method is always allowed while focused");
        assert!(
            !ime.should_interrupt_composition,
            "must not interrupt the input method ({:?})",
            out.user_bytes
        );
        // Still allowed and not interrupted in the next frame
        let (_, full) = h.frame_full(vec![], Modifiers::NONE);
        let ime = full.platform_output.ime.expect("still allowed in the next frame");
        assert!(!ime.should_interrupt_composition);
    }
}

#[test]
fn ime_preedit_is_shown_and_not_sent_until_commit() {
    let mut h = Harness::new();
    let out = h.frame(
        vec![Event::Ime(egui::ImeEvent::Preedit {
            text: "ㄓㄨˋ".into(),
            active_range_chars: None,
        })],
        Modifiers::NONE,
    );
    assert!(out.user_bytes.is_empty(), "nothing is sent while composing");
    assert_eq!(h.view.preedit(), "ㄓㄨˋ");
    let out = h.frame(vec![Event::Ime(egui::ImeEvent::Commit("注".into()))], Modifiers::NONE);
    assert_eq!(out.user_bytes, "注".as_bytes());
    assert_eq!(h.view.preedit(), "");
    // A cancelled composition (empty preedit) must be cleared too
    h.frame(
        vec![Event::Ime(egui::ImeEvent::Preedit { text: "ㄅ".into(), active_range_chars: None })],
        Modifiers::NONE,
    );
    h.frame(
        vec![Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None })],
        Modifiers::NONE,
    );
    assert_eq!(h.view.preedit(), "");
}
