#!/usr/bin/env bash
# install.sh — install the Worst Day Ever MCP server for any MCP client.
#
# Downloads a prebuilt binary, so no Rust toolchain is required, then hands off
# to bin/mcp-config.sh to configure whichever client(s) you name.
#
#   curl -fsSL https://raw.githubusercontent.com/branben/wde-mcp-server/main/install.sh | bash
#   ./install.sh --client claude-desktop --roots ~/dev/my-project
#
# Environment:
#   WDE_VERSION      release version, or "latest" (default: latest)
#   WDE_BASE_URL     override the release base URL (used by the test suite)
#   WDE_INSTALL_DIR  install root (default: ~/.local/share/wde-mcp-server)

set -euo pipefail

REPO="branben/wde-mcp-server"

VERSION="${WDE_VERSION:-latest}"
DIR="${WDE_INSTALL_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/wde-mcp-server}"
ROOTS=""
CLIENTS=()
PRINT_ONLY=0
NO_INSTALL=0
FROM_TARBALL=""

usage() {
  cat <<'EOF'
install.sh — install the Worst Day Ever MCP server (prebuilt, no Rust needed)

usage: install.sh [options]

  --client <name>    configure this MCP client (repeatable). Names come from
                     `mcp-config.sh list` — e.g. claude-desktop, cursor, zed,
                     opencode, codex, vscode, windsurf, claude-code
  --roots <path>     confine assessments to this directory (default: $PWD).
                     The HTTP transport is reachable by any local process, so
                     this is the safety boundary — set it to your project.
  --version <v>      release version to install (default: latest)
  --dir <path>       install root (default: ~/.local/share/wde-mcp-server)
  --print-only       show the config for --client instead of writing it
  --no-install       skip download; use an already-populated --dir
  --from-tarball <f> install from a local tarball instead of downloading
  -h, --help         this message

Examples:
  install.sh --client claude-desktop --roots ~/dev/my-project
  install.sh --client cursor --client zed --roots ~/dev/my-project
  install.sh --print-only --client opencode --roots ~/dev/my-project
  install.sh                                  # install binaries, print next steps
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --client) CLIENTS+=("${2:-}"); shift 2 ;;
    --roots) ROOTS="${2:-}"; shift 2 ;;
    --version) VERSION="${2:-}"; shift 2 ;;
    --dir) DIR="${2:-}"; shift 2 ;;
    --print-only) PRINT_ONLY=1; shift ;;
    --no-install) NO_INSTALL=1; shift ;;
    --from-tarball) FROM_TARBALL="${2:-}"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "install: unknown argument '$1'" >&2; usage >&2; exit 2 ;;
  esac
done

ROOTS="${ROOTS:-$PWD}"

detect_target() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Darwin)
      case "$arch" in
        arm64 | aarch64) echo aarch64-apple-darwin ;;
        x86_64) echo x86_64-apple-darwin ;;
        *) return 1 ;;
      esac
      ;;
    Linux)
      case "$arch" in
        x86_64 | amd64) echo x86_64-unknown-linux-gnu ;;
        aarch64 | arm64) echo aarch64-unknown-linux-gnu ;;
        *) return 1 ;;
      esac
      ;;
    *) return 1 ;;
  esac
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$@"
  else
    shasum -a 256 "$@"
  fi
}

verify_checksum() {
  local file="$1" sums="$2"
  local expected actual
  expected="$(awk '{print $1}' "$sums" | head -1)"
  actual="$(sha256 "$file" | awk '{print $1}')"
  if [[ "$expected" != "$actual" ]]; then
    echo "install: checksum mismatch" >&2
    echo "  expected $expected" >&2
    echo "  actual   $actual" >&2
    exit 1
  fi
  echo "install: checksum verified (${actual:0:12}…)"
}

fetch() {
  local url="$1" dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$url" -o "$dest"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$dest" "$url"
  else
    echo "install: need curl or wget to download" >&2
    exit 1
  fi
}

if [[ "$NO_INSTALL" -eq 0 ]]; then
  if ! TARGET="${WDE_TARGET:-$(detect_target)}"; then
    echo "install: unsupported platform $(uname -s)/$(uname -m)." >&2
    echo "         Build from source instead: cargo build --release --bins" >&2
    exit 1
  fi

  ASSET="wde-mcp-server-${VERSION}-${TARGET}.tar.gz"

  if [[ -n "$FROM_TARBALL" ]]; then
    TARBALL="$FROM_TARBALL"
    [[ -f "$TARBALL" ]] || {
      echo "install: no such tarball: $TARBALL" >&2
      exit 1
    }
  else
    if [[ -n "${WDE_BASE_URL:-}" ]]; then
      URL="${WDE_BASE_URL%/}/$ASSET"
    elif [[ "$VERSION" == "latest" ]]; then
      URL="https://github.com/$REPO/releases/latest/download/$ASSET"
    else
      URL="https://github.com/$REPO/releases/download/v$VERSION/$ASSET"
    fi
    TMP="$(mktemp -d)"
    trap 'rm -rf "$TMP"' EXIT
    TARBALL="$TMP/$ASSET"
    echo "install: downloading $URL"
    fetch "$URL" "$TARBALL"
    if fetch "$URL.sha256" "$TARBALL.sha256" 2>/dev/null; then
      verify_checksum "$TARBALL" "$TARBALL.sha256"
    else
      echo "install: no checksum published for this asset — skipping verification" >&2
    fi
  fi

  mkdir -p "$DIR"
  tar -xzf "$TARBALL" -C "$DIR" --strip-components=1
  chmod +x "$DIR/bin/wde-mcp-stdio" "$DIR/bin/wde-mcp-http" "$DIR/bin/mcp-config.sh"
  echo "install: installed to $DIR"
fi

STDIO="$DIR/bin/wde-mcp-stdio"
SKILLS="$DIR/skills"
CONFIG="$DIR/bin/mcp-config.sh"

if [[ ! -x "$STDIO" ]]; then
  echo "install: $STDIO is missing or not executable" >&2
  echo "         (expected a populated --dir; drop --no-install to download)" >&2
  exit 1
fi

# `--print-only` with no --client means "show me every client's config". Without
# this, the flag is silently ignored and the user gets the generic next-steps
# block instead of what they asked for.
if [[ "$PRINT_ONLY" -eq 1 && "${#CLIENTS[@]}" -eq 0 ]]; then
  while IFS= read -r c; do
    CLIENTS+=("$c")
  done < <("$CONFIG" list)
fi

if [[ "${#CLIENTS[@]}" -eq 0 ]]; then
  cat <<EOF

Installed. Next step — configure your client:

  $DIR/install.sh --no-install --client <client> --roots $ROOTS

To see the config before writing it:

  $DIR/install.sh --no-install --print-only --client <client> --roots $ROOTS

Clients: $("$CONFIG" list | tr '\n' ' ')
Assessments are confined to: $ROOTS
EOF
  exit 0
fi

for c in "${CLIENTS[@]}"; do
  if [[ "$PRINT_ONLY" -eq 1 ]]; then
    echo "--- $c ---"
    "$CONFIG" emit "$c" --bin "$STDIO" --skills "$SKILLS" --roots "$ROOTS"
  else
    written="$("$CONFIG" write "$c" --bin "$STDIO" --skills "$SKILLS" --roots "$ROOTS")"
    echo "configured $c -> $written"
  fi
done
