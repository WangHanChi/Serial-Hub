//! Dialogs: port list (spec §5.1), new/edit board (§5.2, §10), remove confirmation, settings.

use std::sync::Arc;

use egui::{Grid, Id, RichText, ScrollArea, Ui};
use hub_core::config::{
    BackspaceKey, BoardConfig, FlowControl, Identity, LineEnding, Parity, SerialSettings,
};
use hub_core::enumerate::{PortAccess, PortInfo};
use hub_core::hub::Hub;
use hub_core::identity;

pub const COMMON_BAUDS: [u32; 17] = [
    300, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115_200, 230_400, 460_800, 921_600,
    1_000_000, 1_500_000, 2_000_000, 3_000_000, 4_000_000,
];

pub enum Dialog {
    Ports(PortsDialog),
    Board(Box<BoardEditor>),
    ConfirmRemove(String),
    Settings(SettingsDialog),
}

/// What the app has to do after a dialog closes.
pub enum DialogOutcome {
    /// The board list changed (added, removed): rebuild the tabs; `select` is the board to show.
    BoardsChanged { select: Option<String> },
    /// Open the new-board dialog with this port filled in.
    NewBoardWithPort(Box<PortInfo>),
    /// Appearance settings changed and must be reapplied; `fonts` means the terminal font changed.
    AppearanceChanged { fonts: bool },
    /// The user clicked "Quit" in Settings → General.
    Quit,
}

// ---------------------------------------------------------------------------
// Port list

pub struct PortsDialog {
    /// The board to pick a port for; `None` when just looking or adding a board.
    pub for_board: Option<String>,
    selected: Option<String>,
    message: Option<String>,
}

impl PortsDialog {
    pub fn new(for_board: Option<String>) -> Self {
        Self { for_board, selected: None, message: None }
    }
}

fn opt(s: &Option<String>) -> String {
    s.clone().unwrap_or_default()
}

fn access_text(a: &Option<PortAccess>) -> String {
    match a {
        Some(PortAccess::ReadWrite) => "read/write".into(),
        Some(PortAccess::Denied { group: Some(g) }) => {
            format!("no permission (join the {g} group)")
        }
        Some(PortAccess::Denied { group: None }) => "no permission".into(),
        None => String::new(),
    }
}

/// Shows the port list. Returns `(closed, outcome)`.
pub fn ports_dialog(
    ctx: &egui::Context,
    d: &mut PortsDialog,
    hub: &Hub,
) -> (bool, Option<DialogOutcome>) {
    let mut close = false;
    let mut outcome = None;
    let mut open = true;
    let ports = hub.ports();
    let title = match &d.for_board {
        Some(b) => format!("Choose a port for {b}"),
        None => "Serial ports".to_string(),
    };
    egui::Window::new(title)
        .id(Id::unique("ports_dialog"))
        .open(&mut open)
        .default_size([900.0, 420.0])
        .resizable(true)
        .collapsible(false)
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Refreshed every second. Only reads what the OS reports and never opens a port (opening may reset a board).")
                    .weak(),
            );
            ui.separator();
            ScrollArea::both().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                Grid::new("ports_grid").striped(true).num_columns(10).show(ui, |ui| {
                    for h in ["Port", "Type", "VID:PID", "Chip", "Product", "Serial", "Interface", "USB location", "Driver", "In use"] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for p in &ports {
                        let sel = d.selected.as_deref() == Some(p.name.as_str());
                        if ui.selectable_label(sel, &p.name).clicked() {
                            d.selected = Some(p.name.clone());
                            d.message = None;
                        }
                        ui.label(p.kind.map(|k| k.label()).unwrap_or(""));
                        ui.label(p.vid_pid().unwrap_or_default());
                        ui.label(p.chip.map(|c| c.label()).unwrap_or(""));
                        ui.label(p.friendly_name.clone().or_else(|| p.product.clone()).unwrap_or_default());
                        ui.label(if p.is_usb() { p.serial.clone().unwrap_or_else(|| "(none)".into()) } else { String::new() });
                        ui.label(p.interface.map(|i| format!("if{i:02x}")).unwrap_or_default());
                        ui.label(opt(&p.location));
                        ui.label(opt(&p.driver));
                        ui.label(hub.port_user(&p.name).map(|b| format!("used by {b}")).unwrap_or_else(|| "free".into()));
                        ui.end_row();
                    }
                });
                if ports.is_empty() {
                    ui.label("No serial ports found.");
                }
            });
            ui.separator();
            let Some(p) = d.selected.as_ref().and_then(|n| ports.iter().find(|p| &p.name == n)) else {
                ui.label("Click a port above to see all details and the suggested binding.");
                return;
            };
            port_details(ui, p);
            let s = identity::suggest(p, &ports);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Suggested binding:").strong());
                ui.label(s.identity.to_string());
            });
            if let Some(w) = &s.warning {
                ui.colored_label(ui.visuals().warn_fg_color, w);
            }
            ui.horizontal(|ui| {
                if let Some(board) = d.for_board.clone()
                    && ui.button(format!("Use for {board}")).clicked()
                {
                    let id = s.identity.clone();
                    match hub.update_board(&board, |c| c.identity = id) {
                        Ok(()) => close = true,
                        Err(e) => d.message = Some(format!("{e:#}")),
                }
                }
                if ui.button("New board with this port…").clicked() {
                    outcome = Some(DialogOutcome::NewBoardWithPort(Box::new(p.clone())));
                    close = true;
                }
            });
            if let Some(m) = &d.message {
                ui.colored_label(ui.visuals().error_fg_color, m);
            }
        });
    (close || !open, outcome)
}

