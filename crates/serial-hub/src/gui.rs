//! GUI lifecycle (spec §8).
//!
//! - Windows, macOS: closing the window only hides it; the event loop keeps running so the tray
//!   still gets clicks;
//!   eframe still calls `logic` while hidden, so the terminal keeps consuming data.
//! - Linux (D3): there is no tray and Wayland cannot hide windows, so "keep running in the
//!   background" really closes the window
//!   while everything else keeps running; running serial-hub again makes the later instance tell
//!   this one to open a new window.
//!   The app itself (terminal contents, activity) is kept and reused by the new window.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use hub_core::hub::Hub;

use crate::app::{Exit, ScreenshotPlan, SerialHubApp};
use crate::control::Control;

/// Whether this platform has a tray.
pub const HAS_TRAY: bool = cfg!(any(windows, target_os = "macos"));

/// How often to check for requests and update terminals while running in the background (Linux,
/// window closed).
const BACKGROUND_TICK: Duration = Duration::from_millis(100);

type Slot = Rc<RefCell<Option<SerialHubApp>>>;

/// Runs the GUI until the user quits or a quit signal arrives. Shutting down the hub is the
/// caller's job.
pub fn run(
    hub: Arc<Hub>,
    control: Arc<Control>,
    minimized: bool,
    shot: Option<ScreenshotPlan>,
    dev_hide: Option<Duration>,
) -> anyhow::Result<()> {
    let app: Slot = Rc::default();
    let mut shot = shot;
    // Without a tray, --minimized means starting in the background
    let mut hidden = minimized && !HAS_TRAY;
    let mut first = true;
    loop {
        if hidden {
            tracing::info!(
                "window closed, running in the background; run serial-hub again to bring it back"
            );
            if !wait_in_background(&hub, &control, &app) {
                break;
            }
        }
        let slot = app.clone();
        let (hub2, control2, shot2) = (hub.clone(), control.clone(), shot.take());
        let start_in_tray = first && minimized && HAS_TRAY;
        first = false;
        eframe::run_native(
            "Serial Hub",
            native_options(),
            Box::new(move |cc| {
                control2.set_ctx(Some(cc.egui_ctx.clone()));
                let mut a = slot.borrow_mut();
                match a.as_mut() {
                    Some(a) => {
                        tracing::info!("brought back from the background, reopening the window");
                        a.rebind(&cc.egui_ctx);
                    }
                    None => {
                        let mut app =
                            SerialHubApp::new(cc, hub2, Some(control2), shot2, start_in_tray);
                        app.dev_hide_after = dev_hide;
                        *a = Some(app);
                    }
                }
                drop(a);
                Ok(Box::new(Shell(slot)))
            }),
        )
        .map_err(|e| anyhow::anyhow!("cannot start the GUI: {e}"))?;
        control.set_ctx(None);
        let exit = app.borrow_mut().as_mut().and_then(SerialHubApp::take_exit);
        if control.quit_requested() || exit != Some(Exit::Hide) {
            break;
        }
        if let Some(a) = app.borrow_mut().as_mut() {
            a.detach();
        }
        hidden = true;
    }
    Ok(())
}

fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Serial Hub")
            .with_app_id("serial-hub")
            .with_icon(Arc::new(crate::icon::window_icon()))
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([480.0, 320.0]),
        ..Default::default()
    }
}

/// While the window is closed: keep processing data until someone wants the window back (true)
/// or quits (false).
fn wait_in_background(hub: &Hub, control: &Control, app: &Slot) -> bool {
    loop {
        if control.quit_requested() {
            return false;
        }
        let mut show = false;
        match app.borrow_mut().as_mut() {
            // Keep terminals and the activity panel updated so they are current when brought back
            // (spec §8)
            Some(a) => {
                a.pump();
                show = a.handle_requests();
            }
            None => {
                for req in control.requests().try_iter() {
                    for e in crate::control::open_requested(hub, &req.open) {
                        tracing::warn!("{e}");
                    }
                    show |= req.show;
                }
            }
        }
        if show {
            return true;
        }
        std::thread::sleep(BACKGROUND_TICK);
    }
}

/// The app given to eframe: forwards to the shared [`SerialHubApp`], which stays in `Slot`
/// after the window closes.
struct Shell(Slot);

impl eframe::App for Shell {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(a) = self.0.borrow_mut().as_mut() {
            a.logic(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if let Some(a) = self.0.borrow_mut().as_mut() {
            a.draw(ui);
        }
    }
}
