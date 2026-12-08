//! Serial Hub executable entry point.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod appearance;
mod cli;
mod control;
mod gui;
mod icon;
mod term;
#[cfg(any(windows, target_os = "macos"))]
mod tray;

use clap::Parser;

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    attach_parent_console();
    let args = cli::Args::parse();
    cli::run(args)
}

/// Release builds use the GUI subsystem (no console window), so when started from a command line
/// we attach to the parent's console;
/// otherwise the output of `--headless`, `--list-ports` and `--help` would be invisible. Started
/// from Explorer or at login there is no console and this does nothing.
#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: only asks to attach to the parent's console; on failure (no console, already
    // attached) nothing changes
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