fn port_details(ui: &mut Ui, p: &PortInfo) {
    Grid::new("port_details").num_columns(2).show(ui, |ui| {
        let mut row = |k: &str, v: String| {
            if !v.is_empty() {
                ui.label(RichText::new(k).weak());
                ui.label(v);
                ui.end_row();
            }
        };
        row("Port", p.name.clone());
        row("Manufacturer", opt(&p.manufacturer));
        row("Friendly name", opt(&p.friendly_name));
        row("Driver", opt(&p.driver));
        row("Location path", opt(&p.location_path));
        row("by-id", opt(&p.by_id));
        row("by-path", opt(&p.by_path));
        row("Permission", access_text(&p.access));
    });
}

// ---------------------------------------------------------------------------
// New/edit board

pub struct BoardEditor {
    /// The original name of the board being edited; `None` for a new board.
    original: Option<String>,
    cfg: BoardConfig,
    warning: Option<String>,
    error: Option<String>,
    manual_port: String,
}

impl BoardEditor {
    pub fn new_board(hub: &Hub, port: Option<&PortInfo>) -> Self {
        let existing: Vec<String> = hub.boards().iter().map(|b| b.name().to_string()).collect();
        let name = (b'A'..=b'Z')
            .map(|c| format!("board-{}", c as char))
            .find(|n| !existing.contains(n))
            .unwrap_or_else(|| format!("board-{}", existing.len() + 1));
        let mut e = Self {
            original: None,
            cfg: BoardConfig { name, ..Default::default() },
            warning: None,
            error: None,
            manual_port: String::new(),
        };
        if let Some(p) = port {
            e.pick_port(p, &hub.ports());
        }
        e
    }

    pub fn edit(cfg: BoardConfig) -> Self {
        let manual_port = match &cfg.identity {
            Identity::PortName { port } => port.clone(),
            _ => String::new(),
        };
        Self { original: Some(cfg.name.clone()), cfg, warning: None, error: None, manual_port }
    }

    fn pick_port(&mut self, p: &PortInfo, all: &[PortInfo]) {
        let s = identity::suggest(p, all);
        self.cfg.identity = s.identity;
        self.warning = s.warning;
        if let Identity::PortName { port } = &self.cfg.identity {
            self.manual_port = port.clone();
        }
    }
}

