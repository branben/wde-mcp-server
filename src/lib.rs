//! WDE MCP server — exposes the Worst-Day-Ever skill over MCP as BOTH:
//!   * a tool  `worst_day_ever_assess`  (runs the assessment workflow)
//!   * a skill `skill://worst-day-ever/SKILL.md` (SEP-2640 skills extension)
//!
//! Built on the rmcp SDK (SEP-2640 `feat/sep-2640-skills` branch).
//!
//! Two transports share this implementation:
//!   * `wde-mcp-stdio` — stdio (for MCP Inspector CLI / desktop clients)
//!   * `wde-mcp-http`  — streamable HTTP on 127.0.0.1:3001/mcp (for Inspector web UI)

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::wrapper::Parameters,
    model::skills::{
        self, SkillEntry, SkillResource, SkillResources, SkillsGetRequestParams, SkillsGetResult,
        SkillsListResult,
    },
    model::{
        CallToolResult, ContentBlock, Implementation, InitializeResult, ListResourcesResult,
        PaginatedRequestParams, ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse,
        ReadResourceResult, Resource, ResourceContents, ServerCapabilities,
    },
    schemars,
    service::{RequestContext, RoleServer},
    tool, tool_handler, tool_router,
};
use sha2::{Digest, Sha256};

/// A skill directory entry: URI suffix -> raw bytes of the file.
type SkillFiles = HashMap<String, Vec<u8>>;

/// The catalog a server is built from: skills by URI, and their files by root URI.
type SkillCatalog = (HashMap<String, SkillEntry>, HashMap<String, SkillFiles>);

// ===========================================================================
// Server
// ===========================================================================

#[derive(Debug, Clone)]
pub struct WdeServer {
    /// skill URI -> parsed skill entry
    skills: Arc<HashMap<String, SkillEntry>>,
    /// flat file URI -> bytes for O(1) read_resource lookup
    flat_files: Arc<HashMap<String, Vec<u8>>>,
    /// skill root URI -> pre-built resource list for O(1) directory_read
    dir_resources: Arc<HashMap<String, Vec<Resource>>>,
    /// When set, `worst_day_ever_assess` may only inspect paths inside one of
    /// these roots. `None` means unrestricted — appropriate for the stdio
    /// transport, whose spawning parent process is trusted.
    allowed_roots: Option<Arc<Vec<PathBuf>>>,
}

impl WdeServer {
    /// Build the server from a root directory that contains `worst-day-ever/`.
    ///
    /// The assessment tool is unrestricted. Use
    /// [`WdeServer::from_root_with_allowed_roots`] to confine it.
    pub fn from_root(root: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        Self::from_root_with_allowed_roots(root, None)
    }

    /// Build the server, optionally restricting which project directories the
    /// assessment tool may inspect.
    pub fn from_root_with_allowed_roots(
        root: impl AsRef<Path>,
        allowed_roots: Option<Vec<PathBuf>>,
    ) -> Result<Self, std::io::Error> {
        let root = root.as_ref();
        let (skills, skill_files) = Self::discover_skills(root)?;

        // Build flat file map and pre-built directory resources for O(1) lookups.
        let mut flat_files = HashMap::new();
        let mut dir_resources = HashMap::new();
        for (root_uri, files) in &skill_files {
            let mut children = Vec::new();
            for (rel, bytes) in files {
                let file_uri = format!("skill://{}", rel);
                let name = rel.rsplit('/').next().unwrap_or(rel).to_string();
                children.push(Resource::new(file_uri.clone(), name));
                flat_files.insert(file_uri, bytes.clone());
            }
            children.sort_by(|a, b| a.uri.cmp(&b.uri));
            dir_resources.insert(root_uri.clone(), children);
        }

        Ok(Self {
            skills: Arc::new(skills),
            flat_files: Arc::new(flat_files),
            dir_resources: Arc::new(dir_resources),
            allowed_roots: allowed_roots.map(Arc::new),
        })
    }

