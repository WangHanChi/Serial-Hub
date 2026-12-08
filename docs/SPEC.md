# Serial Hub specification

## 1. Overview and goals

Serial Hub is a cross-platform GUI serial terminal written in Rust, built for working with
embedded boards (U-Boot, embedded Linux). It owns each board's UART and shows it as a full
terminal, with complete logs of everything received and sent.

**Problems it solves**: juggling several terminal windows for several boards; losing boot logs
because logging was not turned on; finding the board again after it was plugged into another USB
socket; terminals that cannot show U-Boot menus, `vi` or `top` correctly.

**Goals**

- Feels like gtkterm, with a complete VT100/xterm terminal (U-Boot menus, `vi`, `top`, `menuconfig`).
- Runs on Windows, Linux and macOS as a single executable.
- Manages several boards on one computer (design target 3, no hard limit), one tab per board.
- Binds boards by USB identity, not by COM number, and reconnects automatically.
- Logs every byte: a timestamped text log with the source of every input, plus the raw bytes.
- Keeps running in the background (tray on Windows and macOS) so logs are never interrupted.
- A later phase integrates `dfu-util` for flashing from the GUI (§9).

**Non-goals**

- No network services. The program never opens a listening network socket: no remote access, no
  telnet, no HTTP. The only inter-process communication is the local single-instance channel
  (§8), a named pipe on Windows and a Unix domain socket elsewhere.
- No Windows service (session 0 cannot show a GUI).
- No own implementation of the USB DFU protocol; `dfu-util` is always used.

## 2. Use cases

| Case | Who | Path | Phase |
| --- | --- | --- | --- |
| A. Local development | The user at the computer | GUI terminal → serial port | P1 |
| B. Unattended logging | Nobody watching | Boards stay open in the background (tray or `--headless`), logs keep growing, reconnects are automatic | P2 |
| C. Flashing | The user | Enter DFU over the UART → `dfu-util` → reboot and watch the log | P3 |

**Several boards**: one computer with 3 boards connected; each board has its own serial port,
tab, log files and settings.

## 3. Architecture

Each board's serial port is opened by exactly one thread. The GUI and the logger read from that
thread's RX buffer and write through it.

**Threads and data flow**

- **Board thread** (one per board): reads the serial port, appends data to the RX ring buffer and
  advances the cursor, then notifies the others. All writes go through its write queue, tagged with
  their source. A panic is caught and the thread restarted without affecting other boards.
- **GUI** (main thread): every frame reads new data from its own cursor and feeds it to
  `alacritty_terminal`; no new data means no repaint.
- **Logger** (one per board): receives the board thread's events in the order they happened, so RX
  and TX are written in their true order (D6).
- **Port monitor**: re-enumerates ports every second (§5.3).

## 4. Technology choices

Everything is Rust; the GUI is egui and the terminal core is alacritty_terminal.

| Purpose | Crate | Version | License | Why |
| --- | --- | --- | --- | --- |
| GUI | `eframe` / `egui` | 0.37 | MIT/Apache-2.0 | Pure Rust, single executable, no WebView; keeps calling `App::logic` while the window is hidden, which suits background running |
| Terminal emulation | `alacritty_terminal` | 0.26 | Apache-2.0 | Alacritty's core: VT100/xterm sequences, scrollback, selection |
| Serial ports | `serialport` | 4.10 | MPL-2.0 | Mature on all three platforms; without the `libudev` feature Linux reads sysfs and needs no libudev-dev |
| Tray | `tray-icon` | 0.28 | MIT/Apache-2.0 | Windows and macOS only; Linux has no tray (D3) |
| DFU | external `dfu-util` | 0.11 or later | GPL-2.0 (separate executable) | Run as a child process, never linked (P3) |

## 5. Port enumeration and board profiles

Enumeration shows more than gtkterm: USB identity, chip family and physical location. Boards are
bound by identity rather than COM number, so they are found again after replugging or moving to
another USB socket.

### 5.1 Enumerated fields

