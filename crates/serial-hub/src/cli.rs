//! Command-line arguments (spec §8) and features that need no GUI.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Parser;
use hub_core::config::{self, ConfigStore};
use hub_core::enumerate::{self, PortAccess};
use hub_core::hub::{Hub, HubOptions};
use hub_core::instance::{self, Claim, Request};

use crate::control::{self, Control};

#[derive(Debug, Parser)]
#[command(
    name = "serial-hub",
    version,
    about = "Cross-platform serial terminal for embedded boards: several boards at once, \
             full logging, automatic reconnect"
)]
pub struct Args {
    /// Start minimized to the tray (Linux has no tray: start in the background; run again to
    /// show the window)
    #[arg(long)]
    pub minimized: bool,
    /// No window and no tray: only open the boards and log them, printing status to stdout
    #[arg(long)]
    pub headless: bool,
    /// Configuration file to use
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Open this board at startup (repeatable)
    #[arg(long, value_name = "BOARD")]
    pub open: Vec<String>,
    /// List serial ports with the details of spec §5.1 and exit
    #[arg(long)]
    pub list_ports: bool,
    /// Print JSON (with --list-ports)
    #[arg(long)]
    pub json: bool,
    /// Development: after a while, save a screenshot of the window as PNG and exit
    #[arg(long, value_name = "PNG", hide = true)]
    pub screenshot: Option<PathBuf>,
    /// Development: milliseconds to wait before the screenshot
    #[arg(long, default_value_t = 2500, hide = true)]
    pub screenshot_delay_ms: u64,
    /// Development: lines to type into the tab before the screenshot (repeatable; each gets Enter
    /// and they are spread over the wait)
    #[arg(long, hide = true)]
    pub screenshot_type: Vec<String>,
    /// Development: the tab (board name) shown in the screenshot
    #[arg(long, hide = true)]
    pub screenshot_tab: Option<String>,
    /// Development: UI to open before the screenshot (repeatable): ports, new-board, edit-board,
    /// hex, settings, settings-log
    #[arg(long, hide = true)]
    pub screenshot_ui: Vec<String>,
    /// Development: hide to the background once this many milliseconds after the window opens
    /// (tests bringing the window back on Linux; Wayland cannot click the close button from
    /// outside)
    #[arg(long, value_name = "MS", hide = true)]
    pub dev_hide_after_ms: Option<u64>,
}

pub fn run(args: Args) -> anyhow::Result<()> {
    if args.list_ports {
        return print_ports(args.json);
    }
    let cfg_path = args.config.clone().unwrap_or_else(config::default_config_path);
    let data = config::data_dir();

    // Single instance (spec §8, D21): if one is already running with this configuration, hand it
    // the request and exit
    let req = Request { show: !args.headless && !args.minimized, open: args.open.clone() };
    let inst = match instance::claim(&data.join("instance"), &cfg_path, &req) {
        Ok(Claim::First(i)) => i,
        Ok(Claim::Notified { pid }) => {
            println!(
                "serial-hub is already running (PID {pid}, configuration {}); {}",
                cfg_path.display(),
                describe(&req)
            );
            return Ok(());
        }
        Err(e) => {
            report_startup_error(&e.to_string(), args.headless);
            return Err(e.into());
        }
    };

    let _diag = hub_core::diag::init(&data.join("diag"), args.headless)?;
    let store = ConfigStore::load_or_create(&cfg_path)?;
    tracing::info!("configuration: {}", store.path().display());
    for p in store.get().problems() {
        tracing::warn!("configuration problem: {p}");
    }
    let hub = Hub::start(Arc::new(store), HubOptions::default());
    for e in control::open_requested(&hub, &args.open) {
        tracing::warn!("--open: {e}");
    }
    let control = Control::new(Some(inst));
    control.install_signal_handler();

    let r = if args.headless {
        run_headless(&hub, &control, &cfg_path);
        Ok(())
    } else {
        let shot = args.screenshot.map(|path| crate::app::ScreenshotPlan {
            path,
            delay: Duration::from_millis(args.screenshot_delay_ms),
            type_lines: args.screenshot_type,
            tab: args.screenshot_tab,
            ui: args.screenshot_ui,
        });
        let dev_hide = args.dev_hide_after_ms.map(Duration::from_millis);
        crate::gui::run(hub.clone(), control.clone(), args.minimized, shot, dev_hide)
    };
    // Close the ports and finish the logs (spec §8: also on SIGTERM / Ctrl+C)
    tracing::info!("shutting down");
    hub.shutdown();
    control.release();
    tracing::info!("stopped");
    if args.headless {
        say("stopped");
    }
    r
}