/// Shows the new/edit board dialog. Returns `(closed, outcome)`.
pub fn board_editor(
    ctx: &egui::Context,
    e: &mut BoardEditor,
    hub: &Hub,
) -> (bool, Option<DialogOutcome>) {
    let mut close = false;
    let mut outcome = None;
    let title = if e.original.is_some() { "Edit board" } else { "New board" };
    let modal = egui::Modal::new(Id::unique("board_editor")).show(ctx, |ui| {
        ui.set_width(520.0);
        ui.heading(title);
        ui.separator();
        let ports = hub.ports();
        Grid::new("board_form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Name");
            if e.original.is_some() {
                ui.label(RichText::new(&e.cfg.name).strong());
            } else {
                ui.text_edit_singleline(&mut e.cfg.name);
            }
            ui.end_row();

            ui.label("Port");
            ui.vertical(|ui| {
                egui::ComboBox::from_id_salt("port_pick")
                    .width(360.0)
                    .selected_text("Choose from the list…")
                    .show_ui(ui, |ui| {
                        for p in &ports {
                            if ui.selectable_label(false, p.summary()).clicked() {
                                e.pick_port(p, &ports);
                            }
                        }
                    });
                ui.horizontal(|ui| {
                    ui.label("or enter a path");
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut e.manual_port)
                            .hint_text("COM1, /dev/ttyS0, a socat link")
                            .desired_width(240.0),
                    );
                    if r.changed() {
                        e.cfg.identity =
                            Identity::PortName { port: e.manual_port.trim().to_string() };
                        e.warning = None;
                    }
                });
                ui.label(RichText::new(format!("Bound by: {}", e.cfg.identity)).weak());
                if let Some(w) = &e.warning {
                    ui.colored_label(ui.visuals().warn_fg_color, w);
                }
            });
            ui.end_row();

            ui.label("Serial settings");
            serial_settings_ui(ui, &mut e.cfg.serial);
            ui.end_row();

            ui.label("Enter sends");
            ui.horizontal(|ui| {
                for (v, l) in
                    [(LineEnding::Cr, "CR"), (LineEnding::Lf, "LF"), (LineEnding::Crlf, "CR+LF")]
                {
                    ui.radio_value(&mut e.cfg.terminal.enter, v, l);
                }
            });
            ui.end_row();

            ui.label("Backspace sends");
            ui.horizontal(|ui| {
                ui.radio_value(&mut e.cfg.terminal.backspace, BackspaceKey::Del, "0x7F (DEL)");
                ui.radio_value(&mut e.cfg.terminal.backspace, BackspaceKey::Bs, "0x08 (BS)");
            });
            ui.end_row();

            ui.label("Terminal");
            ui.vertical(|ui| {
                ui.checkbox(
                    &mut e.cfg.terminal.local_echo,
                    "Local echo (for boards that do not echo)",
                );
                ui.horizontal(|ui| {
                    ui.label("Scrollback");
                    ui.add(
                        egui::DragValue::new(&mut e.cfg.terminal.scrollback)
                            .range(100..=200_000)
                            .suffix(" lines"),
                    );
                    ui.label("Send-file character delay");
                    ui.add(
                        egui::DragValue::new(&mut e.cfg.terminal.char_delay_ms)
                            .range(0..=1000)
                            .suffix(" ms"),
                    );
                });
            });
            ui.end_row();

            ui.label("");
            ui.checkbox(&mut e.cfg.auto_open, "Open at startup and reconnect automatically");
            ui.end_row();
        });
        if let Some(err) = &e.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                e.cfg.name = e.cfg.name.trim().to_string();
                let r = match &e.original {
                    None => hub.add_board(e.cfg.clone()).map(|b| {
                        if e.cfg.auto_open {
                            let _ = b.open();
                        }
                    }),
                    Some(name) => {
                        let new = e.cfg.clone();
                        hub.update_board(name, |c| *c = new)
                    }
                };
                match r {
                    Ok(()) => {
                        outcome =
                            Some(DialogOutcome::BoardsChanged { select: Some(e.cfg.name.clone()) });
                        close = true;
                    }
                    Err(err) => e.error = Some(format!("{err:#}")),
                }
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    (close || modal.should_close(), outcome)
}