    /// True when the assessment tool may inspect `path`.
    ///
    /// With no allowlist configured this is unrestricted. With one, both the
    /// candidate and the roots are canonicalized first, so `..` segments and
    /// symlinks cannot escape a permitted root.
    pub fn project_path_is_allowed(&self, path: &Path) -> bool {
        let Some(roots) = &self.allowed_roots else {
            return true;
        };
        let Ok(candidate) = path.canonicalize() else {
            return false;
        };
        roots.iter().any(|root| {
            root.canonicalize()
                .map(|allowed| candidate.starts_with(&allowed))
                .unwrap_or(false)
        })
    }

    /// A human-readable list of the allowed roots, for error messages.
    fn allowed_roots_display(&self) -> String {
        match &self.allowed_roots {
            None => "(unrestricted)".to_string(),
            Some(roots) => roots
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    /// Discover every `SKILL.md` under `root` and index its sibling files.
    fn discover_skills(root: &Path) -> Result<SkillCatalog, std::io::Error> {
        let mut skills = HashMap::new();
        let mut files: HashMap<String, SkillFiles> = HashMap::new();
        let canonical_root = root.canonicalize()?;
        Self::walk(&canonical_root, &canonical_root, &mut skills, &mut files)?;
        Ok((skills, files))
    }

    fn walk(
        root: &Path,
        dir: &Path,
        skills: &mut HashMap<String, SkillEntry>,
        files: &mut HashMap<String, SkillFiles>,
    ) -> Result<(), std::io::Error> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                Self::walk(root, &path, skills, files)?;
                continue;
            }
            if path.file_name().and_then(|s| s.to_str()) != Some("SKILL.md") {
                continue;
            }
            if let Some((entry_skill, dir_files)) = Self::parse_skill(root, &path) {
                // Key the file map by the skill ROOT uri (`skill://<rel>`),
                // which is what `resources/directory/read` requests carry.
                // The `skills` map stays keyed by the full `.../SKILL.md` uri.
                let root_uri = entry_skill
                    .uri
                    .strip_suffix("/SKILL.md")
                    .unwrap_or(&entry_skill.uri)
                    .to_string();
                files.insert(root_uri, dir_files);
                skills.insert(entry_skill.uri.clone(), entry_skill);
            }
        }
        Ok(())
    }

    /// Parse one `SKILL.md`, collect its sibling files, and build a `SkillEntry`.
    fn parse_skill(root: &Path, skill_md: &Path) -> Option<(SkillEntry, SkillFiles)> {
        let content = fs::read_to_string(skill_md).ok()?;
        let frontmatter = Self::frontmatter_to_json(&content);

        let parent = skill_md.parent()?;
        let rel_parent = parent.strip_prefix(root).ok()?;
        let uri = format!("skill://{}/SKILL.md", rel_parent.to_string_lossy());

        // Collect sibling files (recursively) as resources.
        let mut resources = Vec::new();
        let mut dir_files = HashMap::new();
        Self::collect_files(root, parent, &mut resources, &mut dir_files);

        let resources = if resources.is_empty() {
            None
        } else {
            Some(SkillResources::FileList(resources))
        };

        let mut entry = SkillEntry::new(uri.clone(), frontmatter);
        entry.resources = resources;
        Some((entry, dir_files))
    }

    fn collect_files(
        root: &Path,
        dir: &Path,
        resources: &mut Vec<SkillResource>,
        out: &mut SkillFiles,
    ) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                Self::collect_files(root, &path, resources, out);
                continue;
            }
            // Include SKILL.md itself: the spec requires `resources` to be
            // complete, and it is the only way an agent can read the skill's
            // body (`skills/get` returns frontmatter only).
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().to_string();
            let uri = format!("skill://{}", rel_str);
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let size = bytes.len() as u64;
            let digest = Self::sha256_hex(&bytes);
            resources.push(SkillResource::new(uri, digest, size));
            out.insert(rel_str, bytes);
        }
        resources.sort_by(|a, b| a.uri.cmp(&b.uri));
    }

    /// Real SHA-256 digest in hex, prefixed with `sha256:` per the MCP spec.
    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let digest = hasher.finalize();
        format!("sha256:{}", hex::encode(digest))
    }

    /// Parse `---`-delimited YAML frontmatter into a JSON object using serde_yaml.
    fn frontmatter_to_json(content: &str) -> serde_json::Value {
        let Some(rest) = content.strip_prefix("---\n") else {
            return serde_json::Value::Object(serde_json::Map::new());
        };
        // Find the closing `---` delimiter.
        let end = rest.find("\n---").unwrap_or(rest.len());
        let yaml_str = &rest[..end];
        match serde_yaml::from_str::<serde_yaml::Value>(yaml_str) {
            Ok(yaml_val) => serde_json::to_value(&yaml_val)
                .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new())),
            Err(_) => serde_json::Value::Object(serde_json::Map::new()),
        }
    }

    /// The skill URI for the bundled WDE skill, if present.
    pub fn wde_uri(&self) -> Option<String> {
        self.skills
            .keys()
            .find(|u| u.contains("worst-day-ever"))
            .cloned()
    }

    /// All discovered skills, sorted by URI.
    pub fn list_skills(&self) -> Vec<&SkillEntry> {
        let mut skills: Vec<&SkillEntry> = self.skills.values().collect();
        skills.sort_by(|a, b| a.uri.cmp(&b.uri));
        skills
    }

    /// Look up one skill by URI, accepting either the canonical
    /// `skill://<path>/SKILL.md` form or the bare `skill://<path>` root form.
    pub fn get_skill(&self, uri: &str) -> Option<&SkillEntry> {
        if let Some(skill) = self.skills.get(uri) {
            return Some(skill);
        }
        let normalized = format!("{}/SKILL.md", uri.trim_end_matches('/'));
        self.skills.get(&normalized)
    }

    /// Read the raw bytes of a skill file by its `skill://` URI.
    ///
    /// This is the only path to a skill's *body*: `skills/get` returns
    /// frontmatter only, so an agent that needs the instructions reads them
    /// here. Returns `None` when the URI is not an advertised resource.
    pub fn read_skill_file(&self, uri: &str) -> Option<&Vec<u8>> {
        self.flat_files.get(uri)
    }
}

