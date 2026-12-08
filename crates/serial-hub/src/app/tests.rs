//! Runs the whole app in headless egui (no display needed) against pty boards.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Pos2, RawInput, Rect, Vec2, ViewportId};
use hub_core::config::{BoardConfig, Config, ConfigStore, Identity};
use hub_core::hub::{Hub, HubOptions};
use hub_core::source::Source;
use hub_core::testkit::{Pty, pty, wait_until};

use super::{CloseStyle, Exit, SerialHubApp};

struct Harness {
    ctx: egui::Context,
    app: SerialHubApp,
    hub: Arc<Hub>,
    pty: Pty,
}

impl Harness {
    fn new() -> Self {
        let p = pty();
        let cfg = Config {
            boards: vec![BoardConfig {
                name: "board-A".into(),
                identity: Identity::PortName { port: p.path.clone() },
                ..Default::default()
            }],
            ..Default::default()
        };
        let hub = Hub::start(
            Arc::new(ConfigStore::in_memory(cfg)),
            HubOptions { enumerate: false, logging: false, ..Default::default() },
        );
        let b = hub.board("board-A").unwrap();
        assert!(wait_until(Duration::from_secs(3), || b.is_open()), "{:?}", b.state());
        let ctx = egui::Context::default();
        let app = SerialHubApp::with_ctx(&ctx, hub.clone(), None);
        Self { ctx, app, hub, pty: p }
    }

    fn frame(&mut self) -> egui::FullOutput {
        self.app.pump();
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 720.0))),
            ..Default::default()
        };
        let app = &mut self.app;
        let mut full = self.ctx.run_ui(raw, |ui| app.draw(ui));
        full.textures_delta.clear();
        full
    }
}

impl Harness {
    /// Runs one frame in eframe's order: `logic`, then `ui`; `closing` simulates a click on the
    /// window's close button.
    fn frame_full(&mut self, closing: bool) -> egui::FullOutput {
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 720.0))),
            ..Default::default()
        };
        if closing {
            raw.viewports.insert(
                ViewportId::ROOT,
                egui::ViewportInfo {
                    events: vec![egui::ViewportEvent::Close],
                    ..Default::default()
                },
            );
        }
        let app = &mut self.app;
        let mut full = self.ctx.run_ui(raw, |ui| {
            app.logic(&ui.ctx().clone());
            app.draw(ui);
        });
        full.textures_delta.clear();
        full
    }
}

fn root_commands(full: &egui::FullOutput) -> Vec<egui::ViewportCommand> {
    full.viewport_output.get(&ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default()
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.hub.shutdown();
    }
}

fn repaint_delay(full: &egui::FullOutput) -> Duration {
    full.viewport_output.get(&ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(Duration::MAX)
}

/// Spec §11: repaint only on data or input; no CPU use when idle.
#[test]
fn idle_window_schedules_no_repaints_and_new_data_does() {
    let mut h = Harness::new();
    // egui needs a few frames for the layout to settle
    for _ in 0..5 {
        h.frame();
    }
    for i in 0..10 {
        let full = h.frame();
        assert_eq!(
            repaint_delay(&full),
            Duration::MAX,
            "idle frame {i} should not schedule a repaint"
        );
    }
    // The board sends data: the I/O thread asks the GUI to repaint
    let data = b"U-Boot 2025.01\r\n=> ";
    h.pty.send(data);
    let b = h.hub.board("board-A").unwrap();
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == data.len() as u64));
    // The I/O thread updates the cursor before notifying, so wait for the notification
    let ctx = h.ctx.clone();
    assert!(
        wait_until(Duration::from_secs(2), || ctx.has_requested_repaint()),
        "new data should trigger a repaint"
    );
}

