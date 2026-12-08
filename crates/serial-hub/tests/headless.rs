//! Tests the real executable: single instance and `--headless` (spec §8).
//!
//! Each test uses its own temp folder for the configuration file, logs and
//! `SERIAL_HUB_DATA_DIR`, so it never touches a serial-hub the user is running.

use std::io::{BufRead, BufReader, Read};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use hub_core::config::{BoardConfig, Config};

const WAIT: Duration = Duration::from_secs(15);

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new(boards: Vec<BoardConfig>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config { boards, ..Default::default() };
        cfg.log.dir = Some(dir.path().join("logs").display().to_string());
        std::fs::write(dir.path().join("config.json"), serde_json::to_vec_pretty(&cfg).unwrap())
            .unwrap();
        Self { dir }
    }

    fn config(&self) -> PathBuf {
        self.dir.path().join("config.json")
    }

    fn start(&self, args: &[&str]) -> Proc {
        let mut child = Command::new(env!("CARGO_BIN_EXE_serial-hub"))
            .arg("--config")
            .arg(self.config())
            .args(args)
            .env("SERIAL_HUB_DATA_DIR", self.dir.path().join("data"))
            .env("SERIAL_HUB_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start serial-hub");
        let lines = pipe_lines(child.stdout.take().unwrap());
        let errs = pipe_lines(child.stderr.take().unwrap());
        Proc { child, lines, errs, seen: Vec::new() }
    }
}

fn pipe_lines(r: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::spawn(move || {
        for line in BufReader::new(r).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    rx
}

struct Proc {
    child: Child,
    lines: Receiver<String>,
    errs: Receiver<String>,
    seen: Vec<String>,
}

impl Proc {
    /// Waits for a stdout line containing all of `pats` (lines already read count too).
    fn wait_line(&mut self, pats: &[&str]) -> String {
        let hit = |l: &String| pats.iter().all(|p| l.contains(p));
        if let Some(l) = self.seen.iter().find(|l| hit(l)) {
            return l.clone();
        }
        let deadline = Instant::now() + WAIT;
        while let Ok(l) = self.lines.recv_deadline(deadline) {
            self.seen.push(l.clone());
            if hit(&l) {
                return l;
            }
        }
        panic!(
            "no line with {pats:?}\nstdout:\n{}\nstderr:\n{}",
            self.seen.join("\n"),
            self.stderr()
        );
    }

    fn stderr(&self) -> String {
        self.errs.try_iter().collect::<Vec<_>>().join("\n")
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(st) = self.child.try_wait().unwrap() {
                // Read the remaining output
                std::thread::sleep(Duration::from_millis(100));
                self.seen.extend(self.lines.try_iter());
                return st;
            }
            assert!(Instant::now() < deadline, "did not exit\n{}", self.seen.join("\n"));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(unix)]
    fn terminate(&mut self) {
        let st =
            Command::new("kill").args(["-TERM", &self.child.id().to_string()]).status().unwrap();
        assert!(st.success());
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Spec §8: a later instance notifies the first and exits with code 0; different configuration
/// files do not affect each other.
#[test]
fn second_instance_notifies_the_first_and_exits_0() {
    let env = Env::new(Vec::new());
    let mut first = env.start(&["--headless"]);
    first.wait_line(&["headless"]);

    let mut second = env.start(&["--headless", "--open", "board-X"]);
    let st = second.wait_exit();
    assert_eq!(st.code(), Some(0), "{}\n{}", second.seen.join("\n"), second.stderr());
    assert!(
        second.seen.iter().any(|l| l.contains("already running") && l.contains("board-X")),
        "{:?}",
        second.seen
    );
    first.wait_line(&["another instance asked to open board-X"]);
    first.wait_line(&["there is no board named board-X"]);

    // Another configuration file is another instance and can run at the same time
    let other = Env::new(Vec::new());
    let mut third = other.start(&["--headless"]);
    third.wait_line(&["headless"]);
    assert!(third.child.try_wait().unwrap().is_none(), "another configuration must not be blocked");
}

/// Spec §8: `--headless` opens no window, prints status to stdout, and on SIGTERM shuts down
/// cleanly and finishes the logs (including an unfinished line).
#[cfg(unix)]
#[test]
fn headless_logs_boards_and_flushes_on_sigterm() {
    use hub_core::config::Identity;
    use hub_core::testkit::pty;

    let mut p = pty();
    let env = Env::new(vec![BoardConfig {
        name: "board-A".into(),
        identity: Identity::PortName { port: p.path.clone() },
        auto_open: true,
        ..Default::default()
    }]);
    let mut hub = env.start(&["--headless"]);
    hub.wait_line(&["board-A: Connected"]);

    // Board output: the last line is a prompt without a newline
    let rx = b"U-Boot 2025.01\r\n=> ";
    p.send(rx);
    #[cfg(target_os = "linux")]
    assert_no_network_sockets(hub.child.id());
    std::thread::sleep(Duration::from_millis(300));

    hub.terminate();
    let st = hub.wait_exit();
    assert_eq!(st.code(), Some(0), "{}\n{}", hub.seen.join("\n"), hub.stderr());
    hub.wait_line(&["quit signal received"]);
    hub.wait_line(&["stopped"]);
    // A clean exit removes the single-instance socket
    let leftovers: Vec<_> = std::fs::read_dir(env.dir.path().join("data").join("instance"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".sock"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    let logs = log_files(&env.dir.path().join("logs").join("board-A"));
    let text: String = logs.iter().filter(|p| has_ext(p, "log")).map(read).collect();
    assert!(text.contains("] U-Boot 2025.01\n"), "{text}");
    assert!(text.contains("] => "), "the unfinished prompt line must be written too: {text}");
    assert!(text.contains("--- [SYS] port closed"), "{text}");
    let bin: Vec<u8> =
        logs.iter().filter(|p| has_ext(p, "bin")).flat_map(|p| std::fs::read(p).unwrap()).collect();
    assert_eq!(bin, rx, "the .bin must be complete");
}

/// The program opens no TCP or UDP sockets at all (only the single-instance Unix socket).
#[cfg(target_os = "linux")]
fn assert_no_network_sockets(pid: u32) {
    let inode = |link: &Path| -> Option<String> {
        let t = std::fs::read_link(link).ok()?.to_string_lossy().into_owned();
        Some(t.strip_prefix("socket:[")?.strip_suffix(']')?.to_string())
    };
    let ours: Vec<String> = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .flatten()
        .filter_map(|e| inode(&e.path()))
        .collect();
    let table_inodes = |file: &str, col: usize| -> Vec<String> {
        std::fs::read_to_string(format!("/proc/{pid}/net/{file}"))
            .unwrap_or_default()
            .lines()
            .skip(1)
            .filter_map(|l| l.split_whitespace().nth(col).map(str::to_string))
            .collect()
    };
    let unix = table_inodes("unix", 6);
    assert!(ours.iter().any(|i| unix.contains(i)), "the single-instance socket should be found");
    for file in ["tcp", "tcp6", "udp", "udp6"] {
        let net = table_inodes(file, 9);
        let open: Vec<_> = ours.iter().filter(|i| net.contains(i)).collect();
        assert!(open.is_empty(), "serial-hub has {file} sockets open: {open:?}");
    }
}

#[cfg(unix)]
fn log_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

#[cfg(unix)]
fn has_ext(p: &Path, ext: &str) -> bool {
    p.extension().is_some_and(|x| x == ext)
}

#[cfg(unix)]
fn read(p: &PathBuf) -> String {
    std::fs::read_to_string(p).unwrap()
}
