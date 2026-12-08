//! The GUI (spec §6.1): tabs, toolbar, activity panel, line input, terminal/hex, status bar,
//! dialogs.

mod dialogs;
mod hexview;
mod sendfile;
mod tab;
mod toolbar;

#[cfg(all(test, unix))]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Id, Key, Modifiers, RichText, Ui, ViewportCommand};
use hub_core::config::CloseAction;
use hub_core::hub::{Hub, HubEvent};
use hub_core::source::Source;
use tokio::sync::broadcast;

use self::dialogs::{BoardEditor, Dialog, DialogOutcome, PortsDialog, SettingsDialog};
use self::tab::{ActivityItem, ActivityKind, BoardTab};
use self::toolbar::Panels;
pub use self::toolbar::human_bytes;
use crate::appearance;
use crate::control::Control;
use crate::term::keys::KeyConfig;
use crate::term::palette::Palette;

/// How long notices such as a port being plugged in stay in the status bar.
const NOTICE_TIME: Duration = Duration::from_secs(5);

/// Automatic screenshots (for docs and CI): type a few lines, wait `delay`, save a PNG and exit.
pub struct ScreenshotPlan {
    pub path: PathBuf,
    pub delay: Duration,
    pub type_lines: Vec<String>,
    pub tab: Option<String>,
    /// UI to open first: ports, new-board, edit-board, hex.
    pub ui: Vec<String>,
}

/// What to do once the window has closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Quit the program.
    Quit,
    /// Keep running in the background (Linux, D3); running serial-hub again opens a new window.
    Hide,
}

/// What the window's close button does (spec §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseStyle {
    /// Minimize to the tray (Windows, macOS).
    Tray,
    /// Use the setting, or ask whether to quit or keep running in the background (Linux, D3).
    Ask,
}

impl CloseStyle {
    pub fn for_platform() -> Self {
        if crate::gui::HAS_TRAY { CloseStyle::Tray } else { CloseStyle::Ask }
    }
}

/// The dialog shown on Linux when the window is closed.
#[derive(Debug, Default)]
struct ClosePrompt {
    remember: bool,
}

pub struct SerialHubApp {
    hub: Arc<Hub>,
    ctx: egui::Context,
    tabs: Vec<BoardTab>,
    active: usize,
    font_size: f32,
    /// Terminal colors (Settings).
    palette: Palette,
    /// The UI scale in the configuration; used to detect Ctrl+plus/minus zoom that should be saved.
    saved_scale: f32,
    /// A scale set by the program that has not taken effect yet (egui applies it at the end of the
    /// frame). Keyboard zoom is not detected until then,
    /// or the saved value would be overwritten with the old one.
    zoom_pending: Option<f32>,
    show_activity: bool,
    /// Where the activity panel was in the last frame (tests use it to simulate mouse selection).
    #[cfg_attr(not(test), allow(dead_code))]
    activity_rect: Option<egui::Rect>,
    show_line_input: bool,
    dialog: Option<Dialog>,
    hub_events: broadcast::Receiver<HubEvent>,
    notice: Option<(String, Instant)>,
    started: Instant,
    screenshot: Option<ScreenshotPlan>,
    screenshot_requested: bool,
    typed: usize,
    /// Quit signals and requests from later instances; `None` in tests.
    control: Option<Arc<Control>>,
    pub close_style: CloseStyle,
    /// The window is closing and this is what happens next; `None` means not decided yet (the close
    /// button must be intercepted).
    exit: Option<Exit>,
    close_prompt: Option<ClosePrompt>,
    /// `--minimized` (with a tray): hide the window in the first frame.
    hide_at_start: bool,
    /// For development (`--dev-hide-after-ms`): hide to the background once after this long.
    pub dev_hide_after: Option<Duration>,
    #[cfg(any(windows, target_os = "macos"))]
    tray: Option<crate::tray::Tray>,
}