/// Spec §11: board output reaches the screen in < 50 ms (p99).
///
/// Runs like eframe's event loop: when egui asks for a repaint, the UI thread is woken and runs a
/// frame when due. Measures from "pty sent" to
/// "frame done and the line is on the terminal screen"; excludes GPU drawing and display refresh
/// (with vsync at most one more frame, about 17 ms at 60 Hz).
#[test]
fn data_reaches_the_screen_within_50ms() {
    let mut h = Harness::new();
    let (tx, rx) = std::sync::mpsc::channel::<Duration>();
    h.ctx.set_request_repaint_callback(move |info| {
        let _ = tx.send(info.delay);
    });
    for _ in 0..5 {
        h.frame();
    }
    let mut due: Option<Instant> = None;
    let mut samples = Vec::new();
    for i in 0..200u32 {
        let marker = format!("mark-{i:04}");
        let t = Instant::now();
        h.pty.send(format!("{marker}\r\n").as_bytes());
        loop {
            let wait = due.map_or(Duration::from_millis(500), |d| {
                d.saturating_duration_since(Instant::now())
            });
            match rx.recv_timeout(wait) {
                Ok(delay) => {
                    let at = Instant::now() + delay;
                    due = Some(due.map_or(at, |d| d.min(at)));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(e) => panic!("{e}"),
            }
            if due.is_some_and(|d| d <= Instant::now()) {
                due = None;
                h.frame();
                if h.app.tabs[0].view.core().screen_text().iter().any(|l| l == &marker) {
                    break;
                }
            }
            assert!(t.elapsed() < Duration::from_secs(2), "{marker} not on screen within 2 s");
        }
        samples.push(t.elapsed());
        // Stagger arrival times so data does not always land right after a frame
        std::thread::sleep(Duration::from_millis(3 + u64::from(i % 7) * 3));
    }
    samples.sort();
    let p50 = samples[samples.len() / 2];
    let p99 = samples[samples.len() * 99 / 100];
    eprintln!("data to screen: p50 {p50:?}, p99 {p99:?}, max {:?}", samples.last().unwrap());
    assert!(p99 < Duration::from_millis(50), "p99 {p99:?}");
}

#[test]
fn sent_data_goes_to_activity_panel_not_terminal() {
    let mut h = Harness::new();
    let b = h.hub.board("board-A").unwrap();
    b.write(&b"printenv dfu_alt_info\r"[..], Source::User).unwrap();
    assert_eq!(h.pty.read_n(22, Duration::from_secs(2)), b"printenv dfu_alt_info\r");
    // TX events come from the I/O thread; wait for them to reach the app
    assert!(wait_until(Duration::from_secs(2), || {
        h.frame();
        h.app.tabs[0].activity.iter().any(|a| a.tag == "USER" && a.text == "printenv dfu_alt_info")
    }));
    // The terminal shows only what the board sends back; no [USER] tags are inserted
    let screen = h.app.tabs[0].view.core().screen_text().join("\n");
    assert!(!screen.contains("[USER]"), "{screen}");
}

/// Actions that are not data (D15) also show in the activity panel, after pending typing from the
/// same source is cut into a line.
#[test]
fn actions_show_in_activity_panel_after_pending_typing() {
    let mut h = Harness::new();
    let b = h.hub.board("board-A").unwrap();
    b.write(&b"ver"[..], Source::User).unwrap();
    assert_eq!(h.pty.read_n(3, Duration::from_secs(2)), b"ver");
    b.send_break(Source::User).unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        h.frame();
        h.app.tabs[0].activity.iter().any(|a| a.text.starts_with("〔Break"))
    }));
    let items: Vec<String> =
        h.app.tabs[0].activity.iter().map(|a| format!("[{}] {}", a.tag, a.text)).collect();
    let i = items.iter().position(|s| s == "[USER] ver").expect("ver");
    let j = items.iter().position(|s| s.starts_with("[USER] 〔Break")).expect("Break");
    assert!(i < j, "{items:?}");
}

#[test]
fn line_input_sends_with_board_enter_setting() {
    let mut h = Harness::new();
    h.frame();
    h.app.tabs[0].send_line("version");
    assert_eq!(h.pty.read_n(8, Duration::from_secs(2)), b"version\r");
    // USER input sent key by key while typing becomes one line in the activity panel
    for c in b"ls" {
        h.app.tabs[0].send_user(vec![*c]);
    }
    h.app.tabs[0].send_user(b"\r".to_vec());
    assert!(wait_until(Duration::from_secs(2), || {
        h.frame();
        h.app.tabs[0].activity.iter().any(|a| a.tag == "USER" && a.text == "ls")
    }));
}

