//! Logging end to end: the log thread with a pty board, writing to a temp directory.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hub_core::config::{BoardConfig, Config, ConfigStore, Identity, LogConfig};
use hub_core::hub::{Hub, HubOptions};
use hub_core::source::Source;
use hub_core::testkit::{link_to, pty, wait_until};

fn start_hub(log_dir: &Path, port: &str, log_user_tx: bool) -> Arc<Hub> {
    let cfg = Config {
        log: LogConfig {
            dir: Some(log_dir.to_string_lossy().into()),
            log_user_tx,
            ..Default::default()
        },
        boards: vec![BoardConfig {
            name: "board-A".into(),
            identity: Identity::PortName { port: port.into() },
            auto_open: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    Hub::start(
        Arc::new(ConfigStore::in_memory(cfg)),
        HubOptions { enumerate: false, ..Default::default() },
    )
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

fn log_files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir.join("board-A"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == ext))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn text_and_bin_logs_are_written_and_flushed_within_half_a_second() {
    let tmp = tempfile::tempdir().unwrap();
    let mut p = pty();
    let hub = start_hub(tmp.path(), &p.path, true);
    let b = hub.board("board-A").unwrap();
    // The log thread handles the open event asynchronously; wait for the files
    assert!(wait_until(Duration::from_secs(3), || b.log_file().is_some()), "a log file after open");
    let path = b.status().log_file.unwrap();
    let name = path.file_name().unwrap().to_string_lossy().to_string();
    assert!(regex::Regex::new(r"^board-A_\d{8}-\d{6}\.log$").unwrap().is_match(&name), "{name}");

    let rx1 = b"U-Boot 2025.01\r\n=> ";
    p.send(rx1);
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == rx1.len() as u64));
    b.write(&b"version\r"[..], Source::User).unwrap();
    assert_eq!(p.read_n(8, Duration::from_secs(2)), b"version\r");
    let rx2 = "version\r\nU-Boot 2025.01 \x1b[1m中文\x1b[0m\r\n=> ".as_bytes();
    p.send(rx2);
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == (rx1.len() + rx2.len()) as u64));

    // No flush has been called and the program is still running (like right before kill -9):
    // data older than 0.5 s must already be in the file
    std::thread::sleep(Duration::from_millis(700));
    let text = read(&path);
    let lines: Vec<&str> =
        text.lines().map(|l| l.split_once("] ").map(|x| x.1).unwrap_or(l)).collect();
    assert!(lines[0].starts_with("--- [SYS] port opened"), "{text}");
    assert_eq!(
        lines[1..],
        ["U-Boot 2025.01", "=> ", ">>> [USER] version", "version", "U-Boot 2025.01 中文"],
        "{text}"
    );
    let bin = std::fs::read(path.with_extension("bin")).unwrap();
    assert_eq!(bin, [&rx1[..], rx2].concat(), ".bin must hold the raw RX bytes");

    hub.shutdown();
    // On close the partial line (the prompt) is written too
    let text = read(&path);
    assert!(text.lines().any(|l| l.ends_with("] => ")), "{text}");
    assert!(text.contains("--- [SYS] port closed"), "{text}");
}

#[test]
fn reconnect_continues_the_same_files_and_reopen_starts_new_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let links = tempfile::tempdir().unwrap();
    let link = links.path().join("ttyBOARD-A");
    let mut p1 = pty();
    link_to(&link, &p1.path);
    let hub = start_hub(tmp.path(), &link.to_string_lossy(), true);
    let b = hub.board("board-A").unwrap();
    assert!(wait_until(Duration::from_secs(3), || b.log_file().is_some()));
    let first = b.log_file().unwrap();
    p1.send(b"before\r\n");
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == 8));

    drop(p1);
    assert!(wait_until(Duration::from_secs(2), || !b.is_open()));
    let mut p2 = pty();
    link_to(&link, &p2.path);
    assert!(wait_until(Duration::from_secs(3), || b.is_open()));
    p2.send(b"after\r\n");
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == 15));
    assert_eq!(b.log_file().unwrap(), first, "a reconnect keeps the same file");
    std::thread::sleep(Duration::from_millis(700));
    let text = read(&first);
    for want in ["before", "port disconnected", "reconnected", "after"] {
        assert!(text.contains(want), "missing \"{want}\":\n{text}");
    }

    // An explicit close and open starts a new set (no name clash within the same second)
    b.close().unwrap();
    b.open().unwrap();
    assert!(wait_until(Duration::from_secs(2), || b.log_file().is_some_and(|p| p != first)));
    let second = b.log_file().unwrap();
    assert_ne!(second, first);
    assert_eq!(log_files(tmp.path(), "log").len(), 2);
    assert_eq!(log_files(tmp.path(), "bin").len(), 2);
    hub.shutdown();
}

#[test]
fn user_tx_can_be_left_out() {
    let tmp = tempfile::tempdir().unwrap();
    let mut p = pty();
    let hub = start_hub(tmp.path(), &p.path, false);
    let b = hub.board("board-A").unwrap();
    assert!(wait_until(Duration::from_secs(3), || b.log_file().is_some()));
    b.write(&b"ls\r"[..], Source::User).unwrap();
    b.write(&b"date\r"[..], Source::Sys).unwrap();
    assert_eq!(p.read_n(8, Duration::from_secs(2)), b"ls\rdate\r");
    let path = b.log_file().unwrap();
    hub.shutdown();
    let text = read(&path);
    assert!(!text.contains("[USER]"), "{text}");
    assert!(text.contains(">>> [SYS] date"), "{text}");
}
