//! Single instance (spec §8): only one serial-hub may run per configuration file (D21).
//!
//! The first instance locks `<dir>/instance-<key>.lock` and waits for requests on a local
//! endpoint: a Unix domain socket `<dir>/instance-<key>.sock` on Linux and macOS, a named pipe
//! `\\.\pipe\serial-hub-<hash>` on Windows. No network socket is ever opened. A later instance
//! cannot get the lock, so it connects to the endpoint, sends its request (show the window, open
//! boards) and exits.
//!
//! `key` is derived from the absolute path of the configuration file, so different configuration
//! files can each run one instance (a demo setup next to the real one, manual tests). The OS
//! releases the lock when the program ends, even after a crash, so a dead instance can never keep
//! a new one from starting.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// How long a later instance waits for the first one to start listening and answer.
const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one attempt to deliver a request may take.
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(3);
/// Maximum size of a request or reply.
const MAX_MESSAGE: u64 = 64 * 1024;

/// A request from a later instance to the first one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Bring the window back (not sent when started with `--headless` or `--minimized`).
    pub show: bool,
    /// Boards to open (`--open`).
    pub open: Vec<String>,
}

#[derive(Debug)]
pub enum Claim {
    /// This is the first instance; keep it until the program ends.
    First(Instance),
    /// Another instance is already running and has received the request.
    Notified { pid: u32 },
}

#[derive(Debug, thiserror::Error)]
pub enum InstanceError {
    #[error("cannot create the single-instance lock ({path}): {source}")]
    Lock { path: PathBuf, source: std::io::Error },
    #[error("cannot start listening for other instances: {0}")]
    Listen(std::io::Error),
    #[error("another serial-hub is using the same configuration file but does not respond: {0}")]
    NoResponse(String),
}

#[derive(Debug, Serialize, Deserialize)]
struct Reply {
    ok: bool,
    pid: u32,
}

type Waker = Box<dyn Fn() + Send + Sync>;

/// The first instance: holds the lock and receives requests from later instances.
pub struct Instance {
    requests: Receiver<Request>,
    waker: Arc<Mutex<Option<Waker>>>,
    stop: Arc<AtomicBool>,
    endpoint: ipc::Endpoint,
    thread: Option<JoinHandle<()>>,
    /// Released last (fields drop in declaration order).
    _lock: File,
}

impl std::fmt::Debug for Instance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instance").field("endpoint", &self.endpoint).finish_non_exhaustive()
    }
}

impl Instance {
    /// Requests sent by later instances.
    pub fn requests(&self) -> Receiver<Request> {
        self.requests.clone()
    }

    /// Called whenever a request arrives (for example to wake the GUI event loop).
    pub fn set_waker(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.waker.lock() = Some(Box::new(f));
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the thread blocked in accept. A Windows pipe instance may briefly not exist
        // between two connections, so retry; if it never works, leave the thread behind
        // rather than hang on exit.
        let woke = (0..20).any(|_| {
            let ok = ipc::connect(&self.endpoint).is_ok();
            if !ok {
                std::thread::sleep(Duration::from_millis(50));
            }
            ok
        });
        if let Some(t) = self.thread.take()
            && woke
        {
            let _ = t.join();
        }
        ipc::cleanup(&self.endpoint);
    }
}

