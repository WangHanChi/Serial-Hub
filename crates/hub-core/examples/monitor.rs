//! A small tool for testing on real hardware: opens one board, prints state changes and received
//! data, and sends each stdin line.
//!
//! ```bash
//! cargo run -p hub-core --example monitor -- /dev/ttyUSB0 [baud]
//! ```
//!
//! Picks the binding by the §5.2 rules. Unplug and replug the USB cable to see "disconnected,
//! waiting to reconnect" and "reconnected".
//! Note: some USB-UARTs toggle DTR/RTS when the port opens, which may reset the board.

use std::io::{BufRead, Write};
use std::sync::Arc;

use hub_core::board::IoEvent;
use hub_core::config::{BoardConfig, Config, ConfigStore};
use hub_core::enumerate;
use hub_core::hub::{Hub, HubEvent, HubOptions};
use hub_core::identity;
use hub_core::source::Source;
use hub_core::timefmt;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(port) = args.next() else {
        eprintln!("usage: monitor <port> [baud]");
        std::process::exit(2);
    };
    let baud: u32 = args.next().map(|b| b.parse()).transpose()?.unwrap_or(115_200);

    let ports = enumerate::list_ports();
    let info = ports
        .iter()
        .find(|p| p.name == port)
        .cloned()
        .unwrap_or_else(|| enumerate::PortInfo { name: port.clone(), ..Default::default() });
    let s = identity::suggest(&info, &ports);
    println!("binding: {}", s.identity);
    if let Some(w) = &s.warning {
        println!("note: {w}");
    }

    let mut cfg =
        BoardConfig { name: "monitor".into(), identity: s.identity, ..Default::default() };
    cfg.serial.baud = baud;
    let store =
        Arc::new(ConfigStore::in_memory(Config { boards: vec![cfg], ..Default::default() }));
    let hub = Hub::start(store, HubOptions::default());
    let board = hub.board("monitor").expect("board");
    let events = board.subscribe_events();
    let mut hub_events = hub.subscribe();

    std::thread::spawn({
        let board = board.clone();
        move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                let mut data = line.into_bytes();
                data.push(b'\r');
                if let Err(e) = board.write(data, Source::User) {
                    eprintln!("[write failed] {e}");
                }
            }
        }
    });

    println!("state: {} (Ctrl+C to quit)", board.state().label());
    let mut out = std::io::stdout();
    loop {
        while let Ok(ev) = hub_events.try_recv() {
            match ev {
                HubEvent::PortAdded(p) => eprintln!("\n[ports] plugged in {p}"),
                HubEvent::PortRemoved(p) => eprintln!("\n[ports] unplugged {p}"),
                HubEvent::BoardsChanged => {}
            }
        }
        match events.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(IoEvent::Rx { data, .. }) => {
                out.write_all(&data)?;
                out.flush()?;
            }
            Ok(IoEvent::Sys { ts, msg }) => {
                eprintln!(
                    "\n[{}] [SYS] {msg} (state: {})",
                    timefmt::log_stamp(ts),
                    board.state().label()
                )
            }
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    Ok(())
}