#[test]
fn local_echo_shows_typed_text_when_enabled() {
    let mut h = Harness::new();
    h.hub.update_board("board-A", |c| c.terminal.local_echo = true).unwrap();
    h.frame();
    h.app.tabs[0].send_user(b"abc".to_vec());
    h.frame();
    assert_eq!(h.app.tabs[0].view.core().screen_text()[0], "abc");
}

#[test]
fn boards_added_and_removed_update_tabs() {
    let mut h = Harness::new();
    let p2 = pty();
    h.hub
        .add_board(BoardConfig {
            name: "board-B".into(),
            identity: Identity::PortName { port: p2.path.clone() },
            auto_open: false,
            ..Default::default()
        })
        .unwrap();
    h.app.sync_tabs(Some("board-B".into()));
    h.frame();
    assert_eq!(h.app.tabs.len(), 2);
    assert_eq!(h.app.tabs[h.app.active].board.name(), "board-B");
    h.hub.remove_board("board-B").unwrap();
    h.app.sync_tabs(None);
    h.frame();
    assert_eq!(h.app.tabs.len(), 1);
    assert_eq!(h.app.active, 0);
}

/// The scale from the configuration is applied at startup; it takes effect at the end of the
/// frame and must not be mistaken for Ctrl+0 by the user, overwriting the setting.
#[test]
fn saved_ui_scale_survives_startup_and_keyboard_zoom_is_saved() {
    let mut h = Harness::new();
    h.hub.config().update(|c| c.ui.ui_scale = Some(1.5)).unwrap();
    let ctx = egui::Context::default();
    let mut app = SerialHubApp::with_ctx(&ctx, h.hub.clone(), None);
    std::mem::swap(&mut h.app, &mut app);
    h.ctx = ctx;
    for _ in 0..3 {
        h.frame();
    }
    assert_eq!(h.ctx.zoom_factor(), 1.5);
    assert_eq!(
        h.hub.config().get().ui.ui_scale,
        Some(1.5),
        "startup must not overwrite the saved scale"
    );
    // The user zooms with the keyboard (egui's Ctrl+plus) → saved to the configuration
    h.ctx.set_zoom_factor(1.25);
    for _ in 0..2 {
        h.frame();
    }
    assert_eq!(h.hub.config().get().ui.ui_scale, Some(1.25));
}

#[test]
fn appearance_change_updates_terminal_palette_and_font_size() {
    let mut h = Harness::new();
    h.frame();
    h.hub
        .config()
        .update(|c| {
            c.ui.font_size = Some(20.0);
            c.ui.color_scheme = Some("light".into());
        })
        .unwrap();
    h.app.apply_appearance(false);
    h.frame();
    assert_eq!(h.app.font_size, 20.0);
    assert_eq!(h.app.palette.bg, [0xFF, 0xFF, 0xFF]);
    assert_eq!(h.app.tabs[0].view.font_size, 20.0);
}

/// Runs a frame with input events.
fn frame_with(h: &mut Harness, events: Vec<egui::Event>) -> egui::FullOutput {
    h.app.pump();
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 720.0))),
        events,
        ..Default::default()
    };
    let app = &mut h.app;
    let mut full = h.ctx.run_ui(raw, |ui| app.draw(ui));
    full.textures_delta.clear();
    full
}

fn copied(full: &egui::FullOutput) -> Option<String> {
    full.platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(t) => Some(t.clone()),
        _ => None,
    })
}

/// Drags with the left mouse button from `a` to `b`.
fn drag(h: &mut Harness, a: Pos2, b: Pos2) {
    use egui::{Event, Modifiers, PointerButton};
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame_with(h, vec![Event::PointerMoved(a)]);
    frame_with(h, vec![button(a, true)]);
    frame_with(h, vec![Event::PointerMoved(b)]);
    frame_with(h, vec![button(b, false)]);
}

