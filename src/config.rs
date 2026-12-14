use clap::Parser;
use std::path::PathBuf;

#[derive(Debug, Clone, Parser)]
#[command(
    name = "sap-b1-hana-mcp",
    version,
    about = "Open-source MCP server for SAP Business One on SAP HANA (read-only SQL & B1 schema intelligence)"
)]
pub struct Config {
    /// Run against the built-in offline SAP B1 demo database (no SAP HANA server required)
    #[arg(long, env = "B1_MCP_MOCK", default_value_t = false)]
    pub mock: bool,

    /// SAP HANA hostname or IP
    #[arg(long, env = "HANA_HOST", default_value = "localhost")]
    pub hana_host: String,

    /// SAP HANA SQL port (typically 30015 for single-container or 30013/30041 for tenant DB)
    #[arg(long, env = "HANA_PORT", default_value_t = 30015)]
    pub hana_port: u16,

    /// SAP HANA read-only database user
    #[arg(long, env = "HANA_USER", default_value = "")]
    pub hana_user: String,

    /// SAP HANA database password
    #[arg(long, env = "HANA_PASSWORD", default_value = "")]
    pub hana_password: String,

    /// SAP Business One company database schema (e.g., SBODEMOUS)
    #[arg(long, env = "HANA_SCHEMA", default_value = "SBODEMOUS")]
    pub hana_schema: String,

    /// Enable TLS for SAP HANA connection
    #[arg(long, env = "HANA_TLS", default_value_t = false)]
    pub hana_tls: bool,

    /// Optional directory containing custom/override tables.yaml, joins.yaml, roles.yaml, and hana_sql_guide.md
    #[arg(long, env = "B1_MCP_METADATA_DIR")]
    pub metadata_dir: Option<PathBuf>,

    /// Optional access-control role name from roles.yaml (e.g., sales_rep, warehouse, finance)
    #[arg(long, env = "B1_MCP_ROLE")]
    pub role: Option<String>,

    /// Maximum rows returned per query (enforced automatically by the SQL guard)
    #[arg(long, env = "B1_MCP_MAX_ROWS", default_value_t = 200)]
    pub max_rows: usize,

    /// Query execution timeout in seconds
    #[arg(long, env = "B1_MCP_QUERY_TIMEOUT_SECS", default_value_t = 30)]
    pub query_timeout_secs: u64,
}
