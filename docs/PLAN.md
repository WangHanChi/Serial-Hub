# Serial Hub implementation plan and acceptance criteria

Based on [SPEC.md](SPEC.md) ("the spec"; § refers to its sections).

## 0. Principles

- Every stage ends compiling with all tests green and can be accepted on its own; a stage only
  depends on stages already accepted.
- Acceptance criteria come in three kinds:
  - **[auto]**: `cargo test` or a script, repeatable, runs in CI.
  - **[manual]**: needs a person to look at or use the GUI; steps are listed.
  - **[hardware]**: needs real boards, a Windows machine or a Mac.
- Two crates:
  - `crates/hub-core`: everything without a GUI (configuration, enumeration, board engine,
    logging, single instance). Its tests need no display.
  - `crates/serial-hub`: GUI, terminal widget, executable entry point (including `--headless`).

## 1. Decisions on gaps in the spec

Gaps found while implementing the spec are decided here; to change behavior, change this table
first. Numbers are stable; missing numbers are decisions that no longer apply.

| # | Gap | Decision |
| --- | --- | --- |
| D3 | Linux has no tray; what closing the window does is undefined | Closing the window on Linux asks "Quit" or "Keep running in the background (run the program again to bring it back)", and the choice can be remembered (changeable in Settings → General). Wayland cannot hide windows, so "background" really closes the window while the boards keep running; eframe's `run_and_return` lets the same process open a window again later, reusing the app (terminal contents, activity). In the background data is still consumed every 100 ms. `--minimized` on Linux means starting in the background |
| D6 | If the board thread wrote logs itself, a stalled disk would stall serial reads | The board I/O thread sends RX/TX/SYS events in order to a per-board log thread; the order comes from a single source and file writes never block the serial port |
| D7 | Does the RX cursor reset when the port is closed and reopened? | Each board's cursor only grows while the program runs; it is not reset by closing, reopening or reconnecting |
| D8 | Who sent automatic terminal replies (such as the cursor position for `ESC[6n`)? | Tagged `[TERM]` and logged; not counted as user input |
| D10 | How arrow keys, Backspace etc. appear in TX; typed input collected per line was written after the response it caused | Common keys become symbols: `←↑→↓`, `⌫` (0x7F/0x08), `⇥`, `⌦`, `⎋`, `<Home>`, `<F5>`, `<Ctrl+←>`; other control characters `^C` as in the spec, unknown ESC sequences `^[[…`. RX lines completed while TX is still collecting are held (at most 3 s) and written together with the TX line sorted by time, so times in the log always go forward |
| D11 | How `\b` and cursor controls in RX are handled in the text log (the spec only says ANSI is removed) | Record the line being edited as the terminal shows it: `\b` and `ESC[nD/C/G` move the cursor, characters overwrite at the cursor, `ESC[K`/`ESC[J` clear to the end, `ESC[nP/@/X` delete, insert blanks, erase; characters overwritten with spaces at the end are not written; full-width characters take 2 cells. U-Boot and busybox move the cursor with `\b` when editing mid-line, so treating `\b` as delete would log wrong text. Clearing whole lines and moving across rows are ignored |
| D12 | "Typed input becomes a line after 1 s without input" splits the board's echoed line when the user pauses mid-typing, so the log no longer matches the screen | While the board's line is open and it has not ended a line since this input started (a half-finished echo), idleness does not cut the line; it waits for Enter, cutting only after 30 s. If the board ended a line (such as `^C` and a new prompt after Ctrl+C) or printed nothing, the 1 s rule applies. TX only cuts an RX partial line that started before it; one that started after it (a new prompt) keeps collecting |
| D15 | Opening/closing the port, DTR/RTS and break are not data; how are they logged? | As `>>> [USER] 〔open port〕`, `〔DTR=1 RTS=-〕`, `〔Break〕`; the open line comes before `--- [SYS] port opened` |
| D20 | §7 makes TX a line on newline or 1 s idle; a binary file sent without newlines would never end a line | A line holds at most 4096 bytes (RX: 4096 cells) and continues on the next line, never cutting inside a UTF-8 character; the activity panel does the same |
| D21 | How "single instance" (§8) is decided; a demo setup and manual tests must run next to the user's own instance | Keyed by the absolute path of the configuration file: one instance per configuration (no fighting over serial ports), different configurations run side by side. The first instance locks `instance/instance-<key>.lock` in the data directory (the OS releases it when the process ends or crashes) and listens on a local channel: a named pipe `\\.\pipe\serial-hub-<hash>` that rejects remote clients on Windows, a Unix domain socket `instance-<key>.sock` in an owner-only (0700) directory elsewhere (if that path is too long for a socket, it goes to the private per-user runtime directory, `$XDG_RUNTIME_DIR` on Linux or `$TMPDIR` on macOS). No network socket is used. A later instance connects, sends "show the window" and the `--open` boards, and exits with code 0 after the reply; if the first does not answer it reports an error and exits with 1. `SERIAL_HUB_DATA_DIR` overrides the data directory (for tests) |
| D23 | The Windows release uses the GUI subsystem (no console window), so `--headless` and `--list-ports` print nothing from a command line | At startup call `AttachConsole(ATTACH_PARENT_PROCESS)`: started from Command Prompt or PowerShell it attaches to that console; started from Explorer or at login there is no console and nothing happens |
| D24 | Corporate security scanners flag programs that listen on the network or register themselves to start at login | The program opens no listening network socket (single instance uses the local channel of D21) and writes no persistence (no Run key, no launch agent); start at login is set up by the user (§8). The headless test checks on Linux that no TCP/UDP socket is open |