fn serial_settings_ui(ui: &mut Ui, s: &mut SerialSettings) {
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label("Baud");
            egui::ComboBox::from_id_salt("baud_pick").selected_text(s.baud.to_string()).show_ui(
                ui,
                |ui| {
                    for b in COMMON_BAUDS {
                        ui.selectable_value(&mut s.baud, b, b.to_string());
                    }
                },
            );
            ui.add(egui::DragValue::new(&mut s.baud).range(300..=4_000_000).speed(100));
        });
        ui.horizontal(|ui| {
            ui.label("Data bits");
            egui::ComboBox::from_id_salt("data_bits")
                .width(40.0)
                .selected_text(s.data_bits.to_string())
                .show_ui(ui, |ui| {
                    for d in 5..=8u8 {
                        ui.selectable_value(&mut s.data_bits, d, d.to_string());
                    }
                });
            ui.label("Parity");
            egui::ComboBox::from_id_salt("parity")
                .width(60.0)
                .selected_text(match s.parity {
                    Parity::None => "None",
                    Parity::Odd => "Odd",
                    Parity::Even => "Even",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.parity, Parity::None, "None");
                    ui.selectable_value(&mut s.parity, Parity::Odd, "Odd");
                    ui.selectable_value(&mut s.parity, Parity::Even, "Even");
                });
            ui.label("Stop bits");
            egui::ComboBox::from_id_salt("stop_bits")
                .width(40.0)
                .selected_text(s.stop_bits.to_string())
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.stop_bits, 1, "1");
                    ui.selectable_value(&mut s.stop_bits, 2, "2");
                });
            ui.label("Flow control");
            egui::ComboBox::from_id_salt("flow")
                .width(80.0)
                .selected_text(match s.flow {
                    FlowControl::None => "None",
                    FlowControl::RtsCts => "RTS/CTS",
                    FlowControl::XonXoff => "XON/XOFF",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.flow, FlowControl::None, "None");
                    ui.selectable_value(&mut s.flow, FlowControl::RtsCts, "RTS/CTS");
                    ui.selectable_value(&mut s.flow, FlowControl::XonXoff, "XON/XOFF");
                });
        });
    });
}

