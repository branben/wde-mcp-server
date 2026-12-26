//! HTTP integration test: spawn the real server binary and drive it over TCP.
//!
//! Unlike `agent_drive.rs` (which calls `WdeServer` methods directly), this test
//! exercises the full stack: binary startup, TCP bind, axum HTTP transport,
//! JSON-RPC serialization, and the server handler — the same path an MCP
//! client (or the Inspector) takes.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct ServerHandle {
    child: Child,
    port: u16,
    session_id: std::sync::Mutex<Option<String>>,
}

impl ServerHandle {
    /// Spawn `wde-mcp-http` on a free port and wait until it accepts connections.
    fn start() -> Self {
        let port = free_port();
        let exe = format!("{}/target/debug/wde-mcp-http", env!("CARGO_MANIFEST_DIR"));
        let child = Command::new(&exe)
            .arg("./skills")
            .env("WDE_HTTP_PORT", port.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("failed to spawn {exe}: {e}"));

        let handle = ServerHandle {
            child,
            port,
            session_id: std::sync::Mutex::new(None),
        };
        handle.wait_until_ready();
        handle
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    fn wait_until_ready(&self) {
        let client = reqwest::blocking::Client::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if Instant::now() > deadline {
                panic!(
                    "server did not become ready within 10s on port {}",
                    self.port
                );
            }
            // Any HTTP response proves the server is listening and the transport
            // layer is working. GET /mcp without proper Accept returns 406.
            if client.get(self.url()).send().is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Send a JSON-RPC request and return the response body as a string.
    /// Carries the session ID from the initialize response if we have one.
    fn call(&self, body: &str) -> String {
        self.call_with_headers(body, &[]).1
    }

    /// Send a JSON-RPC request with extra headers; returns (status, body).
    fn call_with_headers(&self, body: &str, extra: &[(&str, &str)]) -> (u16, String) {
        let client = reqwest::blocking::Client::new();
        let mut req = client
            .post(self.url())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(body.to_string());
        if let Some(sid) = self.session_id.lock().unwrap().as_ref() {
            req = req.header("mcp-session-id", sid);
        }
        for (name, value) in extra {
            req = req.header(*name, *value);
        }
        let resp = req
            .send()
            .unwrap_or_else(|e| panic!("HTTP request failed: {e}"));
        let status = resp.status().as_u16();
        let text = resp
            .text()
            .unwrap_or_else(|e| panic!("failed to read response body: {e}"));
        (status, text)
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    let s = std::net::TcpListener::bind("127.0.0.1:0").expect("bind free port");
    let port = s.local_addr().unwrap().port();
    drop(s);
    port
}

fn parse_json(text: &str) -> serde_json::Value {
    // The server may return SSE-wrapped or plain JSON. Try plain first.
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        return v;
    }
    // SSE format: lines like "data: {...}"
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("data: ")
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(rest)
        {
            return v;
        }
    }
    panic!("could not parse response as JSON or SSE: {text}");
}

fn initialize(server: &ServerHandle) {
    // Use reqwest directly to capture headers (session ID) from the response.
    let client = reqwest::blocking::Client::new();
    let resp = client
        .post(server.url())
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#)
        .send()
        .unwrap_or_else(|e| panic!("initialize request failed: {e}"));

    // Capture the session ID from the response header.
    if let Some(sid) = resp.headers().get("mcp-session-id") {
        *server.session_id.lock().unwrap() = Some(sid.to_str().unwrap().to_string());
    }

    let text = resp
        .text()
        .unwrap_or_else(|e| panic!("failed to read body: {e}"));
    let v = parse_json(&text);
    assert_eq!(v["jsonrpc"], "2.0", "jsonrpc field");
    assert_eq!(v["id"], 1, "id echoes");
    // The extension must be advertised AND must carry `directoryRead: true`.
    // A presence-only check passes on an empty `{}`, which is exactly the bug
    // this assertion previously codified — assert the CONTENT, not the key.
    assert_eq!(
        v["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"]
            .as_bool(),
        Some(true),
        "skills extension must declare directoryRead: true (not an empty object); got: {v}"
    );
    // The server implements `resources/read` and `resources/directory/read`,
    // so it MUST declare the `resources` capability or a spec-conformant
    // client will never read the skill body.
    assert!(
        !v["result"]["capabilities"]["resources"].is_null(),
        "server implements resources/read, so capabilities.resources MUST be declared; got: {v}"
    );
}

fn notify_initialized(server: &ServerHandle) {
    let resp = server.call(r#"{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}"#);
    // The server returns 202 Accepted with no JSON-RPC response body for
    // notifications. Any non-JSON-RPC body is fine.
    assert!(
        !resp.contains("\"jsonrpc\""),
        "initialized notification should get no JSON-RPC response; got: {resp}"
    );
}

#[test]
fn full_agent_loop_over_http() {
    let server = ServerHandle::start();
    initialize(&server);
    notify_initialized(&server);

    // 1. skills/list → discover the skill
    let resp = server.call(r#"{"jsonrpc":"2.0","id":2,"method":"skills/list","params":{}}"#);
    let v = parse_json(&resp);
    let skills = v["result"]["skills"].as_array().expect("skills array");
    assert_eq!(skills.len(), 1, "exactly one skill");
    let skill_uri = skills[0]["uri"].as_str().expect("skill uri");
    assert_eq!(skill_uri, "skill://worst-day-ever/SKILL.md");

    // 2. resources/directory/read → list the skill's resources
    let resp = server.call(r#"{"jsonrpc":"2.0","id":3,"method":"resources/directory/read","params":{"uri":"skill://worst-day-ever"}}"#);
    let v = parse_json(&resp);
    let resources = v["result"]["resources"]
        .as_array()
        .expect("resources array");
    assert!(
        resources.len() >= 10,
        "directory should list all skill files; got {}",
        resources.len()
    );

    // 3. resources/list → the declared `resources` capability must be real.
    // Enumeration has to be consistent with resources/read, otherwise a client
    // that lists first sees an empty catalogue and never reads the skill.
    let resp = server.call(r#"{"jsonrpc":"2.0","id":6,"method":"resources/list","params":{}}"#);
    let v = parse_json(&resp);
    let listed = v["result"]["resources"]
        .as_array()
        .expect("resources array from resources/list");
    assert!(
        listed.len() >= 10,
        "resources/list must enumerate the skill files, not return empty; got {}",
        listed.len()
    );

    // 4. resources/read → read the skill body
    let resp = server.call(r#"{"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"skill://worst-day-ever/SKILL.md"}}"#);
    let v = parse_json(&resp);
    let text = v["result"]["contents"][0]["text"]
        .as_str()
        .expect("text content");
    assert!(
        text.contains("# Worst-Day-Ever"),
        "skill body must be returned over HTTP; got: {:.80}",
        text
    );

    // 5. tools/call → the assessment tool.
    // CARGO_MANIFEST_DIR so the path resolves on any machine and in CI — the
    // old hardcoded absolute path does not exist elsewhere, so
    // the tool errored and the assertion below proved nothing.
    let resp = server.call(&format!(
        r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"worst_day_ever_assess","arguments":{{"project_path":"{}"}}}}}}"#,
        env!("CARGO_MANIFEST_DIR")
    ));
    let v = parse_json(&resp);
    // A JSON-RPC error response carries v["error"] and NO v["result"]. Asserting
    // only inside v["result"] made this test pass when the tool FAILED.
    assert!(
        v["error"].is_null(),
        "tools/call must not return a JSON-RPC error; got: {v}"
    );
    assert_eq!(
        v["result"]["isError"].as_bool(),
        Some(false),
        "tools/call should succeed (isError must be false); got: {v}"
    );
}

/// A failing tools/call must surface as a JSON-RPC error carrying NO result,
/// and the assertion shape used above must be able to see that failure.
#[test]
fn tools_call_with_missing_project_path_is_a_jsonrpc_error() {
    let server = ServerHandle::start();
    initialize(&server);
    notify_initialized(&server);

    let resp = server.call(
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"worst_day_ever_assess","arguments":{"project_path":"/definitely/not/here"}}}"#,
    );
    let v = parse_json(&resp);
    assert!(
        !v["error"].is_null(),
        "a missing project_path must be reported as a JSON-RPC error; got: {v}"
    );
    assert!(
        v["result"].is_null(),
        "an error response must not carry a result; got: {v}"
    );
}

