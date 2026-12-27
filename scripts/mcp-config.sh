#!/usr/bin/env bash
# mcp-config.sh — agent-agnostic MCP client configuration for wde-mcp-server.
#
# Every supported client gets the same server entry in the shape THAT CLIENT
# documents. The shapes are not interchangeable: Zed uses `context_servers`,
# OpenCode uses `mcp.servers` with an array `command` and an `environment`
# (not `env`) key, Codex CLI uses TOML, and the Inspector is a command line
# rather than a config file.
#
# Usage:
#   mcp-config.sh list
#   mcp-config.sh path <client>
#   mcp-config.sh emit <client> --bin <B> --skills <S> [--roots <R>]
#   mcp-config.sh write <client> --bin <B> --skills <S> [--roots <R>]
#
# `write` merges into the client's config file without disturbing other
# servers, and is idempotent. Clients whose configuration must go through
# their own CLI (Hermes) or which take a command line (Inspector) are
# emit-only by design.

set -euo pipefail

SERVER_NAME="worst-day-ever"
CLIENTS=(
  claude-desktop
  claude-code
  cursor
  windsurf
  vscode
  copilot-cli
  codex
  zed
  opencode
  inspector
  hermes
)

die() {
  printf 'mcp-config: %s\n' "$1" >&2
  exit 2
}

is_client() {
  local c
  for c in "${CLIENTS[@]}"; do
    [[ "$c" == "$1" ]] && return 0
  done
  return 1
}

# Absolute path of the config file for a client (empty for command-line clients).
config_path() {
  case "$1" in
    claude-desktop)
      case "$(uname -s)" in
        Darwin) printf '%s' "$HOME/Library/Application Support/Claude/claude_desktop_config.json" ;;
        Linux) printf '%s' "${XDG_CONFIG_HOME:-$HOME/.config}/Claude/claude_desktop_config.json" ;;
        *) printf '%s' "${APPDATA:-$HOME/AppData/Roaming}/Claude/claude_desktop_config.json" ;;
      esac
      ;;
    claude-code) printf '%s' "$PWD/.mcp.json" ;;
    cursor) printf '%s' "$HOME/.cursor/mcp.json" ;;
    windsurf) printf '%s' "$HOME/.codeium/windsurf/mcp_config.json" ;;
    vscode) printf '%s' "$HOME/.copilot/mcp-config.json" ;;
    copilot-cli) printf '%s' "$HOME/.copilot/mcp-config.json" ;;
    codex) printf '%s' "$HOME/.codex/config.toml" ;;
    zed) printf '%s' "${XDG_CONFIG_HOME:-$HOME/.config}/zed/settings.json" ;;
    opencode) printf '%s' "$PWD/opencode.json" ;;
    hermes) printf '%s' "$HOME/.hermes/config.yaml" ;;
    *) printf '' ;;
  esac
}

# The JSON server entry for a client, in that client's documented shape.
server_entry_json() {
  local client="$1" bin="$2" skills="$3" roots="$4"
  case "$client" in
    # The portable `mcpServers` shape carries an explicit transport type.
    vscode | copilot-cli)
      jq -n --arg b "$bin" --arg s "$skills" --arg r "$roots" \
        '{type:"stdio", command:$b, args:[$s], env:{WDE_ALLOWED_ROOTS:$r}}'
      ;;
    # Zed: context_servers, no type field, `env` object.
    zed)
      jq -n --arg b "$bin" --arg s "$skills" --arg r "$roots" \
        '{command:$b, args:[$s], env:{WDE_ALLOWED_ROOTS:$r}}'
      ;;
    # OpenCode: `mcp.servers`, type "local", array command, `environment` key.
    opencode)
      jq -n --arg b "$bin" --arg s "$skills" --arg r "$roots" \
        '{type:"local", command:[$b,$s], environment:{WDE_ALLOWED_ROOTS:$r}}'
      ;;
    # Claude Desktop / Claude Code / Cursor / Windsurf: command + args + env.
    *)
      jq -n --arg b "$bin" --arg s "$skills" --arg r "$roots" \
        '{command:$b, args:[$s], env:{WDE_ALLOWED_ROOTS:$r}}'
      ;;
  esac
}

# Where the entry goes inside the client's config document, expressed as a
# JSON path array so jq's setpath can nest it correctly.
entry_slot() {
  case "$1" in
    zed) printf '%s' '["context_servers"]' ;;
    opencode) printf '%s' '["mcp","servers"]' ;;
    *) printf '%s' '["mcpServers"]' ;;
  esac
}

emit_codex() {
  local bin="$1" skills="$2" roots="$3"
  cat <<EOF
[mcp_servers.$SERVER_NAME]
command = "$bin"
args = ["$skills"]
env = { WDE_ALLOWED_ROOTS = "$roots" }
EOF
}

