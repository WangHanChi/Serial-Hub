//! Board engine (spec §3 threads and data flow, §5.3 auto-reconnect).
//!
//! Each board has a dedicated I/O thread, and **only that thread** opens, reads and writes the
//! board's serial port:
//! - Received data goes into the RX ring buffer, advances the cursor, asks the GUI to repaint, and
//!   is sent to subscribers such as the logger as [`IoEvent`]s in the order it happened (D6).
//! - Every write goes through the thread's queue and carries its source; writes never interleave.
//! - When the port drops, the board is marked "waiting to reconnect" and reopened with the same
//!   settings as soon as the same identity shows up again.
//! - A panic in the thread is caught and the thread restarted; other boards are unaffected.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use jiff::Timestamp;
use parking_lot::{Mutex, RwLock};
use serialport::SerialPort;

use crate::config::{BoardConfig, FlowControl, Parity, SerialSettings};
use crate::enumerate::PortInfo;
use crate::identity::{self, ResolveError};
use crate::ringbuf::{Chunk, DEFAULT_CAPACITY, RxRing};
use crate::source::Source;

/// Serial read/write timeout. A queued write waits at most this long before it is handled
/// (spec §11: key press to write < 10 ms).
pub const IO_TIMEOUT: Duration = Duration::from_millis(4);
/// Retry interval while waiting to reconnect (spec §5.3: every second).
pub const RETRY_INTERVAL: Duration = Duration::from_secs(1);
const READ_BUF: usize = 64 * 1024;
/// Write at most this much per round before reading again, so heavy writes cannot starve reads.
const WRITE_BUDGET: usize = 16 * 1024;
const BREAK_DURATION: Duration = Duration::from_millis(250);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Snapshot of the current port list, refreshed every second by [`crate::hub::Hub`].
pub type PortsView = Arc<RwLock<Vec<PortInfo>>>;

/// Notification such as "repaint the GUI".
pub type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortState {
    /// Not supposed to be open.
    Closed,
    Open {
        port: String,
    },
    /// Wanted open but not possible right now (device not present yet, or dropped and waiting to
    /// reconnect). Retried automatically every second.
    Waiting {
        reason: String,
    },
    /// An explicit open failed (port busy, no permission). Not retried automatically.
    Error {
        reason: String,
    },
}

