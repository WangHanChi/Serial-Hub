//! The program's own diagnostic log (spec §11 "self-diagnostics"), separate from board logs.
//!
//! - Messages go through `tracing` to `<data dir>/diag/serial-hub.log.<date>`, one file per day,
//!   14 kept.
//! - A panic is also appended directly to `panic.log`, so it is not lost even if tracing's
//!   background thread has already stopped.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

static PANIC_LOG: OnceLock<PathBuf> = OnceLock::new();

pub struct DiagGuard {
    _file: tracing_appender::non_blocking::WorkerGuard,
    pub dir: PathBuf,
}

/// Initializes the diagnostic log. With `echo_stderr` it also prints to stderr (headless and
/// development).
pub fn init(dir: &Path, echo_stderr: bool) -> anyhow::Result<DiagGuard> {
    std::fs::create_dir_all(dir)?;
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("serial-hub")
        .filename_suffix("log")
        .max_log_files(14)
        .build(dir)?;
    let (nb, guard) = tracing_appender::non_blocking(appender);
    let filter =
        EnvFilter::try_from_env("SERIAL_HUB_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let file_layer = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(nb);
    let stderr_layer =
        echo_stderr.then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr));
    // Tests may initialize more than once; ignore the failure.
    let _ =
        tracing_subscriber::registry().with(filter).with(file_layer).with(stderr_layer).try_init();
    install_panic_hook(dir.join("panic.log"));
    Ok(DiagGuard { _file: guard, dir: dir.to_path_buf() })
}

/// Installs the panic hook: writes the message, location, thread name and backtrace to
/// `panic_log`, then calls the original hook.
pub fn install_panic_hook(panic_log: PathBuf) {
    if PANIC_LOG.set(panic_log).is_err() {
        return;
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        let msg = format!(
            "[{}] panic in thread '{name}': {info}\n{bt}\n",
            crate::timefmt::now_log_stamp()
        );
        tracing::error!(target: "panic", "{msg}");
        if let Some(path) = PANIC_LOG.get()
            && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
        {
            let _ = f.write_all(msg.as_bytes());
        }
        prev(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_is_written_with_backtrace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("panic.log");
        install_panic_hook(path.clone());
        let r = std::thread::Builder::new()
            .name("board-test".into())
            .spawn(|| panic!("deliberate panic"))
            .unwrap()
            .join();
        assert!(r.is_err());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("deliberate panic"), "{text}");
        assert!(text.contains("board-test"), "{text}");
        assert!(text.contains("diag.rs"), "location or backtrace missing: {text}");
    }
}
