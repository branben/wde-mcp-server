//! Regression guards for the agent-drive path.
//!
//! An agent discovers a skill via `skills/list`, then must be able to read the
//! skill's *body* — the instructions it is supposed to follow. `skills/get`
//! returns frontmatter only, so the body is reachable exclusively through
//! `resources/read` on the skill's `SKILL.md` URI. That path once returned
//! "resource not found" because `SKILL.md` was excluded from the resource map,
//! which silently made the server unusable to an agent that followed its own
//! instructions. These tests exist so that cannot regress silently again.

use wde_mcp_server::WdeServer;

fn skill_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("skills")
}

#[test]
fn skill_md_is_advertised_in_resources() {
    let server = WdeServer::from_root(skill_root()).expect("load skills");
    let skills = server.list_skills();
    assert_eq!(skills.len(), 1, "expected exactly one skill");

    let entry = &skills[0];
    let resources = entry
        .resources
        .as_ref()
        .expect("skill should advertise resources");
    let uris: Vec<String> = match resources {
        rmcp::model::SkillResources::FileList(files) => {
            files.iter().map(|f| f.uri.clone()).collect()
        }
        other => panic!("expected a static file list, got {other:?}"),
    };

    assert!(
        uris.iter().any(|u| u.ends_with("/SKILL.md")),
        "SKILL.md must be in the advertised resource list (spec: resources MUST be complete); got {uris:?}"
    );
}

/// The regression that mattered: reading the skill body must work.
#[test]
fn skill_body_is_readable_via_resource_uri() {
    let server = WdeServer::from_root(skill_root()).expect("load skills");
    let uri = "skill://worst-day-ever/SKILL.md";

    let bytes = server.read_skill_file(uri).unwrap_or_else(|| {
        panic!("{uri} must be readable — it is the only path to the skill body")
    });

    let text = String::from_utf8_lossy(bytes);
    assert!(
        text.contains("# Worst-Day-Ever"),
        "the skill body (not just frontmatter) must be returned"
    );
}

/// An agent may guess either the canonical `.../SKILL.md` form or the bare root.
#[test]
fn both_uri_forms_resolve_to_the_same_skill() {
    let server = WdeServer::from_root(skill_root()).expect("load skills");

    let canonical = server.get_skill("skill://worst-day-ever/SKILL.md");
    let bare = server.get_skill("skill://worst-day-ever");

    assert!(canonical.is_some(), "canonical form must resolve");
    assert!(bare.is_some(), "bare root form must also resolve");
    assert_eq!(
        canonical.unwrap().uri,
        bare.unwrap().uri,
        "both forms must resolve to the same skill"
    );
}

/// Every advertised resource must actually be readable — an advertised-but-
/// unreadable resource is worse than an absent one, because it looks complete.
#[test]
fn every_advertised_resource_is_readable() {
    let server = WdeServer::from_root(skill_root()).expect("load skills");
    let skills = server.list_skills();
    let resources = skills[0].resources.as_ref().expect("resources");

    let uris: Vec<String> = match resources {
        rmcp::model::SkillResources::FileList(files) => {
            files.iter().map(|f| f.uri.clone()).collect()
        }
        other => panic!("expected a static file list, got {other:?}"),
    };

    for uri in &uris {
        assert!(
            server.read_skill_file(uri).is_some(),
            "advertised resource {uri} is not readable"
        );
    }
}

/// The MIME type must describe the actual file. A hardcoded `text/markdown`
/// label lies to the client about JSON, SVG and Python resources.
#[test]
fn mime_type_follows_the_file_extension() {
    assert_eq!(
        wde_mcp_server::mime_for_uri("skill://worst-day-ever/SKILL.md"),
        "text/markdown"
    );
    assert_eq!(
        wde_mcp_server::mime_for_uri("skill://worst-day-ever/scripts/wde_config.json"),
        "application/json"
    );
    assert_eq!(
        wde_mcp_server::mime_for_uri("skill://worst-day-ever/assets/terminal.svg"),
        "image/svg+xml"
    );
    assert_eq!(
        wde_mcp_server::mime_for_uri("skill://worst-day-ever/scripts/render_report.py"),
        "text/x-python"
    );
}

/// With an allowlist configured, the assessment tool must not be able to walk
/// an arbitrary absolute path. Canonicalization matters: `..` segments and
/// symlinks must not escape a permitted root.
#[test]
fn allowed_roots_confine_the_assessment_tool() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let server =
        WdeServer::from_root_with_allowed_roots(skill_root(), Some(vec![repo.to_path_buf()]))
            .expect("load skills");

    assert!(
        server.project_path_is_allowed(repo),
        "the allowed root itself must be permitted"
    );
    assert!(
        server.project_path_is_allowed(&repo.join("skills")),
        "a directory inside an allowed root must be permitted"
    );
    assert!(
        !server.project_path_is_allowed(std::path::Path::new("/")),
        "the filesystem root must never be permitted"
    );
    assert!(
        !server.project_path_is_allowed(std::path::Path::new("/etc")),
        "a directory outside every allowed root must be refused"
    );
    assert!(
        !server.project_path_is_allowed(&repo.join("..")),
        "a parent directory must not be permitted by a child root"
    );
}

/// No allowlist means unrestricted — the stdio transport trusts its parent.
#[test]
fn no_allowlist_means_unrestricted() {
    let server = WdeServer::from_root(skill_root()).expect("load skills");
    assert!(server.project_path_is_allowed(std::path::Path::new("/")));
}