impl SerialHubApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        hub: Arc<Hub>,
        control: Option<Arc<Control>>,
        shot: Option<ScreenshotPlan>,
        start_in_tray: bool,
    ) -> Self {
        let screenshot = shot.is_some();
        let mut app = Self::with_ctx(&cc.egui_ctx, hub, shot);
        app.control = control;
        app.hide_at_start = start_in_tray;
        #[cfg(any(windows, target_os = "macos"))]
        if !screenshot {
            let ctx = cc.egui_ctx.clone();
            match crate::tray::Tray::new(move || ctx.request_repaint()) {
                Ok(t) => app.tray = Some(t),
                Err(e) => tracing::warn!("cannot create the tray icon: {e:#}"),
            }
        }
        let _ = screenshot;
        app
    }

    /// Can be created without eframe (tests use a headless context).
    pub fn with_ctx(ctx: &egui::Context, hub: Arc<Hub>, shot: Option<ScreenshotPlan>) -> Self {
        let ui_cfg = hub.config().get().ui;
        appearance::apply_global(ctx, &ui_cfg);
        let font_error = if ui_cfg.terminal_font.is_some() {
            appearance::apply_fonts(ctx, &ui_cfg).err()
        } else {
            None
        };
        let hub_events = hub.subscribe();
        let mut app = Self {
            ctx: ctx.clone(),
            tabs: Vec::new(),
            active: 0,
            font_size: appearance::font_size(&ui_cfg),
            palette: Palette::from_ui(&ui_cfg),
            saved_scale: appearance::ui_scale(&ui_cfg),
            zoom_pending: Some(appearance::ui_scale(&ui_cfg)),
            show_activity: true,
            activity_rect: None,
            show_line_input: true,
            dialog: None,
            hub_events,
            notice: font_error.map(|e| (e, Instant::now())),
            started: Instant::now(),
            screenshot: None,
            screenshot_requested: false,
            typed: 0,
            control: None,
            close_style: CloseStyle::for_platform(),
            exit: None,
            close_prompt: None,
            hide_at_start: false,
            dev_hide_after: None,
            #[cfg(any(windows, target_os = "macos"))]
            tray: None,
            hub,
        };
        let select = shot.as_ref().and_then(|s| s.tab.clone());
        let open_ui = shot.as_ref().map(|s| s.ui.clone()).unwrap_or_default();
        app.screenshot = shot;
        app.sync_tabs(select);
        for item in open_ui {
            match item.as_str() {
                "ports" => app.dialog = Some(Dialog::Ports(PortsDialog::new(None))),
                "new-board" => {
                    app.dialog =
                        Some(Dialog::Board(Box::new(BoardEditor::new_board(&app.hub, None))))
                }
                "edit-board" => {
                    if let Some(t) = app.tabs.get(app.active) {
                        app.dialog =
                            Some(Dialog::Board(Box::new(BoardEditor::edit(t.board.config()))));
                    }
                }
                "hex" => {
                    if let Some(t) = app.tabs.get_mut(app.active) {
                        t.hex_mode = true;
                    }
                }
                "settings" => app.dialog = Some(Dialog::Settings(SettingsDialog::new(&app.hub))),
                "settings-log" => {
                    let mut d = SettingsDialog::new(&app.hub);
                    d.page = dialogs::SettingsPage::Log;
                    app.dialog = Some(Dialog::Settings(d));
                }
                other => tracing::warn!("--screenshot-ui: unknown item {other}"),
            }
        }
        app
    }

    /// Switches to a new egui context when the window is reopened (Linux, brought back from the
    /// background); tabs and terminal contents are kept.
    pub fn rebind(&mut self, ctx: &egui::Context) {
        self.ctx = ctx.clone();
        let ui_cfg = self.hub.config().get().ui;
        appearance::apply_global(ctx, &ui_cfg);
        if ui_cfg.terminal_font.is_some()
            && let Err(e) = appearance::apply_fonts(ctx, &ui_cfg)
        {
            self.notice = Some((e, Instant::now()));
        }
        self.zoom_pending = Some(appearance::ui_scale(&ui_cfg));
        for t in &mut self.tabs {
            t.bind(ctx);
        }
        self.exit = None;
        self.close_prompt = None;
        // Boards may have been added or removed while the window was closed
        self.sync_tabs(None);
    }

    /// The window closed and we run in the background: stop waking an event loop that is gone.
    pub fn detach(&mut self) {
        for t in &self.tabs {
            t.board.set_notify(None);
        }
    }

    /// What to do now that the window has closed (cleared when taken).
    pub fn take_exit(&mut self) -> Option<Exit> {
        self.exit.take()
    }

    /// Before every frame's `ui`, and while the window is hidden (spec §8): quit signals, later
    /// instances, the tray, new data.
    pub fn logic(&mut self, ctx: &egui::Context) {
        if self.hide_at_start {
            self.hide_at_start = false;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            tracing::info!("started with --minimized, window hidden in the tray");
        }
        if let Some(after) = self.dev_hide_after {
            let elapsed = self.started.elapsed();
            if elapsed >= after {
                self.dev_hide_after = None;
                tracing::info!("--dev-hide-after-ms: hiding to the background");
                if crate::gui::HAS_TRAY {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                } else {
                    self.exit = Some(Exit::Hide);
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            } else {
                ctx.request_repaint_after(after - elapsed);
            }
        }
        if self.control.as_ref().is_some_and(|c| c.quit_requested())
            && self.exit != Some(Exit::Quit)
        {
            self.quit(ctx);
        }
        if self.handle_requests() {
            show_window(ctx);
        }
        self.handle_tray(ctx);
        if self.pump() {
            ctx.request_repaint();
        }
    }

    /// Handles requests from later instances: opens boards and switches to the tab. Returns whether
    /// to bring the window back.
    pub fn handle_requests(&mut self) -> bool {
        let Some(control) = self.control.clone() else { return false };
        let mut show = false;
        for req in control.requests().try_iter() {
            show |= req.show;
            for e in crate::control::open_requested(&self.hub, &req.open) {
                self.notice = Some((e, Instant::now()));
            }
            if let Some(name) = req.open.last() {
                self.sync_tabs(Some(name.clone()));
            }
        }
        show
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn handle_tray(&mut self, ctx: &egui::Context) {
        use crate::tray::TrayAction;
        let actions = self.tray.as_ref().map(|t| t.actions()).unwrap_or_default();
        for a in actions {
            match a {
                TrayAction::Show => show_window(ctx),
                TrayAction::Quit => self.quit(ctx),
            }
        }
        if let Some(t) = &mut self.tray {
            t.refresh(&self.hub);
        }
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn handle_tray(&mut self, _ctx: &egui::Context) {}

    /// Really quits (tray "Quit", Settings "Quit", quit signals).
    pub fn quit(&mut self, ctx: &egui::Context) {
        self.exit = Some(Exit::Quit);
        ctx.send_viewport_cmd(ViewportCommand::Close);
        ctx.request_repaint();
    }

    /// The user clicked the window's close button (spec §8, D3).
    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) || self.exit.is_some() {
            return;
        }
        match self.close_style {
            CloseStyle::Tray => {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                tracing::info!("window minimized to the tray; ports keep running");
            }
            CloseStyle::Ask => match self.hub.config().get().ui.linux_close_action {
                Some(CloseAction::Quit) => self.exit = Some(Exit::Quit),
                Some(CloseAction::Hide) => self.exit = Some(Exit::Hide),
                None => {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    self.close_prompt = Some(ClosePrompt::default());
                }
            },
        }
    }

    /// The dialog shown on Linux when the window is closed (D3).
    fn show_close_prompt(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.close_prompt else { return };
        let mut choice: Option<Option<CloseAction>> = None;
        egui::Modal::new(Id::unique("close_prompt")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Close window");
            ui.add_space(4.0);
            ui.label("Quit Serial Hub, or keep it running in the background?");
            ui.label(
                RichText::new(
                    "In the background, ports and logging keep running. Run serial-hub again to bring the window back.",
                )
                .weak(),
            );
            ui.add_space(6.0);
            ui.checkbox(&mut p.remember, "Remember my choice (change it later in Settings → General)");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Keep running").clicked() {
                    choice = Some(Some(CloseAction::Hide));
                }
                if ui.button("Quit").clicked() {
                    choice = Some(Some(CloseAction::Quit));
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(None);
                }
            });
        });
        let Some(choice) = choice else { return };
        let remember = p.remember;
        self.close_prompt = None;
        if let Some(action) = choice {
            self.close_with(ctx, action, remember);
        }
    }

    /// Quits or hides as chosen in the close dialog; with `remember` the choice is saved.
    fn close_with(&mut self, ctx: &egui::Context, action: CloseAction, remember: bool) {
        if remember
            && let Err(e) = self.hub.config().update(|c| c.ui.linux_close_action = Some(action))
        {
            tracing::warn!("failed to save settings: {e:#}");
        }
        self.exit = Some(match action {
            CloseAction::Quit => Exit::Quit,
            CloseAction::Hide => Exit::Hide,
        });
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// Rebuilds the tabs from the hub's boards (keeping the terminal contents of existing tabs).
    fn sync_tabs(&mut self, select: Option<String>) {
        let current = self.tabs.get(self.active).map(|t| t.board.name().to_string());
        let mut old: Vec<BoardTab> = std::mem::take(&mut self.tabs);
        for b in self.hub.boards() {
            match old.iter().position(|t| Arc::ptr_eq(&t.board, &b)) {
                Some(i) => self.tabs.push(old.swap_remove(i)),
                None => {
                    let mut t = BoardTab::new(b, self.font_size, &self.ctx);
                    t.view.set_palette(self.palette.clone());
                    self.tabs.push(t);
                }
            }
        }
        for t in old {
            t.board.set_notify(None);
        }
        let want = select.or(current);
        self.active = want
            .and_then(|n| self.tabs.iter().position(|t| t.board.name() == n))
            .unwrap_or(0)
            .min(self.tabs.len().saturating_sub(1));
    }

    /// Reapplies Settings: theme, scale, terminal font and size, colors.
    fn apply_appearance(&mut self, fonts: bool) {
        let ui_cfg = self.hub.config().get().ui;
        appearance::apply_global(&self.ctx, &ui_cfg);
        self.saved_scale = appearance::ui_scale(&ui_cfg);
        self.zoom_pending = Some(self.saved_scale);
        if fonts && let Err(e) = appearance::apply_fonts(&self.ctx, &ui_cfg) {
            self.notice = Some((e, Instant::now()));
        }
        self.font_size = appearance::font_size(&ui_cfg);
        self.palette = Palette::from_ui(&ui_cfg);
        for t in &mut self.tabs {
            t.view.set_palette(self.palette.clone());
        }
    }

    /// After the user zooms with Ctrl+plus/minus/0, saves the scale to the configuration.
    fn persist_keyboard_zoom(&mut self) {
        let z = self.ctx.zoom_factor();
        if let Some(p) = self.zoom_pending {
            if (z - p).abs() < 0.001 {
                self.zoom_pending = None;
            }
            return;
        }
        if (z - self.saved_scale).abs() > 0.001 {
            self.saved_scale = z;
            let _ = self.hub.config().update(|c| c.ui.ui_scale = Some(z));
        }
    }

    /// Processes new data (before every frame's `ui`, and while the window is hidden). Returns true if
    /// there is more.
    pub fn pump(&mut self) -> bool {
        let mut more = false;
        for t in &mut self.tabs {
            more |= t.pump();
        }
        while let Ok(ev) = self.hub_events.try_recv() {
            let text = match ev {
                HubEvent::PortAdded(p) => format!("plugged in {p}"),
                HubEvent::PortRemoved(p) => format!("unplugged {p}"),
                HubEvent::BoardsChanged => continue,
            };
            self.notice = Some((text, Instant::now()));
        }
        more
    }

    /// The contents of the whole window.
    pub fn draw(&mut self, ui: &mut Ui) {
        self.handle_close(&ui.ctx().clone());
        self.handle_screenshot(ui);
        let hub = self.hub.clone();

        egui::Panel::top("tabs").show(ui, |ui| self.tab_bar(ui));

        if let Some(tab) = self.tabs.get_mut(self.active) {
            let out = egui::Panel::top("toolbar")
                .show(ui, |ui| {
                    ui.add_space(2.0);
                    let panels = Panels {
                        activity: &mut self.show_activity,
                        line_input: &mut self.show_line_input,
                    };
                    let out = toolbar::toolbar(ui, tab, &hub, panels);
                    ui.add_space(2.0);
                    out
                })
                .inner;
            if out.dialog.is_some() {
                self.dialog = out.dialog;
            }
        }

        let notice =
            self.notice.as_ref().filter(|(_, t)| t.elapsed() < NOTICE_TIME).map(|(s, _)| s.clone());
        egui::Panel::bottom("status").show(ui, |ui| {
            toolbar::status_bar(ui, self.tabs.get(self.active), notice.as_deref());
        });

        if self.show_line_input
            && let Some(tab) = self.tabs.get_mut(self.active)
        {
            egui::Panel::bottom("line_input").show(ui, |ui| line_input(ui, tab));
        }
        if self.show_activity
            && let Some(tab) = self.tabs.get_mut(self.active)
        {
            let r = egui::Panel::right("activity")
                .resizable(true)
                .default_size(320.0)
                .show(ui, |ui| activity_panel(ui, tab));
            self.activity_rect = Some(r.response.rect);
        }

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            let Some(tab) = self.tabs.get_mut(self.active) else {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new(
                            "No boards yet. Click \"+ New board\" above, or pick a port from \"Serial ports\".",
                        )
                        .size(16.0),
                    );
                });
                return;
            };
            if tab.hex_mode {
                egui::Frame::central_panel(ui.style()).show(ui, |ui| hexview::show(ui, &tab.board));
                return;
            }
            tab.view.font_size = self.font_size;
            let t = tab.board.config().terminal;
            let cfg = KeyConfig {
                enter: t.enter,
                backspace: t.backspace,
                macos: cfg!(target_os = "macos"),
            };
            let out = tab.view.ui(ui, &cfg, true);
            tab.send_user(out.user_bytes);
            if !out.term_bytes.is_empty() {
                let _ = tab.board.write(out.term_bytes, Source::Term);
            }
        });

        self.show_dialog(ui.ctx());
        self.show_close_prompt(&ui.ctx().clone());
        if !matches!(self.dialog, Some(Dialog::Settings(_))) {
            self.persist_keyboard_zoom();
        }

        // Only schedule a repaint when needed (spec §11: no CPU use when idle)
        if self.tabs.iter().any(|t| t.has_pending_activity()) {
            ui.ctx().request_repaint_after(hub_core::activity::IDLE_FLUSH);
        }
        if let Some((_, t)) = &self.notice {
            match NOTICE_TIME.checked_sub(t.elapsed()) {
                Some(left) => ui.ctx().request_repaint_after(left),
                None => self.notice = None,
            }
        }
    }

    fn tab_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (i, t) in self.tabs.iter().enumerate() {
                let state = t.board.state();
                let dot =
                    if matches!(state, hub_core::board::PortState::Closed) { "○" } else { "●" };
                let color = toolbar::state_color(ui, &state);
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    &format!("{dot} "),
                    0.0,
                    egui::TextFormat { color, ..Default::default() },
                );
                job.append(
                    t.board.name(),
                    0.0,
                    egui::TextFormat { color: ui.visuals().text_color(), ..Default::default() },
                );
                if ui.selectable_label(i == self.active, job).on_hover_text(state.label()).clicked()
                {
                    self.active = i;
                }
            }
            if ui.button("+ New board").clicked() {
                self.dialog =
                    Some(Dialog::Board(Box::new(BoardEditor::new_board(&self.hub, None))));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("⚙ Settings").clicked() {
                    self.dialog = Some(Dialog::Settings(SettingsDialog::new(&self.hub)));
                }
                if ui.button("Serial ports").clicked() {
                    self.dialog = Some(Dialog::Ports(PortsDialog::new(None)));
                }
            });
        });
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.dialog else { return };
        let hub = self.hub.clone();
        let (close, outcome) = match d {
            Dialog::Ports(p) => dialogs::ports_dialog(ctx, p, &hub),
            Dialog::Board(e) => dialogs::board_editor(ctx, e, &hub),
            Dialog::Settings(st) => dialogs::settings_dialog(ctx, st, &hub),
            Dialog::ConfirmRemove(name) => {
                let name = name.clone();
                dialogs::confirm_remove(ctx, &name, &hub)
            }
        };
        if close {
            self.dialog = None;
        }
        match outcome {
            Some(DialogOutcome::BoardsChanged { select }) => self.sync_tabs(select),
            Some(DialogOutcome::AppearanceChanged { fonts }) => self.apply_appearance(fonts),
            Some(DialogOutcome::NewBoardWithPort(p)) => {
                self.dialog =
                    Some(Dialog::Board(Box::new(BoardEditor::new_board(&hub, Some(&*p)))));
            }
            Some(DialogOutcome::Quit) => self.quit(ctx),
            None => {}
        }
    }

    fn handle_screenshot(&mut self, ui: &mut Ui) {
        let Some(plan) = &self.screenshot else { return };
        let ctx = ui.ctx().clone();
        let elapsed = self.started.elapsed();
        // Spread the lines over the wait: line i goes out at (i+1)/(n+1) of the time
        let n = plan.type_lines.len() as u32;
        if (self.typed as u32) < n && elapsed > plan.delay * (self.typed as u32 + 1) / (n + 1) {
            let line = plan.type_lines[self.typed].clone();
            if let Some(tab) = self.tabs.get_mut(self.active) {
                tab.send_line(&line);
            }
            self.typed += 1;
        }
        if !self.screenshot_requested && elapsed > plan.delay {
            self.screenshot_requested = true;
            // After the screenshot, really quit instead of minimizing to the tray
            self.exit = Some(Exit::Quit);
            let path = plan.path.clone();
            let c2 = ctx.clone();
            let cb = egui::ScreenshotCallback::new(move |image| {
                match save_png(&path, &image) {
                    Ok(()) => tracing::info!("screenshot saved to {}", path.display()),
                    Err(e) => tracing::error!("screenshot failed: {e}"),
                }
                c2.send_viewport_cmd(egui::ViewportCommand::Close);
                c2.request_repaint();
            });
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

/// Brings the window back (tray, later instance).
fn show_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(ViewportCommand::Focus);
    ctx.request_repaint();
}

/// The line input at the bottom (spec §6.1): type a whole line before sending; ↑↓ recall history.
///
/// Does not use TextEdit's own Enter handling (it drops focus, which resets the input method);
/// Enter is detected here instead.
/// An Enter used by the input method while composing is consumed by it and does not send.
fn line_input(ui: &mut Ui, tab: &mut BoardTab) {
    let id = Id::unique(("line_input", tab.board.name()));
    let focused = ui.memory(|m| m.has_focus(id));
    let (enter, up, down) = if focused {
        ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
            )
        })
    } else {
        (false, false, false)
    };
    if up {
        tab.line.older();
    }
    if down {
        tab.line.newer();
    }
    let mut send = enter;
    ui.horizontal(|ui| {
        ui.label(RichText::new("›").monospace().strong());
        let w = ui.available_width() - 60.0;
        ui.add(
            egui::TextEdit::singleline(&mut tab.line.text)
                .id(id)
                .return_key(None)
                .font(egui::TextStyle::Monospace)
                .hint_text("Line input: Enter sends, ↑↓ recall history")
                .desired_width(w),
        );
        send |= ui.button("Send").clicked();
    });
    if send {
        let line = std::mem::take(&mut tab.line.text);
        tab.line.push_history(&line);
        tab.send_line(&line);
    }
}

