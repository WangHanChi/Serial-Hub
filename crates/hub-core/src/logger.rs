//! Log files (spec §7): one log thread per board, writing in the order the I/O thread emits (D6).
//!
//! ```text
//! <log dir>/board-A/
//!   board-A_20261129-120001.log      text log
//!   board-A_20261129-120001.bin      raw RX bytes
//!   board-A_20261129-120001_001.log  continuation after the size limit
//! ```
//!
//! - Opening the port starts a new set of files; an automatic reconnect after a drop keeps the
//!   same set (with a `[SYS]` line before and after the reconnect).
//! - Flushed every 500 ms, and immediately on `[SYS]`/`[DFU]` events and port close; a crash
//!   loses at most 0.5 s.
//! - The text log never splits a line across files; `.bin` is cut exactly at the limit, so the
//!   parts concatenated are the complete RX.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::RecvTimeoutError;
use jiff::Timestamp;

use crate::board::{Board, IoEvent};
use crate::config::ConfigStore;
use crate::logfmt::{FormatOptions, LogFormatter, LogLine};
use crate::timefmt;

pub const FLUSH_INTERVAL: Duration = Duration::from_millis(500);
const TICK: Duration = Duration::from_millis(100);

struct Part {
    ext: &'static str,
    index: u32,
    path: PathBuf,
    w: BufWriter<File>,
    size: u64,
}

impl Part {
    fn open(dir: &Path, base: &str, ext: &'static str, index: u32) -> std::io::Result<Self> {
        let path = part_path(dir, base, ext, index);
        let f = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self { ext, index, path, w: BufWriter::with_capacity(64 * 1024, f), size })
    }
}

fn part_path(dir: &Path, base: &str, ext: &str, index: u32) -> PathBuf {
    if index == 0 {
        dir.join(format!("{base}.{ext}"))
    } else {
        dir.join(format!("{base}_{index:03}.{ext}"))
    }
}

/// One set of log files (text plus an optional `.bin`); handles rotation.
pub struct LogFiles {
    dir: PathBuf,
    base: String,
    max: u64,
    text: Part,
    bin: Option<Part>,
}

impl LogFiles {
    /// Creates `board_<time>.log` (and `.bin`) in `root/board/`. `max_bytes` is the per-file limit.
    pub fn create(
        root: &Path,
        board: &str,
        ts: Timestamp,
        max_bytes: u64,
        raw_bin: bool,
    ) -> std::io::Result<Self> {
        let dir = root.join(sanitize(board));
        std::fs::create_dir_all(&dir)?;
        // Closing and reopening the port within one second would reuse the name: add -2, -3…, so
        // every open gets a new set
        let stamp = format!("{}_{}", sanitize(board), timefmt::file_stamp(ts));
        let base = (1..)
            .map(|n| if n == 1 { stamp.clone() } else { format!("{stamp}-{n}") })
            .find(|b| {
                !part_path(&dir, b, "log", 0).exists() && !part_path(&dir, b, "bin", 0).exists()
            })
            .expect("an unused name always exists");
        let text = Part::open(&dir, &base, "log", 0)?;
        let bin = if raw_bin { Some(Part::open(&dir, &base, "bin", 0)?) } else { None };
        Ok(Self { dir, base, max: max_bytes.max(1), text, bin })
    }

    /// The text log being written.
    pub fn text_path(&self) -> &Path {
        &self.text.path
    }

    fn rotate(&mut self, which: &'static str) -> std::io::Result<()> {
        let part = if which == "log" { &mut self.text } else { self.bin.as_mut().expect("bin") };
        part.w.flush()?;
        let next = Part::open(&self.dir, &self.base, part.ext, part.index + 1)?;
        *part = next;
        Ok(())
    }

    pub fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let len = line.len() as u64;
        if self.text.size > 0 && self.text.size + len > self.max {
            self.rotate("log")?;
        }
        self.text.w.write_all(line.as_bytes())?;
        self.text.size += len;
        Ok(())
    }

    pub fn write_bin(&mut self, mut data: &[u8]) -> std::io::Result<()> {
        if self.bin.is_none() {
            return Ok(());
        }
        while !data.is_empty() {
            let room = {
                let b = self.bin.as_ref().expect("bin");
                self.max.saturating_sub(b.size)
            };
            if room == 0 {
                self.rotate("bin")?;
                continue;
            }
            let n = (room as usize).min(data.len());
            let b = self.bin.as_mut().expect("bin");
            b.w.write_all(&data[..n])?;
            b.size += n as u64;
            data = &data[n..];
        }
        Ok(())
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        self.text.w.flush()?;
        if let Some(b) = &mut self.bin {
            b.w.flush()?;
        }
        Ok(())
    }
}

/// File names must not contain path separators and the like.
fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    // ".", ".." or only dots would point to a parent directory
    if s.chars().all(|c| c == '.') { "_".repeat(s.len().max(1)) } else { s }
}

