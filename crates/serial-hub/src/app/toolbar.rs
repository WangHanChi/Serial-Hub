//! Toolbar at the top (spec §6.1) and the status bar.

use egui::{RichText, Ui};
use hub_core::board::PortState;
use hub_core::hub::Hub;
use hub_core::source::Source;

use super::dialogs::{BoardEditor, COMMON_BAUDS, Dialog, PortsDialog};
use super::sendfile;
use super::tab::BoardTab;

/// Toolbar actions the app has to handle.
#[derive(Default)]
pub struct ToolbarOutput {
    pub dialog: Option<Dialog>,
}

pub struct Panels<'a> {
    pub activity: &'a mut bool,
    pub line_input: &'a mut bool,
}

pub fn state_color(ui: &Ui, s: &PortState) -> egui::Color32 {
    match s {
        PortState::Open { .. } => egui::Color32::from_rgb(0x4E, 0xC9, 0x4E),
        PortState::Waiting { .. } => egui::Color32::from_rgb(0xE5, 0xB5, 0x2E),
        PortState::Error { .. } => egui::Color32::from_rgb(0xE0, 0x4F, 0x4F),
        PortState::Closed => ui.visuals().weak_text_color(),
    }
}

pub fn toolbar(ui: &mut Ui, tab: &mut BoardTab, hub: &Hub, panels: Panels<'_>) -> ToolbarOutput {
    let mut out = ToolbarOutput::default();
    let board = tab.board.clone();
    let name = board.name().to_string();
    let cfg = board.config();
    let status = board.status();
    let is_open = status.state.is_open();

    ui.horizontal_wrapped(|ui| {
        // Port: opens the port list
        let port_label = match &status.state {
            PortState::Open { port } => port.clone(),
            _ => cfg.identity.to_string(),
        };
        if ui
            .button(format!("🔌 {}", shorten(&port_label, 32)))
            .on_hover_text(format!("Bound by: {}\nClick to open the port list", cfg.identity))
            .clicked()
        {
            out.dialog = Some(Dialog::Ports(PortsDialog::new(Some(name.clone()))));
        }

        // Baud: pick a common value or type one
        ui.label("Baud");
        let baud_id = egui::Id::unique(("baud_text", &name));
        let editing = ui.memory(|m| m.has_focus(baud_id));
        if !editing {
            tab.baud_text = cfg.serial.baud.to_string();
        }
        let r =
            ui.add(egui::TextEdit::singleline(&mut tab.baud_text).id(baud_id).desired_width(70.0));
        let mut new_baud = None;
        if r.lost_focus() {
            match tab.baud_text.trim().parse::<u32>() {
                Ok(b) if (300..=4_000_000).contains(&b) => new_baud = Some(b),
                _ => {
                    tab.last_error =
                        Some(format!("invalid baud \"{}\" (300 to 4,000,000)", tab.baud_text))
                }
            }
        }
        egui::ComboBox::from_id_salt(("baud_combo", &name)).width(20.0).selected_text("").show_ui(
            ui,
            |ui| {
                for b in COMMON_BAUDS {
                    if ui.selectable_label(cfg.serial.baud == b, b.to_string()).clicked() {
                        new_baud = Some(b);
                    }
                }
            },
        );
        if let Some(b) = new_baud
            && b != cfg.serial.baud
        {
            let r = hub.update_board(&name, |c| c.serial.baud = b);
            tab.report_any(r);
        }
        ui.label(
            RichText::new(format!(
                "{}{}{}",
                cfg.serial.data_bits,
                parity_char(&cfg),
                cfg.serial.stop_bits
            ))
            .weak(),
        );

        // Open/close
        if is_open {
            if ui.button("⏹ Close").clicked() {
                let r = board.close_by(Source::User);
                tab.report(r);
            }
        } else if ui.button("▶ Open").clicked() {
            let r = board.open_by(Source::User);
            tab.report(r);
        }

        ui.separator();
        // DTR/RTS
        let mut dtr = status.signals.dtr.unwrap_or(false);
        let mut rts = status.signals.rts.unwrap_or(false);
        let hint = |v: Option<bool>| {
            if v.is_none() { "Not set yet (OS default)" } else { "" }
        };
        if ui
            .add_enabled(is_open, egui::Checkbox::new(&mut dtr, "DTR"))
            .on_hover_text(hint(status.signals.dtr))
            .changed()
        {
            let r = board.set_signals(Some(dtr), None, Source::User);
            tab.report(r);
        }
        if ui
            .add_enabled(is_open, egui::Checkbox::new(&mut rts, "RTS"))
            .on_hover_text(hint(status.signals.rts))
            .changed()
        {
            let r = board.set_signals(None, Some(rts), Source::User);
            tab.report(r);
        }
        if ui
            .add_enabled(is_open, egui::Button::new("Break"))
            .on_hover_text("Send a 250 ms break")
            .clicked()
        {
            let r = board.send_break(Source::User);
            tab.report(r);
        }

        ui.separator();
        if ui
            .button("🧹 Clear")
            .on_hover_text("Clear the screen and scrollback (the log is not affected)")
            .clicked()
        {
            tab.view.core_clear();
        }
        ui.selectable_value(&mut tab.hex_mode, false, "Terminal");
        ui.selectable_value(&mut tab.hex_mode, true, "Hex");
        let size = tab.view.core().size();
        if ui
            .add_enabled(is_open && !tab.hex_mode, egui::Button::new("Sync size"))
            .on_hover_text(format!(
                "Send stty rows {} cols {} (not while the board is in U-Boot)",
                size.rows, size.cols
            ))
            .clicked()
        {
            tab.send_line(&format!("stty rows {} cols {}", size.rows, size.cols));
        }
        send_file_ui(ui, tab, is_open);
    });

    ui.horizontal_wrapped(|ui| {
        ui.toggle_value(panels.activity, "Activity");
        ui.toggle_value(panels.line_input, "Line input");
        if ui.button("📂 Log folder").clicked() {
            let dir = hub.config().get().log.resolved_dir().join(&name);
            let r = std::fs::create_dir_all(&dir)
                .map_err(anyhow::Error::from)
                .and_then(|_| open_folder(&dir));
            tab.report_any(r);
        }
        if ui.button("⚙ Edit board").clicked() {
            out.dialog = Some(Dialog::Board(Box::new(BoardEditor::edit(cfg.clone()))));
        }
        if ui.button("🗑 Remove board").clicked() {
            out.dialog = Some(Dialog::ConfirmRemove(name.clone()));
        }
    });
    out
}