impl PortState {
    pub fn label(&self) -> String {
        match self {
            PortState::Closed => "Closed".into(),
            PortState::Open { port } => format!("Connected {port}"),
            PortState::Waiting { reason } => format!("Waiting to reconnect ({reason})"),
            PortState::Error { reason } => format!("Error: {reason}"),
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(self, PortState::Open { .. })
    }
}

/// Events the I/O thread emits in the order they happen, for the logger and the activity panel.
#[derive(Debug, Clone)]
pub enum IoEvent {
    /// The port was opened. `reconnect` is true for an automatic reopen after a drop (the same
    /// log files are kept).
    Opened {
        ts: Timestamp,
        port: String,
        settings: SerialSettings,
        reconnect: bool,
    },
    /// The port was closed on purpose (not dropped).
    Closed {
        ts: Timestamp,
    },
    Rx {
        ts: Timestamp,
        data: Bytes,
    },
    Tx {
        ts: Timestamp,
        source: Source,
        data: Bytes,
    },
    /// A `[SYS]` event: port opened or closed, reconnects and so on.
    Sys {
        ts: Timestamp,
        msg: String,
    },
    /// A `[DFU]` event.
    Dfu {
        ts: Timestamp,
        msg: String,
    },
    /// Who performed an action that is not data (open/close port, DTR/RTS, break); logged as
    /// `>>> [USER] 〔open port〕`.
    Action {
        ts: Timestamp,
        source: Source,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoardError {
    #[error("the port of board {0} is not open")]
    NotOpen(String),
    #[error("open failed: {0}")]
    OpenFailed(String),
    #[error("operation failed: {0}")]
    Io(String),
    #[error("the thread of board {0} is not responding")]
    NoResponse(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Signals {
    pub dtr: Option<bool>,
    pub rts: Option<bool>,
}

/// Snapshot for the status bar.
#[derive(Debug, Clone)]
pub struct BoardStatus {
    pub name: String,
    pub state: PortState,
    pub settings: SerialSettings,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub cursor: u64,
    pub signals: Signals,
    /// The text log being written; `None` until the port has been opened.
    pub log_file: Option<PathBuf>,
}

type Reply<T> = Sender<Result<T, BoardError>>;

enum Cmd {
    Open {
        by: Option<Source>,
        reply: Reply<String>,
    },
    Close {
        by: Option<Source>,
        reply: Reply<()>,
    },
    Write {
        source: Source,
        data: Bytes,
    },
    SetSignals {
        dtr: Option<bool>,
        rts: Option<bool>,
        by: Source,
        reply: Reply<bool>,
    },
    Break {
        by: Source,
        reply: Reply<bool>,
    },
    Reconfigure(Reply<()>),
    /// The port list changed: a board waiting to reconnect should try again right away.
    Poke,
    Shutdown,
    #[cfg(any(test, feature = "testkit"))]
    Panic,
}

struct Shared {
    name: String,
    cfg: RwLock<BoardConfig>,
    state: Mutex<PortState>,
    want_open: AtomicBool,
    rx: Mutex<RxRing>,
    rx_bytes: AtomicU64,
    tx_bytes: AtomicU64,
    signals: Mutex<Signals>,
    subscribers: Mutex<Vec<Sender<IoEvent>>>,
    notify: RwLock<Option<Notify>>,
    ports: PortsView,
    log_file: Mutex<Option<PathBuf>>,
}

impl Shared {
    fn emit(&self, ev: IoEvent) {
        self.subscribers.lock().retain(|s| s.send(ev.clone()).is_ok());
    }

    fn sys(&self, msg: impl Into<String>) {
        let msg = msg.into();
        tracing::info!("[{}] {msg}", self.name);
        self.emit(IoEvent::Sys { ts: Timestamp::now(), msg });
    }

    fn set_state(&self, s: PortState) {
        *self.state.lock() = s;
        self.poke_notify();
    }

    fn poke_notify(&self) {
        if let Some(n) = self.notify.read().as_ref() {
            n();
        }
    }
}

/// One board. Created and owned by [`crate::hub::Hub`]; the GUI uses it through `Arc<Board>`.
pub struct Board {
    sh: Arc<Shared>,
    cmd_tx: Sender<Cmd>,
    /// Command queue for the I/O thread that has not started yet (taken by [`Board::start`]).
    cmd_rx: Mutex<Option<Receiver<Cmd>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Board {
    pub fn new(cfg: BoardConfig, ports: PortsView) -> Arc<Self> {
        Self::with_capacity(cfg, ports, DEFAULT_CAPACITY)
    }

    pub fn with_capacity(cfg: BoardConfig, ports: PortsView, rx_capacity: usize) -> Arc<Self> {
        let b = Self::build(cfg, ports, rx_capacity);
        b.start();
        b
    }

    /// Creates the board without starting the I/O thread, so subscribers such as the logger can
    /// subscribe first and not miss the first open.
    pub fn build(cfg: BoardConfig, ports: PortsView, rx_capacity: usize) -> Arc<Self> {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let want_open = cfg.auto_open;
        let sh = Arc::new(Shared {
            name: cfg.name.clone(),
            cfg: RwLock::new(cfg),
            state: Mutex::new(if want_open {
                PortState::Waiting { reason: "looking for the device".into() }
            } else {
                PortState::Closed
            }),
            want_open: AtomicBool::new(want_open),
            rx: Mutex::new(RxRing::with_capacity(rx_capacity)),
            rx_bytes: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
            signals: Mutex::new(Signals::default()),
            subscribers: Mutex::new(Vec::new()),
            notify: RwLock::new(None),
            ports,
            log_file: Mutex::new(None),
        });
        Arc::new(Self { sh, cmd_tx, cmd_rx: Mutex::new(Some(cmd_rx)), thread: Mutex::new(None) })
    }

    /// Starts the I/O thread (only the first call does anything).
    pub fn start(&self) {
        let Some(cmd_rx) = self.cmd_rx.lock().take() else { return };
        let thread_sh = self.sh.clone();
        let handle = std::thread::Builder::new()
            .name(format!("board-{}", self.sh.name))
            .spawn(move || supervise(thread_sh, cmd_rx))
            .expect("spawn board thread");
        *self.thread.lock() = Some(handle);
    }

    pub fn name(&self) -> &str {
        &self.sh.name
    }

    pub fn config(&self) -> BoardConfig {
        self.sh.cfg.read().clone()
    }

    pub fn state(&self) -> PortState {
        self.sh.state.lock().clone()
    }

    pub fn is_open(&self) -> bool {
        self.state().is_open()
    }

    pub fn status(&self) -> BoardStatus {
        BoardStatus {
            name: self.sh.name.clone(),
            state: self.state(),
            settings: self.sh.cfg.read().serial,
            rx_bytes: self.sh.rx_bytes.load(Ordering::Relaxed),
            tx_bytes: self.sh.tx_bytes.load(Ordering::Relaxed),
            cursor: self.cursor(),
            signals: *self.sh.signals.lock(),
            log_file: self.log_file(),
        }
    }

    /// The text log being written.
    pub fn log_file(&self) -> Option<PathBuf> {
        self.sh.log_file.lock().clone()
    }

    pub(crate) fn set_log_file(&self, p: Option<PathBuf>) {
        *self.sh.log_file.lock() = p;
        self.sh.poke_notify();
    }

    /// The current RX cursor (the position of the next byte to arrive).
    pub fn cursor(&self) -> u64 {
        self.sh.rx.lock().end()
    }

    pub fn read(&self, since: u64, max: usize) -> Chunk {
        self.sh.rx.lock().read(since, max)
    }

    pub fn tail(&self, max: usize) -> Chunk {
        self.sh.rx.lock().tail(max)
    }

    /// Receives [`IoEvent`]s in the order they happen (used by the logger).
    pub fn subscribe_events(&self) -> Receiver<IoEvent> {
        let (tx, rx) = crossbeam_channel::unbounded();
        self.sh.subscribers.lock().push(tx);
        rx
    }

    pub fn set_notify(&self, n: Option<Notify>) {
        *self.sh.notify.write() = n;
    }

    /// Writes a `[SYS]` event.
    pub fn log_sys(&self, msg: impl Into<String>) {
        self.sh.sys(msg);
    }

    /// Writes a `[DFU]` event.
    pub fn log_dfu(&self, msg: impl Into<String>) {
        let msg = msg.into();
        self.sh.emit(IoEvent::Dfu { ts: Timestamp::now(), msg });
    }

    /// Queues data for writing. Returns the RX cursor at the time it was queued: any output caused
    /// by this write arrives after that position.
    pub fn write(&self, data: impl Into<Bytes>, source: Source) -> Result<u64, BoardError> {
        if !self.is_open() {
            return Err(BoardError::NotOpen(self.sh.name.clone()));
        }
        let cursor = self.cursor();
        let data: Bytes = data.into();
        if self.cmd_tx.send(Cmd::Write { source, data }).is_err() {
            return Err(BoardError::NoResponse(self.sh.name.clone()));
        }
        Ok(cursor)
    }

    /// Opens the port (a single attempt). Returns the actual port name on success.
    pub fn open(&self) -> Result<String, BoardError> {
        self.request(|reply| Cmd::Open { by: None, reply })
    }

    /// Like [`Board::open`], and logs who opened it (`>>> [USER] 〔open port〕`). Nothing is logged
    /// if the port is already open.
    pub fn open_by(&self, by: Source) -> Result<String, BoardError> {
        self.request(|reply| Cmd::Open { by: Some(by), reply })
    }

    pub fn close(&self) -> Result<(), BoardError> {
        self.request(|reply| Cmd::Close { by: None, reply })
    }

    /// Like [`Board::close`], and logs who closed it. Nothing is logged if it was already closed.
    pub fn close_by(&self, by: Source) -> Result<(), BoardError> {
        self.request(|reply| Cmd::Close { by: Some(by), reply })
    }

    /// Sets DTR/RTS (`None` leaves a line unchanged); logged as `>>> [source] 〔DTR=1 RTS=-〕`.
    /// Returns false when the port has no modem control lines (pty, some virtual ports) and the
    /// signals did not actually change.
    pub fn set_signals(
        &self,
        dtr: Option<bool>,
        rts: Option<bool>,
        by: Source,
    ) -> Result<bool, BoardError> {
        self.request(|reply| Cmd::SetSignals { dtr, rts, by, reply })
    }

    /// Sends a 250 ms break, logged as `>>> [source] 〔Break〕`. Returns false when the port does
    /// not support break (virtual ports).
    pub fn send_break(&self, by: Source) -> Result<bool, BoardError> {
        self.request(|reply| Cmd::Break { by, reply })
    }

    /// Replaces the settings. Changed serial settings are applied to an open port immediately.
    pub fn apply_config(&self, cfg: BoardConfig) -> Result<(), BoardError> {
        let old = std::mem::replace(&mut *self.sh.cfg.write(), cfg.clone());
        if old.serial != cfg.serial && self.is_open() {
            return self.request(Cmd::Reconfigure);
        }
        Ok(())
    }

    pub(crate) fn poke(&self) {
        let _ = self.cmd_tx.send(Cmd::Poke);
    }

    /// Makes the I/O thread panic (for isolation tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn inject_panic(&self) {
        let _ = self.cmd_tx.send(Cmd::Panic);
    }

    fn request<T>(&self, make: impl FnOnce(Reply<T>) -> Cmd) -> Result<T, BoardError> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let no_resp = || BoardError::NoResponse(self.sh.name.clone());
        self.cmd_tx.send(make(tx)).map_err(|_| no_resp())?;
        rx.recv_timeout(REPLY_TIMEOUT).map_err(|_| no_resp())?
    }

    /// Closes the port and ends the thread.
    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(Cmd::Shutdown);
        if let Some(h) = self.thread.lock().take() {
            let _ = h.join();
        }
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Cmd::Shutdown);
    }
}

// ---------------------------------------------------------------------------
// I/O thread

/// Outer loop: catches a panic and restarts the inner loop (backing off from 0.5 s to 30 s).
fn supervise(sh: Arc<Shared>, cmds: Receiver<Cmd>) {
    let mut backoff = Duration::from_millis(500);
    loop {
        let r = std::panic::catch_unwind(AssertUnwindSafe(|| IoLoop::new(&sh, &cmds).run()));
        match r {
            Ok(()) => return,
            Err(p) => {
                let msg = p
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| p.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown error".into());
                sh.sys(format!(
                    "board thread panicked: {msg}; restarting in {} s",
                    backoff.as_secs_f32()
                ));
                let want = sh.want_open.load(Ordering::SeqCst);
                sh.set_state(if want {
                    PortState::Waiting { reason: format!("restarting after a panic: {msg}") }
                } else {
                    PortState::Error { reason: format!("thread panicked: {msg}") }
                });
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

struct Pending {
    source: Source,
    data: Bytes,
    offset: usize,
}

struct IoLoop<'a> {
    sh: &'a Shared,
    cmds: &'a Receiver<Cmd>,
    port: Option<(Box<dyn SerialPort>, String)>,
    pending: VecDeque<Pending>,
    buf: Vec<u8>,
    /// An "open session": starts with an explicit open and ends with an explicit close.
    /// Reconnects within a session keep the same log files.
    session: bool,
    last_attempt: Option<Instant>,
    last_wait_reason: Option<String>,
}

enum Flow {
    Continue,
    Exit,
}

impl<'a> IoLoop<'a> {
    fn new(sh: &'a Shared, cmds: &'a Receiver<Cmd>) -> Self {
        Self {
            sh,
            cmds,
            port: None,
            pending: VecDeque::new(),
            buf: vec![0; READ_BUF],
            session: false,
            last_attempt: None,
            last_wait_reason: None,
        }
    }

    fn run(&mut self) {
        loop {
            if self.port.is_none() {
                match self.cmds.recv_timeout(RETRY_INTERVAL / 4) {
                    Ok(cmd) => {
                        if let Flow::Exit = self.handle(cmd) {
                            return;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if self.port.is_none()
                    && self.sh.want_open.load(Ordering::SeqCst)
                    && self.last_attempt.is_none_or(|t| t.elapsed() >= RETRY_INTERVAL)
                {
                    let _ = self.try_open(false, None);
                }
                continue;
            }
            loop {
                match self.cmds.try_recv() {
                    Ok(cmd) => {
                        if let Flow::Exit = self.handle(cmd) {
                            return;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            if self.port.is_some() {
                self.pump_tx();
            }
            if self.port.is_some() {
                self.pump_rx();
            }
        }
    }

    fn handle(&mut self, cmd: Cmd) -> Flow {
        match cmd {
            Cmd::Open { by, reply } => {
                let r = match &self.port {
                    Some((_, name)) => Ok(name.clone()),
                    None => self.try_open(true, by),
                };
                let _ = reply.send(r);
            }
            Cmd::Close { by, reply } => {
                let was_wanted = self.sh.want_open.swap(false, Ordering::SeqCst);
                if let Some(by) = by
                    && (self.port.is_some() || was_wanted)
                {
                    self.action(by, "close port");
                }
                self.close_port();
                self.sh.set_state(PortState::Closed);
                let _ = reply.send(Ok(()));
            }
            Cmd::Write { source, data } => {
                if self.port.is_some() {
                    self.pending.push_back(Pending { source, data, offset: 0 });
                } else {
                    self.sh.sys(format!(
                        "port not open, discarded {} byte(s) from {source}",
                        data.len()
                    ));
                }
            }
            Cmd::SetSignals { dtr, rts, by, reply } => {
                let _ = reply.send(self.set_signals(dtr, rts, by));
            }
            Cmd::Break { by, reply } => {
                let _ = reply.send(self.send_break(by));
            }
            Cmd::Reconfigure(reply) => {
                let _ = reply.send(self.reconfigure());
            }
            Cmd::Poke => {
                // Let a board that is waiting to reconnect try again right away
                self.last_attempt = None;
            }
            Cmd::Shutdown => {
                self.close_port();
                return Flow::Exit;
            }
            #[cfg(any(test, feature = "testkit"))]
            Cmd::Panic => panic!("panic injected by a test"),
        }
        Flow::Continue
    }

    /// `explicit`: the user asked to open the port; on failure report the error and do not retry.
    /// Otherwise this is an automatic open or reconnect; on failure stay "waiting to reconnect"
    /// and retry every second.
    fn try_open(&mut self, explicit: bool, by: Option<Source>) -> Result<String, BoardError> {
        self.last_attempt = Some(Instant::now());
        let cfg = self.sh.cfg.read().clone();
        let resolved = {
            let ports = self.sh.ports.read();
            identity::resolve(&cfg.identity, &ports)
        };
        let result = resolved.map_err(|e| match e {
            ResolveError::NotFound(_) => format!("device not found ({})", cfg.identity),
            other => other.to_string(),
        });
        let result = result.and_then(|name| match open_port(&name, &cfg.serial) {
            Ok(p) => Ok((p, name)),
            Err(e) => Err(describe_open_error(&name, &e)),
        });
        match result {
            Ok((port, name)) => {
                let reconnect = self.session;
                self.session = true;
                self.sh.want_open.store(true, Ordering::SeqCst);
                self.last_wait_reason = None;
                *self.sh.signals.lock() = Signals::default();
                self.port = Some((port, name.clone()));
                let settings = cfg.serial;
                self.sh.emit(IoEvent::Opened {
                    ts: Timestamp::now(),
                    port: name.clone(),
                    settings,
                    reconnect,
                });
                // The log file is created on Opened, so "who opened it" goes after that and
                // before the "port opened" line
                if let Some(by) = by {
                    self.action(by, "open port");
                }
                self.sh.sys(if reconnect {
                    format!("reconnected {name} ({})", settings.short())
                } else {
                    format!("port opened: {name} ({})", settings.short())
                });
                self.sh.set_state(PortState::Open { port: name.clone() });
                Ok(name)
            }
            Err(reason) => {
                if explicit {
                    self.sh.want_open.store(false, Ordering::SeqCst);
                    self.session = false;
                    self.sh.sys(format!("open failed: {reason}"));
                    self.sh.set_state(PortState::Error { reason: reason.clone() });
                } else if self.last_wait_reason.as_deref() != Some(&reason) {
                    // Do not log the same reason again
                    self.last_wait_reason = Some(reason.clone());
                    self.sh.set_state(PortState::Waiting { reason: reason.clone() });
                }
                Err(BoardError::OpenFailed(reason))
            }
        }
    }

    /// Discards data not sent yet and returns how many bytes were discarded.
    fn drop_pending(&mut self) -> usize {
        self.pending.drain(..).map(|p| p.data.len() - p.offset).sum()
    }

    fn close_port(&mut self) {
        let dropped = self.drop_pending();
        if let Some((_, name)) = self.port.take() {
            if dropped > 0 {
                self.sh.sys(format!("discarded {dropped} unsent byte(s) on close"));
            }
            self.sh.sys(format!("port closed: {name}"));
            self.sh.emit(IoEvent::Closed { ts: Timestamp::now() });
        }
        self.session = false;
    }

    /// The port dropped (cable pulled, board powered off, USB re-enumerated): close it, mark it
    /// waiting to reconnect, and reopen it automatically later.
    fn disconnected(&mut self, why: String) {
        let dropped = self.drop_pending();
        let name = self.port.take().map(|(_, n)| n).unwrap_or_default();
        if dropped > 0 {
            self.sh.sys(format!("discarded {dropped} unsent byte(s) on disconnect"));
        }
        self.sh.sys(format!("port disconnected ({name}: {why}), waiting to reconnect"));
        let reason = "port disconnected".to_string();
        self.last_wait_reason = Some(reason.clone());
        self.last_attempt = Some(Instant::now());
        self.sh.set_state(PortState::Waiting { reason });
    }

    fn pump_tx(&mut self) {
        let mut budget = WRITE_BUDGET;
        while budget > 0 {
            let Some(front) = self.pending.front_mut() else { return };
            let Some((port, _)) = self.port.as_mut() else { return };
            let end = (front.offset + budget).min(front.data.len());
            match port.write(&front.data[front.offset..end]) {
                Ok(0) => return,
                Ok(n) => {
                    let chunk = front.data.slice(front.offset..front.offset + n);
                    let source = front.source.clone();
                    front.offset += n;
                    budget -= n;
                    if front.offset >= front.data.len() {
                        self.pending.pop_front();
                    }
                    self.sh.tx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                    self.sh.emit(IoEvent::Tx { ts: Timestamp::now(), source, data: chunk });
                }
                Err(e) if is_transient(&e) => return,
                Err(e) => {
                    self.disconnected(format!("write error: {e}"));
                    return;
                }
            }
        }
    }

    fn pump_rx(&mut self) {
        let Some((port, _)) = self.port.as_mut() else { return };
        match port.read(&mut self.buf) {
            Ok(0) => self.disconnected("device closed (EOF)".into()),
            Ok(n) => {
                let ts = Timestamp::now();
                let data = Bytes::copy_from_slice(&self.buf[..n]);
                self.sh.rx.lock().push(&data);
                self.sh.rx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                self.sh.emit(IoEvent::Rx { ts, data });
                self.sh.poke_notify();
            }
            Err(e) if is_transient(&e) => {}
            Err(e) => self.disconnected(format!("read error: {e}")),
        }
    }

    fn action(&self, source: Source, text: impl Into<String>) {
        let text = text.into();
        tracing::info!("[{}] {source}: {text}", self.sh.name);
        self.sh.emit(IoEvent::Action { ts: Timestamp::now(), source, text });
    }

    fn set_signals(
        &mut self,
        dtr: Option<bool>,
        rts: Option<bool>,
        by: Source,
    ) -> Result<bool, BoardError> {
        let Some((port, _)) = self.port.as_mut() else {
            return Err(BoardError::NotOpen(self.sh.name.clone()));
        };
        let mut sig = self.sh.signals.lock();
        let mut supported = true;
        if let Some(v) = dtr {
            match port.write_data_terminal_ready(v) {
                Ok(()) => sig.dtr = Some(v),
                Err(e) if is_enotty(&e) => supported = false,
                Err(e) => return Err(BoardError::Io(format!("set DTR: {e}"))),
            }
        }
        if let Some(v) = rts {
            match port.write_request_to_send(v) {
                Ok(()) => sig.rts = Some(v),
                Err(e) if is_enotty(&e) => supported = false,
                Err(e) => return Err(BoardError::Io(format!("set RTS: {e}"))),
            }
        }
        let fmt = |v: Option<bool>| v.map_or("-", |b| if b { "1" } else { "0" });
        let mut text = format!("DTR={} RTS={}", fmt(sig.dtr), fmt(sig.rts));
        drop(sig);
        if !supported {
            text.push_str(" (this port has no DTR/RTS; signals unchanged)");
        }
        self.action(by, text);
        self.sh.poke_notify();
        Ok(supported)
    }

    fn send_break(&mut self, by: Source) -> Result<bool, BoardError> {
        let Some((port, _)) = self.port.as_mut() else {
            return Err(BoardError::NotOpen(self.sh.name.clone()));
        };
        match port.set_break() {
            Ok(()) => {}
            Err(e) if is_enotty(&e) => {
                self.action(by, "Break (this port does not support break; nothing sent)");
                return Ok(false);
            }
            Err(e) => return Err(BoardError::Io(format!("send break: {e}"))),
        }
        std::thread::sleep(BREAK_DURATION);
        port.clear_break().map_err(|e| BoardError::Io(format!("send break: {e}")))?;
        self.action(by, "Break");
        Ok(true)
    }

    fn reconfigure(&mut self) -> Result<(), BoardError> {
        let s = self.sh.cfg.read().serial;
        let Some((port, _)) = self.port.as_mut() else { return Ok(()) };
        apply_settings(port.as_mut(), &s)
            .map_err(|e| BoardError::Io(format!("apply serial settings: {e}")))?;
        self.sh.sys(format!("serial settings changed to {}", s.short()));
        Ok(())
    }
}

fn is_transient(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
    )
}

fn to_sp(
    s: &SerialSettings,
) -> (serialport::DataBits, serialport::Parity, serialport::StopBits, serialport::FlowControl) {
    let data = match s.data_bits {
        5 => serialport::DataBits::Five,
        6 => serialport::DataBits::Six,
        7 => serialport::DataBits::Seven,
        _ => serialport::DataBits::Eight,
    };
    let parity = match s.parity {
        Parity::None => serialport::Parity::None,
        Parity::Odd => serialport::Parity::Odd,
        Parity::Even => serialport::Parity::Even,
    };
    let stop = if s.stop_bits == 2 { serialport::StopBits::Two } else { serialport::StopBits::One };
    let flow = match s.flow {
        FlowControl::None => serialport::FlowControl::None,
        FlowControl::RtsCts => serialport::FlowControl::Hardware,
        FlowControl::XonXoff => serialport::FlowControl::Software,
    };
    (data, parity, stop, flow)
}

fn open_port(name: &str, s: &SerialSettings) -> serialport::Result<Box<dyn SerialPort>> {
    let build = |baud: u32| {
        let (data, parity, stop, flow) = to_sp(s);
        serialport::new(name, baud)
            .data_bits(data)
            .parity(parity)
            .stop_bits(stop)
            .flow_control(flow)
            .timeout(IO_TIMEOUT)
            .open()
    };
    match build(s.baud) {
        // macOS sets the baud rate with IOSSIOSPEED, which returns ENOTTY on a pty (socat
        // virtual ports, tests). Baud means nothing on a pty, so open again without setting it.
        Err(e) if cfg!(target_os = "macos") && is_enotty(&e) => build(0),
        r => r,
    }
}

fn apply_settings(port: &mut dyn SerialPort, s: &SerialSettings) -> serialport::Result<()> {
    let (data, parity, stop, flow) = to_sp(s);
    match port.set_baud_rate(s.baud) {
        Err(e) if cfg!(target_os = "macos") && is_enotty(&e) => {} // as above: a pty
        r => r?,
    }
    port.set_data_bits(data)?;
    port.set_parity(parity)?;
    port.set_stop_bits(stop)?;
    port.set_flow_control(flow)?;
    Ok(())
}

/// ENOTTY. Libraries describe it differently: libc says "Inappropriate ioctl for device", nix
/// (used by serialport) says "Not a typewriter".
fn is_enotty(e: &serialport::Error) -> bool {
    let t = e.to_string().to_ascii_lowercase();
    t.contains("inappropriate ioctl") || t.contains("not a typewriter") || t.contains("enotty")
}

/// Turns an open error into a reason the user can act on (port busy, no permission).
fn describe_open_error(name: &str, e: &serialport::Error) -> String {
    let text = e.to_string();
    let lower = text.to_ascii_lowercase();
    if lower.contains("busy") || lower.contains("access is denied") && cfg!(windows) {
        let hint = if cfg!(target_os = "linux") && name.contains("ttyACM") {
            "; a freshly plugged ttyACM is often being probed by ModemManager, see \
             ID_MM_DEVICE_IGNORE in the example udev rule"
        } else {
            ""
        };
        format!("{name} is in use by another program ({text}){hint}")
    } else if lower.contains("permission denied") {
        let hint = if cfg!(target_os = "linux") {
            "; add your user to the dialout group or install the udev rule"
        } else {
            ""
        };
        format!("no permission to open {name}{hint} ({text})")
    } else if matches!(e.kind, serialport::ErrorKind::NoDevice) {
        format!("{name} does not exist ({text})")
    } else {
        format!("{name}: {text}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enotty_is_recognized_in_both_spellings() {
        let e = |d: &str| serialport::Error::new(serialport::ErrorKind::Unknown, d);
        assert!(is_enotty(&e("Not a typewriter")));
        assert!(is_enotty(&e("Inappropriate ioctl for device")));
        assert!(!is_enotty(&e("Permission denied")));
    }
}
