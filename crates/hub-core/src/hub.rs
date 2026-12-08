//! Manages all boards, re-enumerates serial ports every second (spec §5.3) and writes board
//! changes back to the configuration file.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Result, bail};
use parking_lot::{Mutex, RwLock};
use tokio::sync::broadcast;

use crate::board::{Board, PortsView};
use crate::config::{BoardConfig, ConfigStore};
use crate::enumerate::{self, PortInfo};
use crate::logger::{self, LoggerHandle};
use crate::ringbuf::DEFAULT_CAPACITY;

pub const ENUM_INTERVAL: Duration = Duration::from_secs(1);
/// How often expired logs are cleaned up.
const CLEANUP_INTERVAL: Duration = Duration::from_secs(6 * 3600);

/// Events for the status bar (spec §5.3 "plugged in / unplugged").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubEvent {
    PortAdded(String),
    PortRemoved(String),
    /// A board was added, removed or reconfigured.
    BoardsChanged,
}

#[derive(Debug, Clone)]
pub struct HubOptions {
    /// Size of each board's RX ring buffer.
    pub rx_capacity: usize,
    /// Whether to enumerate every second (tests turn it off and feed [`Hub::set_ports`]).
    pub enumerate: bool,
    /// Whether to write log files (spec §7). Tests turn it off so nothing lands in the user's
    /// Documents folder.
    pub logging: bool,
}

impl Default for HubOptions {
    fn default() -> Self {
        Self { rx_capacity: DEFAULT_CAPACITY, enumerate: true, logging: true }
    }
}

pub struct Hub {
    config: Arc<ConfigStore>,
    opts: HubOptions,
    boards: RwLock<Vec<Arc<Board>>>,
    ports: PortsView,
    events: broadcast::Sender<HubEvent>,
    stop: Arc<AtomicBool>,
    monitor: Mutex<Option<JoinHandle<()>>>,
    loggers: Mutex<HashMap<String, LoggerHandle>>,
}

impl Hub {
    /// Creates every board in the configuration; boards with `auto_open` start trying to open.
    pub fn start(config: Arc<ConfigStore>, opts: HubOptions) -> Arc<Self> {
        let ports: PortsView = Arc::new(RwLock::new(if opts.enumerate {
            enumerate::list_ports()
        } else {
            Vec::new()
        }));
        let (events, _) = broadcast::channel(256);
        let hub = Arc::new(Self {
            config: config.clone(),
            boards: RwLock::new(Vec::new()),
            ports,
            events,
            stop: Arc::new(AtomicBool::new(false)),
            monitor: Mutex::new(None),
            loggers: Mutex::new(HashMap::new()),
            opts,
        });
        if hub.opts.logging {
            let log = config.get().log;
            std::thread::spawn(move || {
                let removed = logger::cleanup(
                    &log.resolved_dir(),
                    log.retention_days,
                    std::time::SystemTime::now(),
                );
                if !removed.is_empty() {
                    tracing::info!(
                        "removed {} log file(s) older than {} days",
                        removed.len(),
                        log.retention_days
                    );
                }
            });
        }
        for cfg in config.get().boards {
            let b = hub.make_board(cfg);
            hub.boards.write().push(b);
        }
        if hub.opts.enumerate {
            let weak = Arc::downgrade(&hub);
            let stop = hub.stop.clone();
            let h = std::thread::Builder::new()
                .name("port-monitor".into())
                .spawn(move || {
                    let mut last_cleanup = std::time::Instant::now();
                    while !stop.load(Ordering::SeqCst) {
                        std::thread::sleep(ENUM_INTERVAL);
                        let Some(hub) = weak.upgrade() else { return };
                        hub.set_ports(enumerate::list_ports());
                        if hub.opts.logging && last_cleanup.elapsed() >= CLEANUP_INTERVAL {
                            last_cleanup = std::time::Instant::now();
                            let log = hub.config.get().log;
                            logger::cleanup(
                                &log.resolved_dir(),
                                log.retention_days,
                                std::time::SystemTime::now(),
                            );
                        }
                    }
                })
                .expect("spawn port monitor thread");
            *hub.monitor.lock() = Some(h);
        }
        hub
    }

    fn make_board(&self, cfg: BoardConfig) -> Arc<Board> {
        let b = Board::build(cfg, self.ports.clone(), self.opts.rx_capacity);
        if self.opts.logging {
            // Subscribe the logger before starting I/O so the first open is not missed
            let h = logger::spawn(&b, self.config.clone());
            self.loggers.lock().insert(b.name().to_string(), h);
        }
        b.start();
        b
    }

    pub fn config(&self) -> &Arc<ConfigStore> {
        &self.config
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.events.subscribe()
    }

