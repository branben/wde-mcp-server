//! stdio transport entry point.

use std::path::PathBuf;

use rmcp::ServiceExt;
use tracing_subscriber::EnvFilter;
use wde_mcp_server::WdeServer;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive("info".parse()?))
        .with_writer(std::io::stderr)
        .init();

    let root = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./skills"));

    // The stdio transport's parent process is trusted, so the assessment tool is
    // unrestricted unless WDE_ALLOWED_ROOTS explicitly confines it.
    let allowed_roots = wde_mcp_server::allowed_roots_from_env("WDE_ALLOWED_ROOTS");
    if let Some(roots) = &allowed_roots {
        tracing::info!(
            "assessment confined to: {}",
            roots
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    let server = WdeServer::from_root_with_allowed_roots(&root, allowed_roots)
        .map_err(|e| format!("failed to load skills from {}: {}", root.display(), e))?;

    tracing::info!("WDE MCP server (stdio) starting (root: {})", root.display());

    let transport = rmcp::transport::stdio();
    let service = server.serve(transport).await?;
    service.waiting().await?;
    Ok(())
}
