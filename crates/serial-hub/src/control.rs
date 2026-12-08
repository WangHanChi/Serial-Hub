//! Control between the main loop (GUI or headless) and the outside: quit signals and requests
//! from later instances (spec §8).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::Receiver;
use hub_core::instance::{Instance, Request};
use parking_lot::Mutex;

pub struct Control {
    quit: AtomicBool,
    /// The current GUI context, used to wake the event loop. On Linux it changes every time the
    /// window is reopened.
    ctx: Arc<Mutex<Option<egui::Context>>>,
    requests: Receiver<Request>,
    /// The single-instance lock; released only after everything has shut down
    /// ([`Control::release`]).
    instance: Mutex<Option<Instance>>,
}

impl Control {
    pub fn new(instance: Option<Instance>) -> Arc<Self> {
        let ctx: Arc<Mutex<Option<egui::Context>>> = Arc::default();
        let requests = match &instance {
            Some(i) => {
                let c = ctx.clone();
                i.set_waker(move || wake(&c));
                i.requests()
            }
            None => crossbeam_channel::never(),
        };
        Arc::new(Self {
            quit: AtomicBool::new(false),
            ctx,
            requests,
            instance: Mutex::new(instance),
        })
    }

    /// Releases the single-instance lock after everything has shut down, so the next instance can
    /// start.
    pub fn release(&self) {
        drop(self.instance.lock().take());
    }

    /// Sets (or clears) the GUI context to wake.
    pub fn set_ctx(&self, ctx: Option<egui::Context>) {
        *self.ctx.lock() = ctx;
    }

    /// SIGTERM / Ctrl+C received, or "Quit" chosen in the tray.
    pub fn request_quit(&self) {
        self.quit.store(true, Ordering::SeqCst);
        wake(&self.ctx);
    }

    pub fn quit_requested(&self) -> bool {
        self.quit.load(Ordering::SeqCst)
    }

    /// Requests from later instances (show the window, open boards).
    pub fn requests(&self) -> &Receiver<Request> {
        &self.requests
    }

    /// Handles SIGTERM, SIGINT (Ctrl+C) and SIGHUP; on Windows, Ctrl+C and closing the console.
    /// The first one asks for a clean exit; if shutting down hangs, a second one exits immediately.
    pub fn install_signal_handler(self: &Arc<Self>) {
        let c = self.clone();
        let r = ctrlc::set_handler(move || {
            if c.quit_requested() {
                eprintln!("second quit signal, exiting now");
                std::process::exit(130);
            }
            c.request_quit();
        });
        if let Err(e) = r {
            tracing::warn!("cannot handle quit signals: {e}");
        }
    }
}

fn wake(ctx: &Mutex<Option<egui::Context>>) {
    if let Some(c) = &*ctx.lock() {
        c.request_repaint();
    }
}

/// Opens boards as requested (`--open`); returns errors to show the user. Shared by headless,
/// background and GUI.
///
/// Boards already open or waiting to reconnect are not opened again: opening while waiting to
/// reconnect would turn a failure into "error" and stop the automatic reconnect.
pub fn open_requested(hub: &hub_core::hub::Hub, names: &[String]) -> Vec<String> {
    use hub_core::board::PortState;
    let mut errors = Vec::new();
    for name in names {
        match hub.board(name) {
            Some(b) if matches!(b.state(), PortState::Open { .. } | PortState::Waiting { .. }) => {}
            Some(b) => {
                if let Err(e) = b.open() {
                    errors.push(format!("failed to open {name}: {e}"));
                }
            }
            None => errors.push(format!("there is no board named {name}")),
        }
    }
    errors
}