// ===========================================================================
// Tool: worst_day_ever_assess
// ===========================================================================

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct AssessParams {
    /// Path to the project to assess.
    #[schemars(description = "Absolute path to the project directory to stress-test")]
    pub project_path: String,
    /// Optional label used in the report title.
    #[schemars(description = "Human-readable project name (defaults to the directory name)")]
    pub project_name: Option<String>,
}

/// Structured result of an assessment.
///
/// This mirrors the markdown report and is advertised to clients as the tool's
/// `outputSchema`; the tool therefore MUST return it as `structuredContent`.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct AssessOutput {
    /// Human-readable project name.
    pub project_name: String,
    /// Absolute path that was assessed.
    pub project_path: String,
    /// URI of the skill describing the assessment workflow.
    pub skill_uri: String,
    /// Number of source files found.
    pub source_files: usize,
    /// Number of Python source files found.
    pub python_files: usize,
    /// Number of JavaScript/TypeScript source files found.
    pub js_ts_files: usize,
    /// Number of Rust source files found.
    pub rust_files: usize,
    /// Directories that look like test suites.
    pub test_dirs: Vec<String>,
    /// Probable entry points.
    pub entry_points: Vec<String>,
    /// Suggested sandbox target for the assessment.
    pub test_hook: String,
    /// The adversarial dimensions to execute, in order.
    pub dimensions: Vec<String>,
    /// Non-negotiable safeguards for the assessment run.
    pub safeguards: Vec<String>,
}

/// The adversarial dimensions the assessment covers, in execution order.
const DIMENSIONS: [&str; 8] = [
    "Input Boundary",
    "State Machine Torture",
    "Temporal/Timing",
    "AuthN/Z Shadow",
    "Data Integrity Cascade",
    "Concurrent Load",
    "External Dependency Failure",
    "Brownfield Log Mining",
];

/// Non-negotiable safeguards for an assessment run.
const SAFEGUARDS: [&str; 6] = [
    "no real data",
    "no secrets",
    "sandboxed execution",
    "no external calls",
    "bounded 30s/flow",
    "no mutation side effects",
];

