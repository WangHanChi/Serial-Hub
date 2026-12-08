//! Board engine tests (automated, with pty virtual serial ports).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hub_core::board::{Board, IoEvent, PortState, PortsView};
use hub_core::config::{BoardConfig, Config, ConfigStore, Identity, LogConfig};
use hub_core::hub::{Hub, HubOptions};
use hub_core::source::Source;
use hub_core::testkit::{Lcg, Pty, link_to, pty, wait_until};

fn board_cfg(name: &str, port: &str) -> BoardConfig {
    BoardConfig {
        name: name.into(),
        identity: Identity::PortName { port: port.into() },
        auto_open: false,
        ..Default::default()
    }
}

fn empty_ports() -> PortsView {
    Arc::new(parking_lot::RwLock::new(Vec::new()))
}

fn open_board(name: &str, p: &Pty) -> Arc<Board> {
    let b = Board::new(board_cfg(name, &p.path), empty_ports());
    b.open().expect("open pty");
    b
}

#[test]
fn rx_and_tx_are_byte_exact() {
    let mut p = pty();
    let b = open_board("a", &p);

    let mut data = vec![0u8; 100_000];
    Lcg(1).fill(&mut data);
    p.send(&data);
    assert!(
        wait_until(Duration::from_secs(5), || b.cursor() == data.len() as u64),
        "RX incomplete: {}",
        b.cursor()
    );
    let c = b.read(0, usize::MAX);
    assert_eq!(c.lost, 0);
    assert!(c.data == data, "RX content differs");

    let mut out = vec![0u8; 50_000];
    Lcg(2).fill(&mut out);
    b.write(out.clone(), Source::User).unwrap();
    let got = p.read_n(out.len(), Duration::from_secs(5));
    assert!(got == out, "TX content differs (got {} bytes)", got.len());
    assert_eq!(b.status().tx_bytes, out.len() as u64);
    b.shutdown();
}

#[test]
fn write_returns_cursor_before_output() {
    let mut p = pty();
    let b = open_board("a", &p);
    p.send(b"old output\r\n");
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == 12));
    let c = b.write(&b"cmd\r"[..], Source::User).unwrap();
    assert_eq!(c, 12);
    assert_eq!(p.read_n(4, Duration::from_secs(2)), b"cmd\r");
    p.send(b"new output\r\n");
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == 24));
    assert_eq!(b.read(c, 1000).data, b"new output\r\n");
    b.shutdown();
}

/// A fake boot message line: `<board>-<seq> <random printable chars>`, 40 to 120 bytes long.
fn soak_line(board: usize, seq: usize, lcg: &mut Lcg) -> String {
    let mut len = [0u8; 1];
    lcg.fill(&mut len);
    let mut payload = vec![0u8; 30 + len[0] as usize % 80];
    lcg.fill(&mut payload);
    let payload: String = payload.iter().map(|b| (b' ' + b % 95) as char).collect();
    format!("{board}-{seq:08} {payload}")
}

/// Reads all log files of a board (sorted by name, so rotated files join up in time order).
fn read_logs(dir: &Path, board: &str, ext: &str) -> Vec<u8> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join(board))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == ext))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files.iter().flat_map(|f| std::fs::read(f).unwrap()).collect()
}

