# wde-mcp-server

An MCP server that exposes the **Worst Day Ever** skill over the Model Context Protocol.

Built on [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk) with the SEP-2640 Skills extension.

## Install (no Rust toolchain needed)

```bash
curl -fsSL https://raw.githubusercontent.com/branben/wde-mcp-server/main/install.sh | bash
```

That downloads a prebuilt binary for your platform and configures whichever MCP
client you name — **Claude Desktop, Claude Code, Cursor, Windsurf, VS Code/
Copilot, Copilot CLI, Codex CLI, Zed, OpenCode, Hermes, and the MCP Inspector.**
Each client gets the config shape it actually documents, and the tool is
confined to the folder you point it at. Full walkthrough, including the safety
boundary: [docs/onboarding.md](docs/onboarding.md).

## What it does

Worst Day Ever is an adversarial stress test: it attacks a project along 8
dimensions and produces a severity-ranked report of what broke.

Input Boundary · State Machine Torture · Temporal/Timing · AuthN/Z Shadow ·
Data Integrity Cascade · Concurrent Load · External Dependency Failure ·
Brownfield Log Mining

Each run is bounded by 6 non-negotiable safeguards: no real data, no secrets,
sandboxed execution, no external calls, bounded 30s/flow, no mutation side
effects. Both lists render from the `DIMENSIONS` and `SAFEGUARDS` constants in
`src/lib.rs`, so the report, the tool's `outputSchema`, and the server's own
instructions cannot drift apart.

This server exposes it as:

- A **skill** — via the `io.modelcontextprotocol/skills` extension
- A **tool** — `worst_day_ever_assess` callable by any MCP client
- **Resources** — 14 files readable individually: the skill body (`SKILL.md`), the three `frameworks/` documents, a worked `examples/sample-report.md`, the report scripts, and the assets

## Run

```bash
# stdio transport (for MCP Inspector / stdio clients)
cargo run --bin wde-mcp-stdio

# HTTP transport (streamable HTTP)
cargo run --bin wde-mcp-http
```

Both default to `./skills` as the skill root. HTTP mode listens on `127.0.0.1:3001/mcp`.

## Connect a client

Every client config carries the same three things: a command, the skills root,
and the confinement root.

```json
{
  "mcpServers": {
    "worst-day-ever": {
      "command": "/path/to/wde-mcp-stdio",
      "args": ["/path/to/wde-mcp-server/skills"],
      "env": { "WDE_ALLOWED_ROOTS": "/path/to/your/project" }
    }
  }
}
```

`scripts/mcp-config.sh emit <client>` prints that in your client's own shape —
Zed nests it under `context_servers`, OpenCode under `mcp.servers` with `command`
as an array, and Codex CLI wants TOML. `write` merges it into your existing
config and is safe to run twice.

### Rust

```rust
use rmcp::ServiceExt;
use wde_mcp_server::WdeServer;

let server = WdeServer::from_root("./skills")?;
let transport = rmcp::transport::stdio();
let service = server.serve(transport).await?;
service.waiting().await?;
```

### HTTP (any client)

```bash
curl -X POST http://127.0.0.1:3001/mcp \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}'
```

## Test

```bash
cargo test --all-features
cargo clippy --all-targets --all-features -- -D warnings
cargo build --bins && bash scripts/onboarding_test.sh
```

The onboarding suite does not mock anything: it packages a real tarball, installs
it into a throwaway `HOME`, verifies the published checksum, and then executes the
installed binary and asserts on its `initialize` response. It runs in CI on every
push. Details: [docs/onboarding.md](docs/onboarding.md).

## Repo layout

```
src/
  main.rs            — stdio binary
  bin/http_server.rs — HTTP binary (axum)
  lib.rs             — server implementation
tests/
  agent_drive.rs     — regression tests for the agent-drive path
install.sh           — prebuilt installer for any MCP client
scripts/
  mcp-config.sh      — per-client config generation (11 clients)
  package_release.sh — release tarball + checksum
  onboarding_test.sh — onboarding suite
docs/
  onboarding.md      — install, per-client setup, safety boundary
skills/
  worst-day-ever/    — the skill (SKILL.md + frameworks, examples, scripts, assets)
```
