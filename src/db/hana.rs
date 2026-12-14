use crate::config::Config;
use crate::db::{
    validate_identifier, ColumnInfo, DatabaseBackend, QueryResult, TableSummary, UdfInfo, UdtInfo,
};
use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use hdbconnect::{ConnectParams, Connection, HdbValue};
use serde_json::Value;
use std::time::Duration;

pub struct HanaBackend {
    connect_params: ConnectParams,
    schema: String,
    timeout: Duration,
}

impl HanaBackend {
    pub fn new(config: &Config) -> Result<Self> {
        if config.hana_user.is_empty() {
            anyhow::bail!("HANA_USER must be set when running in live SAP HANA mode (or pass --mock)");
        }
        validate_identifier(&config.hana_schema)?;

        let mut builder = ConnectParams::builder();
        builder
            .hostname(&config.hana_host)
            .port(config.hana_port)
            .dbuser(&config.hana_user)
            .password(&config.hana_password);

        if config.hana_tls {
            builder.tls_without_server_verification();
        }

        let connect_params = builder
            .build()
            .context("Failed to build SAP HANA connection parameters")?;

        Ok(Self {
            connect_params,
            schema: config.hana_schema.clone(),
            timeout: Duration::from_secs(config.query_timeout_secs),
        })
    }

    async fn run_blocking<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(Connection, String) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let params = self.connect_params.clone();
        let schema = self.schema.clone();
        let timeout = self.timeout;

        let handle = tokio::task::spawn_blocking(move || {
            let conn = Connection::new(params).context("Failed to connect to SAP HANA")?;
            let set_schema_sql = format!(r#"SET SCHEMA "{}""#, schema);
            conn.exec(&set_schema_sql)
                .with_context(|| format!("Failed to set HANA schema to {}", schema))?;
            f(conn, schema)
        });

        match tokio::time::timeout(timeout, handle).await {
            Ok(Ok(res)) => res,
            Ok(Err(join_err)) => Err(anyhow!("Worker task panicked: {}", join_err)),
            Err(_) => Err(anyhow!(
                "Query timed out after {} seconds",
                timeout.as_secs()
            )),
        }
    }
}