/// Spec §11: 3 boards streaming at 3,000,000 baud (375 KB/s) at once lose nothing (log and .bin
/// complete).
/// Goes through the whole `Hub` (with log threads): RX events and `.bin` must match byte for byte,
/// and every text log line must be there,
/// in order. 30 s by default; set `SERIAL_HUB_SOAK_SECS` to change it.
#[test]
fn three_boards_at_3mbaud_lose_nothing() {
    let secs: usize =
        std::env::var("SERIAL_HUB_SOAK_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(30);
    const RATE: usize = 375_000;
    const CHUNK: usize = 3_750; // one chunk every 10 ms
    let tmp = tempfile::tempdir().unwrap();
    let ptys: Vec<Pty> = (0..3).map(|_| pty()).collect();
    let cfg = Config {
        log: LogConfig { dir: Some(tmp.path().to_string_lossy().into()), ..Default::default() },
        boards: ptys
            .iter()
            .enumerate()
            .map(|(i, p)| BoardConfig {
                auto_open: true,
                ..board_cfg(&format!("board-{i}"), &p.path)
            })
            .collect(),
        ..Default::default()
    };
    let hub = Hub::start(
        Arc::new(ConfigStore::in_memory(cfg)),
        HubOptions { enumerate: false, ..Default::default() },
    );

    let mut handles = Vec::new();
    for (i, mut p) in ptys.into_iter().enumerate() {
        let b = hub.board(&format!("board-{i}")).unwrap();
        let log_dir = tmp.path().to_path_buf();
        handles.push(std::thread::spawn(move || {
            assert!(
                wait_until(Duration::from_secs(3), || b.is_open() && b.log_file().is_some()),
                "board {i} not open or no log file: {:?}",
                b.state()
            );
            let events = b.subscribe_events();
            // Generate all data up front; sending only has to keep the rate
            let mut lcg = Lcg(100 + i as u64);
            let mut lines = Vec::new();
            let mut stream = Vec::with_capacity(RATE * secs + 256);
            while stream.len() < RATE * secs {
                let line = soak_line(i, lines.len(), &mut lcg);
                stream.extend_from_slice(line.as_bytes());
                stream.extend_from_slice(b"\r\n");
                lines.push(line);
            }
            let total = stream.len();

            let start = Instant::now();
            for (n, chunk) in stream.chunks(CHUNK).enumerate() {
                p.send(chunk);
                // Keep the rate: chunk n goes out at n*10ms (chunk boundaries do not align with lines,
                // which also tests line reassembly)
                let due = start + Duration::from_millis((n as u64 + 1) * 10);
                if let Some(d) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(d);
                }
            }
            let send_elapsed = start.elapsed();
            assert!(
                wait_until(Duration::from_secs(5), || b.cursor() == total as u64),
                "board {i} received only {} / {total}",
                b.cursor()
            );
            let mut got = Vec::with_capacity(total);
            for ev in events.try_iter() {
                if let IoEvent::Rx { data, .. } = ev {
                    got.extend_from_slice(&data);
                }
            }
            assert!(
                got == stream,
                "board {i} RX events differ (got {} / {total} bytes)",
                got.len()
            );
            // The log thread flushes every 0.5 s
            let name = format!("board-{i}");
            let mut bin = Vec::new();
            assert!(
                wait_until(Duration::from_secs(5), || {
                    bin = read_logs(&log_dir, &name, "bin");
                    bin.len() >= total
                }),
                "the .bin of board {i} has only {} / {total} bytes",
                bin.len()
            );
            assert!(bin == stream, "the .bin of board {i} differs");
            let rate = total as f64 / send_elapsed.as_secs_f64();
            assert!(rate >= RATE as f64 * 0.95, "board {i} rate {rate:.0} B/s is too low");
            (rate, lines)
        }));
    }
    let results: Vec<(f64, Vec<String>)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    // On close the log thread writes the remaining lines
    hub.shutdown();
    for (i, (_, lines)) in results.iter().enumerate() {
        let text = String::from_utf8(read_logs(tmp.path(), &format!("board-{i}"), "log")).unwrap();
        let logged: Vec<&str> = text
            .lines()
            .map(|l| l.split_once("] ").map_or(l, |x| x.1))
            .filter(|l| !l.starts_with("--- [SYS]"))
            .collect();
        assert_eq!(logged.len(), lines.len(), "board {i} text log line count");
        if let Some(n) = logged.iter().zip(lines).position(|(a, b)| a != b) {
            panic!(
                "board {i} text log line {n} differs:\n  log:  {}\n  sent: {}",
                logged[n], lines[n]
            );
        }
    }
    eprintln!(
        "throughput: {secs} s, per-board rates {:?} B/s; RX events, .bin and text log all match",
        results.iter().map(|r| r.0 as u64).collect::<Vec<_>>()
    );
}