/// Render a list of labels as a numbered markdown list.
fn numbered_list(items: &[&str]) -> String {
    items
        .iter()
        .enumerate()
        .map(|(i, item)| format!("{}. {}", i + 1, item))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The MIME type for a resource, inferred from its file extension.
///
/// A hardcoded `text/markdown` mislabels JSON, SVG and Python resources and
/// tells the client the wrong thing about the bytes it is about to parse.
pub fn mime_for_uri(uri: &str) -> &'static str {
    let file = uri.rsplit('/').next().unwrap_or(uri);
    let Some((_, ext)) = file.rsplit_once('.') else {
        return "text/markdown";
    };
    match ext.to_ascii_lowercase().as_str() {
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "csv" => "text/csv",
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" => "text/javascript",
        "py" => "text/x-python",
        "rs" => "text/x-rust",
        "sh" | "bash" => "text/x-shellscript",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "txt" => "text/plain",
        "md" | "markdown" => "text/markdown",
        _ => "text/markdown",
    }
}

/// Read a colon-separated list of allowed roots from an environment variable.
///
/// Returns `None` when the variable is unset or holds no entries, so the
/// caller can decide its own default.
pub fn allowed_roots_from_env(var: &str) -> Option<Vec<PathBuf>> {
    let raw = std::env::var(var).ok()?;
    let roots: Vec<PathBuf> = raw
        .split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    (!roots.is_empty()).then_some(roots)
}

#[tool_router]
impl WdeServer {
    /// Run the Worst-Day-Ever adversarial assessment workflow against a project.
    #[tool(
        name = "worst_day_ever_assess",
        description = "Run the Worst-Day-Ever adversarial stress-test workflow against a project. \
                       Returns the WDE skill's dimension checklist, safeguards, and a per-project \
                       reconnaissance summary (language mix, entry points, test hooks).",
        annotations(title = "Worst-Day-Ever assessment", read_only_hint = true),
        output_schema = rmcp::handler::server::tool::schema_for_output::<AssessOutput>()
    )]
    fn worst_day_ever_assess(
        &self,
        Parameters(AssessParams {
            project_path,
            project_name,
        }): Parameters<AssessParams>,
    ) -> Result<CallToolResult, McpError> {
        let path = Path::new(&project_path);
        if !path.exists() {
            return Err(McpError::invalid_params(
                format!("project_path does not exist: {}", project_path),
                None,
            ));
        }
        if !path.is_dir() {
            return Err(McpError::invalid_params(
                format!("project_path is not a directory: {}", project_path),
                None,
            ));
        }
        if !self.project_path_is_allowed(path) {
            return Err(McpError::invalid_params(
                format!(
                    "project_path is outside the allowed roots: {}. Allowed roots: {}",
                    project_path,
                    self.allowed_roots_display()
                ),
                None,
            ));
        }

        let name = project_name.unwrap_or_else(|| {
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("project")
                .to_string()
        });

        let recon = self.recon(path);
        let skill_uri = self
            .wde_uri()
            .unwrap_or_else(|| "skill://worst-day-ever/SKILL.md".into());

        let body = format!(
            "# Worst-Day-Ever assessment: {name}\n\n\
             **Project path:** `{p}`\n\
             **Skill:** `{skill_uri}`\n\n\
             ## Reconnaissance\n\n\
             - Source files: {src}\n\
             - Python: {py} | JS/TS: {js} | Rust: {rs}\n\
             - Test dirs: {tests}\n\
             - Entry points: {entries}\n\
             - Test hook: {hook}\n\n\
             ## Dimensions to execute (in order)\n\n\
             {dimensions}\n\n\
             ## Safeguards (non-negotiable)\n\n\
             {safeguards}\n\n\
             ## Next step\n\n\
             Load the full skill at `{skill_uri}` (via `resources/read`) for the scenario\n\
             generator, the standard `wde_results.json` schema, and the renderer CLI.\n\
             `skills/get` returns frontmatter only — the body needs `resources/read`.",
            name = name,
            p = project_path,
            skill_uri = skill_uri,
            src = recon.source_files,
            py = recon.py,
            js = recon.js,
            rs = recon.rust,
            tests = if recon.test_dirs.is_empty() {
                "none".into()
            } else {
                recon.test_dirs.join(", ")
            },
            entries = if recon.entry_points.is_empty() {
                "none detected".into()
            } else {
                recon.entry_points.join(", ")
            },
            hook = recon.test_hook,
            dimensions = numbered_list(&DIMENSIONS),
            safeguards = numbered_list(&SAFEGUARDS),
        );

        let output = AssessOutput {
            project_name: name.clone(),
            project_path: project_path.clone(),
            skill_uri: skill_uri.clone(),
            source_files: recon.source_files,
            python_files: recon.py,
            js_ts_files: recon.js,
            rust_files: recon.rust,
            test_dirs: recon.test_dirs.clone(),
            entry_points: recon.entry_points.clone(),
            test_hook: recon.test_hook.clone(),
            dimensions: DIMENSIONS.iter().map(|d| d.to_string()).collect(),
            safeguards: SAFEGUARDS.iter().map(|s| s.to_string()).collect(),
        };

        // The tool declares an `outputSchema`, so the result MUST carry matching
        // `structuredContent`. Keep the markdown report as the content block so
        // a reader that ignores structured output still gets the narrative.
        let mut result = CallToolResult::structured(
            serde_json::to_value(&output)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        );
        result.content = vec![ContentBlock::text(body)];
        Ok(result)
    }
}

