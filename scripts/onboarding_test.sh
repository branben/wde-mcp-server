#!/usr/bin/env bash
# Contract test for scripts/mcp-config.sh — the agent-agnostic config generator.
#
# The contract: for ANY supported MCP client, the generator must emit a
# configuration that names the installed binary, passes the skills root, and
# confines the tool with WDE_ALLOWED_ROOTS.
#
# Run: bash scripts/onboarding_test.sh
# Exits non-zero on the first failing assertion.

set -uo pipefail

# Resolve these BEFORE any cd. The suite changes directory into a sandbox (see
# below), so anything derived from the cwd at use-time silently resolves wrong —
# which is exactly how REPO_ROOT once became empty and made a whole section skip.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
SCRIPT="$SCRIPT_DIR/mcp-config.sh"
FAILURES=0
CHECKS=0

pass() { CHECKS=$((CHECKS + 1)); printf 'PASS %s\n' "$1"; }
fail() {
  CHECKS=$((CHECKS + 1))
  FAILURES=$((FAILURES + 1))
  printf 'FAIL %s\n' "$1"
}

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# A fake HOME so every config path resolves inside the sandbox.
export HOME="$TMP/home"
mkdir -p "$HOME"

BIN="$TMP/bin/wde-mcp-stdio"
SKILLS="$TMP/share/wde-mcp-server/skills"
ROOTS="$TMP/project"
mkdir -p "$BIN" "$SKILLS" "$ROOTS"

# Two clients (Claude Code, OpenCode) resolve their config relative to $PWD
# rather than $HOME. Without this the suite writes .mcp.json and opencode.json
# into whatever directory it was launched from — clobbering a real one if the
# user has it. Run from a sandbox cwd instead.
SANDBOX_CWD="$TMP/cwd"
mkdir -p "$SANDBOX_CWD"
cd "$SANDBOX_CWD" || exit 1

# ---------------------------------------------------------------------------
# 1. `list` must name every client we claim to support.
# ---------------------------------------------------------------------------
if [[ ! -x "$SCRIPT" ]]; then
  fail "mcp-config.sh exists and is executable"
  printf '\n%d checks, %d failed\n' "$CHECKS" "$FAILURES"
  exit 1
fi
pass "mcp-config.sh exists and is executable"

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

LISTED="$("$SCRIPT" list)"
for c in "${CLIENTS[@]}"; do
  if printf '%s\n' "$LISTED" | grep -qx "$c"; then
    pass "list includes $c"
  else
    fail "list includes $c"
  fi
done

