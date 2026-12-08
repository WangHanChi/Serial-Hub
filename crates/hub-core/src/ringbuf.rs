//! RX ring buffer (spec §3).
//!
//! Every byte has an absolute position (cursor) that only grows while the program runs; it is not
//! reset by closing, reopening or reconnecting the port (D7).
//! When the buffer is full the oldest data is overwritten; reads report how many bytes were lost.

pub const DEFAULT_CAPACITY: usize = 8 * 1024 * 1024;

pub struct RxRing {
    buf: Vec<u8>,
    /// Cursor of the next byte (= total bytes received so far).
    end: u64,
}

/// The result of one read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub data: Vec<u8>,
    /// Cursor of `data[0]`.
    pub start: u64,
    /// The cursor to use for the next read.
    pub next: u64,
    /// Bytes between the requested position and `start` that were overwritten and are gone.
    pub lost: u64,
}

impl RxRing {
    pub fn with_capacity(cap: usize) -> Self {
        assert!(cap > 0);
        Self { buf: vec![0; cap], end: 0 }
    }

    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    /// Cursor of the next byte.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// The oldest cursor still in the buffer.
    pub fn start(&self) -> u64 {
        self.end.saturating_sub(self.buf.len() as u64)
    }

    pub fn push(&mut self, data: &[u8]) {
        let cap = self.buf.len();
        let total = data.len() as u64;
        // Anything beyond the capacity would be overwritten anyway; only write the last cap bytes.
        let skip = data.len().saturating_sub(cap);
        let data = &data[skip..];
        let pos = ((self.end + skip as u64) % cap as u64) as usize;
        let first = (cap - pos).min(data.len());
        self.buf[pos..pos + first].copy_from_slice(&data[..first]);
        let rest = data.len() - first;
        self.buf[..rest].copy_from_slice(&data[first..]);
        self.end += total;
    }

    /// Reads at most `max` bytes from `since`. If `since` is older than the buffer, reading starts at
    /// the oldest data and `lost` is reported;
    /// if it is newer than `end`, the result is empty.
    pub fn read(&self, since: u64, max: usize) -> Chunk {
        let start = self.start();
        let from = since.clamp(start, self.end);
        let lost = start.saturating_sub(since);
        let n = (max as u64).min(self.end - from) as usize;
        Chunk { data: self.copy_out(from, n), start: from, next: from + n as u64, lost }
    }

    /// The most recent `max` bytes at most.
    pub fn tail(&self, max: usize) -> Chunk {
        let from = self.end.saturating_sub(max as u64).max(self.start());
        self.read(from, max)
    }

    fn copy_out(&self, from: u64, n: usize) -> Vec<u8> {
        let cap = self.buf.len();
        let pos = (from % cap as u64) as usize;
        let first = (cap - pos).min(n);
        let mut out = Vec::with_capacity(n);
        out.extend_from_slice(&self.buf[pos..pos + first]);
        out.extend_from_slice(&self.buf[..n - first]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_back_what_was_pushed() {
        let mut r = RxRing::with_capacity(16);
        r.push(b"hello ");
        r.push(b"world");
        let c = r.read(0, 100);
        assert_eq!(c.data, b"hello world");
        assert_eq!((c.start, c.next, c.lost), (0, 11, 0));
        let c = r.read(6, 3);
        assert_eq!(c.data, b"wor");
        assert_eq!(c.next, 9);
    }

    #[test]
    fn overflow_reports_lost_bytes_and_keeps_newest() {
        let mut r = RxRing::with_capacity(8);
        r.push(b"0123456789"); // 2 bytes overwritten
        r.push(b"ab");
        assert_eq!(r.end(), 12);
        assert_eq!(r.start(), 4);
        let c = r.read(0, 100);
        assert_eq!(c.lost, 4);
        assert_eq!(c.start, 4);
        assert_eq!(c.data, b"456789ab");
        // Reading from a position still in the buffer loses nothing
        assert_eq!(r.read(6, 100).lost, 0);
    }

    #[test]
    fn push_larger_than_capacity_in_one_go() {
        let mut r = RxRing::with_capacity(4);
        r.push(b"x");
        r.push(b"abcdefghij");
        assert_eq!(r.end(), 11);
        assert_eq!(r.read(0, 100).data, b"ghij");
    }

    #[test]
    fn wraps_many_times_byte_exact() {
        let mut r = RxRing::with_capacity(1000);
        let mut all = Vec::new();
        let mut cursor = 0;
        for i in 0..5000u32 {
            let piece: Vec<u8> =
                (0..(i % 37 + 1)).map(|k| (i.wrapping_mul(31) + k) as u8).collect();
            r.push(&piece);
            all.extend_from_slice(&piece);
            if i % 3 == 0 {
                let c = r.read(cursor, 10_000);
                assert_eq!(c.lost, 0);
                assert_eq!(c.data, all[cursor as usize..]);
                cursor = c.next;
            }
        }
    }

    #[test]
    fn future_cursor_and_tail() {
        let mut r = RxRing::with_capacity(8);
        r.push(b"abc");
        let c = r.read(100, 10);
        assert!(c.data.is_empty());
        assert_eq!(c.next, 3);
        assert_eq!(r.tail(2).data, b"bc");
        assert_eq!(r.tail(100).data, b"abc");
    }
}