/// Lightweight, read-only reconnaissance of a project directory.
struct Recon {
    source_files: usize,
    py: usize,
    js: usize,
    rust: usize,
    test_dirs: Vec<String>,
    entry_points: Vec<String>,
    test_hook: String,
}

impl WdeServer {
    fn recon(&self, root: &Path) -> Recon {
        let mut recon = Recon {
            source_files: 0,
            py: 0,
            js: 0,
            rust: 0,
            test_dirs: Vec::new(),
            entry_points: Vec::new(),
            test_hook: "none detected — assessment must use dry-run mode".into(),
        };
        self.walk_recon(root, root, &mut recon, 0);
        recon.test_dirs.sort();
        recon.entry_points.sort();
        if !recon.test_dirs.is_empty() {
            recon.test_hook = format!("sandbox candidate: {}", recon.test_dirs.join(", "));
        }
        recon
    }

    fn walk_recon(&self, root: &Path, dir: &Path, recon: &mut Recon, depth: usize) {
        if depth > 5 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            if path.is_dir() {
                if (name == "tests" || name == "test")
                    && let Ok(rel) = path.strip_prefix(root)
                {
                    recon.test_dirs.push(rel.to_string_lossy().to_string());
                }
                self.walk_recon(root, &path, recon, depth + 1);
                continue;
            }
            match path.extension().and_then(|s| s.to_str()) {
                Some("py") => {
                    recon.py += 1;
                    recon.source_files += 1;
                    if matches!(
                        name.as_str(),
                        "main.py" | "app.py" | "cli.py" | "__main__.py"
                    ) {
                        recon.entry_points.push(name);
                    }
                }
                Some("js") | Some("ts") | Some("tsx") | Some("jsx") => {
                    recon.js += 1;
                    recon.source_files += 1;
                }
                Some("rs") => {
                    recon.rust += 1;
                    recon.source_files += 1;
                    if name == "main.rs" {
                        recon.entry_points.push("src/main.rs".into());
                    }
                }
                _ => {}
            }
        }
    }
}

// ===========================================================================
// ServerHandler — tools (via #[tool_handler]) + skills (manual, SEP-2640)
// ===========================================================================
//
// NOTE: the skills trait methods are implemented by hand here (matching the
// compiling `skill_fs_server.rs` example) because `#[skill_handler]` on this
// branch does not generate them. Capabilities, however, DO use the SDK helper
// `enable_skills_extension()` — see `get_info` below.