/// Remove confirmation. Returns `(closed, outcome)`.
pub fn confirm_remove(ctx: &egui::Context, name: &str, hub: &Hub) -> (bool, Option<DialogOutcome>) {
    let mut close = false;
    let mut outcome = None;
    let modal = egui::Modal::new(Id::unique("confirm_remove")).show(ctx, |ui| {
        ui.heading(format!("Remove {name}?"));
        ui.label("Closes this board's port and removes it from the configuration. Its log files are kept.");
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Remove").color(ui.visuals().error_fg_color)).clicked() {
                if let Err(e) = hub.remove_board(name) {
                    tracing::warn!("failed to remove the board: {e:#}");
                }
                outcome = Some(DialogOutcome::BoardsChanged { select: None });
                close = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    (close || modal.should_close(), outcome)
}

// ---------------------------------------------------------------------------
// Settings

pub struct SettingsDialog {
    /// System monospace fonts, loaded on a background thread (the first time scans font folders).
    fonts: Arc<parking_lot::Mutex<Option<Vec<String>>>>,
    font_filter: String,
    /// The UI scale slider value; applied when the slider is released, so the window does not
    /// relayout constantly while dragging.
    scale: f32,
    /// Contents of the log folder field; saved on Enter or when the field loses focus.
    log_dir: String,
    pub page: SettingsPage,
}

/// Pages of the Settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsPage {
    #[default]
    Appearance,
    Log,
    General,
}

impl SettingsDialog {
    pub fn new(hub: &Hub) -> Self {
        let fonts = Arc::new(parking_lot::Mutex::new(None));
        let slot = fonts.clone();
        std::thread::spawn(move || *slot.lock() = Some(crate::appearance::monospace_families()));
        Self {
            fonts,
            font_filter: String::new(),
            scale: crate::appearance::ui_scale(&hub.config().get().ui),
            log_dir: hub.config().get().log.dir.unwrap_or_default(),
            page: SettingsPage::default(),
        }
    }
}

/// Shows Settings. Every change applies immediately and is saved. Returns `(closed, outcome)`.
pub fn settings_dialog(
    ctx: &egui::Context,
    d: &mut SettingsDialog,
    hub: &Hub,
) -> (bool, Option<DialogOutcome>) {
    use crate::appearance::{FONT_SIZE_RANGE, UI_SCALE_RANGE, font_size};
    use crate::term::palette::{Palette, SCHEMES, scheme};
    use hub_core::config::{ThemePref, UiConfig, format_hex_color};

    let saved = hub.config().get();
    let before = saved.ui.clone();
    let mut cfg = before.clone();
    let mut log = saved.log.clone();
    let mut open = true;
    let mut quit = false;
    egui::Window::new("Settings")
        .id(Id::unique("settings_dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(560.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut d.page, SettingsPage::Appearance, "Appearance");
                ui.selectable_value(&mut d.page, SettingsPage::Log, "Log");
                ui.selectable_value(&mut d.page, SettingsPage::General, "General");
            });
            ui.separator();
            if d.page == SettingsPage::General {
                quit |= general_settings(ui, &mut cfg);
                return;
            }
            if d.page == SettingsPage::Log {
                log_settings(ui, d, &mut log);
                ui.separator();
                ui.label(RichText::new("Changes are saved immediately").weak());
                return;
            }
            ui.scope(|ui| {
                ui.heading("Interface");
                Grid::new("settings_ui").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Theme");
                    ui.horizontal(|ui| {
                        let mut t = cfg.theme.unwrap_or(ThemePref::System);
                        ui.radio_value(&mut t, ThemePref::System, "System");
                        ui.radio_value(&mut t, ThemePref::Dark, "Dark");
                        ui.radio_value(&mut t, ThemePref::Light, "Light");
                        cfg.theme = (t != ThemePref::System).then_some(t);
                    });
                    ui.end_row();

                    ui.label("UI scale");
                    ui.vertical(|ui| {
                        let r = ui.add(
                            egui::Slider::new(&mut d.scale, UI_SCALE_RANGE)
                                .step_by(0.05)
                                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                        );
                        if r.drag_stopped() || (r.changed() && !r.dragged()) {
                            cfg.ui_scale = Some(d.scale);
                        }
                        ui.label(
                            RichText::new(
                                "Scales all text in the window; Ctrl + plus / minus / 0 also work",
                            )
                            .weak(),
                        );
                    });
                    ui.end_row();
                });

                ui.separator();
                ui.heading("Terminal");
                Grid::new("settings_term").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Font");
                    let current =
                        cfg.terminal_font.clone().unwrap_or_else(|| "Built-in (Hack)".into());
                    egui::ComboBox::from_id_salt("term_font")
                        .width(300.0)
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut d.font_filter)
                                    .hint_text("Search fonts…"),
                            );
                            if ui
                                .selectable_label(cfg.terminal_font.is_none(), "Built-in (Hack)")
                                .clicked()
                            {
                                cfg.terminal_font = None;
                            }
                            match d.fonts.lock().as_ref() {
                                None => {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label("Loading system fonts…");
                                    });
                                }
                                Some(list) => {
                                    let f = d.font_filter.to_lowercase();
                                    for name in
                                        list.iter().filter(|n| n.to_lowercase().contains(&f))
                                    {
                                        let sel =
                                            cfg.terminal_font.as_deref() == Some(name.as_str());
                                        if ui.selectable_label(sel, name).clicked() {
                                            cfg.terminal_font = Some(name.clone());
                                        }
                                    }
                                }
                            }
                        });
                    ui.end_row();

                    ui.label("Font size");
                    let mut size = font_size(&cfg);
                    if ui
                        .add(
                            egui::Slider::new(&mut size, FONT_SIZE_RANGE)
                                .step_by(1.0)
                                .suffix(" pt"),
                        )
                        .changed()
                    {
                        cfg.font_size = Some(size);
                    }
                    ui.end_row();

                    ui.label("Color scheme");
                    let cur = scheme(cfg.color_scheme.as_deref().unwrap_or("default"));
                    egui::ComboBox::from_id_salt("scheme")
                        .width(220.0)
                        .selected_text(cur.label)
                        .show_ui(ui, |ui| {
                            for sc in SCHEMES {
                                if ui.selectable_label(sc.id == cur.id, sc.label).clicked() {
                                    cfg.color_scheme =
                                        (sc.id != "default").then(|| sc.id.to_string());
                                    // Changing the scheme clears custom colors so the scheme itself shows
                                    cfg.background = None;
                                    cfg.foreground = None;
                                }
                            }
                        });
                    ui.end_row();

                    let pal = Palette::from_ui(&cfg);
                    ui.label("Background");
                    ui.horizontal(|ui| {
                        let mut c = pal.bg;
                        if ui.color_edit_button_srgb(&mut c).changed() {
                            cfg.background = Some(format_hex_color(c));
                        }
                        if cfg.background.is_some() && ui.small_button("Scheme default").clicked() {
                            cfg.background = None;
                        }
                    });
                    ui.end_row();

                    ui.label("Text color");
                    ui.horizontal(|ui| {
                        let mut c = pal.fg;
                        if ui.color_edit_button_srgb(&mut c).changed() {
                            cfg.foreground = Some(format_hex_color(c));
                        }
                        if cfg.foreground.is_some() && ui.small_button("Scheme default").clicked() {
                            cfg.foreground = None;
                        }
                    });
                    ui.end_row();
                });

                ui.add_space(6.0);
                ui.label(RichText::new("Preview").weak());
                preview(ui, &Palette::from_ui(&cfg), font_size(&cfg));

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Restore defaults").clicked() {
                        cfg = UiConfig {
                            linux_close_action: before.linux_close_action,
                            ..Default::default()
                        };
                        d.scale = 1.0;
                    }
                    ui.label(RichText::new("Changes apply immediately and are saved").weak());
                });
            });
        });
    let mut outcome = None;
    if log != saved.log
        && let Err(e) = hub.config().update(|c| c.log = log)
    {
        tracing::warn!("failed to save settings: {e:#}");
    }
    if cfg != before {
        let fonts = cfg.terminal_font != before.terminal_font;
        let new = cfg.clone();
        if let Err(e) = hub.config().update(|c| c.ui = new) {
            tracing::warn!("failed to save settings: {e:#}");
        }
        outcome = Some(DialogOutcome::AppearanceChanged { fonts });
    }
    if quit {
        return (true, Some(DialogOutcome::Quit));
    }
    (!open, outcome)
}

