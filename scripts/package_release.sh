#!/usr/bin/env bash
# package_release.sh — build a distributable tarball + checksum for one target.
#
# The layout install.sh expects:
#   bin/wde-mcp-stdio, bin/wde-mcp-http, bin/mcp-config.sh, skills/, LICENSE, README.md
#
# Usage: package_release.sh <version> <target> [--bin-dir DIR] [--out DIR]
#
# This is the same script the release workflow runs, so the artifact you test
# locally is byte-identical in shape to the published one.

set -euo pipefail

[[ $# -ge 2 ]] || {
  echo "usage: package_release.sh <version> <target> [--bin-dir DIR] [--out DIR]" >&2
  exit 2
}

VERSION="$1"
TARGET="$2"
shift 2

BIN_DIR="target/${TARGET}/release"
OUT="dist"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin-dir) BIN_DIR="${2:-}"; shift 2 ;;
    --out) OUT="${2:-}"; shift 2 ;;
    *) echo "package_release: unknown argument '$1'" >&2; exit 2 ;;
  esac
done

[[ -d skills/worst-day-ever ]] || {
  echo "package_release: run from the repository root (skills/worst-day-ever not found)" >&2
  exit 1
}

NAME="wde-mcp-server-${VERSION}-${TARGET}"
STAGE_ROOT="$(mktemp -d)"
STAGE="$STAGE_ROOT/$NAME"
trap 'rm -rf "$STAGE_ROOT"' EXIT

mkdir -p "$STAGE/bin" "$STAGE/skills"

for b in wde-mcp-stdio wde-mcp-http; do
  if [[ ! -f "$BIN_DIR/$b" ]]; then
    echo "package_release: missing binary $BIN_DIR/$b" >&2
    exit 1
  fi
  cp -f "$BIN_DIR/$b" "$STAGE/bin/$b"
  chmod +x "$STAGE/bin/$b"
done

cp -f scripts/mcp-config.sh "$STAGE/bin/mcp-config.sh"
chmod +x "$STAGE/bin/mcp-config.sh"
cp -rf skills/worst-day-ever "$STAGE/skills/"
cp -f LICENSE "$STAGE/LICENSE"
cp -f README.md "$STAGE/README.md"
# Ship the onboarding doc. The README links to it, and a link that dangles for
# everyone who installed from a tarball is worse than no link at all.
cp -rf docs "$STAGE/docs"

mkdir -p "$OUT"
tar -czf "$OUT/$NAME.tar.gz" -C "$STAGE_ROOT" "$NAME"

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$@"
  else
    shasum -a 256 "$@"
  fi
}

( cd "$OUT" && sha256 "$NAME.tar.gz" >"$NAME.tar.gz.sha256" )

printf '%s/%s.tar.gz\n' "$OUT" "$NAME"
