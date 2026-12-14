use crate::db::DatabaseBackend;
use crate::metadata::{B1Metadata, RolePolicy};
use crate::sql_guard::validate_and_limit;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, Content, Implementation, ServerCapabilities, ServerInfo};
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
pub struct SapB1McpServer {
    db: Arc<dyn DatabaseBackend>,
    metadata: Arc<B1Metadata>,
    max_rows: usize,
    role_name: Option<String>,
    role_policy: Option<RolePolicy>,
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchB1TablesArgs {
    /// Keyword to search across table names, descriptions, notes, and key columns (e.g., "invoice", "stock", "OCRD")
    #[serde(default)]
    pub query: String,
    /// Optional SAP B1 module filter (e.g., "Sales", "Purchasing", "Inventory", "Business Partners", "Finance", "Banking", "System")
    #[serde(default)]
    pub module: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListDbTablesArgs {
    /// Optional substring filter for table names (case-insensitive)
    #[serde(default)]
    pub filter: Option<String>,
    /// Maximum number of tables to return (default 50, max 200)
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DescribeTableArgs {
    /// Exact SAP B1 table name (e.g., "OINV", "INV1", "OCRD", "OITM")
    pub table_name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListUdfsArgs {
    /// Optional SAP B1 table name to filter UDFs (e.g., "OINV", "OCRD"). Omit to list across all tables.
    #[serde(default)]
    pub table_name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct JoinPatternsArgs {
    /// Optional keyword or table name to filter SAP B1 SQL join recipes (e.g., "OINV", "inventory", "aging")
    #[serde(default)]
    pub keyword: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SqlQueryArgs {
    /// Read-only SAP HANA SQL query (SELECT or WITH ... SELECT). Always double-quote mixed-case SAP B1 identifiers.
    pub sql: String,
    /// Optional row limit override (cannot exceed the server's configured max_rows)
    #[serde(default)]
    pub max_rows: Option<usize>,
}

#[tool_router]
impl SapB1McpServer {
    pub fn new(
        db: Arc<dyn DatabaseBackend>,
        metadata: Arc<B1Metadata>,
        max_rows: usize,
        active_role: Option<(String, RolePolicy)>,
    ) -> Self {
        let (role_name, role_policy) = match active_role {
            Some((name, policy)) => (Some(name), Some(policy)),
            None => (None, None),
        };
        Self {
            db,
            metadata,
            max_rows,
            role_name,
            role_policy,
            tool_router: Self::tool_router(),
        }
    }

    fn is_table_allowed(&self, table: &str) -> bool {
        self.role_policy
            .as_ref()
            .map(|p| p.is_table_allowed(table))
            .unwrap_or(true)
    }

    fn is_column_denied(&self, col: &str) -> bool {
        self.role_policy
            .as_ref()
            .map(|p| p.is_column_denied(col))
            .unwrap_or(false)
    }

    #[tool(
        description = "Search the curated SAP Business One table dictionary by keyword or business module. Use this first to discover which SAP B1 tables (e.g., OINV, INV1, OCRD, OITM) hold the data you need."
    )]
    async fn search_b1_tables(
        &self,
        Parameters(args): Parameters<SearchB1TablesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let matches: Vec<_> = self
            .metadata
            .search_tables(&args.query, args.module.as_deref())
            .into_iter()
            .filter(|t| self.is_table_allowed(&t.name))
            .map(|t| {
                let mut cloned = t.clone();
                if self.role_policy.is_some() {
                    cloned.key_columns.retain(|col, _| !self.is_column_denied(col));
                }
                cloned
            })
            .collect();
        let payload = json!({
            "role": self.role_name,
            "match_count": matches.len(),
            "tables": matches,
        });
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string_pretty(&payload).unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "List actual tables present in the connected SAP B1 database schema along with record counts."
    )]
    async fn list_db_tables(
        &self,
        Parameters(args): Parameters<ListDbTablesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let limit = args.limit.unwrap_or(50).clamp(1, 200);
        match self.db.list_tables(args.filter.as_deref(), limit).await {
            Ok(tables) => {
                let tables: Vec<_> = tables
                    .into_iter()
                    .filter(|t| self.is_table_allowed(&t.table_name))
                    .collect();
                let payload = json!({
                    "backend": self.db.backend_name(),
                    "schema": self.db.schema_name(),
                    "role": self.role_name,
                    "table_count": tables.len(),
                    "tables": tables,
                });
                Ok(CallToolResult::success(vec![Content::text(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )]))
            }
            Err(err) => Ok(CallToolResult::error(vec![Content::text(format!(
                "Failed to list database tables: {err:#}"
            ))])),
        }
    }

    #[tool(
        description = "Inspect a SAP B1 table's live database columns merged with curated SAP B1 descriptions, primary keys, gotchas, and custom User-Defined Field (UDF) descriptions."
    )]
    async fn describe_table(
        &self,
        Parameters(args): Parameters<DescribeTableArgs>,
    ) -> Result<CallToolResult, McpError> {
        let table_upper = args.table_name.trim().to_uppercase();
        if !self.is_table_allowed(&table_upper) {
            return Ok(CallToolResult::error(vec![Content::text(format!(
                "Access denied by active role '{}': table '{}' is not permitted.",
                self.role_name.as_deref().unwrap_or("default"),
                table_upper
            ))]));
        }

        let db_cols = match self.db.describe_table(&table_upper).await {
            Ok(cols) => cols,
            Err(err) => {
                return Ok(CallToolResult::error(vec![Content::text(format!(
                    "Failed to describe table '{}': {err:#}",
                    table_upper
                ))]));
            }
        };

        let udfs = self
            .db
            .list_udfs(Some(&table_upper))
            .await
            .unwrap_or_default();
        let udf_map: HashMap<String, String> = udfs
            .into_iter()
            .map(|u| (u.column_name.to_uppercase(), u.description))
            .collect();

        let curated = self.metadata.get_table(&table_upper);

        let enriched_columns: Vec<serde_json::Value> = db_cols
            .into_iter()
            .filter(|c| !self.is_column_denied(&c.column_name))
            .map(|c| {
                let curated_desc = curated.and_then(|t| {
                    t.key_columns
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(&c.column_name))
                        .map(|(_, v)| v.clone())
                });
                let udf_desc = udf_map.get(&c.column_name.to_uppercase()).cloned();
                let description = curated_desc.or(udf_desc).or(c.comments);

                json!({
                    "column_name": c.column_name,
                    "data_type": c.data_type,
                    "length": c.length,
                    "is_nullable": c.is_nullable,
                    "is_udf": c.column_name.starts_with("U_"),
                    "description": description,
                })
            })
            .collect();

        let payload = json!({
            "table_name": table_upper,
            "schema": self.db.schema_name(),
            "role": self.role_name,
            "curated_metadata": curated.map(|t| json!({
                "module": t.module,
                "doc_type": t.doc_type,
                "description": t.description,
                "primary_key": t.primary_key,
                "notes": t.notes,
            })),
            "column_count": enriched_columns.len(),
            "columns": enriched_columns,
        });

        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string_pretty(&payload).unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "List SAP B1 User-Defined Fields (UDFs from CUFD) with their U_ column names and human-readable descriptions."
    )]
    async fn list_udfs(
        &self,
        Parameters(args): Parameters<ListUdfsArgs>,
    ) -> Result<CallToolResult, McpError> {
        if let Some(ref tbl) = args.table_name {
            if !self.is_table_allowed(tbl) {
                return Ok(CallToolResult::error(vec![Content::text(format!(
                    "Access denied by active role '{}': table '{}' is not permitted.",
                    self.role_name.as_deref().unwrap_or("default"),
                    tbl
                ))]));
            }
        }
        match self.db.list_udfs(args.table_name.as_deref()).await {
            Ok(udfs) => {
                let udfs: Vec<_> = udfs
                    .into_iter()
                    .filter(|u| {
                        self.is_table_allowed(&u.table_id)
                            && !self.is_column_denied(&u.column_name)
                    })
                    .collect();
                let payload = json!({
                    "udf_count": udfs.len(),
                    "udfs": udfs,
                });
                Ok(CallToolResult::success(vec![Content::text(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )]))
            }
            Err(err) => Ok(CallToolResult::error(vec![Content::text(format!(
                "Failed to list UDFs: {err:#}"
            ))])),
        }
    }

    #[tool(
        description = "List SAP B1 User-Defined Tables (UDTs from OUTB) with their @-prefixed database table names and descriptions."
    )]
    async fn list_udts(&self) -> Result<CallToolResult, McpError> {
        match self.db.list_udts().await {
            Ok(udts) => {
                let udts: Vec<_> = udts
                    .into_iter()
                    .filter(|u| self.is_table_allowed(&u.db_table_name))
                    .collect();
                let payload = json!({
                    "udt_count": udts.len(),
                    "udts": udts,
                });
                Ok(CallToolResult::success(vec![Content::text(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )]))
            }
            Err(err) => Ok(CallToolResult::error(vec![Content::text(format!(
                "Failed to list UDTs: {err:#}"
            ))])),
        }
    }

    #[tool(
        description = "Retrieve standard SAP Business One HANA SQL join patterns and reporting recipes (e.g., net sales, open orders, inventory availability, A/R aging)."
    )]
    async fn get_b1_join_patterns(
        &self,
        Parameters(args): Parameters<JoinPatternsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let patterns: Vec<_> = self
            .metadata
            .search_joins(args.keyword.as_deref())
            .into_iter()
            .filter(|p| p.tables.iter().all(|t| self.is_table_allowed(t)))
            .collect();
        let payload = json!({
            "role": self.role_name,
            "pattern_count": patterns.len(),
            "patterns": patterns,
        });
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string_pretty(&payload).unwrap_or_default(),
        )]))
    }

    #[tool(
        description = "Return the SAP HANA SQL dialect rules and SAP Business One querying conventions (double-quoted identifiers, CANCELED = 'N', net sales minus credit memos, HANA date functions)."
    )]
    async fn get_hana_sql_guide(&self) -> Result<CallToolResult, McpError> {
        Ok(CallToolResult::success(vec![Content::text(
            self.metadata.hana_sql_guide().to_string(),
        )]))
    }

    #[tool(
        description = "Validate a read-only HANA SQL query without executing it. Checks read-only policy, role table/column restrictions, and shows the effective row limit."
    )]
    async fn validate_sql(
        &self,
        Parameters(args): Parameters<SqlQueryArgs>,
    ) -> Result<CallToolResult, McpError> {
        let effective_cap = args
            .max_rows
            .map(|m| m.min(self.max_rows).max(1))
            .unwrap_or(self.max_rows);

        match validate_and_limit(&args.sql, effective_cap, self.role_policy.as_ref()) {
            Ok(validated) => {
                let payload = json!({
                    "valid": true,
                    "role": self.role_name,
                    "limit_applied": validated.limit_applied,
                    "was_rewritten": validated.was_rewritten,
                    "normalized_sql": validated.sql,
                });
                Ok(CallToolResult::success(vec![Content::text(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )]))
            }
            Err(err) => Ok(CallToolResult::error(vec![Content::text(format!(
                "SQL validation failed: {err}"
            ))])),
        }
    }

    #[tool(
        description = "Execute a read-only SAP HANA SQL query against SAP Business One and return structured rows. Enforces read-only AST validation, active role table/column restrictions, and automatic row limits."
    )]
    async fn run_query(
        &self,
        Parameters(args): Parameters<SqlQueryArgs>,
    ) -> Result<CallToolResult, McpError> {
        let effective_cap = args
            .max_rows
            .map(|m| m.min(self.max_rows).max(1))
            .unwrap_or(self.max_rows);

        let validated = match validate_and_limit(&args.sql, effective_cap, self.role_policy.as_ref())
        {
            Ok(v) => v,
            Err(err) => {
                return Ok(CallToolResult::error(vec![Content::text(format!(
                    "Blocked by read-only SQL guard: {err}"
                ))]));
            }
        };

        match self.db.execute_query(&validated.sql).await {
            Ok(result) => {
                let payload = json!({
                    "backend": self.db.backend_name(),
                    "schema": self.db.schema_name(),
                    "role": self.role_name,
                    "executed_sql": validated.sql,
                    "limit_applied": validated.limit_applied,
                    "row_count": result.row_count,
                    "columns": result.columns,
                    "rows": result.rows,
                });
                Ok(CallToolResult::success(vec![Content::text(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )]))
            }
            Err(err) => Ok(CallToolResult::error(vec![Content::text(format!(
                "Query execution failed.\nSQL: {}\nError: {err:#}\nTip: Check column casing (use double quotes like \"CardCode\") and inspect table columns with describe_table.",
                validated.sql
            ))])),
        }
    }
}

#[tool_handler]
impl ServerHandler for SapB1McpServer {
    fn get_info(&self) -> ServerInfo {
        let role_note = match (&self.role_name, &self.role_policy) {
            (Some(name), Some(policy)) => {
                let star_note = if !policy.allows_wildcard() {
                    " SELECT * is disabled for this role—always list explicit columns."
                } else {
                    ""
                };
                format!(" Active access role: '{}' ({}).{}", name, policy.description.trim(), star_note)
            }
            _ => String::new(),
        };

        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "sap-b1-hana-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(format!(
                "SAP Business One on SAP HANA read-only MCP server (backend: {}, schema: {}, max_rows: {}).{} \
                Workflow: (1) Use search_b1_tables, get_b1_join_patterns, or describe_table to confirm exact table & column names (and list_udfs for custom U_ fields). \
                (2) Follow get_hana_sql_guide: always double-quote SAP B1 table and mixed-case column names (e.g., \"OINV\".\"CardCode\") and filter \"CANCELED\" = 'N' on marketing documents. \
                (3) Execute read-only SELECT / WITH queries using run_query.",
                self.db.backend_name(),
                self.db.schema_name(),
                self.max_rows,
                role_note
            ))
    }
}