fn describe(req: &Request) -> String {
    match (req.show, req.open.is_empty()) {
        (_, false) => format!("asked it to open {}.", req.open.join(", ")),
        (true, true) => "brought its window back.".into(),
        (false, true) => "not starting another one.".into(),
    }
}

/// Startup failed: print to stderr; in GUI mode on Windows and macOS also show a message box
/// (stderr is invisible when started from Explorer or Finder).
fn report_startup_error(msg: &str, headless: bool) {
    eprintln!("serial-hub cannot start: {msg}");
    if !headless && cfg!(any(windows, target_os = "macos")) {
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Serial Hub cannot start")
            .set_description(msg)
            .show();
    }
}

/// How often headless mode prints per-board traffic.
const SUMMARY_INTERVAL: Duration = Duration::from_secs(60);

/// No window (spec §8): boards are opened and logged as usual. Prints a line to stdout whenever
/// a board's state changes and traffic once a minute; returns on SIGTERM / Ctrl+C and the caller
/// shuts down.
fn run_headless(hub: &Arc<Hub>, control: &Control, config: &std::path::Path) {
    say(&format!(
        "serial-hub {} headless, configuration {}; Ctrl+C or SIGTERM to quit",
        env!("CARGO_PKG_VERSION"),
        config.display()
    ));
    let mut shown: BTreeMap<String, String> = BTreeMap::new();
    let mut last_summary = Instant::now();
    while !control.quit_requested() {
        for req in control.requests().try_iter() {
            if req.open.is_empty() {
                say("another instance started; there is no window to bring back in headless mode");
            } else {
                say(&format!("another instance asked to open {}", req.open.join(", ")));
            }
            for e in control::open_requested(hub, &req.open) {
                say(&e);
            }
        }
        let mut now = BTreeMap::new();
        for b in hub.boards() {
            let s = b.status();
            now.insert(s.name.clone(), format!("{}: {}", s.name, s.state.label()));
        }
        for (k, v) in &now {
            if shown.get(k) != Some(v) {
                say(v);
            }
        }
        for k in shown.keys().filter(|k| !now.contains_key(*k)) {
            say(&format!("{k}: removed"));
        }
        shown = now;
        if last_summary.elapsed() >= SUMMARY_INTERVAL {
            last_summary = Instant::now();
            for b in hub.boards() {
                let s = b.status();
                say(&format!(
                    "{}: RX {}  TX {}",
                    s.name,
                    crate::app::human_bytes(s.rx_bytes),
                    crate::app::human_bytes(s.tx_bytes)
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    say("quit signal received, closing ports and finishing the logs");
}

/// Headless output, prefixed with the time.
fn say(msg: &str) {
    println!("[{}] {msg}", hub_core::timefmt::clock(jiff::Timestamp::now()));
}

fn print_ports(json: bool) -> anyhow::Result<()> {
    let ports = enumerate::list_ports();
    if json {
        println!("{}", serde_json::to_string_pretty(&ports)?);
        return Ok(());
    }
    if ports.is_empty() {
        println!("No serial ports found.");
        return Ok(());
    }
    for p in &ports {
        println!("{}", p.name);
        let suggestion = hub_core::identity::suggest(p, &ports);
        let row = |k: &str, v: Option<String>| {
            if let Some(v) = v {
                println!("  {}{v}", hub_core::textwidth::pad_right(k, 16));
            }
        };
        row("Type", p.kind.map(|k| k.label().to_string()));
        row("VID:PID", p.vid_pid());
        row("Manufacturer", p.manufacturer.clone());
        row("Product", p.product.clone());
        row("Serial", p.is_usb().then(|| p.serial.clone().unwrap_or_else(|| "(none)".into())));
        row("USB interface", p.interface.map(|i| format!("if{i:02x}")));
        row("USB location", p.location.clone());
        row("Chip family", p.chip.map(|c| c.label().to_string()));
        row("Friendly name", p.friendly_name.clone());
        row("Driver", p.driver.clone());
        row("Location path", p.location_path.clone());
        row("by-id", p.by_id.clone());
        row("by-path", p.by_path.clone());
        row(
            "Permission",
            p.access.as_ref().map(|a| match a {
                PortAccess::ReadWrite => "read/write".to_string(),
                PortAccess::Denied { group: Some(g) } => {
                    format!("no permission (join the {g} group)")
                }
                PortAccess::Denied { group: None } => "no permission".to_string(),
            }),
        );
        row("Suggested", Some(suggestion.identity.to_string()));
        row("Note", suggestion.warning);
    }
    Ok(())
}