| Field | Example | Source |
| --- | --- | --- |
| Port name | `COM5`, `/dev/ttyUSB0`, `/dev/cu.usbserial-A10K` | serialport (all platforms) |
| Type | USB / PCI / Bluetooth / Other | serialport |
| VID:PID | `1A86:7523` | serialport |
| Manufacturer, product | `wch.cn`, `USB Serial` | serialport |
| Serial number | `A10KXYZ1` (CH340 usually has none) | serialport |
| USB interface number | `if00`, `if01` (tells channels of multi-channel chips such as the FT4232 apart) | serialport `usbportinfo-interface` |
| Physical USB location | `1-2.3` (hub chain) | serialport `usbportinfo-location` |
| Chip family | FTDI, CP210x, CH340/CH9102, PL2303, CDC-ACM | built-in VID:PID table |
| Windows friendly name | `USB-SERIAL CH340 (COM5)` | SetupAPI |
| Windows driver and version | `wch.cn 3.8.2023.2` | SetupAPI |
| Windows location path | `PCIROOT(0)#PCI(1400)#USBROOT(0)#USB(2)#USB(3)` | SetupAPI / CfgMgr32 |
| Linux by-id / by-path | `/dev/serial/by-id/usb-FTDI_...-if00-port0` | `/dev/serial/` symlinks |
| Linux kernel driver | `ftdi_sio`, `ch341`, `cp210x`, `cdc_acm` | sysfs |
| Linux permission | read/write, or missing `dialout` | device file permissions |
| In use | used by which board, or free | internal state |

Ports are never opened just to see whether they are busy: some USB-UARTs toggle DTR/RTS on open,
which resets the board. A busy port is reported only when the user's open fails. macOS lists only
`/dev/cu.*`, not `tty.*`.

### 5.2 Board identity binding

Each board is a profile (name, serial settings, terminal settings) bound to a physical port by
the first rule that applies:

1. **VID:PID + serial number + interface number**: when the serial number exists and is unique
   among the current ports. Found again in any USB socket.
2. **VID:PID + physical USB location**: when there is no serial number (CH340) or it is shared.
   The board must stay in the same USB socket or hub port.
3. **Port name**: for non-USB ports (a motherboard COM1, a PCI card).

When adding a board, the GUI suggests the binding by these rules and warns "keep it in the same
USB socket" when the serial number is missing or shared.

### 5.3 Hot plug and auto-reconnect

- Ports are re-enumerated every second; plug and unplug events are shown in the status bar.
- When a board's port disappears (board powered off, USB re-enumerated), its tab shows "waiting to
  reconnect" and it reopens with the same settings as soon as the same identity reappears, with no
  user action. This matters most when nobody is watching.
- A line is logged before and after each reconnect.

## 6. Terminal and interface

One tab per board, each a complete VT100 terminal; gtkterm is the baseline, plus source tags, a hex
view and size sync.

### 6.1 Layout

- **Toolbar**: port (opens the port list), baud (any value), open/close, DTR/RTS, Send Break,
  clear, terminal/hex switch, sync size, send file, activity and line input toggles, log folder,
  edit and remove board.
- **Center**: the terminal (or the hex view).
- **Line input** (collapsible): type a whole line before sending, with ↑↓ history.
- **Activity panel** (collapsible): every piece of data sent and every action, with time and
  source, such as `12:03:11 [USER] printenv dfu_alt_info`. Tags are never inserted into the
  terminal, so full-screen programs such as `vi` are not disturbed.
- **Status bar**: port state, settings, RX/TX byte counts, the current log file, terminal size,
  notices.

### 6.2 Terminal behavior

- `alacritty_terminal::Term` handles all sequences. Replies it produces (such as the cursor
  position for `ESC[6n`) are written back to the port, so `resize` on the board gets the window
  size.
- Scrollback is 10,000 lines by default and adjustable. The wheel scrolls; typing returns to the
  bottom.
- CJK: system CJK fonts are loaded as fallbacks (Windows `msjh.ttc`, macOS `PingFang.ttc`, Linux
  Noto Sans CJK), not bundled. Full-width characters take 2 cells. Input methods work in the
  terminal and the line input.
