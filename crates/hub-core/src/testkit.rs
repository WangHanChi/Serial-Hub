//! Test helpers: pty virtual serial ports and waiting helpers. Compiled only with the `testkit`
//! feature or in tests.
//!
//! Automated tests always use a pty and never touch a real port.

use std::time::{Duration, Instant};

/// Polls until the condition holds or the timeout passes; returns whether it held.
pub fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Reproducible fake data (LCG) for checking the contents of throughput tests.
pub struct Lcg(pub u64);

impl Lcg {
    pub fn fill(&mut self, buf: &mut [u8]) {
        for b in buf {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *b = (self.0 >> 33) as u8;
        }
    }
}

#[cfg(unix)]
pub use unix::*;

#[cfg(unix)]
mod unix {
    use std::io::{Read, Write};
    use std::path::Path;
    use std::time::{Duration, Instant};

    use serialport::{SerialPort, TTYPort};

    /// A pty pair: the board opens `path` (the slave); the test plays the board's side through
    /// `master`.
    pub struct Pty {
        pub master: TTYPort,
        pub path: String,
    }

    pub fn pty() -> Pty {
        let (mut master, slave) = TTYPort::pair().expect("create pty");
        let path = slave.name().expect("pty name");
        // Close the slave first so the board can open it exclusively
        drop(slave);
        master.set_timeout(Duration::from_millis(20)).unwrap();
        Pty { master, path }
    }

    impl Pty {
        /// Reads exactly `n` bytes or until the timeout.
        pub fn read_n(&mut self, n: usize, timeout: Duration) -> Vec<u8> {
            let deadline = Instant::now() + timeout;
            let mut out = Vec::with_capacity(n);
            let mut buf = [0u8; 4096];
            while out.len() < n && Instant::now() < deadline {
                let want = (n - out.len()).min(buf.len());
                match self.master.read(&mut buf[..want]) {
                    Ok(k) => out.extend_from_slice(&buf[..k]),
                    Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            out
        }

        /// Reads everything available so far (stops after `quiet` without new data).
        pub fn drain(&mut self, quiet: Duration) -> Vec<u8> {
            let mut out = Vec::new();
            let mut buf = [0u8; 4096];
            let mut last = Instant::now();
            while last.elapsed() < quiet {
                match self.master.read(&mut buf) {
                    Ok(k) if k > 0 => {
                        out.extend_from_slice(&buf[..k]);
                        last = Instant::now();
                    }
                    _ => {}
                }
            }
            out
        }

        pub fn send(&mut self, data: &[u8]) {
            self.master.write_all(data).expect("write to pty master");
            self.master.flush().ok();
        }
    }

    /// Creates a symlink to a pty in a temp directory, to simulate "the same identity shows up again".
    pub fn link_to(link: &Path, target: &str) {
        let _ = std::fs::remove_file(link);
        std::os::unix::fs::symlink(target, link).expect("create symlink");
    }
}
