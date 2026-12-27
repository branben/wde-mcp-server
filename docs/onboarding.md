# Onboarding

Plain version first: **you do not need Rust, and you do not need to clone this
repo.** One script downloads a prebuilt binary and writes the right
configuration file for whichever MCP client you use.

---

## 1. Install

```bash
curl -fsSL https://raw.githubusercontent.com/branben/wde-mcp-server/main/install.sh | bash
```

That prints the exact command for your client. To do it in one step, naming your
client and the folder the tool is allowed to examine:

```bash
curl -fsSL https://raw.githubusercontent.com/branben/wde-mcp-server/main/install.sh | \
  bash -s -- --client claude-desktop --roots ~/dev/my-project
```

Or, from a clone:

```bash
./install.sh --client cursor --roots ~/dev/my-project
```

The binaries land in `~/.local/share/wde-mcp-server` (`bin/` and `skills/`).
Override with `--dir`, or `WDE_INSTALL_DIR`.

### If you would rather build it

```bash
cargo build --release --bins
./scripts/mcp-config.sh emit claude-desktop \
  --bin "$PWD/target/release/wde-mcp-stdio" --skills "$PWD/skills" --roots "$PWD"
```

---

## 2. Pick your client

`scripts/mcp-config.sh list` prints these. `write` merges into your existing
config without touching other servers, and is safe to run twice.

| Client | `--client` | Config file | Notes |
|---|---|---|---|
| Claude Desktop | `claude-desktop` | `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) | |
| Claude Code | `claude-code` | `.mcp.json` in the project | |
| Cursor | `cursor` | `~/.cursor/mcp.json` | |
| Windsurf | `windsurf` | `~/.codeium/windsurf/mcp_config.json` | legacy Codeium path |
| VS Code / Copilot | `vscode` | `~/.copilot/mcp-config.json` | portable `mcpServers` shape |
| GitHub Copilot CLI | `copilot-cli` | `~/.copilot/mcp-config.json` | same file as above |
| Codex CLI | `codex` | `~/.codex/config.toml` | TOML, not JSON |
| Zed | `zed` | `~/.config/zed/settings.json` | key is `context_servers` |
| OpenCode | `opencode` | `opencode.json` in the project | key is `mcp.servers`; `environment`, not `env` |
| Hermes | `hermes` | — | uses `hermes mcp add`, not a config file |
| MCP Inspector | `inspector` | — | a command line, not a config file |

**The shapes are genuinely different and are not interchangeable.** Three
examples of why a generic "paste this JSON" instruction fails:

- Zed nests servers under `context_servers`; OpenCode under `mcp.servers` and
  wants `command` as an **array** plus `environment` instead of `env`.
- Codex CLI reads TOML. `[mcp_servers.worst-day-ever]` with `command` / `args`.
- Hermes installs servers through its own CLI. Hand-editing `config.yaml` is the
  wrong move even though it looks like the obvious one.

Print any of them without writing anything:

```bash
./scripts/mcp-config.sh emit zed --bin <bin> --skills <skills> --roots <dir>
```

---

## 3. Safety: set `--roots`

This is the part that matters.

The tool examines a directory. Left unset over **stdio**, the parent process is
trusted and the tool is unrestricted. Over **HTTP** the server is reachable by
any local process, so it is confined to `WDE_ALLOWED_ROOTS` or the launch
directory.

`--roots` sets `WDE_ALLOWED_ROOTS`, and the installer always writes it:

```json
"env": { "WDE_ALLOWED_ROOTS": "/Users/you/dev/my-project" }
```

Point it at the project you want stress-tested, not your home directory. An
assessment outside the allowed roots is refused with
`project_path is outside the allowed roots`, not silently clamped.

---

## 4. Check that it worked

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"probe","version":"0"}}}' \
  | ~/.local/share/wde-mcp-server/bin/wde-mcp-stdio \
      ~/.local/share/wde-mcp-server/skills
```

You should get back `"serverInfo":{"name":"wde-mcp-server",...}` and
`"directoryRead":true` in the capabilities. Then restart your client and ask it
to run the Worst Day Ever assessment.

---

## 5. What is not available yet

- **No `cargo install`, no crates.io.** `rmcp` is pinned to a git branch
  (`Cargo.toml`), and crates.io rejects published crates that depend on a git
  branch. Prebuilt binaries are the supported path until upstream releases that
  branch.
- **No npm wrapper.** Planned, not built.
- **The release workflow has never run on GitHub's runners.** It is validated
  locally — `actionlint` clean, its own smoke-test block executed end to end, and
  the cross-compiled `x86_64-apple-darwin` binary run under Rosetta — but the
  first `v*` tag is what proves the runner wiring and the asset hand-off.
- **No official MCP conformance run.** The server is checked by `cargo test` and
  `scripts/onboarding_test.sh`, and reviewed in writing against the 2026-07-28
  revision clause by clause — but it is not certified by a conformance harness,
  and not every method in that revision has been exercised.

---

## 6. Verifying this repo's own claims

```bash
cargo test --all-features            # 14 Rust tests
cargo build --bins                   # the installer test needs the binaries
bash scripts/onboarding_test.sh      # 11 clients + a real install, no mocks
```

`scripts/onboarding_test.sh` does not mock anything. It packages a real tarball,
installs it into a throwaway `HOME` over a `file://` URL, verifies the published
checksum, and then **executes the installed binary** and asserts on its
`initialize` response. It runs in CI on every push, and again in the release
workflow before any asset is published.