/// Deletes logs older than the retention period (spec §7 "retention days"). Only files that
/// match this program's naming scheme are deleted; nothing else is touched.
/// `days == 0` keeps logs forever. Returns the deleted files.
pub fn cleanup(root: &Path, days: u32, now: SystemTime) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    if days == 0 {
        return removed;
    }
    let pattern = regex::Regex::new(r"_\d{8}-\d{6}(-\d+)?(_\d{3})?\.(log|bin)$").expect("regex");
    let cutoff = now - Duration::from_secs(days as u64 * 86_400);
    let Ok(dirs) = std::fs::read_dir(root) else { return removed };
    for d in dirs.flatten() {
        if !d.path().is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(d.path()) else { continue };
        for f in files.flatten() {
            let path = f.path();
            let name = f.file_name().to_string_lossy().to_string();
            if !pattern.is_match(&name) {
                continue;
            }
            let old = f.metadata().and_then(|m| m.modified()).map(|t| t < cutoff).unwrap_or(false);
            if old && std::fs::remove_file(&path).is_ok() {
                removed.push(path);
            }
        }
    }
    removed
}

/// A board's log thread. `stop()` writes the remaining events, flushes and ends it.
pub struct LoggerHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LoggerHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for LoggerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the log thread for a board. Call it before the board starts I/O so the first open is
/// not missed.
pub fn spawn(board: &Arc<Board>, config: Arc<ConfigStore>) -> LoggerHandle {
    let events = board.subscribe_events();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let board = board.clone();
    let thread = std::thread::Builder::new()
        .name(format!("log-{}", board.name()))
        .spawn(move || Logger::new(board, config).run(&events, &stop2))
        .expect("spawn log thread");
    LoggerHandle { stop, thread: Some(thread) }
}

struct Logger {
    board: Arc<Board>,
    config: Arc<ConfigStore>,
    fmt: LogFormatter,
    files: Option<LogFiles>,
    last_flush: Instant,
    warned: bool,
}

impl Logger {
    fn new(board: Arc<Board>, config: Arc<ConfigStore>) -> Self {
        Self {
            board,
            config,
            fmt: LogFormatter::new(FormatOptions::default()),
            files: None,
            last_flush: Instant::now(),
            warned: false,
        }
    }