- Send file: sends a text file character by character with the configured delay (gtkterm's "Send
  raw file").
- Local echo, Enter sending CR / LF / CRLF, and Backspace sending `0x7F` or `0x08` are per-board
  settings.
- Baud 300 to 4,000,000; data bits 5 to 8; parity None/Odd/Even; stop bits 1/2; flow control
  None/RTS-CTS/XON-XOFF.

### 6.3 Sync size

A UART has no notion of window size; after the window grows the board still thinks it is 80×24.
"Sync size" sends (with the window's rows and columns):

```
stty rows 50 cols 160
```

It is not sent automatically on resize, because at the U-Boot prompt the line would be an
invalid command.

### 6.4 Key mapping

| Key | Sends | Notes |
| --- | --- | --- |
| Enter | `\r` (or `\n`, `\r\n`) | |
| Backspace | `0x7F` or `0x08` | per board |
| Arrows | `ESC[A`…, `ESC O A`… in application cursor mode | follows the terminal mode |
| Home / End / PgUp / PgDn / Ins / Del / F1–F12 | xterm sequences | |
| Ctrl+letter | `letter & 0x1F` | Ctrl+C = `0x03` |
| Ctrl+C (Windows/Linux) | copies if there is a selection, else `0x03` | like Windows Terminal |
| Ctrl+Shift+C / Ctrl+Shift+V | copy / paste | gtkterm habit |
| Cmd+C / Cmd+V (macOS) | copy / paste | on macOS Ctrl+C always sends `0x03` |
| Right click | context menu with paste | |
| Tab / Esc | `\t` / `0x1B` | egui does not use them to move focus while the terminal has it |

## 7. Logging

Every time a port opens, a set of logs is created automatically: a timestamped text file and a
raw byte file, with the source of every input marked.

**Files**

```
<log dir>/
  board-A/
    board-A_20261129-120001.log      text log
    board-A_20261129-120001.bin      raw RX bytes
    board-A_20261129-120001_001.log  continuation after the size limit
```

The default log directory is `serial-hub-logs` in the user's Documents folder; it can be changed
in Settings.

**Text log format**

```
[2026-11-29 12:00:01.123] U-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)
[2026-11-29 12:00:05.456] >>> [USER] printenv dfu_alt_info
[2026-11-29 12:00:05.470] dfu_alt_info=loader raw 0 0x10000 mmcpart 1;fdt part 2 1;...
[2026-11-29 12:01:10.002] --- [SYS] port disconnected, waiting to reconnect
[2026-11-29 12:03:00.000] --- [DFU] rootfs flashed, 3.1 GB, 412 s
```

- Every line starts with a millisecond timestamp; ANSI sequences are removed; `\r\n` and a lone
  `\r` become line breaks.
- TX source tags: `[USER]` (typed in the GUI), `[TERM]` (automatic terminal replies, D8), `[SYS]`
  (sent by the program itself). Typed input is collected into one line until a newline or 1 s
  without input; control characters are written as `^C`, keys as symbols (`←`, `⌫`, D10).
- Actions that are not data (open/close port, DTR/RTS, break) are logged as
  `>>> [USER] 〔DTR=1 RTS=-〕` (D15).
- If TX arrives while an RX line is unfinished, the partial line is written first and the RX that
  follows starts a new line.
- `[SYS]` events (port opened/closed, reconnects) and `[DFU]` events go into the same file.
- Logging `[USER]` TX can be turned off (the board echoes it anyway).

**Rotation and retention**

| Setting | Default |
| --- | --- |
| Maximum file size | 100 MB |
| Retention | 30 days (0 = forever) |
| Write buffering | flushed every 500 ms; a crash loses at most 0.5 s |
| Raw .bin | on (can be turned off) |

The toolbar has an "open log folder" button.

## 8. Background running, tray, single instance, headless

Closing the window does not stop the boards: ports stay open and logging continues.

- **Windows, macOS**: closing the window minimizes it to the tray. The tray menu shows the window,
  the state of each board, and Quit. Left-clicking the icon shows the window.
- **Linux** (D3): there is no tray, and Wayland cannot hide windows. Closing the window asks whether
  to quit or keep running in the background (the choice can be remembered). In the background the
  window is really closed while the boards keep running; running `serial-hub` again opens a new
  window with the same terminal contents.
- **While hidden**: eframe keeps calling `App::logic`; terminals keep consuming data so they are
  current when shown again.
- **Single instance** (D21): only one serial-hub runs per configuration file. A later start hands
  its request (show the window, `--open` boards) to the running one and exits with code 0, so two
  programs never fight over a serial port. Different configuration files run independently. The
  channel is local only: a named pipe that rejects remote clients on Windows, a Unix domain socket
  in an owner-only directory elsewhere.
- **Start at login**: not done by the program itself (no registry or launch agent writes). The
  README explains how to add it: a shortcut in `shell:startup` on Windows, Login Items on macOS, an
  autostart `.desktop` file or a systemd user service on Linux.
- **Quit signals**: SIGTERM, SIGINT (Ctrl+C) and SIGHUP close the ports and finish the logs
  (including unfinished lines) before exiting with code 0; a second signal exits immediately.
- **No console window on Windows**: built for the GUI subsystem; when started from a command line
  it attaches to that console so `--headless` and `--list-ports` output is visible (D23).

**Command line**

| Option | Effect |
| --- | --- |
| `--minimized` | Start minimized to the tray (Linux: start in the background) |
| `--headless` | No window and no tray: boards are opened and logged, status printed to stdout |
| `--config <path>` | Use this configuration file |
| `--open <board>` | Open this board at startup (or ask the running instance to) |
| `--list-ports` | List ports with the §5.1 fields and exit (`--json` for JSON) |

## 9. USB DFU (planned, P3)

Not implemented yet. DFU always uses `dfu-util`; the program's job is knowing which DFU device
belongs to which board, checking images before flashing, and showing progress, all from the GUI.

- **dfu-util source**: Windows users install `dfu-util.exe` and `libusb-1.0.dll` themselves (and
  bind the DFU device to WinUSB with Zadig once per computer); Linux `apt install dfu-util` plus a
  udev rule; macOS `brew install dfu-util`. The path is configurable.
- **Device to board**: U-Boot gadgets usually share one fixed VID:PID, so boards are told apart by
  USB path (`dfu-util -p <path>`): list devices, send the board's DFU command over its UART
  (such as `dfu 0 mmc 2`), and bind the device that appears.
- **Checks before flashing**: learn the alt table from `printenv dfu_alt_info` and partition sizes
  from `part list`; for `ext4` alts require an Android sparse image (magic `0xED26FF3A`) whose
  expanded size fits the partition; for `raw`/`part` alts require the file to fit.
- **Progress**: parse `dfu-util`'s progress output; log the full output as `[DFU]` lines; after
  flashing, leave DFU with Ctrl+C on the UART and send `reset`.

## 10. Configuration file

One JSON file in the user's configuration directory (`%APPDATA%\serial-hub\config.json` on
Windows, `~/.config/serial-hub/config.json` on Linux,
`~/Library/Application Support/serial-hub/config.json` on macOS). GUI changes are written back
immediately; it can also be edited by hand and the program restarted. Unknown fields are ignored.

```json
{
  "version": 1,
  "log": { "dir": "~/Documents/serial-hub-logs", "max_file_mb": 100, "retention_days": 30, "raw_bin": true, "log_user_tx": true },
  "boards": [
    {
      "name": "board-A",
      "identity": { "kind": "usb_serial", "vid": "0403", "pid": "6001", "serial": "A10KXYZ1", "interface": 0 },
      "serial": { "baud": 115200, "data_bits": 8, "parity": "none", "stop_bits": 1, "flow": "none" },
      "terminal": { "enter": "cr", "backspace": "del", "local_echo": false, "scrollback": 10000 },
      "auto_open": true
    }
  ]
}
```

`identity.kind` is `usb_serial`, `usb_location` (with `location`) or `port_name` (with `port`), the
three bindings of §5.2. A `ui` section holds interface settings (theme, scale, terminal font and
colors, the Linux close action).

## 11. Non-functional requirements

| Item | Requirement |
| --- | --- |
| Throughput | 3 boards streaming at 3,000,000 baud at once lose nothing (log and .bin complete) |
| Latency | key press to serial write < 10 ms; data received to screen < 50 ms |
| GUI load | repaint only on data or input, at most 60 fps; no CPU use when idle |
| Memory | 8 MB RX ring buffer + scrollback per board; < 300 MB for 3 boards |
| Isolation | each board's I/O runs on its own thread; an error (including a panic) in one board does not affect the others |
| Long running | 7 days in the background without memory growth or handle leaks |
| Security | no listening network sockets; no persistence written by the program (registry, launch agents); no stored passwords |
| Platforms | Windows 10 22H2 / 11 x64; Ubuntu 22.04 or later x64 (X11 and Wayland); macOS 13 or later (Apple Silicon and Intel) |
| Language | English |
| Self-diagnostics | the program's own log (including panic backtraces) is a separate file from board logs |

## 12. Build and release

Each platform builds on its own GitHub Actions runner (`ubuntu-22.04`, `windows-latest` with
MSVC, `macos-latest`), running format check, Clippy, tests and a release build.

- **Release profile**: `cargo build --profile dist` (thin LTO). A plain `--release` skips LTO to
  keep local rebuilds fast.
- **Windows**: the C runtime is linked statically, so the exe runs without the VC++
  redistributable; CI checks that the exe does not reference `vcruntime`/`msvcp`.
- **macOS**: both architectures are built and merged with `lipo` into a universal
  `Serial Hub.app`, ad-hoc signed (Apple Silicon requires at least that). Not notarized: on first
  run use `xattr -dr com.apple.quarantine "Serial Hub.app"`.

**Packages**

| Platform | Format | Contents |
| --- | --- | --- |
| Windows | zip | `serial-hub.exe`, README, LICENSE |
| Linux | tar.gz | `serial-hub`, example udev rule, README, LICENSE |
| macOS | zip (.app) | `Serial Hub.app`, README, LICENSE |

Versions follow SemVer; pushing a `v*` tag makes CI attach the three packages to a GitHub Release
whose notes come from `CHANGELOG.md`.

## 13. Phases and acceptance

Each phase ends with a version that is usable on its own.

### P1: terminal, logging, several boards

Scope: §5 to §7 and §10.

- [ ] Ports enumerate and open on all three platforms; the port list shows the §5.1 fields
- [ ] U-Boot menus, `vi`, `top` and `menuconfig` display correctly
- [ ] 3 boards open at once; after replugging USB each reconnects to the right tab
- [ ] Text logs and .bin files are complete, sources are tagged correctly, rotation works
- [ ] The §11 throughput and latency requirements are met

### P2: background running

Scope: §8.

- [ ] On Windows, closing the window minimizes to the tray without interrupting boards or logs;
      start at login (shortcut in `shell:startup`) works
- [ ] On Linux, closing to the background and bringing the window back works on X11 and Wayland
- [ ] A second start brings the existing window back; `--open` opens the board
- [ ] `--headless` with a systemd user service logs boards and shuts down cleanly on `systemctl stop`
- [ ] 7 days in the background without memory growth

### P3: USB DFU (planned)

Scope: §9.

- [ ] A 2 to 4 GB sparse image flashes with `dfu-util` on Windows and Linux
- [ ] With 3 boards connected, the DFU device is bound to the right board
- [ ] A non-sparse image for an `ext4` alt is rejected before flashing

## 14. Test plan

Most tests run automatically in CI against pty virtual serial ports; only hardware items (USB
replugging, DFU, long runs) are checked by hand on real boards.

| Test | Method | Environment | Phase |
| --- | --- | --- | --- |
| Serial I/O and throughput | pty pairs; the test sends at a fixed rate and compares RX events, `.bin` and text log | Linux/macOS CI | P1 |
| Terminal display | replay recorded output of U-Boot, `vi`, `top`, `whiptail` and compare screen cells | CI | P1 |
| GUI | the whole app in a headless egui context against pty boards | Linux/macOS CI | P1 |
| Executable | single instance and `--headless` with the real binary, including a check that no TCP/UDP socket is open | Linux CI | P2 |
| Replug and reconnect | replug 3 USB-UARTs, swap USB sockets, check the tabs | real boards | P1 |
| Long running | 3 boards streaming for 7 days, memory and handles recorded hourly | Windows test machine | P2 |

## 15. Risks and open questions

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Corporate security tools flag unknown executables | the exe is blocked or quarantined | no network services, no persistence, statically linked; the README explains building from source; code signing can be added later |
| The USB-UART has no serial number (CH340) | only the USB location identifies it; moving sockets breaks the binding | the port list shows whether serials are unique; prefer FTDI or CP210x, or keep boards in fixed sockets |
| egui input method support is limited | typing CJK in the terminal may be awkward | rarely needed on a UART; the line input box covers it |
| macOS builds need a Mac | no Mac, no macOS release | GitHub Actions macOS runner |
| Windows `dfu-util.exe` with files over 2 GB is unverified | P3 cannot flash large images on Windows | test it first in P3 |