/// Spec §11: key press to serial write < 10 ms (p99).
///
/// The I/O thread waits up to `IO_TIMEOUT` per serial read and handles writes after the read, so
/// the delay falls between 0 and `IO_TIMEOUT`.
/// The intervals are staggered so they do not lock onto the read cycle and always hit the same
/// phase.
#[test]
fn write_latency_p99_under_10ms() {
    let mut p = pty();
    let b = open_board("a", &p);
    let mut samples = Vec::new();
    for i in 0..300u32 {
        let byte = [b'a' + (i % 26) as u8];
        let t = Instant::now();
        b.write(byte.to_vec(), Source::User).unwrap();
        let got = p.read_n(1, Duration::from_secs(1));
        samples.push(t.elapsed());
        assert_eq!(got, byte);
        std::thread::sleep(Duration::from_micros(1000 + u64::from(i * 1373 % 7000)));
    }
    samples.sort();
    let p50 = samples[samples.len() / 2];
    let p99 = samples[samples.len() * 99 / 100];
    eprintln!("write latency: p50 {p50:?}, p99 {p99:?}, max {:?}", samples.last().unwrap());
    assert!(p99 < Duration::from_millis(10), "p99 {p99:?}");
    b.shutdown();
}

#[test]
fn ring_overflow_reports_lost_bytes() {
    let mut p = pty();
    let b = Board::with_capacity(board_cfg("a", &p.path), empty_ports(), 1024);
    b.open().unwrap();
    let mut data = vec![0u8; 5000];
    Lcg(3).fill(&mut data);
    p.send(&data);
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == 5000));
    let c = b.read(0, usize::MAX);
    assert_eq!(c.lost, 5000 - 1024);
    assert_eq!(c.start, 5000 - 1024);
    assert!(c.data == data[5000 - 1024..]);
    b.shutdown();
}

#[test]
fn reconnects_when_same_identity_reappears() {
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("ttyBOARD-A");
    let mut p1 = pty();
    link_to(&link, &p1.path);
    let cfg = BoardConfig { auto_open: true, ..board_cfg("a", &link.to_string_lossy()) };
    let b = Board::new(cfg, empty_ports());
    let events = b.subscribe_events();
    assert!(
        wait_until(Duration::from_secs(3), || b.is_open()),
        "auto open failed: {:?}",
        b.state()
    );
    p1.send(b"before\n");
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == 7));

    // Unplug: close the other end
    drop(p1);
    assert!(
        wait_until(Duration::from_secs(2), || matches!(b.state(), PortState::Waiting { .. })),
        "did not start waiting to reconnect: {:?}",
        b.state()
    );

    // The same identity shows up again (a new pty with the symlink pointing to it)
    let mut p2 = pty();
    link_to(&link, &p2.path);
    let t = Instant::now();
    assert!(
        wait_until(Duration::from_secs(2), || b.is_open()),
        "no reconnect within 2 s: {:?}",
        b.state()
    );
    eprintln!("reconnect took {:?}", t.elapsed());
    p2.send(b"after\n");
    assert!(
        wait_until(Duration::from_secs(2), || b.cursor() == 13),
        "the cursor must continue: {}",
        b.cursor()
    );
    assert_eq!(b.read(7, 100).data, b"after\n");

    // Log events: one line each for the drop and the reconnect; the reconnect's Opened is marked
    let evs: Vec<IoEvent> = events.try_iter().collect();
    let sys: Vec<String> = evs
        .iter()
        .filter_map(|e| if let IoEvent::Sys { msg, .. } = e { Some(msg.clone()) } else { None })
        .collect();
    assert!(sys.iter().any(|m| m.contains("disconnected")), "{sys:?}");
    assert!(sys.iter().any(|m| m.contains("reconnected")), "{sys:?}");
    let opens: Vec<bool> = evs
        .iter()
        .filter_map(
            |e| if let IoEvent::Opened { reconnect, .. } = e { Some(*reconnect) } else { None },
        )
        .collect();
    assert_eq!(opens, [false, true]);
    b.shutdown();
}