/// The activity panel (spec §6.1): every piece of data sent, with time and source. Not inserted
/// into the terminal so full-screen programs are not disturbed.
///
/// Select with the mouse and press Ctrl+C to copy, or right-click "Copy this entry / Copy all".
fn activity_panel(ui: &mut Ui, tab: &mut BoardTab) {
    // A click in the panel takes keyboard focus from the terminal, so the next Ctrl+C copies
    // instead of sending ^C to the board
    if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(ui.max_rect()) {
        ui.memory_mut(|m| m.stop_text_input());
    }
    let mut copy_all = false;
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new("Activity").strong()).selectable(false));
        ui.add(
            egui::Label::new(RichText::new(format!("{} entries", tab.activity.len())).weak())
                .selectable(false),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Clear").clicked() {
                tab.activity.clear();
            }
            copy_all |= ui
                .add_enabled(!tab.activity.is_empty(), egui::Button::new("Copy all").small())
                .clicked();
        });
    });
    ui.separator();
    let dark = ui.visuals().dark_mode;
    egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
        for item in &tab.activity {
            let color = match (item.kind, dark) {
                (ActivityKind::Sys, true) => egui::Color32::from_rgb(0xE5, 0xB5, 0x2E),
                (ActivityKind::Sys, false) => egui::Color32::from_rgb(0x9A, 0x6B, 0x00),
                (ActivityKind::Dfu, true) => egui::Color32::from_rgb(0x6F, 0xD0, 0x8C),
                (ActivityKind::Dfu, false) => egui::Color32::from_rgb(0x1E, 0x7A, 0x3E),
                (ActivityKind::Term, _) => ui.visuals().weak_text_color(),
                (ActivityKind::User, _) => ui.visuals().text_color(),
            };
            // Time, source and text are one piece of text so long messages (long paths) wrap properly.
            // They are separated by real spaces so copied text does not run together.
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let fmt =
                |color| egui::TextFormat { font_id: font.clone(), color, ..Default::default() };
            let mut job = egui::text::LayoutJob::default();
            job.append(
                &hub_core::timefmt::clock(item.ts),
                0.0,
                fmt(ui.visuals().weak_text_color()),
            );
            job.append(&format!(" [{}]", item.tag), 0.0, fmt(color));
            job.append(&format!(" {}", item.text), 0.0, fmt(ui.visuals().text_color()));
            job.wrap = egui::text::TextWrapping { break_anywhere: true, ..Default::default() };
            ui.add(egui::Label::new(job).wrap()).context_menu(|ui| {
                if ui.button("Copy this entry").clicked() {
                    ui.ctx().copy_text(item.copy_text());
                    ui.close();
                }
                if ui.button("Copy all").clicked() {
                    copy_all = true;
                    ui.close();
                }
            });
        }
    });
    if copy_all {
        let all: Vec<String> = tab.activity.iter().map(ActivityItem::copy_text).collect();
        ui.ctx().copy_text(all.join("\n"));
    }
}

fn save_png(path: &std::path::Path, img: &egui::ColorImage) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let [w, h] = img.size;
    let raw: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
    image::save_buffer(path, &raw, w as u32, h as u32, image::ColorType::Rgba8)?;
    Ok(())
}