/// The General page: what closing the window does, starting at login, quitting (spec §8, D3).
/// Returns whether to quit.
fn general_settings(ui: &mut Ui, cfg: &mut hub_core::config::UiConfig) -> bool {
    use hub_core::config::CloseAction;
    Grid::new("settings_general").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
        ui.label("Closing the window");
        if crate::gui::HAS_TRAY {
            ui.label(
                "Minimizes to the tray; ports and logging keep running. Quit from the tray menu.",
            );
        } else {
            ui.vertical(|ui| {
                ui.radio_value(&mut cfg.linux_close_action, None, "Ask every time");
                ui.radio_value(
                    &mut cfg.linux_close_action,
                    Some(CloseAction::Hide),
                    "Keep running in the background (run serial-hub again to bring it back)",
                );
                ui.radio_value(&mut cfg.linux_close_action, Some(CloseAction::Quit), "Quit");
            });
        }
        ui.end_row();

        ui.label("Start at login");
        ui.label(if cfg!(windows) {
            "Put a shortcut to serial-hub.exe with --minimized in shell:startup (see the README)."
        } else if cfg!(target_os = "macos") {
            "System Settings → General → Login Items: add Serial Hub (see the README)."
        } else {
            "Put a .desktop file running serial-hub --minimized in ~/.config/autostart/ (see the \
             README)."
        });
        ui.end_row();
    });
    ui.separator();
    let mut quit = false;
    ui.horizontal(|ui| {
        quit = ui.button("Quit").clicked();
        ui.label(RichText::new("Close all ports and quit Serial Hub").weak());
    });
    quit
}