/// The key of a configuration file: FNV-1a hash of its absolute path (case-insensitive on
/// Windows).
///
/// Not `DefaultHasher`: its output may change between Rust versions, and then different builds
/// of serial-hub would not recognize each other.
pub fn key(config: &Path) -> String {
    let abs = std::fs::canonicalize(config)
        .or_else(|_| std::path::absolute(config))
        .unwrap_or_else(|_| config.to_path_buf());
    let mut s = abs.to_string_lossy().into_owned();
    if cfg!(windows) {
        // canonicalize adds `\\?\`; absolute (used when the file does not exist yet) does not
        s = s.trim_start_matches(r"\\?\").to_lowercase();
    }
    fnv1a(&s)
}

fn fnv1a(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Finds out whether this is the first instance; if not, hands `req` to the first one.
pub fn claim(dir: &Path, config: &Path, req: &Request) -> Result<Claim, InstanceError> {
    let key = key(config);
    let lock_path = dir.join(format!("instance-{key}.lock"));
    let lock_err = |source| InstanceError::Lock { path: lock_path.clone(), source };
    ipc::create_private_dir(dir).map_err(lock_err)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(lock_err)?;
    let endpoint = ipc::endpoint(dir, &key);
    match lock.try_lock() {
        Ok(()) => serve(lock, endpoint).map(Claim::First),
        Err(TryLockError::WouldBlock) => notify(&endpoint, req),
        Err(TryLockError::Error(e)) => Err(lock_err(e)),
    }
}

fn serve(lock: File, endpoint: ipc::Endpoint) -> Result<Instance, InstanceError> {
    let listener = ipc::Listener::bind(&endpoint).map_err(InstanceError::Listen)?;
    let (tx, rx) = crossbeam_channel::unbounded();
    let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (waker, stop) = (waker.clone(), stop.clone());
        std::thread::Builder::new()
            .name("instance".into())
            .spawn(move || accept_loop(listener, tx, waker, &stop))
            .map_err(InstanceError::Listen)?
    };
    Ok(Instance { requests: rx, waker, stop, endpoint, thread: Some(thread), _lock: lock })
}

fn accept_loop(
    mut listener: ipc::Listener,
    tx: Sender<Request>,
    waker: Arc<Mutex<Option<Waker>>>,
    stop: &AtomicBool,
) {
    loop {
        let conn = listener.accept();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(conn) = conn else {
            // Avoid spinning if accepting keeps failing
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        // One thread per connection, so a client that never sends anything cannot block others
        let (tx, waker) = (tx.clone(), waker.clone());
        let _ = std::thread::Builder::new()
            .name("instance-request".into())
            .spawn(move || handle(conn, &tx, &waker));
    }
}

fn handle(mut conn: ipc::Conn, tx: &Sender<Request>, waker: &Mutex<Option<Waker>>) {
    let mut line = String::new();
    if BufReader::new(Read::by_ref(&mut conn).take(MAX_MESSAGE)).read_line(&mut line).is_err() {
        return;
    }
    let ok = match serde_json::from_str::<Request>(&line) {
        Ok(req) => {
            tracing::info!("request from another instance: {req:?}");
            let _ = tx.send(req);
            if let Some(w) = &*waker.lock() {
                w();
            }
            true
        }
        Err(e) => {
            tracing::warn!("ignored a malformed request from another instance: {e}");
            false
        }
    };
    let reply = Reply { ok, pid: std::process::id() };
    let _ = writeln!(conn, "{}", serde_json::to_string(&reply).expect("serialize reply"));
    ipc::finish(&conn);
}

fn notify(endpoint: &ipc::Endpoint, req: &Request) -> Result<Claim, InstanceError> {
    let deadline = Instant::now() + NOTIFY_TIMEOUT;
    let mut last_err = String::from("it is not listening");
    // The other instance may have just taken the lock and not be listening yet, so retry until
    // the deadline
    while Instant::now() < deadline {
        match exchange(endpoint, req) {
            Ok(pid) => return Ok(Claim::Notified { pid }),
            Err(e) => last_err = e,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(InstanceError::NoResponse(last_err))
}

/// Delivers one request, giving up after [`EXCHANGE_TIMEOUT`] (Windows pipes have no read
/// timeout, so the exchange runs on its own thread).
fn exchange(endpoint: &ipc::Endpoint, req: &Request) -> Result<u32, String> {
    let (endpoint, req) = (endpoint.clone(), req.clone());
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send(try_notify(&endpoint, &req));
    });
    rx.recv_timeout(EXCHANGE_TIMEOUT).unwrap_or_else(|_| Err("no reply".into()))
}

fn try_notify(endpoint: &ipc::Endpoint, req: &Request) -> Result<u32, String> {
    let mut conn = ipc::connect(endpoint).map_err(|e| format!("cannot connect: {e}"))?;
    writeln!(conn, "{}", serde_json::to_string(req).expect("serialize request"))
        .map_err(|e| format!("failed to send the request: {e}"))?;
    let mut line = String::new();
    BufReader::new(conn.take(MAX_MESSAGE))
        .read_line(&mut line)
        .map_err(|e| format!("no reply: {e}"))?;
    match serde_json::from_str::<Reply>(&line) {
        Ok(Reply { ok: true, pid }) => Ok(pid),
        Ok(Reply { ok: false, .. }) => Err("the request was rejected".into()),
        Err(_) => Err(format!("malformed reply: {}", line.trim())),
    }
}

/// Unix: a domain socket in the (owner-only) data directory.
#[cfg(unix)]
mod ipc {
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    pub type Endpoint = PathBuf;
    pub type Conn = UnixStream;

    /// Socket paths are limited (`sun_path`: 108 bytes on Linux, 104 on macOS, including the NUL).
    const MAX_PATH: usize = 100;

    /// Normally next to the lock. A data directory with a long path (a long user name on macOS,
    /// where it lives under `Library/Application Support`) falls back to the per-user runtime
    /// directory, which is private too: `$XDG_RUNTIME_DIR` on Linux, `$TMPDIR` on macOS.
    pub fn endpoint(dir: &Path, key: &str) -> Endpoint {
        let local = dir.join(format!("instance-{key}.sock"));
        if local.as_os_str().len() < MAX_PATH {
            return local;
        }
        let var = if cfg!(target_os = "macos") { "TMPDIR" } else { "XDG_RUNTIME_DIR" };
        let id = super::fnv1a(&format!("{}|{key}", dir.display()));
        match std::env::var_os(var).filter(|v| !v.is_empty()) {
            Some(r) => {
                let p = PathBuf::from(r).join(format!("serial-hub-{id}.sock"));
                if p.as_os_str().len() < MAX_PATH { p } else { local }
            }
            // Binding fails and reports the path as too long
            None => local,
        }
    }

    /// Only the owner may enter the directory, so other users cannot reach the socket.
    pub fn create_private_dir(dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }

    pub struct Listener(UnixListener);

    impl Listener {
        pub fn bind(ep: &Endpoint) -> io::Result<Self> {
            // Left behind by an instance that crashed; we hold the lock, so it is not in use
            let _ = std::fs::remove_file(ep);
            UnixListener::bind(ep).map(Self)
        }

        pub fn accept(&mut self) -> io::Result<Conn> {
            let (c, _) = self.0.accept()?;
            c.set_read_timeout(Some(Duration::from_secs(2)))?;
            c.set_write_timeout(Some(Duration::from_secs(2)))?;
            Ok(c)
        }
    }

    pub fn connect(ep: &Endpoint) -> io::Result<Conn> {
        UnixStream::connect(ep)
    }

    pub fn finish(_conn: &Conn) {}

    pub fn cleanup(ep: &Endpoint) {
        let _ = std::fs::remove_file(ep);
    }
}

/// Windows: a named pipe that only accepts local clients.
#[cfg(windows)]
mod ipc {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{
        ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    /// The full pipe path, `\\.\pipe\serial-hub-<hash>`.
    pub type Endpoint = String;
    pub type Conn = File;

    /// The data directory is per user (`%LOCALAPPDATA%`), so hashing it in keeps users (and
    /// tests) apart even when they share a configuration file.
    pub fn endpoint(dir: &Path, key: &str) -> Endpoint {
        let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
        let id = super::fnv1a(&format!("{}|{key}", dir.display()).to_lowercase());
        format!(r"\\.\pipe\serial-hub-{id}")
    }

    pub fn create_private_dir(dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)
    }

    pub struct Listener {
        name: Vec<u16>,
        /// The first pipe instance, created in `bind` so that a name already taken fails early.
        next: Option<File>,
    }

    impl Listener {
        pub fn bind(ep: &Endpoint) -> io::Result<Self> {
            let name: Vec<u16> = ep.encode_utf16().chain(std::iter::once(0)).collect();
            let first = create(&name, true)?;
            Ok(Self { name, next: Some(first) })
        }

        pub fn accept(&mut self) -> io::Result<Conn> {
            let pipe = match self.next.take() {
                Some(p) => p,
                None => create(&self.name, false)?,
            };
            use std::os::windows::io::AsRawHandle;
            // SAFETY: `pipe` is a valid pipe handle we own; no OVERLAPPED (blocking mode).
            let ok = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), std::ptr::null_mut()) };
            // A client that connected between create and connect is reported as an error
            if ok == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
                return Err(io::Error::last_os_error());
            }
            Ok(pipe)
        }
    }

    fn create(name: &[u16], first: bool) -> io::Result<File> {
        let open_mode = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        // SAFETY: `name` is NUL-terminated; default security attributes.
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                std::ptr::null(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a valid handle we own from here on.
        Ok(unsafe { File::from_raw_handle(h) })
    }

    pub fn connect(ep: &Endpoint) -> io::Result<Conn> {
        std::fs::OpenOptions::new().read(true).write(true).open(ep)
    }

    /// Waits until the client has read the reply; closing the pipe earlier could discard it.
    pub fn finish(conn: &Conn) {
        let _ = conn.sync_all();
    }

    pub fn cleanup(_ep: &Endpoint) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(open: &[&str]) -> Request {
        Request { show: true, open: open.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn second_claim_notifies_the_first() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        let Claim::First(first) = claim(tmp.path(), &cfg, &req(&[])).unwrap() else {
            panic!("the first claim should be the first instance");
        };
        let woke = Arc::new(AtomicBool::new(false));
        let w = woke.clone();
        first.set_waker(move || w.store(true, Ordering::SeqCst));

        // The same file written differently (with ..) must be recognized
        let same = tmp.path().join("sub").join("..").join("config.json");
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        match claim(tmp.path(), &same, &req(&["board-A"])).unwrap() {
            Claim::Notified { pid } => assert_eq!(pid, std::process::id()),
            Claim::First(_) => panic!("a second instance for the same configuration"),
        }
        let got = first.requests().recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got, req(&["board-A"]));
        assert!(woke.load(Ordering::SeqCst), "a request must wake the GUI");
    }

    #[test]
    fn different_configs_are_independent_and_lock_is_released_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.json");
        let b = tmp.path().join("b.json");
        let first_a = claim(tmp.path(), &a, &req(&[])).unwrap();
        assert!(matches!(first_a, Claim::First(_)));
        assert!(matches!(claim(tmp.path(), &b, &req(&[])).unwrap(), Claim::First(_)));
        drop(first_a);
        // After exit the endpoint is gone and the lock released: the next one is first again
        #[cfg(unix)]
        assert!(!ipc::endpoint(tmp.path(), &key(&a)).exists());
        assert!(matches!(claim(tmp.path(), &a, &req(&[])).unwrap(), Claim::First(_)));
    }

    /// A data directory too long for a socket path still works, through the runtime directory.
    #[cfg(unix)]
    #[test]
    fn long_data_directory_uses_the_runtime_directory() {
        let var = if cfg!(target_os = "macos") { "TMPDIR" } else { "XDG_RUNTIME_DIR" };
        if std::env::var_os(var).is_none_or(|v| v.is_empty()) {
            eprintln!("{var} is not set, skipping");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a-very-long-directory-name-".repeat(4)).join("instance");
        let cfg = tmp.path().join("config.json");
        let ep = ipc::endpoint(&dir, &key(&cfg));
        assert!(!ep.starts_with(&dir), "{}", ep.display());
        let Claim::First(first) = claim(&dir, &cfg, &req(&[])).unwrap() else { panic!() };
        match claim(&dir, &cfg, &req(&["board-A"])).unwrap() {
            Claim::Notified { pid } => assert_eq!(pid, std::process::id()),
            Claim::First(_) => panic!("a second instance for the same configuration"),
        }
        assert_eq!(
            first.requests().recv_timeout(Duration::from_secs(2)).unwrap(),
            req(&["board-A"])
        );
        drop(first);
        assert!(!ep.exists(), "the socket must be removed on exit");
    }

    #[test]
    fn malformed_requests_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("config.json");
        let Claim::First(first) = claim(tmp.path(), &cfg, &req(&[])).unwrap() else { panic!() };
        let mut conn = ipc::connect(&ipc::endpoint(tmp.path(), &key(&cfg))).unwrap();
        writeln!(conn, "not json").unwrap();
        let mut line = String::new();
        BufReader::new(conn).read_line(&mut line).unwrap();
        assert!(line.contains("\"ok\":false"), "{line}");
        assert!(first.requests().try_recv().is_err(), "a malformed request must not get through");
    }

    #[test]
    fn unresponsive_first_instance_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("config.json");
        // Hold the lock without listening: a stuck first instance
        let lock = File::create(tmp.path().join(format!("instance-{}.lock", key(&cfg)))).unwrap();
        lock.try_lock().unwrap();
        let t = Instant::now();
        let err = claim(tmp.path(), &cfg, &req(&[])).unwrap_err();
        assert!(matches!(err, InstanceError::NoResponse(_)), "{err}");
        assert!(t.elapsed() >= NOTIFY_TIMEOUT && t.elapsed() < NOTIFY_TIMEOUT * 2);
    }
}