/// Reported by a user: the activity panel could not be copied from. Pressing Ctrl+C after
/// selecting, the terminal still had focus,
/// so ^C went to the board (interrupting its program), and the copied time, source and text ran
/// together.
#[test]
fn activity_panel_copy_does_not_send_ctrl_c_to_board() {
    let mut h = Harness::new();
    let b = h.hub.board("board-A").unwrap();
    for i in 0..3 {
        b.write(format!("printenv var{i}\r").into_bytes(), Source::User).unwrap();
    }
    let sent = h.pty.read_n(3 * 14, Duration::from_secs(2));
    assert_eq!(sent.len(), 42);
    assert!(wait_until(Duration::from_secs(2), || {
        h.frame();
        h.app.tabs[0].activity.len() >= 3
    }));
    let panel = h.app.activity_rect.expect("the activity panel was drawn");
    // Find the first selectable text from the top of the panel (the header is not selectable)
    let x0 = panel.min.x + 10.0;
    let x1 = panel.max.x - 10.0;
    let mut y = panel.min.y + 4.0;
    let selection = |ctx: &egui::Context| {
        ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection()
    };
    loop {
        assert!(y < panel.max.y, "no selectable text in the activity panel");
        drag(&mut h, Pos2::new(x0, y), Pos2::new(x1, y + 30.0));
        if selection(&h.ctx) {
            break;
        }
        y += 3.0;
    }
    let full = frame_with(&mut h, vec![egui::Event::Copy]);
    let text = copied(&full).expect("should copy to the clipboard");
    assert!(text.contains("[USER] printenv var0"), "{text:?}");
    assert!(!text.contains("Activity"), "the header must not be selected: {text:?}");
    h.frame();
    assert_eq!(h.pty.read_n(1, Duration::from_millis(300)), b"", "must not send ^C to the board");

    // "Copy all" in the context menu: the menu position varies, so open it again each time and
    // click one item lower
    let item = Pos2::new(x0, y + 2.0);
    let click = |h: &mut Harness, pos: Pos2, button: egui::PointerButton| {
        let ev = |pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame_with(h, vec![egui::Event::PointerMoved(pos)]);
        frame_with(h, vec![ev(true)]);
        frame_with(h, vec![ev(false)])
    };
    let mut all = None;
    for dy in (10..80).step_by(4) {
        click(&mut h, item, egui::PointerButton::Secondary);
        h.frame();
        let full = click(
            &mut h,
            Pos2::new(item.x + 20.0, item.y + dy as f32),
            egui::PointerButton::Primary,
        );
        if let Some(t) = copied(&full)
            && t.lines().count() == 3
        {
            all = Some(t);
            break;
        }
        h.frame();
    }
    let all = all.expect("\"Copy all\" in the context menu");
    assert!(all.lines().all(|l| l.contains(" [USER] printenv var")), "{all:?}");
    assert_eq!(
        h.pty.read_n(1, Duration::from_millis(300)),
        b"",
        "must not send anything to the board"
    );

    // Click back in the terminal: Ctrl+C sends ^C to the board again.
    // On Linux/Windows egui turns Ctrl+C into a Copy event; on macOS copy is Cmd+C and Ctrl+C is a
    // normal key.
    let term = Pos2::new(200.0, 300.0);
    drag(&mut h, term, term);
    let ctrl_c = if cfg!(target_os = "macos") {
        egui::Event::Key {
            key: egui::Key::C,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL,
        }
    } else {
        egui::Event::Copy
    };
    frame_with(&mut h, vec![ctrl_c]);
    h.frame();
    assert_eq!(h.pty.read_n(1, Duration::from_secs(2)), b"\x03");
}

// --- Background running (spec §8) ----------------------------------------------------

