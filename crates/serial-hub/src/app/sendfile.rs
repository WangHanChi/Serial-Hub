//! Send file (spec §6.2, like gtkterm's "Send raw file"): sends character by character with the
//! board's character delay,
//! on a background thread, with progress and cancel.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use hub_core::board::Board;
use hub_core::source::Source;
use parking_lot::Mutex;

/// Largest file that can be sent (this is for text files, not flashing; flashing uses DFU).
pub const MAX_FILE: u64 = 16 * 1024 * 1024;
/// Chunk size when no character delay is set.
const CHUNK: usize = 256;

pub struct SendFileJob {
    pub name: String,
    pub total: u64,
    pub sent: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    pub done: Arc<AtomicBool>,
    pub error: Arc<Mutex<Option<String>>>,
}

impl SendFileJob {
    pub fn progress(&self) -> f32 {
        if self.total == 0 {
            1.0
        } else {
            self.sent.load(Ordering::Relaxed) as f32 / self.total as f32
        }
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }
}

/// Starts sending. `notify` is called after each chunk (the GUI repaints the progress).
pub fn start(
    board: Arc<Board>,
    path: &Path,
    notify: impl Fn() + Send + 'static,
) -> anyhow::Result<SendFileJob> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_FILE {
        anyhow::bail!(
            "file too large ({} bytes); the limit for sending a file is {} MB",
            meta.len(),
            MAX_FILE / 1024 / 1024
        );
    }
    let data = std::fs::read(path)?;
    let cfg = board.config();
    let delay = Duration::from_millis(cfg.terminal.char_delay_ms as u64);
    // Without a character delay, estimate a chunk's time from the baud rate, so progress roughly
    // follows the real transfer and the queue is never flooded
    let bits_per_byte = 1 + cfg.serial.data_bits as u64 + cfg.serial.stop_bits as u64;
    let chunk_time = Duration::from_micros(
        CHUNK as u64 * bits_per_byte * 1_000_000 / cfg.serial.baud.max(1) as u64,
    );

    let job = SendFileJob {
        name: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        total: data.len() as u64,
        sent: Arc::new(AtomicU64::new(0)),
        cancel: Arc::new(AtomicBool::new(false)),
        done: Arc::new(AtomicBool::new(false)),
        error: Arc::new(Mutex::new(None)),
    };
    let (sent, cancel, done, error) =
        (job.sent.clone(), job.cancel.clone(), job.done.clone(), job.error.clone());
    let name = job.name.clone();
    board.log_sys(format!("sending file {name} ({} bytes)", data.len()));
    std::thread::Builder::new().name("send-file".into()).spawn(move || {
        let step = if delay.is_zero() { CHUNK } else { 1 };
        let pause = if delay.is_zero() { chunk_time } else { delay };
        for piece in data.chunks(step) {
            if cancel.load(Ordering::Relaxed) {
                board.log_sys(format!(
                    "cancelled sending file {name} ({} bytes sent)",
                    sent.load(Ordering::Relaxed)
                ));
                break;
            }
            if let Err(e) = board.write(piece.to_vec(), Source::User) {
                *error.lock() = Some(e.to_string());
                break;
            }
            sent.fetch_add(piece.len() as u64, Ordering::Relaxed);
            notify();
            std::thread::sleep(pause);
        }
        if !cancel.load(Ordering::Relaxed) && error.lock().is_none() {
            board.log_sys(format!("file {name} sent"));
        }
        done.store(true, Ordering::Relaxed);
        notify();
    })?;
    Ok(job)
}