## 2. Stages

```
P1  1 skeleton ─┬─ 2 enumeration/binding ─┐
                ├─ 3 board engine ────────┼─ 6 logging ─┐
                └─ 4 terminal core ─ 5 GUI shell ───────┴─ 7 P1 acceptance
P2  8 background running/tray/single instance/headless ── 9 P2 acceptance
P3  10 dfu-util and device binding ── 11 alt table and checks ── 12 DFU jobs in the GUI ── 13 P3 acceptance
```

| Stage | Status |
| --- | --- |
| 1–6 | done |
| 7 | automated part done ([benchmarks](benchmarks.md)); hardware items pending |
| 8 | done; hardware items pending |
| 9 | not started |
| 10–13 | on hold |

---

## P1: terminal, logging, several boards

### Stage 1: skeleton, configuration, self-diagnostics

Scope: §10, §11 "self-diagnostics", parsing the §8 command line.

Delivers: Cargo workspace with two crates and `rustfmt`/`clippy` settings; configuration file
reading and writing (JSON, version field, defaults, user config directory, `--config`); the
program's own log (`tracing`, with a panic hook writing backtraces to a file), separate from board
logs; command line parsing.

Acceptance:
- [auto] Builds on Linux; `cargo check --target x86_64-pc-windows-gnu` passes.
- [auto] `cargo clippy --all-targets -- -D warnings` is clean; `cargo fmt --check` passes.
- [auto] The §10 example reads completely; reading and writing back is equivalent; missing fields
  get defaults; unknown fields are ignored.
- [auto] A missing configuration file is created with defaults.
- [auto] After a panic, the diagnostic log contains the message and backtrace.
- [auto] The three workflows (`linux.yml`, `windows.yml`, `macos.yml`) run fmt/clippy/test/release
  builds on their native runners; pushing a `v*` tag attaches the three §12 packages to one
  GitHub Release.

### Stage 2: port enumeration and board identity

Scope: §5.1, §5.2.

Delivers: every §5.1 field (Linux from sysfs and `/dev/serial/by-id`, `by-path`; Windows friendly
name, driver and location path from SetupAPI; macOS only `/dev/cu.*`); the chip family table;
identity resolution by the three §5.2 rules with binding suggestions and warnings;
`serial-hub --list-ports`.

Acceptance:
- [auto] Identity resolution: a unique serial number is used and found again in another USB
  socket; two ports with the same serial get a USB location suggestion and the "same socket"
  warning; no serial (CH340) suggests the location; multi-interface chips are told apart by
  interface number; `port_name` works for existing paths including symlinks; not found and
  ambiguous are reported clearly.
- [auto] Every chip family has at least one VID:PID.
- [auto] Enumeration never opens a port (a pty held exclusively is unaffected).
- [hardware] A USB-UART shows VID:PID, serial, driver, by-id path and permission in
  `--list-ports` on Linux; COM name, friendly name, driver version and location path on Windows.

### Stage 3: board engine

Scope: §3 threads and data flow, §5.3 hot plug and reconnect, §6.2 serial settings.

Delivers: one I/O thread per board (open/close, read/write, DTR/RTS, break, settings; a panic
affects only that board); the RX ring buffer (8 MB) with absolute cursors and loss reporting; the
write queue with sources (`USER`, `TERM`, `SYS`); GUI repaint notifications; enumeration every
second with "waiting to reconnect" and automatic reopen; `Hub` managing boards and writing the
configuration.