emit_inspector() {
  local bin="$1" skills="$2" roots="$3"
  cat <<EOF
npx -y @modelcontextprotocol/inspector \\
  --env WDE_ALLOWED_ROOTS="$roots" \\
  "$bin" "$skills"
EOF
}

emit_hermes() {
  local bin="$1" skills="$2" roots="$3"
  cat <<EOF
# Hermes installs MCP servers through its own CLI — do not hand-edit
# config.yaml. Add --profile <name> to target a profile other than the default.
hermes mcp add $SERVER_NAME \\
  --command "$bin" \\
  --args "$skills" \\
  --env WDE_ALLOWED_ROOTS="$roots"
EOF
}

# Merge a JSON entry into a config document without disturbing other servers.
merge_json() {
  local file="$1" slot="$2" entry="$3"
  local tmp
  tmp="$(mktemp)"
  if [[ -f "$file" ]]; then
    if ! jq -e . "$file" >/dev/null 2>&1; then
      rm -f "$tmp"
      die "$file exists but is not valid JSON — refusing to overwrite it"
    fi
    jq --argjson e "$entry" --arg n "$SERVER_NAME" --argjson p "$slot" \
      'setpath($p; ((getpath($p) // {}) + {($n): $e}))' "$file" >"$tmp"
  else
    jq -n --argjson e "$entry" --arg n "$SERVER_NAME" --argjson p "$slot" \
      'setpath($p; {($n): $e})' >"$tmp"
  fi
  mkdir -p "$(dirname "$file")"
  mv -f "$tmp" "$file"
}

# Replace one TOML table (by its exact header) and append it if absent.
toml_splice() {
  local file="$1" header="$2" block="$3"
  mkdir -p "$(dirname "$file")"
  python3 - "$file" "$header" "$block" <<'PY'
import sys

path, header, block = sys.argv[1], sys.argv[2], sys.argv[3]
try:
    text = open(path).read()
except FileNotFoundError:
    text = ""

lines = text.splitlines()
out, skipping = [], False
for line in lines:
    if line.strip() == header:
        skipping = True
        continue
    if skipping:
        if line.lstrip().startswith("["):
            skipping = False
        else:
            continue
    out.append(line)

body = "\n".join(out).rstrip("\n")
new = (body + "\n\n" if body else "") + block.strip("\n") + "\n"
open(path, "w").write(new)
PY
}

cmd="${1:-}"
case "$cmd" in
  list)
    printf '%s\n' "${CLIENTS[@]}"
    exit 0
    ;;
  path)
    client="${2:-}"
    is_client "$client" || die "unknown client '$client' (try: list)"
    config_path "$client"
    exit 0
    ;;
  emit | write)
    client="${2:-}"
    is_client "$client" || die "unknown client '$client' (try: list)"
    shift 2
    bin="" skills="" roots=""
    while [[ $# -gt 0 ]]; do
      case "$1" in
        --bin) bin="${2:-}"; shift 2 ;;
        --skills) skills="${2:-}"; shift 2 ;;
        --roots) roots="${2:-}"; shift 2 ;;
        *) die "unknown argument '$1'" ;;
      esac
    done
    [[ -n "$bin" ]] || die "--bin is required"
    [[ -n "$skills" ]] || die "--skills is required"
    roots="${roots:-$PWD}"

    if [[ "$cmd" == "emit" ]]; then
      case "$client" in
        codex) emit_codex "$bin" "$skills" "$roots" ;;
        inspector) emit_inspector "$bin" "$skills" "$roots" ;;
        hermes) emit_hermes "$bin" "$skills" "$roots" ;;
        *)
          entry="$(server_entry_json "$client" "$bin" "$skills" "$roots")"
          slot="$(entry_slot "$client")"
          jq -n --argjson e "$entry" --arg n "$SERVER_NAME" --argjson p "$slot" \
            'setpath($p; {($n): $e})'
          ;;
      esac
      exit 0
    fi

    # write
    file="$(config_path "$client")"
    case "$client" in
      codex)
        toml_splice "$file" "[mcp_servers.$SERVER_NAME]" \
          "$(emit_codex "$bin" "$skills" "$roots")"
        ;;
      inspector | hermes)
        die "'$client' is command-line only — use 'emit $client' and follow it"
        ;;
      *)
        entry="$(server_entry_json "$client" "$bin" "$skills" "$roots")"
        merge_json "$file" "$(entry_slot "$client")" "$entry"
        ;;
    esac
    printf '%s\n' "$file"
    exit 0
    ;;
  *)
    die "usage: mcp-config.sh {list|path|emit|write} ..."
    ;;
esac