#[test]
fn panic_in_one_board_does_not_affect_others() {
    let pa = pty();
    let mut pb = pty();
    let a = Board::new(BoardConfig { auto_open: true, ..board_cfg("a", &pa.path) }, empty_ports());
    let b = open_board("b", &pb);
    assert!(wait_until(Duration::from_secs(3), || a.is_open()));

    a.inject_panic();
    assert!(wait_until(Duration::from_secs(2), || !a.is_open()), "a should be offline for now");
    // b keeps working
    for i in 0..20u8 {
        pb.send(&[i]);
        b.write(vec![i], Source::User).unwrap();
        assert_eq!(pb.read_n(1, Duration::from_secs(1)), [i]);
    }
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == 20));
    // a reopens automatically after the restart
    assert!(
        wait_until(Duration::from_secs(5), || a.is_open()),
        "a did not recover: {:?}",
        a.state()
    );
    a.shutdown();
    b.shutdown();
}

#[test]
fn concurrent_writes_are_not_interleaved() {
    let mut p = pty();
    let b = open_board("a", &p);
    let msg_len = 300;
    let per_thread = 50;
    let threads: Vec<_> = b"ABC"
        .iter()
        .copied()
        .map(|ch| {
            let b = b.clone();
            std::thread::spawn(move || {
                for _ in 0..per_thread {
                    b.write(vec![ch; msg_len], Source::User).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let total = msg_len * per_thread * 3;
    let got = p.read_n(total, Duration::from_secs(5));
    assert_eq!(got.len(), total);
    for (i, block) in got.chunks(msg_len).enumerate() {
        assert!(block.iter().all(|&c| c == block[0]), "write {i} was interleaved");
    }
    b.shutdown();
}

#[test]
fn explicit_open_failure_is_reported_and_not_retried() {
    let b = Board::new(board_cfg("a", "/dev/does-not-exist-xyz"), empty_ports());
    let e = b.open().unwrap_err().to_string();
    assert!(e.contains("device not found"), "{e}");
    assert!(matches!(b.state(), PortState::Error { .. }));
    assert!(b.write(&b"x"[..], Source::User).is_err());
    b.shutdown();
}

#[test]
fn busy_port_is_explained() {
    let p = pty();
    let a = open_board("a", &p);
    let b2 = Board::new(board_cfg("b", &p.path), empty_ports());
    let e = b2.open().unwrap_err().to_string();
    assert!(e.contains("in use") || e.contains(&p.path), "{e}");
    a.shutdown();
    b2.shutdown();
}

#[test]
fn hub_manages_boards_and_persists_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let store = Arc::new(ConfigStore::load_or_create(&path).unwrap());
    let hub = Hub::start(
        store.clone(),
        HubOptions { enumerate: false, logging: false, ..Default::default() },
    );
    let mut p = pty();
    hub.add_board(BoardConfig { auto_open: true, ..board_cfg("board-A", &p.path) }).unwrap();
    assert!(hub.add_board(board_cfg("board-A", "/x")).is_err(), "duplicate names must be rejected");
    let b = hub.board("board-A").unwrap();
    assert!(wait_until(Duration::from_secs(3), || b.is_open()));
    assert_eq!(hub.port_user(&p.path).as_deref(), Some("board-A"));

    // Change baud: written back to the configuration and applied to the open port
    hub.update_board("board-A", |c| c.serial.baud = 921_600).unwrap();
    assert_eq!(b.status().settings.baud, 921_600);
    let saved = Config::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved.boards[0].serial.baud, 921_600);

    p.send(b"hi");
    assert!(wait_until(Duration::from_secs(2), || b.cursor() == 2));

    hub.remove_board("board-A").unwrap();
    assert!(hub.board("board-A").is_none());
    let saved = Config::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(saved.boards.is_empty());
    hub.shutdown();
}
