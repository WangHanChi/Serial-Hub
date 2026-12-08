# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.0] - 2026-12-08

First public version.

### Added

- Serial port enumeration (spec §5.1): USB identity, chip family, Linux by-id/by-path, driver and
  permission, Windows friendly name, driver and location path; `--list-ports` (`--json`).
- Board identity binding (§5.2) by serial number, USB location or port name, with suggestions and
  warnings when adding a board.
- Board engine (§3, §5.3): one I/O thread per board, 8 MB RX ring buffer, writes tagged with their
  source, DTR/RTS and Send Break, automatic reconnect after unplugging, panic isolation and restart.
- Terminal (§6): VT100/xterm via alacritty_terminal, the §6.4 key map, selection, copy and paste,
  input methods, full-width CJK characters, box drawing, scrollback.
- GUI: one tab per board, toolbar, port list, new/edit/remove board, activity panel, line input
  with history, hex view, status bar with plug notices, send file, open log folder.
- Settings: theme, UI scale (Ctrl+plus/minus/0 is remembered), terminal font, size, six color
  schemes and custom colors with a live preview; log location, size limit, retention, raw `.bin`,
  logging of `[USER]` input.
- Logging (§7): a timestamped text log per board with input sources (`[USER]`, `[TERM]`, `[SYS]`),
  keys written as readable symbols, mid-line edits recorded as shown on screen, lines in time
  order; raw `.bin`; rotation, retention and 500 ms flushing.
- Background running (§8): on Windows and macOS closing the window minimizes to the tray; on Linux
  it asks whether to quit or keep running in the background, and running `serial-hub` again brings
  the window back.
- Single instance per configuration file: a second start brings the window back (or opens the
  `--open` board) and exits.
- `--headless`: no window; boards are opened and logged, state changes printed to stdout;
  SIGTERM and Ctrl+C close the ports and finish the logs.
- `--minimized`, `--open`, `--config`.
- The program opens no network sockets: the single-instance channel is a local named pipe on
  Windows and a Unix domain socket elsewhere. It writes no autostart entries; the README explains
  how to start it at login.
- Windows builds link the C runtime statically and attach to the console when started from a
  command line, so `--list-ports` and `--headless` print there.
- `scripts/demo/run-demo.sh`: fake boards with socat (fake U-Boot, bash) to try it without
  hardware.
