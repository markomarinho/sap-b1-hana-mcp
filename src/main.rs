mod config;
mod db;
mod mcp;
mod metadata;
mod sql_guard;

use crate::config::Config;
use crate::db::hana::HanaBackend;
use crate::db::mock::MockB1Backend;
use crate::db::DatabaseBackend;
use crate::mcp::SapB1McpServer;
use crate::metadata::B1Metadata;
use anyhow::Result;
use clap::Parser;
use rmcp::transport::stdio;
use rmcp::ServiceExt;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    // Load .env if present (ignore if missing)
    let _ = dotenvy::dotenv();

    // IMPORTANT: MCP stdio servers must log ONLY to stderr so stdout remains pure JSON-RPC
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_ansi(false)
        .init();

    let config = Config::parse();
    let metadata = Arc::new(B1Metadata::load(config.metadata_dir.as_deref())?);

    let backend: Arc<dyn DatabaseBackend> = if config.mock {
        tracing::info!(
            schema = %config.hana_schema,
            "Starting sap-b1-hana-mcp in MOCK mode (in-memory SAP B1 demo database)"
        );
        Arc::new(MockB1Backend::new(&config.hana_schema)?)
    } else {
        tracing::info!(
            host = %config.hana_host,
            port = config.hana_port,
            schema = %config.hana_schema,
            tls = config.hana_tls,
            "Starting sap-b1-hana-mcp in LIVE SAP HANA mode"
        );
        Arc::new(HanaBackend::new(&config)?)
    };

    let server = SapB1McpServer::new(backend, metadata, config.max_rows);
    let service = server.serve(stdio()).await?;
    service.waiting().await?;

    Ok(())
}