    /// All boards, in configuration order.
    pub fn boards(&self) -> Vec<Arc<Board>> {
        self.boards.read().clone()
    }

    pub fn board(&self, name: &str) -> Option<Arc<Board>> {
        self.boards.read().iter().find(|b| b.name() == name).cloned()
    }

    /// The current port list.
    pub fn ports(&self) -> Vec<PortInfo> {
        self.ports.read().clone()
    }

    /// Which board is using this port (spec §5.1 "in use by").
    pub fn port_user(&self, port: &str) -> Option<String> {
        self.boards.read().iter().find_map(|b| match b.state() {
            crate::board::PortState::Open { port: p } if p == port => Some(b.name().to_string()),
            _ => None,
        })
    }

    /// Updates the port list; on changes, emits plugged/unplugged events and tells boards waiting
    /// to reconnect to try again right away.
    pub fn set_ports(&self, new: Vec<PortInfo>) {
        let (added, removed) = {
            let old = self.ports.read();
            let old_names: BTreeSet<&str> = old.iter().map(|p| p.name.as_str()).collect();
            let new_names: BTreeSet<&str> = new.iter().map(|p| p.name.as_str()).collect();
            let added: Vec<String> =
                new_names.difference(&old_names).map(|s| s.to_string()).collect();
            let removed: Vec<String> =
                old_names.difference(&new_names).map(|s| s.to_string()).collect();
            (added, removed)
        };
        let changed = !added.is_empty() || !removed.is_empty() || *self.ports.read() != new;
        *self.ports.write() = new;
        for p in removed {
            tracing::info!("port unplugged: {p}");
            let _ = self.events.send(HubEvent::PortRemoved(p));
        }
        for p in added {
            tracing::info!("port plugged in: {p}");
            let _ = self.events.send(HubEvent::PortAdded(p));
        }
        if changed {
            for b in self.boards.read().iter() {
                if !b.is_open() {
                    b.poke();
                }
            }
        }
    }

    /// Adds a board and writes it to the configuration file.
    pub fn add_board(&self, cfg: BoardConfig) -> Result<Arc<Board>> {
        let mut trial = self.config.get();
        trial.boards.push(cfg.clone());
        if let Some(p) = trial.problems().into_iter().next() {
            bail!("{p}");
        }
        self.config.update(|c| c.boards.push(cfg.clone()))?;
        let b = self.make_board(cfg);
        self.boards.write().push(b.clone());
        let _ = self.events.send(HubEvent::BoardsChanged);
        Ok(b)
    }

    /// Removes a board: closes the port, ends its threads and updates the configuration file.
    pub fn remove_board(&self, name: &str) -> Result<()> {
        let Some(b) = self.board(name) else { bail!("there is no board named {name}") };
        self.config.update(|c| c.boards.retain(|x| x.name != name))?;
        self.boards.write().retain(|x| x.name() != name);
        b.shutdown();
        // Wait for the logger to write the last events (port closed)
        if let Some(mut h) = self.loggers.lock().remove(name) {
            h.stop();
        }
        let _ = self.events.send(HubEvent::BoardsChanged);
        Ok(())
    }

    /// Changes a board's settings (not its name; rename by removing and adding). Serial settings
    /// apply to an open port immediately; if the identity changed and the port is open, it is
    /// reopened.
    pub fn update_board(&self, name: &str, f: impl FnOnce(&mut BoardConfig)) -> Result<()> {
        let Some(b) = self.board(name) else { bail!("there is no board named {name}") };
        let mut cfg = b.config();
        let old = cfg.clone();
        f(&mut cfg);
        if cfg.name != old.name {
            bail!("a board cannot be renamed here");
        }
        let mut trial = self.config.get();
        if let Some(slot) = trial.boards.iter_mut().find(|x| x.name == name) {
            *slot = cfg.clone();
        }
        if let Some(p) = trial.problems().into_iter().next() {
            bail!("{p}");
        }
        self.config.update(|c| {
            if let Some(slot) = c.boards.iter_mut().find(|x| x.name == name) {
                *slot = cfg.clone();
            }
        })?;
        b.apply_config(cfg.clone())?;
        let _ = self.events.send(HubEvent::BoardsChanged);
        if cfg.identity != old.identity && b.is_open() {
            b.close()?;
            b.open()?;
        }
        Ok(())
    }

    /// Closes every board and the enumeration thread.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        for b in self.boards.read().iter() {
            b.shutdown();
        }
        for (_, mut h) in self.loggers.lock().drain() {
            h.stop();
        }
        if let Some(h) = self.monitor.lock().take() {
            let _ = h.join();
        }
    }
}
