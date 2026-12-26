//! Streamable HTTP transport entry point (for the MCP Inspector web UI).
//!
//! Serves the WDE MCP server at http://127.0.0.1:3001/mcp

use std::{path::PathBuf, sync::Arc};

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use tokio::net::TcpListener;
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

    // The HTTP transport is reachable by any local process, so the assessment
    // tool is confined: to WDE_ALLOWED_ROOTS when set, otherwise to the
    // directory the server was launched from.
    let allowed_roots = wde_mcp_server::allowed_roots_from_env("WDE_ALLOWED_ROOTS")
        .or_else(|| std::env::current_dir().ok().map(|cwd| vec![cwd]));
    match &allowed_roots {
        Some(roots) => tracing::info!(
            "assessment confined to: {}",
            roots
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => tracing::warn!(
            "assessment is UNRESTRICTED (no allowed root could be determined); \
             set WDE_ALLOWED_ROOTS to confine it"
        ),
    }

    // Spec 2026-07-28 requires servers to validate the Origin header and to
    // answer 403 when it is present and invalid. rmcp leaves `allowed_origins`
    // empty by default, which skips the check entirely, so opt in explicitly.
    let allowed_origins: Vec<String> = std::env::var("WDE_ALLOWED_ORIGINS")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|origins| !origins.is_empty())
        .unwrap_or_else(|| {
            vec![
                "http://localhost:*".to_string(),
                "http://127.0.0.1:*".to_string(),
            ]
        });
    tracing::info!("allowed Origins: {}", allowed_origins.join(", "));

    let root_for_factory = root.clone();
    let roots_for_factory = allowed_roots.clone();
    let service: StreamableHttpService<WdeServer, LocalSessionManager> = StreamableHttpService::new(
        move || {
            WdeServer::from_root_with_allowed_roots(&root_for_factory, roots_for_factory.clone())
                .map_err(std::io::Error::other)
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_allowed_origins(allowed_origins),
    );

    let app = axum::Router::new().nest_service("/mcp", service);
    let port = std::env::var("WDE_HTTP_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(3001);
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr).await?;
    tracing::info!(
        "WDE MCP server (HTTP) listening on http://{addr}/mcp  (root: {})",
        root.display()
    );
    // Graceful shutdown on SIGTERM/SIGINT.
    let shutdown = async {
        let ctrl_c = async {
            tokio::signal::ctrl_c()
                .await
                .expect("failed to install Ctrl+C handler");
        };

        #[cfg(unix)]
        let terminate = async {
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("failed to install SIGTERM handler")
                .recv()
                .await;
        };

        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
        tracing::info!("shutdown signal received, draining connections");
    };

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}
