#!/usr/bin/env bash
# Demo setup: creates fake boards with socat and writes a configuration file; no hardware needed.
#
#   board-A: scripts/demo/fake_uboot.py (U-Boot → Linux)
#   board-B: a local bash (for full-screen programs such as vi and top; note this is a real shell)
#   board-C: another fake U-Boot (several boards at once)
#
# Usage: scripts/demo/run-demo.sh [dir]          (default ${TMPDIR:-/tmp}/serial-hub-demo)
# Then in another terminal: cargo run -p serial-hub -- --config <dir>/config.json
# FAKE_BOOTDELAY sets the U-Boot countdown in seconds (default 3). Ctrl+C stops the fake boards.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
dir="${1:-${TMPDIR:-/tmp}/serial-hub-demo}"
command -v socat >/dev/null || { echo "socat is required (sudo apt install socat or brew install socat)"; exit 1; }
mkdir -p "$dir"

pids=()
# Stop the programs under socat first (they run in their own session and do not exit with
# socat), then socat itself
cleanup() {
  for p in "${pids[@]}"; do pkill -TERM -P "$p" 2>/dev/null || true; done
  kill "${pids[@]}" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

socat pty,link="$dir/ttyBOARD-A",raw,echo=0 \
  EXEC:"python3 -u $here/fake_uboot.py",pty,raw,echo=0,setsid &
pids+=($!)
socat pty,link="$dir/ttyBOARD-B",raw,echo=0 \
  EXEC:"env TERM=xterm-256color PS1='root@demo# ' bash --noprofile --norc -i",pty,stderr,setsid,sigint,sane,ctty &
pids+=($!)
socat pty,link="$dir/ttyBOARD-C",raw,echo=0 \
  EXEC:"python3 -u $here/fake_uboot.py",pty,raw,echo=0,setsid &
pids+=($!)

cat > "$dir/config.json" <<JSON
{
  "log": { "dir": "$dir/logs" },
  "boards": [
    { "name": "board-A", "identity": { "kind": "port_name", "port": "$dir/ttyBOARD-A" } },
    { "name": "board-B", "identity": { "kind": "port_name", "port": "$dir/ttyBOARD-B" } },
    { "name": "board-C", "identity": { "kind": "port_name", "port": "$dir/ttyBOARD-C" } }
  ]
}
JSON

echo "Fake boards running:"
echo "  board-A (fake U-Boot): $dir/ttyBOARD-A"
echo "  board-B (bash):        $dir/ttyBOARD-B"
echo "  board-C (fake U-Boot): $dir/ttyBOARD-C"
echo "Configuration: $dir/config.json"
echo "Run: cargo run -p serial-hub -- --config $dir/config.json"
wait
