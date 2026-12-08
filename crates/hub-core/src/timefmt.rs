//! Time formats (kept in one place, so switching time libraries touches only this file).

use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};

/// For the start of log lines: `2026-11-29 12:00:01.123` (local time).
pub fn log_stamp(ts: Timestamp) -> String {
    ts.to_zoned_datetime(TimeZone::system()).strftime("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

/// For file names: `20261129-120001` (local time).
pub fn file_stamp(ts: Timestamp) -> String {
    ts.to_zoned_datetime(TimeZone::system()).strftime("%Y%m%d-%H%M%S").to_string()
}

/// For the activity panel: `12:03:11`.
pub fn clock(ts: Timestamp) -> String {
    ts.to_zoned_datetime(TimeZone::system()).strftime("%H:%M:%S").to_string()
}

pub fn now_log_stamp() -> String {
    ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_have_expected_shape() {
        let ts: Timestamp = "2026-11-29T04:00:01.123Z".parse().unwrap();
        let s = log_stamp(ts);
        assert_eq!(s.len(), "2026-11-29 12:00:01.123".len(), "{s}");
        assert!(s.ends_with(":01.123"), "{s}");
        assert_eq!(file_stamp(ts).len(), "20261129-120001".len());
        assert_eq!(clock(ts).len(), 8);
    }
}
