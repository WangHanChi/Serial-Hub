#!/usr/bin/env bash
# Prints the release version string: the tag (without v) for tag builds, otherwise the Cargo
# version plus the commit.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
if [[ "${GITHUB_REF_TYPE:-}" == "tag" && "${GITHUB_REF_NAME:-}" == v* ]]; then
  echo "${GITHUB_REF_NAME#v}"
  exit 0
fi
ver="$(grep -m1 '^version' "$root/Cargo.toml" | cut -d'"' -f2)"
sha="$(git -C "$root" rev-parse --short HEAD 2>/dev/null || echo local)"
echo "${ver}-dev.${sha}"