Acceptance (automated with pty virtual ports):
- [auto] Bytes from the other end match the RX buffer exactly; written bytes arrive complete.
- [auto] Write latency from write call to arrival p99 < 10 ms.
- [auto] After overflowing the ring buffer, old cursors report how many bytes were lost.
- [auto] Unplugging (closing the pty's other end) gives "waiting to reconnect"; when the same path
  reappears the board reopens within 2 s and the cursor continues.
- [auto] A panic in one board's thread leaves the other boards working.
- [auto] Concurrent writes from several sources never interleave within one write.
- [hardware] Replugging a USB-UART switches state correctly and reconnects
  (`cargo run -p hub-core --example monitor -- /dev/ttyUSB0`).

### Stage 4: terminal core and widget

Scope: §6.2, §6.4.

Delivers: `alacritty_terminal` for sequences, with replies (`ESC[6n` etc.) written back as
`[TERM]`; the egui widget (colors, bold, underline, inverse, cursor, full-width characters,
scrollback, wheel, auto-scroll on typing, mouse selection and copy, context menu); hand-drawn box
drawing characters that fill the cell; the whole §6.4 key table (application cursor mode, Ctrl+C
copies with a selection, macOS Cmd, input methods); system CJK font fallback; the demo setup
`scripts/demo/run-demo.sh`.

Acceptance:
- [auto] Replay tests (`crates/serial-hub/tests/fixtures/`): vim, top, whiptail (UTF-8 boxes),
  whiptail with `LANG=C TERM=vt100` (DEC line drawing, as `menuconfig` on a board), the U-Boot
  countdown and bootmenu. Each recording is fed in chunks of 1, 3, 7, 64 and 4096 bytes with the
  same screen, checking text, inverse video and cursor position.
- [auto] Every key in normal and application cursor mode sends the §6.4 bytes.
- [auto] Widget tests in headless egui: typing and Enter; Tab/arrows/Esc do not move focus;
  Ctrl+C sends `0x03` or copies; Ctrl+V sends `0x16`; Shift+Insert pastes; input method commit
  and preedit; Enter does not interrupt the input method; terminal replies are separate
  (`[TERM]`); the window size sets rows and columns.
- [auto] `ESC[6n` produces `ESC[<row>;<col>R`; `CSI 18 t` reports rows and columns.
- [manual] Screenshots in `docs/screenshots/`.

### Stage 5: GUI shell

Scope: §6.1, §6.3, file sending (§6.2), status bar events (§5.3).

Delivers: tabs, toolbar, port list, new/edit/remove board, activity panel, line input with
history, status bar with plug notices, hex view, open log folder; a Settings window (theme, UI
scale with Ctrl+plus/minus/0 remembered, terminal font, size, 6 color schemes, custom colors,
live preview) saved in the `ui` section; the `dist` profile.

Acceptance:
- [auto] Idle frames schedule no repaint; new board data does.
- [auto] Sent data and actions appear in the activity panel, never inside the terminal.
- [auto] Line input sends with the board's Enter; typed input becomes one activity line; local
  echo; tabs follow added/removed boards; line history; hex view rows.
- [auto] Settings: color schemes and custom colors, size and scale ranges, theme and scale
  applied, system fonts load, a missing font falls back with a notice, all tabs follow changes,
  startup does not overwrite the saved scale, keyboard zoom is saved.
- [manual] Three tabs on three demo boards; every toolbar button works; the port list and binding
  suggestions; ↑↓ history and Enter with an input method; settings survive a restart.

### Stage 6: logging

Scope: §7.

Delivers: the text log formatter (pure, unit-tested), the raw `.bin`, rotation (`_001`…),
retention cleanup, 500 ms flush; a new set of files per open; reconnects reuse the set; the Log
page in Settings.

Acceptance:
- [auto] Golden tests of the formatter, character for character: the §7 example; ANSI sequences,
  `\r\n` and UTF-8 split across chunks; typing `ls⏎` with echo gives one `>>> [USER] ls` and a
  whole echoed line; Ctrl+C as `^C`; keys as symbols (D10); real `.bin` bytes of history keys
  stay in time order; held lines released after 3 s; mid-line edits in U-Boot and busybox give
  `12456` (D11); pausing mid-typing keeps the echo line whole (D12); a command sent mid-line ends
  the partial line first; `log_user_tx=false` hides `[USER]` lines only.
- [auto] With a 1 KB limit, 5 KB produce `_001` to `_004` whose concatenation is the full output.
- [auto] Retention deletes only expired files with the program's naming scheme.
- [auto] Data older than 0.5 s is in the file without any explicit flush (as before `kill -9`).
- [auto] End to end with a pty board: file naming, `.bin` equals RX, `[SYS]` lines for open and
  close, reconnects keep the set, an explicit reopen starts a new set (no clash within a second).
- [auto] Selecting in the activity panel and pressing Ctrl+C copies (time, source and text
  separated by spaces) and sends nothing to the board; "Copy all" works; Ctrl+C in the terminal
  sends `^C` again.
- [manual] The Log settings page applies on the next port open.

### Stage 7: P1 acceptance

- [auto] All automated tests of stages 1 to 6 pass.
- [auto] Throughput through the whole `Hub` (with log threads): 3 boards at 375 KB/s each; RX
  events and `.bin` match byte for byte, every text log line is present and in order. Results in
  `docs/benchmarks.md` (`scripts/bench.sh`).
- [auto] Data to screen < 50 ms (§11), measured with headless egui running like eframe's event
  loop.
- [hardware] Ports enumerate and open on all three platforms.
- [hardware] Real U-Boot menus, `vi`, `top`, `menuconfig` display correctly.
- [hardware] 3 boards open at once reconnect to the right tabs after replugging.

---

## P2: background running

### Stage 8: background running, tray, single instance, headless

Scope: §8.

Delivers: `hub-core::instance` (D21); the GUI lifecycle: tray on Windows and macOS (`tray-icon`,
not built on Linux), D3 on Linux, bringing the window back from the tray or a later instance,
`--minimized`, clean exit on SIGTERM/Ctrl+C; `--headless` printing state changes and traffic once
a minute; Settings → General (close action on Linux, start at login instructions, Quit); attaching
to the console on Windows (D23).

Acceptance:
- [auto] A later instance notifies the first and exits with code 0; different configurations are
  independent; malformed requests are rejected; an unresponsive first instance is reported.
- [auto] `--headless` opens no window, prints state to stdout, and on SIGTERM/Ctrl+C closes ports,
  flushes the logs (including partial lines) and removes the single-instance socket.
- [auto] `--headless` has no TCP or UDP socket open (Linux, D24).
- [auto] GUI: with a tray the close button only hides; on Linux it asks when nothing is set and
  follows a remembered choice; a later instance brings the window back and opens the board; a
  quit signal really closes the window.
- [hardware] Windows: closing minimizes to the tray without interrupting boards or logs; the tray
  menu works; a shortcut in `shell:startup` with `--minimized` starts it at login;
  `--list-ports` prints in Command Prompt.
- [manual] Linux: closing the window shows the D3 dialog; "keep running" and starting again
  brings the window back with its contents.

### Stage 9: P2 acceptance

The §13 P2 list, plus a 7-day background run (memory and handles recorded hourly, results in
`docs/benchmarks.md`).

---

## P3: USB DFU (on hold)

### Stage 10: dfu-util and device binding

Scope: §9 (dfu-util source, device to board).

- [auto] `dfu-util -l` output parsing with real samples (several devices and alts).
- [auto] Binding: exactly one new device between two scans is bound; two or more is an error; a
  15 s timeout (tested with a fake dfu-util script).
- [auto] Without `dfu-util`, DFU is shown as unavailable.
- [hardware] Entering DFU binds the right USB path and saves it.

### Stage 11: alt table and checks before flashing

- [auto] Parsing `printenv dfu_alt_info` and `part list` output.
- [auto] Sparse checks: images from `img2simg` pass; bad magic, bad header sizes, `blk_sz` not a
  multiple of 512 and too large when expanded are rejected; a 4 GB file is checked in < 1 s.
- [auto] Size checks for `part`/`raw`; only a warning before the alt table is learned.

### Stage 12: DFU jobs in the GUI

- [auto] Job states in order; one job per board; boards in parallel (fake dfu-util printing
  progress).
- [auto] Progress parsing from `Download [=====    ]  45%`.
- [auto] Cancelling ends the child process and warns that the partition must be flashed again.
- [manual] The confirmation dialog lists board, alt, file name, size and sha256.

### Stage 13: P3 acceptance

The §13 P3 list; first test a 2 to 4 GB sparse image on Windows (the last §15 risk).
