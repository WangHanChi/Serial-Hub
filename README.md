# Serial Hub

[繁體中文](README_zhTW.md)

A cross-platform GUI serial terminal for embedded boards, written in Rust.

- **A real terminal**: full VT100/xterm, so U-Boot menus, `vi`, `top` and `menuconfig` display
  correctly; CJK text and input methods work.
- **Several boards at once**: one tab per board, each bound by its USB identity rather than its
  COM number, reconnecting automatically after the board resets or the cable is replugged.
- **Complete logs**: every byte is logged as a timestamped text file that marks who sent what,
  plus a raw `.bin` copy. Logging starts automatically whenever a port opens.
- **Keeps running**: closing the window leaves the boards open and logging (tray on Windows and
  macOS), or run it with `--headless`.
- **Local only**: it opens no network sockets and writes no autostart entries.

![Main window: tabs, toolbar, activity panel, line input, status bar](docs/screenshots/gui-main.png)

| Full-screen program (whiptail) | Hex view | New board |
| --- | --- | --- |
| ![](docs/screenshots/terminal-whiptail.png) | ![](docs/screenshots/gui-hex.png) | ![](docs/screenshots/gui-new-board.png) |

| Settings (font, size, colors) | Solarized with Ubuntu Mono |
| --- | --- |
| ![](docs/screenshots/gui-settings.png) | ![](docs/screenshots/gui-solarized.png) |

The full requirements are in [docs/SPEC.md](docs/SPEC.md); stages and acceptance criteria in
[docs/PLAN.md](docs/PLAN.md).

## Status

| Phase | Scope | Status |
| --- | --- | --- |
| P1 | Terminal, logging, several boards | done; automated acceptance passed ([benchmarks](docs/benchmarks.md)); hardware checks pending |
| P2 | Background running, tray, single instance, headless | implemented; hardware checks pending |
| P3 | Flashing over USB DFU | on hold |

## Platforms

| Platform | Versions | Package |
| --- | --- | --- |
| Windows | 10 22H2 / 11, x64 | zip (`serial-hub.exe`) |
| Linux | Ubuntu 22.04 or later, x64 (X11 and Wayland) | tar.gz (`serial-hub` + example udev rule) |
| macOS | 13 or later (Apple Silicon and Intel) | zip (`Serial Hub.app`, universal) |