    fn run(mut self, events: &crossbeam_channel::Receiver<IoEvent>, stop: &AtomicBool) {
        loop {
            match events.recv_timeout(TICK) {
                Ok(ev) => {
                    self.handle(ev);
                    while let Ok(ev) = events.try_recv() {
                        self.handle(ev);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let lines = self.fmt.tick(Timestamp::now());
            self.write(&lines);
            if self.last_flush.elapsed() >= FLUSH_INTERVAL {
                self.flush();
            }
            if stop.load(Ordering::SeqCst) && events.is_empty() {
                break;
            }
        }
        let lines = self.fmt.finish(Timestamp::now());
        self.write(&lines);
        self.flush();
    }

    fn handle(&mut self, ev: IoEvent) {
        match ev {
            IoEvent::Opened { ts, reconnect, .. } => {
                if !reconnect || self.files.is_none() {
                    self.start_files(ts);
                }
            }
            IoEvent::Rx { ts, data } => {
                if let Some(f) = &mut self.files
                    && let Err(e) = f.write_bin(&data)
                {
                    self.io_error(e);
                }
                let lines = self.fmt.rx(ts, &data);
                self.write(&lines);
            }
            IoEvent::Tx { ts, source, data } => {
                let lines = self.fmt.tx(ts, &source, &data);
                self.write(&lines);
            }
            IoEvent::Sys { ts, msg } => {
                let lines = self.fmt.sys(ts, &msg);
                self.write(&lines);
                self.flush();
            }
            IoEvent::Dfu { ts, msg } => {
                let lines = self.fmt.dfu(ts, &msg);
                self.write(&lines);
                self.flush();
            }
            IoEvent::Action { ts, source, text } => {
                let lines = self.fmt.action(ts, &source, &text);
                self.write(&lines);
            }
            IoEvent::Closed { ts } => {
                let lines = self.fmt.finish(ts);
                self.write(&lines);
                // Keep the files: later [SYS] events keep going into this set
                self.flush();
            }
        }
    }

    fn start_files(&mut self, ts: Timestamp) {
        let lines = self.fmt.finish(ts);
        self.write(&lines);
        self.flush();
        let cfg = self.config.get().log;
        self.fmt.opts.log_user_tx = cfg.log_user_tx;
        let max = cfg.max_file_mb.max(1) * 1024 * 1024;
        match LogFiles::create(&cfg.resolved_dir(), self.board.name(), ts, max, cfg.raw_bin) {
            Ok(f) => {
                self.board.set_log_file(Some(f.text_path().to_path_buf()));
                self.files = Some(f);
                self.warned = false;
            }
            Err(e) => {
                self.files = None;
                self.board.set_log_file(None);
                self.io_error(e);
            }
        }
    }

    fn write(&mut self, lines: &[LogLine]) {
        let Some(f) = &mut self.files else { return };
        for l in lines {
            if let Err(e) = f.write_line(&l.render()) {
                self.io_error(e);
                return;
            }
        }
        // After rotation, point to the new continuation file (shown in the status bar)
        if self.board.log_file().as_deref() != Some(f.text_path()) {
            self.board.set_log_file(Some(f.text_path().to_path_buf()));
        }
    }

    fn flush(&mut self) {
        self.last_flush = Instant::now();
        if let Some(f) = &mut self.files
            && let Err(e) = f.flush()
        {
            self.io_error(e);
        }
    }

    fn io_error(&mut self, e: std::io::Error) {
        // Warn only once about errors like a full disk, to avoid flooding
        if !self.warned {
            self.warned = true;
            tracing::warn!("[{}] failed to write the log: {e}", self.board.name());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_parts(dir: &Path, base: &str, ext: &str) -> (Vec<u8>, usize) {
        let mut all = Vec::new();
        let mut n = 0;
        loop {
            let p = part_path(dir, base, ext, n as u32);
            let Ok(data) = std::fs::read(&p) else { break };
            all.extend(data);
            n += 1;
        }
        (all, n)
    }

    #[test]
    fn rotation_keeps_everything_and_never_splits_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let ts: Timestamp = "2026-11-29T04:00:01Z".parse().unwrap();
        let mut f = LogFiles::create(tmp.path(), "board-A", ts, 1024, true).unwrap();
        let mut text = String::new();
        let mut bin = Vec::new();
        for i in 0..100 {
            let line =
                format!("[2026-11-29 12:00:01.123] line {i:03} 中文內容 {}\n", "x".repeat(i % 17));
            f.write_line(&line).unwrap();
            text.push_str(&line);
            let raw: Vec<u8> = (0..53).map(|k| (i * 7 + k) as u8).collect();
            f.write_bin(&raw).unwrap();
            bin.extend(raw);
        }
        f.flush().unwrap();
        assert!(text.len() >= 5 * 1024);
        let dir = tmp.path().join("board-A");
        let base = format!("board-A_{}", timefmt::file_stamp(ts));
        let (got_text, n_text) = read_parts(&dir, &base, "log");
        let (got_bin, n_bin) = read_parts(&dir, &base, "bin");
        assert!(n_text >= 5, "expected _001 to _004 or more: {n_text}");
        assert!(n_bin >= 5);
        assert_eq!(String::from_utf8(got_text).unwrap(), text);
        assert_eq!(got_bin, bin);
        // Each text part holds whole lines within the limit; every .bin but the last is exactly the limit
        for i in 0..n_text {
            let s = std::fs::read_to_string(part_path(&dir, &base, "log", i as u32)).unwrap();
            assert!(s.ends_with('\n') && s.len() <= 1024);
        }
        for i in 0..n_bin - 1 {
            assert_eq!(
                std::fs::metadata(part_path(&dir, &base, "bin", i as u32)).unwrap().len(),
                1024
            );
        }
    }

    #[test]
    fn retention_removes_only_old_log_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("board-A");
        std::fs::create_dir_all(&dir).unwrap();
        let names = [
            "board-A_20261001-120000.log",
            "board-A_20261001-120000.bin",
            "board-A_20261001-120000_001.log",
            "board-A_20261001-120000-2.log",
            "notes.txt",
            "board-A_20261128-120000.log",
        ];
        for n in names {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        // "Now" is 40 days later: the first three (matching the naming scheme) are old
        let now = SystemTime::now() + Duration::from_secs(40 * 86_400);
        let fresh = dir.join("board-A_20261128-120000.log");
        let f = File::options().write(true).open(&fresh).unwrap();
        f.set_modified(now - Duration::from_secs(86_400)).unwrap();
        let mut removed: Vec<String> = cleanup(tmp.path(), 30, now)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        removed.sort();
        assert_eq!(
            removed,
            [
                "board-A_20261001-120000-2.log",
                "board-A_20261001-120000.bin",
                "board-A_20261001-120000.log",
                "board-A_20261001-120000_001.log"
            ]
        );
        assert!(dir.join("notes.txt").exists(), "other files must not be touched");
        assert!(fresh.exists(), "files that have not expired must not be deleted");
        assert!(cleanup(tmp.path(), 0, now).is_empty(), "0 keeps logs forever");
    }

    #[test]
    fn sanitize_board_names() {
        assert_eq!(sanitize("board-A"), "board-A");
        assert_eq!(sanitize("../x/y"), ".._x_y");
        assert_eq!(sanitize("板子 1"), "板子_1");
        assert_eq!(sanitize(".."), "__");
        assert_eq!(sanitize(""), "_");
    }
}