#[tool_handler]
impl ServerHandler for WdeServer {
    fn get_info(&self) -> InitializeResult {
        // Use the SDK helper rather than hand-rolling the extension map.
        // `enable_skills_extension()` (rmcp 3.5.1,
        // crates/rmcp/src/model/capabilities.rs:444) inserts the SEP-2640
        // extension with `directoryRead: true`. The previous hand-rolled
        // `serde_json::Map::new()` advertised the extension with NO content,
        // so a client could not tell directory reads were supported.
        //
        // `enable_resources()` is required SEPARATELY: this revision of the SDK
        // does not auto-add `resources` when the skills extension is declared,
        // and this server implements `resources/read` (below) plus
        // `resources/directory/read`. A spec-conformant client gates on the
        // declared capability, so omitting it made the skill body unreachable.
        let caps = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_skills_extension()
            .build();

        InitializeResult::new(caps)
            .with_server_info(Implementation::new(
                "wde-mcp-server",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Worst-Day-Ever adversarial stress-testing. Call `worst_day_ever_assess` \
                 with a project path, then read the skill at \
                 skill://worst-day-ever/SKILL.md via `resources/read` — `skills/get` \
                 returns frontmatter only, not the skill body.",
            )
    }

    async fn skills_list(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<SkillsListResult, McpError> {
        let mut skills: Vec<SkillEntry> = self.skills.values().cloned().collect();
        skills.sort_by(|a, b| a.uri.cmp(&b.uri));
        Ok(SkillsListResult::new(skills))
    }

    async fn skills_get(
        &self,
        request: SkillsGetRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<SkillsGetResult, McpError> {
        // Accept both the canonical `skill://<path>/SKILL.md` form and the bare
        // `skill://<path>` root form, so an agent that guesses either one works.
        let uri = &request.uri;
        let normalized = if self.skills.contains_key(uri) {
            uri.clone()
        } else {
            format!("{}/SKILL.md", uri.trim_end_matches('/'))
        };
        match self.skills.get(&normalized) {
            Some(skill) => Ok(SkillsGetResult::new(skill.clone())),
            None => Err(McpError::invalid_params(
                format!(
                    "skill not found: {}. Known skills: {}. Use the exact uri from skills/list.",
                    request.uri,
                    self.skills.keys().cloned().collect::<Vec<_>>().join(", ")
                ),
                None,
            )),
        }
    }

    async fn resources_directory_read(
        &self,
        request: skills::ResourcesDirectoryReadRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<skills::ResourcesDirectoryReadResult, McpError> {
        // Accept either the skill ROOT uri (`skill://worst-day-ever`) or the
        // SKILL.md uri (`skill://worst-day-ever/SKILL.md`); the file map is
        // keyed by the root form.
        let root_uri = request
            .uri
            .strip_suffix("/SKILL.md")
            .unwrap_or(&request.uri);
        let children = self
            .dir_resources
            .get(root_uri)
            .cloned()
            .unwrap_or_default();
        let mut result = skills::ResourcesDirectoryReadResult::new(children);
        let supports_cache = context
            .protocol_version()
            .is_some_and(|v| v.as_str() >= ProtocolVersion::V_2026_07_28.as_str());
        if supports_cache {
            result.ttl_ms = Some(600_000);
            result.cache_scope = Some("public".to_string());
        }
        Ok(result)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        // `resources/list` must agree with `resources/read`. The server declares
        // the `resources` capability, so a client that enumerates must actually
        // receive the skill files instead of an empty catalogue — otherwise it
        // concludes there is nothing to read and never loads the skill body.
        let mut seen = HashSet::new();
        let mut all: Vec<Resource> = Vec::new();
        for children in self.dir_resources.values() {
            for resource in children {
                if seen.insert(resource.uri.clone()) {
                    all.push(resource.clone());
                }
            }
        }
        all.sort_by(|a, b| a.uri.cmp(&b.uri));
        Ok(ListResourcesResult::with_all_items(all))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let bytes = self.flat_files.get(&request.uri).ok_or_else(|| {
            McpError::invalid_params(format!("resource not found: {}", request.uri), None)
        })?;

        // Detect binary content and return base64 for non-UTF-8 files.
        let contents = if let Ok(text) = std::str::from_utf8(bytes) {
            ResourceContents::text(text.to_string(), request.uri.clone())
                .with_mime_type(mime_for_uri(&request.uri))
        } else {
            ResourceContents::blob(
                base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes),
                request.uri.clone(),
            )
        };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}