# ---------------------------------------------------------------------------
# 2. `path` must return an absolute path for every file-backed client.
# ---------------------------------------------------------------------------
for c in "${CLIENTS[@]}"; do
  if [[ "$c" == "inspector" ]]; then continue; fi
  p="$("$SCRIPT" path "$c" 2>/dev/null)"
  if [[ -n "$p" && "$p" == /* ]]; then
    pass "path $c is absolute ($p)"
  else
    fail "path $c is absolute (got '$p')"
  fi
done

# ---------------------------------------------------------------------------
# 3. `emit` must produce valid, complete configuration for each client.
# ---------------------------------------------------------------------------
# JSON-backed clients: the portable `mcpServers` shape.
JSON_MCPSERVERS=(claude-desktop claude-code cursor windsurf vscode copilot-cli)
for c in "${JSON_MCPSERVERS[@]}"; do
  out="$("$SCRIPT" emit "$c" --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" 2>&1)"
  if printf '%s' "$out" | jq -e . >/dev/null 2>&1; then
    pass "emit $c is valid JSON"
  else
    fail "emit $c is valid JSON (got: $out)"
    continue
  fi
  if printf '%s' "$out" | jq -e --arg b "$BIN" --arg s "$SKILLS" \
    '.mcpServers["worst-day-ever"].command == $b' >/dev/null 2>&1; then
    pass "emit $c names the binary"
  else
    fail "emit $c names the binary"
  fi
  if printf '%s' "$out" | jq -e --arg s "$SKILLS" \
    '.mcpServers["worst-day-ever"].args | index($s) != null' >/dev/null 2>&1; then
    pass "emit $c passes the skills root"
  else
    fail "emit $c passes the skills root"
  fi
  if printf '%s' "$out" | jq -e --arg r "$ROOTS" \
    '.mcpServers["worst-day-ever"].env.WDE_ALLOWED_ROOTS == $r' >/dev/null 2>&1; then
    pass "emit $c confines the tool with WDE_ALLOWED_ROOTS"
  else
    fail "emit $c confines the tool with WDE_ALLOWED_ROOTS"
  fi
done

# Zed uses `context_servers`; OpenCode uses `mcp.servers` — different shapes.
zed_out="$("$SCRIPT" emit zed --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" 2>&1)"
if printf '%s' "$zed_out" | jq -e --arg b "$BIN" \
  '.context_servers["worst-day-ever"].command == $b' >/dev/null 2>&1; then
  pass "emit zed uses context_servers and names the binary"
else
  fail "emit zed uses context_servers and names the binary (got: $zed_out)"
fi

oc_out="$("$SCRIPT" emit opencode --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" 2>&1)"
if printf '%s' "$oc_out" | jq -e --arg b "$BIN" \
  '.mcp.servers["worst-day-ever"].command[0] == $b' >/dev/null 2>&1; then
  pass "emit opencode uses mcp.servers and names the binary"
else
  fail "emit opencode uses mcp.servers and names the binary (got: $oc_out)"
fi

# Codex is TOML.
codex_out="$("$SCRIPT" emit codex --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" 2>&1)"
if printf '%s' "$codex_out" | grep -q '^\[mcp_servers\.worst-day-ever\]'; then
  pass "emit codex emits a TOML table header"
else
  fail "emit codex emits a TOML table header (got: $codex_out)"
fi
if printf '%s' "$codex_out" | grep -qF "$BIN"; then
  pass "emit codex names the binary"
else
  fail "emit codex names the binary"
fi

# The Inspector is a command, not a file.
insp_out="$("$SCRIPT" emit inspector --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" 2>&1)"
if printf '%s' "$insp_out" | grep -qF "$BIN"; then
  pass "emit inspector names the binary"
else
  fail "emit inspector names the binary (got: $insp_out)"
fi

# ---------------------------------------------------------------------------
# 4. `write` must merge into the client's config file without destroying
#    existing entries, and the result must still parse.
# ---------------------------------------------------------------------------
for c in "${JSON_MCPSERVERS[@]}" zed opencode; do
  cfg="$("$SCRIPT" path "$c")"
  mkdir -p "$(dirname "$cfg")"
  # Seed a pre-existing server so we can prove we do not clobber it.
  case "$c" in
    zed) seed='{"context_servers":{"other":{"command":"other-bin"}}}' ;;
    opencode) seed='{"mcp":{"servers":{"other":{"type":"local","command":["other-bin"]}}}}' ;;
    *) seed='{"mcpServers":{"other":{"command":"other-bin"}}}' ;;
  esac
  printf '%s' "$seed" >"$cfg"

  if ! "$SCRIPT" write "$c" --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" >/dev/null 2>&1; then
    fail "write $c exits 0"
    continue
  fi
  pass "write $c exits 0"

  if jq -e . "$cfg" >/dev/null 2>&1; then
    pass "write $c leaves valid JSON"
  else
    fail "write $c leaves valid JSON (file: $(cat "$cfg"))"
    continue
  fi
  if jq -e '.mcpServers.other // .context_servers.other // .mcp.servers.other' "$cfg" >/dev/null 2>&1; then
    pass "write $c preserves the pre-existing entry"
  else
    fail "write $c preserves the pre-existing entry"
  fi
  if jq -e '.. | objects | select(has("WDE_ALLOWED_ROOTS"))' "$cfg" >/dev/null 2>&1; then
    pass "write $c lands the confinement env var"
  else
    fail "write $c lands the confinement env var"
  fi
done

# Codex TOML write.
codex_cfg="$("$SCRIPT" path codex)"
mkdir -p "$(dirname "$codex_cfg")"
printf '[mcp_servers.other]\ncommand = "other-bin"\n' >"$codex_cfg"
if "$SCRIPT" write codex --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" >/dev/null 2>&1; then
  pass "write codex exits 0"
else
  fail "write codex exits 0"
fi
if grep -q '^\[mcp_servers\.worst-day-ever\]' "$codex_cfg" &&
  grep -q '^\[mcp_servers\.other\]' "$codex_cfg"; then
  pass "write codex adds its table and preserves the existing one"
else
  fail "write codex adds its table and preserves the existing one"
fi

# ---------------------------------------------------------------------------
# 5. Writing twice must be idempotent (no duplicate tables/entries).
# ---------------------------------------------------------------------------
"$SCRIPT" write codex --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" >/dev/null 2>&1
n="$(grep -c '^\[mcp_servers\.worst-day-ever\]' "$codex_cfg")"
if [[ "$n" -eq 1 ]]; then
  pass "write codex is idempotent"
else
  fail "write codex is idempotent (found $n tables)"
fi

# Idempotent: a second write must not duplicate the entry, and the
# pre-existing entry must survive both writes.
claude_cfg="$("$SCRIPT" path claude-desktop)"
"$SCRIPT" write claude-desktop --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" >/dev/null 2>&1
"$SCRIPT" write claude-desktop --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" >/dev/null 2>&1
if jq -e '.mcpServers | keys | sort == ["other","worst-day-ever"]' "$claude_cfg" >/dev/null 2>&1; then
  pass "write claude-desktop is idempotent"
else
  fail "write claude-desktop is idempotent (keys: $(jq -c '.mcpServers|keys' "$claude_cfg" 2>/dev/null))"
fi

# ---------------------------------------------------------------------------
# 6. `emit hermes` must use the real Hermes CLI (`hermes mcp add`), not a
#    hand-edited config.yaml.
# ---------------------------------------------------------------------------
hermes_out="$("$SCRIPT" emit hermes --bin "$BIN" --skills "$SKILLS" --roots "$ROOTS" 2>&1)"
if printf '%s' "$hermes_out" | grep -q 'hermes mcp add'; then
  pass "emit hermes uses the hermes mcp add CLI"
else
  fail "emit hermes uses the hermes mcp add CLI (got: $hermes_out)"
fi
if printf '%s' "$hermes_out" | grep -qF "$BIN" && printf '%s' "$hermes_out" | grep -qF "$ROOTS"; then
  pass "emit hermes names the binary and the confinement root"
else
  fail "emit hermes names the binary and the confinement root"
fi

# ---------------------------------------------------------------------------
# 7. End-to-end installer: package a real tarball, install it into a throwaway
#    HOME with no network, and RUN the installed binary. Config generation is
#    only half the story — the point is an artifact that executes.
# ---------------------------------------------------------------------------
# REPO_ROOT is resolved once at the top of this file, before the sandbox cd —
# recomputing it here from the cwd is what made it empty and skipped this block.
WORKFLOW="$REPO_ROOT/.github/workflows/release.yml"

case "$(uname -s)/$(uname -m)" in
  Darwin/arm64 | Darwin/aarch64) HOST_TARGET=aarch64-apple-darwin ;;
  Darwin/x86_64) HOST_TARGET=x86_64-apple-darwin ;;
  Linux/x86_64 | Linux/amd64) HOST_TARGET=x86_64-unknown-linux-gnu ;;
  Linux/aarch64 | Linux/arm64) HOST_TARGET=aarch64-unknown-linux-gnu ;;
  *) HOST_TARGET="" ;;
esac

if [[ -z "$HOST_TARGET" ]]; then
  printf 'SKIP installer e2e (unsupported host %s/%s)\n' "$(uname -s)" "$(uname -m)"
elif [[ ! -f "$REPO_ROOT/target/debug/wde-mcp-stdio" ]]; then
  printf 'SKIP installer e2e (build first: cargo build --bins)\n'
else
  E2E="$TMP/e2e"
  mkdir -p "$E2E/dist"

  if out="$(cd "$REPO_ROOT" && bash scripts/package_release.sh 0.0.0-test "$HOST_TARGET" \
      --bin-dir target/debug --out "$E2E/dist" 2>&1)"; then
    pass "package_release.sh produces a tarball"
  else
    fail "package_release.sh produces a tarball ($out)"
  fi

  if [[ -f "$E2E/dist/wde-mcp-server-0.0.0-test-$HOST_TARGET.tar.gz.sha256" ]]; then
    pass "package_release.sh writes a checksum"
  else
    fail "package_release.sh writes a checksum"
  fi

  E2E_HOME="$E2E/home"
  mkdir -p "$E2E_HOME"

  if out="$(HOME="$E2E_HOME" WDE_BASE_URL="file://$E2E/dist" \
      WDE_INSTALL_DIR="$E2E/share/wde" bash "$REPO_ROOT/install.sh" \
      --version 0.0.0-test --client claude-desktop --roots "$E2E/project" 2>&1)"; then
    pass "install.sh installs from a tarball"
  else
    fail "install.sh installs from a tarball ($out)"
  fi

  if printf '%s' "$out" | grep -q 'checksum verified'; then
    pass "install.sh verifies the published checksum"
  else
    fail "install.sh verifies the published checksum"
  fi

  if [[ -x "$E2E/share/wde/bin/wde-mcp-stdio" ]]; then
    pass "installed binary is executable"
  else
    fail "installed binary is executable"
  fi

  if [[ -d "$E2E/share/wde/skills/worst-day-ever" ]]; then
    pass "installed skills tree is present"
  else
    fail "installed skills tree is present"
  fi

  installed_cfg="$(HOME="$E2E_HOME" "$SCRIPT" path claude-desktop)"
  if jq -e --arg p "$E2E/share/wde/bin/wde-mcp-stdio" \
    '.mcpServers["worst-day-ever"].command == $p' "$installed_cfg" >/dev/null 2>&1; then
    pass "written config points at the installed binary"
  else
    fail "written config points at the installed binary"
  fi

  # Execute the installed artifact. Reading the tarball proves nothing about
  # whether the thing runs.
  HANDSHAKE='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"probe","version":"0"}}}'
  handshake_file="$E2E/handshake.json"
  { printf '%s\n' "$HANDSHAKE"; sleep 1; } |
    "$E2E/share/wde/bin/wde-mcp-stdio" "$E2E/share/wde/skills" \
      >"$handshake_file" 2>/dev/null &
  hpid=$!
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    kill -0 "$hpid" 2>/dev/null || break
    sleep 0.5
  done
  kill "$hpid" 2>/dev/null || true
  wait "$hpid" 2>/dev/null || true
  handshake_out="$(cat "$handshake_file" 2>/dev/null || true)"

  if printf '%s' "$handshake_out" |
    jq -e '.result.serverInfo.name == "wde-mcp-server"' >/dev/null 2>&1; then
    pass "installed binary answers initialize (serverInfo.name == wde-mcp-server)"
  else
    fail "installed binary answers initialize (got: ${handshake_out:0:200})"
  fi

  if printf '%s' "$handshake_out" |
    jq -e '.result.capabilities.extensions["io.modelcontextprotocol/skills"].directoryRead == true' \
      >/dev/null 2>&1; then
    pass "installed binary declares the skills extension"
  else
    fail "installed binary declares the skills extension"
  fi

  # The README links to docs/onboarding.md. Ship it, or the link dangles for
  # everyone who installed from a tarball rather than a clone.
  if tar -tzf "$E2E/dist/wde-mcp-server-0.0.0-test-$HOST_TARGET.tar.gz" |
    grep -q '/docs/onboarding.md$'; then
    pass "tarball ships docs/onboarding.md"
  else
    fail "tarball ships docs/onboarding.md"
  fi

  # `--print-only` with no --client must show every client, not silently print
  # the generic next-steps block.
  all_out="$(HOME="$E2E_HOME" bash "$REPO_ROOT/install.sh" \
    --no-install --dir "$E2E/share/wde" --print-only 2>&1)"
  missing_clients=""
  while IFS= read -r c; do
    [[ -z "$c" ]] && continue
    printf '%s' "$all_out" | grep -q -- "--- $c ---" || missing_clients="$missing_clients $c"
  done < <("$SCRIPT" list)
  if [[ -z "$missing_clients" ]]; then
    pass "--print-only with no --client emits a block for every client"
  else
    fail "--print-only with no --client emits a block for every client (missing:$missing_clients)"
  fi

  # --- Docs must agree with the server -------------------------------------
  # These guard the exact drift this audit found: a README naming two
  # dimensions the code does not have, and a stale resource count.

  missing_dims=""
  while IFS= read -r dim; do
    [[ -z "$dim" ]] && continue
    grep -qF "$dim" "$REPO_ROOT/README.md" || missing_dims="$missing_dims [$dim]"
  done < <(sed -n '/^const DIMENSIONS/,/^\];/p' "$REPO_ROOT/src/lib.rs" |
    grep -oE '"[^"]+"' | tr -d '"')

  if [[ -z "$missing_dims" ]]; then
    pass "README names every dimension defined in src/lib.rs"
  else
    fail "README names every dimension defined in src/lib.rs (missing:$missing_dims)"
  fi

  missing_doc_clients=""
  while IFS= read -r c; do
    [[ -z "$c" ]] && continue
    grep -qF "\`$c\`" "$REPO_ROOT/docs/onboarding.md" || missing_doc_clients="$missing_doc_clients $c"
  done < <("$SCRIPT" list)
  if [[ -z "$missing_doc_clients" ]]; then
    pass "docs/onboarding.md documents every client mcp-config.sh supports"
  else
    fail "docs/onboarding.md documents every client mcp-config.sh supports (missing:$missing_doc_clients)"
  fi

  claimed="$(grep -oE '[0-9]+ files readable' "$REPO_ROOT/README.md" | grep -oE '^[0-9]+' | head -1)"
  if [[ -z "$claimed" ]]; then
    fail "README states its resource count ('N files readable')"
  else
    actual="$( { printf '%s\n' "$HANDSHAKE" \
      '{"jsonrpc":"2.0","id":2,"method":"resources/list","params":{}}'; sleep 1; } |
      "$E2E/share/wde/bin/wde-mcp-stdio" "$E2E/share/wde/skills" 2>/dev/null |
      jq -s '[.[] | select(.id == 2) | .result.resources | length] | first' 2>/dev/null)"
    if [[ "$claimed" == "$actual" ]]; then
      pass "README's resource count ($claimed) matches the live server"
    else
      fail "README's resource count ($claimed) matches the live server ($actual)"
    fi
  fi
fi

# ---------------------------------------------------------------------------
# 8. The release workflow must agree with the installer, and must not publish
#    from inside the build matrix.
# ---------------------------------------------------------------------------

if [[ ! -f "$WORKFLOW" ]]; then
  fail "release workflow exists at .github/workflows/release.yml"
else
  pass "release workflow exists at .github/workflows/release.yml"

  # Every target the matrix builds has to be one install.sh can detect, or the
  # release ships an asset no installer can ever select.
  matrix_targets="$(grep -oE '^ +target: [a-z0-9_-]+' "$WORKFLOW" | awk '{print $2}' | sort -u)"

  # An empty extraction must FAIL rather than pass. A guard that reports success
  # because it found nothing to check is worse than no guard: this one passed
  # vacuously the first time it ran, on an empty REPO_ROOT.
  if [[ -z "$matrix_targets" ]]; then
    fail "release matrix declares at least one target"
  else
    missing_targets=""
    while IFS= read -r t; do
      [[ -z "$t" ]] && continue
      grep -qF "$t" "$REPO_ROOT/install.sh" || missing_targets="$missing_targets $t"
    done <<<"$matrix_targets"

    if [[ -z "$missing_targets" ]]; then
      pass "every release-matrix target is one install.sh can detect ($(wc -l <<<"$matrix_targets" | tr -d ' ') targets)"
    else
      fail "every release-matrix target is one install.sh can detect (missing:$missing_targets)"
    fi
  fi

  # Publishing from inside the matrix raced: two jobs could both see "no release
  # yet" and both call `gh release create`, and the loser aborted before
  # uploading its tarball — a silently incomplete release. Exactly one create, in
  # a job that waits for every build.
  # Count only real invocations. The explanatory comment above also contains the
  # literal string, which made a naive grep report 2 and fail this very guard.
  create_count="$(grep -cE '^[[:space:]]*gh release create' "$WORKFLOW")"
  if [[ "$create_count" == "1" ]] && grep -q 'needs: build' "$WORKFLOW"; then
    pass "release publishes exactly once, after every build"
  else
    fail "release publishes exactly once, after every build (gh release create occurrences: $create_count)"
  fi
fi

# Static validation of the workflow files themselves, when the linter is around.
# CI does not install actionlint, so this is a local check and says so rather
# than passing quietly.
if command -v actionlint >/dev/null 2>&1; then
  if actionlint "$REPO_ROOT/.github/workflows/"*.yml >/dev/null 2>&1; then
    pass "actionlint: workflow files are clean"
  else
    fail "actionlint: workflow files are clean"
  fi
else
  printf 'SKIP actionlint not installed (workflow YAML not statically checked)\n'
fi

printf '\n%d checks, %d failed\n' "$CHECKS" "$FAILURES"
[[ "$FAILURES" -eq 0 ]]