/// The Log page (spec §7: location, file size limit, retention days, raw .bin, logging [USER]).
fn log_settings(ui: &mut Ui, d: &mut SettingsDialog, log: &mut hub_core::config::LogConfig) {
    ui.label(
        RichText::new("Every open port is logged automatically; changes here apply the next time a port opens.").weak(),
    );
    Grid::new("settings_log").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label("Location");
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut d.log_dir)
                        .hint_text("Default: Documents/serial-hub-logs")
                        .desired_width(300.0),
                );
                if r.lost_focus() {
                    let t = d.log_dir.trim();
                    log.dir = (!t.is_empty()).then(|| t.to_string());
                }
                if ui.button("Choose…").clicked() {
                    let start = log.resolved_dir();
                    let mut dlg = rfd::FileDialog::new().set_title("Choose the log folder");
                    if start.is_dir() {
                        dlg = dlg.set_directory(&start);
                    }
                    if let Some(p) = dlg.pick_folder() {
                        d.log_dir = p.display().to_string();
                        log.dir = Some(d.log_dir.clone());
                    }
                }
                if log.dir.is_some() && ui.button("Use default").clicked() {
                    d.log_dir.clear();
                    log.dir = None;
                }
            });
            // Show the expanded path only for the default location or a path starting with `~`
            if log.dir.as_deref().is_none_or(|d| d.trim().starts_with('~')) {
                ui.label(
                    RichText::new(format!("Actual location: {}", log.resolved_dir().display()))
                        .weak(),
                );
            }
        });
        ui.end_row();

        ui.label("Max file size");
        ui.add(egui::DragValue::new(&mut log.max_file_mb).range(1..=100_000).suffix(" MB"));
        ui.end_row();

        ui.label("Keep logs for");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut log.retention_days).range(0..=3650).suffix(" days"));
            ui.label(RichText::new("0 = forever").weak());
        });
        ui.end_row();

        ui.label("Raw data");
        ui.checkbox(&mut log.raw_bin, "Also keep the raw bytes (.bin)");
        ui.end_row();

        ui.label("Your typing");
        ui.checkbox(&mut log.log_user_tx, "Log as >>> [USER] lines (the board echoes it anyway)");
        ui.end_row();
    });
}

/// Draws a few lines of fake terminal output with the current colors and font.
fn preview(ui: &mut Ui, pal: &crate::term::palette::Palette, size: f32) {
    let font = egui::FontId::monospace(size);
    let lines: [&[(&str, [u8; 3])]; 4] = [
        &[("U-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)", pal.fg)],
        &[("=> ", pal.fg), ("printenv board_desc", pal.fg)],
        &[("board_desc=demo board A (UTF-8: 中文)", pal.fg)],
        &[
            ("error ", pal.ansi[1]),
            ("ok ", pal.ansi[2]),
            ("warning ", pal.ansi[3]),
            ("info ", pal.ansi[4]),
            ("magenta ", pal.ansi[5]),
            ("cyan", pal.ansi[6]),
        ],
    ];
    let row_h = ui.fonts_mut(|f| f.row_height(&font));
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h * 4.0 + 16.0),
        egui::Sense::hover(),
    );
    let c = |rgb: [u8; 3]| egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, c(pal.bg));
    for (i, segs) in lines.iter().enumerate() {
        let mut job = egui::text::LayoutJob::default();
        for (text, color) in segs.iter() {
            job.append(
                text,
                0.0,
                egui::TextFormat { font_id: font.clone(), color: c(*color), ..Default::default() },
            );
        }
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        painter.galley(rect.min + egui::vec2(8.0, 8.0 + row_h * i as f32), galley, c(pal.fg));
    }
}