Packages are on the [Releases](https://github.com/WangHanChi/Serial-Hub/releases) page; each
release lists what to do on first run (SmartScreen, macOS quarantine, Linux port permissions).

## Usage

```bash
serial-hub                 # open the GUI
serial-hub --list-ports    # list ports with USB identity, chip family and permission
```

| Option | Effect |
| --- | --- |
| `--minimized` | Start minimized to the tray (Linux has no tray: start in the background; run again to show the window) |
| `--headless` | No window and no tray: open the boards and log them, printing status to stdout; Ctrl+C or SIGTERM quits cleanly |
| `--config <path>` | Use this configuration file |
| `--open <board>` | Open this board at startup (if already running, ask the running instance to open it) |
| `--list-ports` | List serial ports and exit (`--json` for JSON) |

The configuration file is `%APPDATA%\serial-hub\config.json` on Windows,
`~/.config/serial-hub/config.json` on Linux and
`~/Library/Application Support/serial-hub/config.json` on macOS. Logs go to
`Documents/serial-hub-logs` unless changed in Settings → Log.

### Starting it from Win+R (Windows)

Serial Hub needs no installer. Keep `serial-hub.exe` in a fixed folder and add that folder to your
user `Path`; then Win+R, Command Prompt and PowerShell all find it. No admin rights are needed.

1. Create `%LOCALAPPDATA%\Programs\serial-hub` (type it in the File Explorer address bar) and put
   `serial-hub.exe` there.
2. Press Win+R and run `rundll32 sysdm.cpl,EditEnvironmentVariables`. Under "User variables"
   select `Path` → Edit → New, enter `%LOCALAPPDATA%\Programs\serial-hub`, and click OK in each
   window.
3. Press Win+R, type `serial-hub` and press Enter. If it is not found, sign out and in again.

There is one instance per configuration, so `serial-hub` in Win+R also brings back a window hidden
in the tray, and `serial-hub --open board-A` opens that board. To update, replace the exe in the
same folder; the configuration in `%APPDATA%\serial-hub` is kept.

To make only Win+R find it, without changing `Path`, register it under App Paths instead
(PowerShell, for your account only):

```powershell
New-Item "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\serial-hub.exe" -Value "$env:LOCALAPPDATA\Programs\serial-hub\serial-hub.exe" -Force
```

This only tells Win+R where the program is; it does not start it at login.

### Logs

```
[2026-11-29 12:00:01.123] U-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)
[2026-11-29 12:00:05.456] >>> [USER] printenv bootcmd
[2026-11-29 12:00:05.470] bootcmd=run mmcboot
[2026-11-29 12:01:10.002] --- [SYS] port disconnected, waiting to reconnect
```

- One set of files per board per session: `board-A_<time>.log` (text) and `.bin` (raw bytes),
  continued as `_001`, `_002`… past the size limit, deleted after the retention period.
- What you type is collected into one `>>> [USER]` line per command; keys are written as symbols
  (`←`, `⌫`, `<Home>`), Ctrl+C as `^C`; edits in the middle of a line are recorded as the screen
  shows them.
- Open/close, DTR/RTS and break are logged as `>>> [USER] 〔DTR=1 RTS=-〕`.

### Trying it without a board

```bash
scripts/demo/run-demo.sh                 # fake boards with socat (needs socat and python3)
cargo run -p serial-hub -- --config /tmp/serial-hub-demo/config.json
```

board-A is a fake U-Boot (press any key during the countdown, `help` lists commands), board-B is
your local bash, board-C another fake U-Boot.

### Running in the background and starting at login

- **Windows, macOS**: closing the window minimizes it to the tray; ports and logging keep running.
  The tray menu shows the window, the state of each board, and Quit; left-click the icon to show
  the window.
- **Linux**: there is no tray. Closing the window asks whether to quit or keep running in the
  background, and can remember the choice (change it in Settings → General). Run `serial-hub`
  again to bring the window back.
- **One instance per configuration file**: starting it again brings the existing window back (with
  `--open`, asks it to open that board) and exits, so two programs never fight over a port. Use a
  different `--config` to run several.

Serial Hub never registers itself to start at login. To start it at login:

- **Windows**: press Win+R, open `shell:startup`, and create a shortcut there to `serial-hub.exe`
  with `--minimized` added to the target.
- **macOS**: System Settings → General → Login Items, add `Serial Hub.app`.
- **Linux desktop**: create `~/.config/autostart/serial-hub.desktop`:

  ```ini
  [Desktop Entry]
  Type=Application
  Name=Serial Hub
  Exec=/path/to/serial-hub --minimized
  ```

- **Linux without a desktop**: a systemd user service running `--headless`; the SIGTERM from
  `systemctl --user stop` closes ports and finishes the logs:

  ```ini
  # ~/.config/systemd/user/serial-hub.service
  [Unit]
  Description=Serial Hub
  [Service]
  ExecStart=/path/to/serial-hub --headless
  Restart=on-failure
  [Install]
  WantedBy=default.target
  ```

  `systemctl --user enable --now serial-hub`; add `loginctl enable-linger "$USER"` to keep it
  running after logging out.

On Windows, `--headless` and `--list-ports` print to the Command Prompt or PowerShell window they
were started from.

### Corporate machines

Serial Hub is built to pass security review on locked-down machines:

- No network: it never listens on or connects to a network socket. The only inter-process
  channel is the local single-instance pipe (`\\.\pipe\serial-hub-…`, remote clients rejected) on
  Windows or a Unix domain socket in the user's data directory.
- No persistence: no registry Run keys, scheduled tasks or launch agents.
- No installer and no admin rights: one statically linked executable.

Release builds are not code-signed, so Windows SmartScreen shows "Windows protected your PC" on
first run ("More info" → "Run anyway"). If policy blocks unsigned downloads, build it yourself
(see Development).

### Linux port permissions

```bash
sudo usermod -aG dialout "$USER"   # takes effect after logging in again
```

Or install the `99-serial-hub.rules` included in the Linux package (instructions inside).

## Development

Needs stable Rust (see `rust-toolchain.toml`).

```bash
cargo run -p serial-hub         # debug build for everyday work
cargo build --profile dist      # release build with LTO (what CI packages)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
scripts/bench.sh                # throughput and latency (docs/benchmarks.md)
```

System packages for building the GUI on Linux:

```bash
sudo apt install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libgtk-3-dev
```

On Windows, install Rust with the MSVC toolchain (rustup's default) and run
`cargo build --profile dist`; the executable is `target\dist\serial-hub.exe`.

### Layout

```
crates/
  hub-core/     everything without a GUI: configuration, enumeration, board engine, logging, single instance
  serial-hub/   GUI, terminal widget, executable entry point
docs/           specification, plan and acceptance criteria, benchmarks
packaging/      extra files for the release packages
scripts/        packaging (shared by CI and local builds), demo, benchmarks
.github/        CI: linux.yml, windows.yml, macos.yml
```

### CI and releases

Each workflow runs the format check, Clippy, tests and a release build on its native runner:

| Workflow | Runner | Output |
| --- | --- | --- |
| `linux.yml` | `ubuntu-22.04` | `serial-hub-<version>-linux-x64.tar.gz` |
| `windows.yml` | `windows-latest` (MSVC) | `serial-hub-<version>-windows-x64.zip` |
| `macos.yml` | `macos-latest` | `serial-hub-<version>-macos-universal.zip` |

Pushing a `v*` tag makes the three workflows upload their packages to one GitHub Release through
`scripts/release.sh`; the notes are the version's section of `CHANGELOG.md` plus installation
notes, and versions before 1.0 are marked as pre-releases.

To release:

1. Move the `Unreleased` entries of `CHANGELOG.md` to a new `## [X.Y.Z] - date` section, set
   `version` in `Cargo.toml` to `X.Y.Z`, and merge.
2. Check the notes locally with `scripts/release.sh --notes vX.Y.Z` (it fails if the tag and
   `Cargo.toml` disagree).
3. On the merged main: `git tag vX.Y.Z && git push origin vX.Y.Z`.

## License

[MIT](LICENSE)