/// Windows, macOS: the close button only hides the window in the tray; the program keeps running.
#[test]
fn close_button_hides_to_tray_on_windows_and_macos() {
    use egui::ViewportCommand as C;
    let mut h = Harness::new();
    h.app.close_style = CloseStyle::Tray;
    h.frame_full(false);
    let cmds = root_commands(&h.frame_full(true));
    assert!(cmds.contains(&C::CancelClose), "{cmds:?}");
    assert!(cmds.contains(&C::Visible(false)), "{cmds:?}");
    assert_eq!(h.app.take_exit(), None, "only hidden, not quitting");
}

/// Linux (D3): asks when nothing is set; after remembering "keep running" it no longer asks.
#[test]
fn close_button_on_linux_asks_and_remembers_the_choice() {
    use egui::ViewportCommand as C;
    use hub_core::config::CloseAction;
    let mut h = Harness::new();
    h.app.close_style = CloseStyle::Ask;
    let cmds = root_commands(&h.frame_full(true));
    assert!(cmds.contains(&C::CancelClose), "intercepted to ask when nothing is set: {cmds:?}");
    assert!(h.app.close_prompt.is_some());

    let ctx = h.ctx.clone();
    h.app.close_prompt = None;
    h.app.close_with(&ctx, CloseAction::Hide, true);
    assert_eq!(h.hub.config().get().ui.linux_close_action, Some(CloseAction::Hide));
    assert_eq!(h.app.take_exit(), Some(Exit::Hide));

    let cmds = root_commands(&h.frame_full(true));
    assert!(!cmds.contains(&C::CancelClose), "closes directly once remembered: {cmds:?}");
    assert!(h.app.close_prompt.is_none());
    assert_eq!(h.app.take_exit(), Some(Exit::Hide));

    h.hub.config().update(|c| c.ui.linux_close_action = Some(CloseAction::Quit)).unwrap();
    h.frame_full(true);
    assert_eq!(h.app.take_exit(), Some(Exit::Quit));
}

/// A later instance (spec §8): brings the window back, opens the given board and shows its tab.
#[test]
fn second_instance_brings_the_window_back_and_opens_the_board() {
    use egui::ViewportCommand as C;
    use hub_core::instance::{Claim, Request, claim};
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("config.json");
    let Claim::First(inst) = claim(tmp.path(), &cfg, &Request::default()).unwrap() else {
        panic!("should be the first instance");
    };
    let mut h = Harness::new();
    h.app.control = Some(crate::control::Control::new(Some(inst)));
    let b = h.hub.board("board-A").unwrap();
    b.close().unwrap();
    assert!(wait_until(Duration::from_secs(2), || !b.is_open()));

    let req = Request { show: true, open: vec!["board-A".into()] };
    assert!(matches!(claim(tmp.path(), &cfg, &req).unwrap(), Claim::Notified { .. }));
    let mut cmds = Vec::new();
    assert!(
        wait_until(Duration::from_secs(2), || {
            cmds.extend(root_commands(&h.frame_full(false)));
            cmds.contains(&C::Visible(true)) && cmds.contains(&C::Focus)
        }),
        "{cmds:?}"
    );
    assert!(wait_until(Duration::from_secs(3), || b.is_open()), "{:?}", b.state());
}

/// SIGTERM / Ctrl+C (or the tray's "Quit"): closes the window and really quits instead of
/// minimizing to the tray.
#[test]
fn quit_request_closes_the_window_for_real() {
    use egui::ViewportCommand as C;
    let mut h = Harness::new();
    h.app.close_style = CloseStyle::Tray;
    let control = crate::control::Control::new(None);
    h.app.control = Some(control.clone());
    h.frame_full(false);
    control.request_quit();
    let cmds = root_commands(&h.frame_full(false));
    assert!(cmds.contains(&C::Close), "{cmds:?}");
    // When the window gets the close event it must not be intercepted and minimized to the tray
    let cmds = root_commands(&h.frame_full(true));
    assert!(!cmds.contains(&C::CancelClose), "{cmds:?}");
    assert_eq!(h.app.take_exit(), Some(Exit::Quit));
}