#[async_trait]
impl DatabaseBackend for HanaBackend {
    fn backend_name(&self) -> &'static str {
        "sap-hana"
    }

    fn schema_name(&self) -> &str {
        &self.schema
    }

    async fn execute_query(&self, sql: &str) -> Result<QueryResult> {
        let sql = sql.to_string();
        self.run_blocking(move |conn, _schema| {
            let rs = conn
                .query(&sql)
                .context("SAP HANA query execution failed")?;

            let metadata = rs.metadata();
            let columns: Vec<String> = metadata
                .iter()
                .map(|field| field.displayname().to_string())
                .collect();

            let mut rows = Vec::new();
            for row_res in rs {
                let row = row_res.context("Failed to read row from SAP HANA")?;
                let mut json_row = Vec::with_capacity(columns.len());
                for val in row {
                    json_row.push(hdb_value_to_json(val));
                }
                rows.push(json_row);
            }

            let row_count = rows.len();
            Ok(QueryResult {
                columns,
                rows,
                row_count,
            })
        })
        .await
    }

    async fn list_tables(&self, filter: Option<&str>, limit: usize) -> Result<Vec<TableSummary>> {
        let filter = filter.map(|s| s.to_uppercase());
        self.run_blocking(move |conn, schema| {
            // Query SYS.TABLES (readable without CATALOG READ privilege, unlike SYS.M_TABLES)
            let mut stmt = conn.prepare(
                r#"
                SELECT "TABLE_NAME", "TABLE_TYPE"
                FROM "SYS"."TABLES"
                WHERE "SCHEMA_NAME" = ?
                  AND (? = '' OR UPPER("TABLE_NAME") LIKE '%' || ? || '%')
                ORDER BY "TABLE_NAME"
                LIMIT ?
                "#,
            )?;
            let f = filter.unwrap_or_default();
            let rs = stmt
                .execute(&(schema, f.clone(), f, limit as i64))
                .with_context(|| {
                    "Unable to query SYS.TABLES (this HANA user may lack catalog privileges; use search_b1_tables and list_udts instead)"
                })?
                .into_result_set()?;
            let mut out = Vec::new();
            for row_res in rs {
                let mut row = row_res?;
                let table_name: String = row.next_value().unwrap().try_into()?;
                let table_type: String = row.next_value().unwrap().try_into()?;
                out.push(TableSummary {
                    table_name,
                    table_type,
                    record_count: None,
                });
            }
            Ok(out)
        })
        .await
    }

    async fn describe_table(&self, table_name: &str) -> Result<Vec<ColumnInfo>> {
        validate_identifier(table_name)?;
        let table_upper = table_name.to_uppercase();
        self.run_blocking(move |conn, schema| {
            // Try SYS.TABLE_COLUMNS first; if the HANA user lacks catalog privileges,
            // fall back to zero-row result-set metadata (works for any user with SELECT on the table).
            let sys_attempt = (|| -> Result<Vec<ColumnInfo>> {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT "COLUMN_NAME", "DATA_TYPE_NAME", "LENGTH", "IS_NULLABLE", "COMMENTS"
                    FROM "SYS"."TABLE_COLUMNS"
                    WHERE "SCHEMA_NAME" = ?
                      AND UPPER("TABLE_NAME") = ?
                    ORDER BY "POSITION"
                    "#,
                )?;
                let rs = stmt
                    .execute(&(schema, table_upper.clone()))?
                    .into_result_set()?;
                let mut cols = Vec::new();
                for row_res in rs {
                    let mut row = row_res?;
                    let column_name: String = row.next_value().unwrap().try_into()?;
                    let data_type: String = row.next_value().unwrap().try_into()?;
                    let length: Option<i64> = row.next_value().unwrap().try_into().ok();
                    let nullable_str: String = row
                        .next_value()
                        .unwrap()
                        .try_into()
                        .unwrap_or_else(|_| "TRUE".to_string());
                    let comments: Option<String> = row.next_value().unwrap().try_into().ok();
                    cols.push(ColumnInfo {
                        column_name,
                        data_type,
                        length,
                        is_nullable: nullable_str.eq_ignore_ascii_case("TRUE"),
                        comments,
                    });
                }
                Ok(cols)
            })();

            match sys_attempt {
                Ok(cols) if !cols.is_empty() => Ok(cols),
                _ => {
                    let probe_sql = format!(r#"SELECT * FROM "{}" WHERE 1 = 0"#, table_upper);
                    let rs = conn.query(&probe_sql).with_context(|| {
                        format!("Failed to inspect columns for table '{}'", table_upper)
                    })?;
                    let cols = rs
                        .metadata()
                        .iter()
                        .map(|field| ColumnInfo {
                            column_name: field.columnname().to_string(),
                            data_type: format!("{:?}", field.type_id()),
                            length: None,
                            is_nullable: field.is_nullable(),
                            comments: None,
                        })
                        .collect();
                    Ok(cols)
                }
            }
        })
        .await
    }

    async fn list_udfs(&self, table_name: Option<&str>) -> Result<Vec<UdfInfo>> {
        if let Some(t) = table_name {
            validate_identifier(t)?;
        }
        let table_filter = table_name.map(|s| s.to_uppercase()).unwrap_or_default();
        self.run_blocking(move |conn, _schema| {
            let mut stmt = conn.prepare(
                r#"
                SELECT "TableID", "AliasID", "Descr", "TypeID"
                FROM "CUFD"
                WHERE (? = '' OR UPPER("TableID") = ?)
                ORDER BY "TableID", "FieldID"
                LIMIT 200
                "#,
            )?;
            let rs = stmt
                .execute(&(table_filter.clone(), table_filter))?
                .into_result_set()?;
            let mut out = Vec::new();
            for row_res in rs {
                let mut row = row_res?;
                let table_id: String = row.next_value().unwrap().try_into()?;
                let alias_id: String = row.next_value().unwrap().try_into()?;
                let description: String = row
                    .next_value()
                    .unwrap()
                    .try_into()
                    .unwrap_or_default();
                let type_id: String = row
                    .next_value()
                    .unwrap()
                    .try_into()
                    .unwrap_or_default();
                out.push(UdfInfo {
                    table_id,
                    column_name: format!("U_{}", alias_id),
                    alias_id,
                    description,
                    type_id,
                });
            }
            Ok(out)
        })
        .await
    }

    async fn list_udts(&self) -> Result<Vec<UdtInfo>> {
        self.run_blocking(move |conn, _schema| {
            let rs = conn.query(
                r#"
                SELECT "TableName", "Descr", CAST("ObjectType" AS NVARCHAR(20))
                FROM "OUTB"
                ORDER BY "TableName"
                LIMIT 200
                "#,
            )?;
            let mut out = Vec::new();
            for row_res in rs {
                let mut row = row_res?;
                let table_name: String = row.next_value().unwrap().try_into()?;
                let description: String = row
                    .next_value()
                    .unwrap()
                    .try_into()
                    .unwrap_or_default();
                let object_type: String = row
                    .next_value()
                    .unwrap()
                    .try_into()
                    .unwrap_or_default();
                out.push(UdtInfo {
                    db_table_name: format!("@{}", table_name),
                    table_name,
                    description,
                    object_type,
                });
            }
            Ok(out)
        })
        .await
    }
}

fn hdb_value_to_json(val: HdbValue) -> Value {
    match val {
        HdbValue::NULL => Value::Null,
        HdbValue::TINYINT(v) => Value::from(v),
        HdbValue::SMALLINT(v) => Value::from(v),
        HdbValue::INT(v) => Value::from(v),
        HdbValue::BIGINT(v) => Value::from(v),
        HdbValue::REAL(v) => Value::from(v),
        HdbValue::DOUBLE(v) => Value::from(v),
        HdbValue::BOOLEAN(v) => Value::from(v),
        HdbValue::STRING(s) => Value::String(s),
        other => Value::String(other.to_string()),
    }
}
