#!/usr/bin/env bash
# Uploads release packages to the GitHub Release of a tag (called once by the release job of each
# of the three platform workflows).
#
# Usage: scripts/release.sh <tag> <files...>     needs GH_TOKEN and GH_REPO
#        scripts/release.sh --notes <tag>        only prints the release notes, to check locally
#                                                before pushing a tag
#
# - The tag's version must match Cargo.toml (`serial-hub --version` prints the Cargo.toml version).
# - The notes are the version's section of CHANGELOG.md followed by installation notes.
# - Versions before 1.0 and versions with a pre-release suffix (such as 0.2.0-rc.1) are marked as
#   pre-releases.
# - The three platforms may call this at the same time: if the release exists, just upload; if
#   two create it at once, GitHub lets only one succeed and the other uploads to that release.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"

notes() {
  local ver="$1" section
  section="$(awk -v head="## [$ver]" '
    /^## \[/ { if (found) exit; if (index($0, head) == 1) { found = 1; next } }
    found { print }
  ' "$root/CHANGELOG.md" | sed '/./,$!d')"
  if [[ -z "${section//[[:space:]]/}" ]]; then
    echo "CHANGELOG.md has no \"## [$ver]\" section; rename \"Unreleased\" to this version first" >&2
    return 1
  fi
  printf '%s\n\n' "$section"
  cat <<'EOF'
## Installation

| Platform | File | First run |
| --- | --- | --- |
| Windows 10 22H2 / 11 x64 | `*-windows-x64.zip` | Unzip and run `serial-hub.exe`. It is not code-signed, so SmartScreen warns: click "More info" → "Run anyway". |
| Ubuntu 22.04 or later, x64 | `*-linux-x64.tar.gz` | Extract and run `./serial-hub`. Opening ports needs the `dialout` group (`sudo usermod -aG dialout "$USER"`, then log in again) or the included `99-serial-hub.rules`. |
| macOS 13 or later | `*-macos-universal.zip` | Not notarized by Apple: after unzipping, run `xattr -dr com.apple.quarantine "Serial Hub.app"` before opening it. |

See the README for usage.
EOF
}

version_of() {
  local tag="$1"
  [[ "$tag" == v* ]] || { echo "the tag must start with v: $tag" >&2; return 1; }
  local ver="${tag#v}" cargo_ver
  cargo_ver="$(grep -m1 '^version' "$root/Cargo.toml" | cut -d'"' -f2)"
  if [[ "$ver" != "$cargo_ver" ]]; then
    echo "tag $tag does not match the Cargo.toml version $cargo_ver" >&2
    return 1
  fi
  echo "$ver"
}

if [[ "${1:-}" == --notes ]]; then
  ver="$(version_of "${2:?usage: scripts/release.sh --notes <tag>}")"
  notes "$ver"
  exit 0
fi

tag="${1:?usage: scripts/release.sh <tag> <files...>}"
shift
(($# > 0)) || { echo "no files to upload" >&2; exit 1; }
ver="$(version_of "$tag")"
notes_file="$(mktemp)"
trap 'rm -f "$notes_file"' EXIT
notes "$ver" >"$notes_file"

create=(--verify-tag --title "Serial Hub $tag" --notes-file "$notes_file")
if [[ "$ver" == 0.* || "$ver" == *-* ]]; then
  create+=(--prerelease)
fi
if ! gh release view "$tag" >/dev/null 2>&1; then
  # If creating fails, check again: another platform may have just created it
  gh release create "$tag" "${create[@]}" || gh release view "$tag" >/dev/null
fi
gh release upload "$tag" "$@" --clobber
