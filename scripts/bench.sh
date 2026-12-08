#!/usr/bin/env bash
# Throughput and latency measurements of spec §11 (results are recorded in docs/benchmarks.md).
#
# Usage: scripts/bench.sh [seconds]     (duration of the throughput test, default 30)
#
# Builds in release mode and runs one test at a time so they do not compete for CPU. Uses pty
# virtual ports, so it runs only on Linux and macOS. For CI-like (debug) numbers set PROFILE=debug.
set -euo pipefail
cd "$(dirname "$0")/.."
secs="${1:-30}"
# macOS's bash 3.2 cannot expand an empty array under set -u, so use a string
release=--release
[[ "${PROFILE:-release}" == debug ]] && release=

run() {
  # The tests print their measurements with eprintln, visible only with --nocapture; keep just
  # the result lines
  SERIAL_HUB_SOAK_SECS="$secs" cargo test -q $release "$@" -- --exact --nocapture --test-threads=1 2>&1 \
    | grep -E '^(throughput|write latency|data to screen)|panicked|FAILED' || true
}

echo "== $(uname -sm), $(rustc -V), ${PROFILE:-release} build"
run -p hub-core --test board_engine three_boards_at_3mbaud_lose_nothing
run -p hub-core --test board_engine write_latency_p99_under_10ms
run -p serial-hub --bin serial-hub app::tests::data_reaches_the_screen_within_50ms
