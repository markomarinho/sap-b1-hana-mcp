pub mod hana;
pub mod mock;

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub row_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableSummary {
    pub table_name: String,
    pub table_type: String,
    pub record_count: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub column_name: String,
    pub data_type: String,
    pub length: Option<i64>,
    pub is_nullable: bool,
    pub comments: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UdfInfo {
    pub table_id: String,
    pub column_name: String,
    pub alias_id: String,
    pub description: String,
    pub type_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UdtInfo {
    pub table_name: String,
    pub db_table_name: String,
    pub description: String,
    pub object_type: String,
}

#[async_trait]
pub trait DatabaseBackend: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn schema_name(&self) -> &str;

    async fn execute_query(&self, sql: &str) -> Result<QueryResult>;
    async fn list_tables(&self, filter: Option<&str>, limit: usize) -> Result<Vec<TableSummary>>;
    async fn describe_table(&self, table_name: &str) -> Result<Vec<ColumnInfo>>;
    async fn list_udfs(&self, table_name: Option<&str>) -> Result<Vec<UdfInfo>>;
    async fn list_udts(&self) -> Result<Vec<UdtInfo>>;
}

/// Validates a SQL identifier (schema or table name) to prevent injection in metadata queries.
pub fn validate_identifier(ident: &str) -> Result<()> {
    if ident.is_empty() {
        anyhow::bail!("Identifier cannot be empty");
    }
    let valid = ident
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '@' || c == '-');
    if !valid {
        anyhow::bail!("Invalid identifier: '{}'", ident);
    }
    Ok(())
}
