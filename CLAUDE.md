# Serial Hub

A cross-platform serial terminal for embedded boards, in Rust (GUI, logging, several boards,
background running; USB DFU planned).

- Requirements: `docs/SPEC.md` (cite sections, e.g. §7)
- Stages and acceptance criteria: `docs/PLAN.md`; decisions on gaps in the spec are in its
  section 1 (D3, D6…). Check that table before changing behavior.

## Commands

```bash
source ~/.cargo/env            # if Rust is installed in the user's home
cargo build
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo check --target x86_64-pc-windows-gnu   # check Windows-only code locally
cargo build --profile dist                    # release build (LTO); `--release` skips LTO for fast rebuilds
scripts/bench.sh [seconds]                    # spec §11 throughput and latency (release, pty); results in docs/benchmarks.md
scripts/demo/run-demo.sh <dir>                # socat fake boards (2× fake U-Boot, bash); writes <dir>/config.json
```

The GUI can take screenshots automatically with hidden options: `--screenshot <png>
--screenshot-tab <board> --screenshot-type <line> (repeatable) --screenshot-ui
ports|new-board|edit-board|hex|settings|settings-log`. A window pops up on the desktop for a few
seconds; tell the user before taking screenshots.

## Conventions

- Everything in the repository is English: UI text, log messages, error messages, comments, docs,
  commit messages and pull requests. The only exception is `README_zhTW.md`, the Traditional
  Chinese README; keep it in sync with `README.md`. Test data may contain CJK on purpose.
- No network services and no persistence (D24): never add listening or outgoing network sockets,
  registry Run keys, scheduled tasks or launch agents. Inter-process communication stays on the
  local single-instance channel (D21).
- egui treats Enter/Space as a "click" on the focused widget, and `request_focus()` interrupts the
  input method: do not request focus when already focused; single-line TextEdits use
  `return_key(None)` and handle Enter themselves.
- `hub-core` must not depend on the GUI; logic that can be tested without a display belongs there.
- Tests use pty virtual ports (the `testkit` feature of `hub-core`); automated tests never open
  real ports.
- When running the real executable (manual or automated), set `SERIAL_HUB_DATA_DIR` to a temp
  folder (single-instance lock and diagnostic log go there). Single instance is keyed by the
  configuration path, so a different `--config` is not blocked by an instance the user is running.
  Wayland cannot click the close button from outside; test Linux "keep running in the background"
  with the hidden option `--dev-hide-after-ms <ms>`.
- After killing serial-hub with a signal, the demo ptys keep their exclusive flag (`Device or
  resource busy` on reopen); restart `run-demo.sh`. Kill processes you started by PID, never with
  `pkill -f` or `pgrep -x serial-hub` (that may hit the user's own instance or your shell).
- When acceptance criteria change, update `docs/PLAN.md`; finished features go into the
  `Unreleased` section of `CHANGELOG.md`.
- Releases: see "CI and releases" in the README: a version section in `CHANGELOG.md`, the same
  version in `Cargo.toml`, checked with `scripts/release.sh --notes vX.Y.Z`. Pushing a tag
  creates a GitHub Release; always ask the user before pushing one.
