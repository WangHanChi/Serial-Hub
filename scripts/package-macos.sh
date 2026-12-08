#!/usr/bin/env bash
# Packages the macOS release (spec §12): lipo both architectures, build Serial Hub.app, ad-hoc
# sign, zip.
# Run cargo build --profile dist --target aarch64-apple-darwin and x86_64-apple-darwin first.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
version="$("$root/scripts/version.sh")"
name="serial-hub-${version}-macos-universal"
work="$root/dist/$name"
app="$work/Serial Hub.app"

rm -rf "$work" "$root/dist/$name.zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/serial-hub" \
  "$root/target/aarch64-apple-darwin/dist/serial-hub" \
  "$root/target/x86_64-apple-darwin/dist/serial-hub"
sed "s/__VERSION__/${version}/g" "$root/packaging/macos/Info.plist" > "$app/Contents/Info.plist"
cp "$root/README.md" "$root/LICENSE" "$work/"
# Apple Silicon needs at least an ad-hoc signature to run
codesign -s - --force --deep "$app"
lipo -info "$app/Contents/MacOS/serial-hub"
(cd "$root/dist" && ditto -c -k --keepParent "$name" "$name.zip")
rm -rf "$work"
echo "$root/dist/$name.zip"
