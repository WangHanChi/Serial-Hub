//! Serial Hub core: everything except the GUI.
//!
//! Modules and the spec chapters they implement:
//! - [`config`]: §10 configuration file
//! - [`diag`]: §11 diagnostic log of the program itself
//! - [`enumerate`], [`chipdb`], [`identity`]: §5 port enumeration and board identity binding
//! - [`board`], [`ringbuf`], [`hub`]: §3 board engine, §5.3 auto-reconnect
//! - [`logfmt`], [`logger`], [`ansi`], [`activity`]: §7 logging
//! - [`instance`]: §8 single instance

pub mod activity;
pub mod ansi;
pub mod board;
pub mod chipdb;
pub mod config;
pub mod diag;
pub mod enumerate;
pub mod hub;
pub mod identity;
pub mod instance;
pub mod linebuf;
pub mod logfmt;
pub mod logger;
pub mod ringbuf;
pub mod source;
pub mod textwidth;
pub mod timefmt;

#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