fn send_file_ui(ui: &mut Ui, tab: &mut BoardTab, is_open: bool) {
    if let Some(job) = &tab.send_file {
        if job.is_done() {
            if let Some(e) = job.error.lock().take() {
                tab.last_error = Some(format!("sending the file failed: {e}"));
            }
            tab.send_file = None;
        } else {
            ui.add(
                egui::ProgressBar::new(job.progress())
                    .desired_width(120.0)
                    .text(format!("Sending {}", job.name)),
            );
            if ui.button("Cancel").clicked() {
                job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return;
        }
    }
    if ui
        .add_enabled(is_open, egui::Button::new("📤 Send file"))
        .on_hover_text("Send the file character by character with the board's character delay")
        .clicked()
        && let Some(path) = rfd::FileDialog::new().set_title("Choose a file to send").pick_file()
    {
        let ctx = ui.ctx().clone();
        let r = sendfile::start(tab.board.clone(), &path, move || ctx.request_repaint());
        tab.send_file = tab.report_any(r);
    }
}

fn parity_char(cfg: &hub_core::config::BoardConfig) -> char {
    match cfg.serial.parity {
        hub_core::config::Parity::None => 'N',
        hub_core::config::Parity::Odd => 'O',
        hub_core::config::Parity::Even => 'E',
    }
}

pub fn shorten(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let tail: String = s.chars().skip(n - (max - 1)).collect();
    format!("…{tail}")
}

/// Opens a folder in the OS file manager.
fn open_folder(dir: &std::path::Path) -> anyhow::Result<()> {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program).arg(dir).spawn()?;
    Ok(())
}

/// Status bar (spec §6.1). `notice` is a temporary message (such as a port plugged in or
/// unplugged).
pub fn status_bar(ui: &mut Ui, tab: Option<&BoardTab>, notice: Option<&str>) {
    // Wrap when the UI is scaled up or the window is narrow instead of cutting off items on the
    // right; each item wraps as a whole
    ui.horizontal_wrapped(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        let Some(tab) = tab else {
            ui.label("No boards yet: click \"+ New board\" above to start.");
            return;
        };
        let st = tab.board.status();
        ui.colored_label(state_color(ui, &st.state), "●");
        ui.label(match &st.state {
            PortState::Open { port } => format!("Connected {}", shorten(port, 40)),
            other => other.label(),
        });
        ui.separator();
        ui.label(st.settings.short());
        ui.separator();
        ui.label(format!("RX {}  TX {}", human_bytes(st.rx_bytes), human_bytes(st.tx_bytes)));
        ui.separator();
        match &st.log_file {
            Some(path) => {
                let name =
                    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                ui.label(format!("log {name}")).on_hover_text(path.display().to_string());
            }
            None => {
                ui.label(RichText::new("log not started").weak())
                    .on_hover_text("The log is created when the port is opened");
            }
        }
        ui.separator();
        let size = tab.view.core().size();
        ui.label(format!("{}×{}", size.cols, size.rows));
        if let Some(title) = tab.view.title() {
            ui.separator();
            ui.label(shorten(title, 40));
        }
        if let Some(n) = notice {
            ui.separator();
            ui.colored_label(ui.visuals().warn_fg_color, n);
        }
        if let Some(e) = &tab.last_error {
            ui.separator();
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
    });
}

pub fn human_bytes(n: u64) -> String {
    match n {
        0..1_000 => format!("{n}"),
        1_000..1_000_000 => format!("{:.1}K", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.2}G", n as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(human_bytes(999), "999");
        assert_eq!(human_bytes(12_300), "12.3K");
        assert_eq!(human_bytes(3_100_000_000), "3.10G");
        assert_eq!(shorten("/dev/ttyUSB0", 32), "/dev/ttyUSB0");
        assert_eq!(shorten("abcdefghij", 5), "…ghij");
    }
}