/// The 2026-07-28 spec says servers MUST validate the `Origin` header and
/// MUST answer 403 Forbidden when it is present and invalid. rmcp leaves
/// `allowed_origins` empty by default, which disables the check entirely.
#[test]
fn origin_header_is_validated() {
    let server = ServerHandle::start();
    initialize(&server);
    notify_initialized(&server);

    let body = r#"{"jsonrpc":"2.0","id":10,"method":"skills/list","params":{}}"#;

    let (status, text) = server.call_with_headers(body, &[("Origin", "http://evil.example")]);
    assert_eq!(
        status, 403,
        "a disallowed Origin must be refused with 403; got {status}: {text}"
    );

    // The server's own loopback origin (what the MCP Inspector sends) must
    // still work — a check that rejects everything is not a fix.
    let loopback = format!("http://127.0.0.1:{}", server.port);
    let (status, text) = server.call_with_headers(body, &[("Origin", &loopback)]);
    assert_eq!(
        status, 200,
        "the server's own loopback origin must be allowed; got {status}: {text}"
    );
}

/// A tool that only reads MUST declare `readOnlyHint`, and a tool that
/// declares an `outputSchema` MUST return `structuredContent`.
#[test]
fn tool_declares_annotations_and_output_schema() {
    let server = ServerHandle::start();
    initialize(&server);
    notify_initialized(&server);

    let resp = server.call(r#"{"jsonrpc":"2.0","id":11,"method":"tools/list","params":{}}"#);
    let v = parse_json(&resp);
    let tools = v["result"]["tools"].as_array().expect("tools array");
    let tool = tools
        .iter()
        .find(|t| t["name"] == "worst_day_ever_assess")
        .expect("worst_day_ever_assess tool");
    assert_eq!(
        tool["annotations"]["readOnlyHint"].as_bool(),
        Some(true),
        "the assessment only reads the filesystem; got: {tool}"
    );
    assert_eq!(
        tool["outputSchema"]["type"], "object",
        "a tool with an output schema MUST declare a JSON-Schema object; got: {tool}"
    );
}

#[test]
fn tool_result_carries_structured_content() {
    let server = ServerHandle::start();
    initialize(&server);
    notify_initialized(&server);

    let resp = server.call(&format!(
        r#"{{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{{"name":"worst_day_ever_assess","arguments":{{"project_path":"{}"}}}}}}"#,
        env!("CARGO_MANIFEST_DIR")
    ));
    let v = parse_json(&resp);
    assert!(v["error"].is_null(), "tools/call must not error; got: {v}");

    let sc = &v["result"]["structuredContent"];
    assert!(
        !sc.is_null(),
        "a tool that declares an outputSchema MUST return structuredContent; got: {v}"
    );
    assert_eq!(
        sc["project_path"],
        env!("CARGO_MANIFEST_DIR"),
        "structuredContent must describe the assessed project; got: {sc}"
    );
    assert!(
        sc["source_files"].is_number(),
        "structuredContent must carry the reconnaissance numbers; got: {sc}"
    );
    assert!(
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Worst-Day-Ever"),
        "the human-readable body must survive alongside structuredContent; got: {v}"
    );

    // The report must direct the agent to the method that actually returns the
    // skill body, not `skills/get` which only returns frontmatter.
    let body = v["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        body.contains("resources/read"),
        "the assessment body must tell the agent to use `resources/read`;\
         got: {body}"
    );
}

/// A resource's MIME type must describe the file extension, not a hardcoded
/// label. The helper `mime_for_uri` is wired into `read_resource`.
#[test]
fn resource_mime_type_describes_the_file() {
    let server = ServerHandle::start();
    initialize(&server);
    notify_initialized(&server);

    for (uri, expected) in [
        (
            "skill://worst-day-ever/scripts/wde_config.json",
            "application/json",
        ),
        (
            "skill://worst-day-ever/assets/terminal.svg",
            "image/svg+xml",
        ),
        ("skill://worst-day-ever/SKILL.md", "text/markdown"),
    ] {
        let resp = server.call(&format!(
            r#"{{"jsonrpc":"2.0","id":14,"method":"resources/read","params":{{"uri":"{}"}}}}"#,
            uri
        ));
        let v = parse_json(&resp);
        assert_eq!(
            v["result"]["contents"][0]["mimeType"], expected,
            "{uri} must be labelled with its real type; got: {v}"
        );
    }
}

/// The HTTP transport is reachable by any local process, so the assessment
/// tool must not walk an arbitrary absolute path.
#[test]
fn project_path_outside_the_allowed_roots_is_rejected() {
    let server = ServerHandle::start();
    initialize(&server);
    notify_initialized(&server);

    let outside = std::env::temp_dir().to_string_lossy().to_string();
    let resp = server.call(&format!(
        r#"{{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{{"name":"worst_day_ever_assess","arguments":{{"project_path":"{}"}}}}}}"#,
        outside
    ));
    let v = parse_json(&resp);
    assert!(
        !v["error"].is_null(),
        "a project_path outside the allowed roots must be refused; got: {v}"
    );
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("allowed roots"),
        "the error must name the allowlist so the caller can fix it; got: {v}"
    );
}
