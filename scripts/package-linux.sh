#!/usr/bin/env bash
# Packages the Linux release (spec §12): serial-hub, the example udev rule, README.
# Usage: scripts/package-linux.sh [target]; run cargo build --profile dist --target <target> first.
set -euo pipefail
target="${1:-x86_64-unknown-linux-gnu}"
root="$(cd "$(dirname "$0")/.." && pwd)"
version="$("$root/scripts/version.sh")"
name="serial-hub-${version}-linux-x64"
stage="$root/dist/$name"

rm -rf "$stage" "$root/dist/$name.tar.gz"
mkdir -p "$stage"
install -m 755 "$root/target/$target/dist/serial-hub" "$stage/serial-hub"
install -m 644 "$root/packaging/linux/99-serial-hub.rules" "$stage/"
install -m 644 "$root/README.md" "$root/LICENSE" "$stage/"
(cd "$root/dist" && tar czf "$name.tar.gz" "$name")
rm -rf "$stage"
echo "$root/dist/$name.tar.gz"
