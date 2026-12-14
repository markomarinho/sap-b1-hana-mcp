use crate::db::{
    validate_identifier, ColumnInfo, DatabaseBackend, QueryResult, TableSummary, UdfInfo, UdtInfo,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use serde_json::Value;
use std::sync::{Arc, Mutex};

/// Offline in-memory SAP Business One demo database powered by bundled SQLite.
/// Allows testing natural-language-to-SQL workflows without a live SAP HANA server.
pub struct MockB1Backend {
    conn: Arc<Mutex<Connection>>,
    schema: String,
}

impl MockB1Backend {
    pub fn new(schema: &str) -> Result<Self> {
        let conn = Connection::open_in_memory().context("Failed to open in-memory SQLite DB")?;
        seed_demo_b1_data(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            schema: format!("{}_MOCK", schema),
        })
    }
}

#[async_trait]
impl DatabaseBackend for MockB1Backend {
    fn backend_name(&self) -> &'static str {
        "mock-sqlite-b1"
    }

    fn schema_name(&self) -> &str {
        &self.schema
    }

    async fn execute_query(&self, sql: &str) -> Result<QueryResult> {
        let conn = Arc::clone(&self.conn);
        let sql = sql.to_string();

        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().expect("mock db mutex poisoned");
            let mut stmt = guard
                .prepare(&sql)
                .with_context(|| format!("Mock SQLite query failed to prepare: {}", sql))?;

            let columns: Vec<String> = stmt
                .column_names()
                .into_iter()
                .map(|s| s.to_string())
                .collect();
            let col_count = columns.len();

            let mut rows_iter = stmt.query([])?;
            let mut rows = Vec::new();
            while let Some(row) = rows_iter.next()? {
                let mut json_row = Vec::with_capacity(col_count);
                for idx in 0..col_count {
                    let val = match row.get_ref(idx)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(i) => Value::from(i),
                        ValueRef::Real(f) => Value::from(f),
                        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).to_string()),
                        ValueRef::Blob(b) => Value::String(format!("<blob {} bytes>", b.len())),
                    };
                    json_row.push(val);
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
        .await?
    }

    async fn list_tables(&self, filter: Option<&str>, limit: usize) -> Result<Vec<TableSummary>> {
        let conn = Arc::clone(&self.conn);
        let filter = filter.map(|s| s.to_uppercase()).unwrap_or_default();

        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().expect("mock db mutex poisoned");
            let mut stmt = guard.prepare(
                r#"
                SELECT name, type
                FROM sqlite_master
                WHERE type IN ('table', 'view')
                  AND name NOT LIKE 'sqlite_%'
                  AND (?1 = '' OR UPPER(name) LIKE '%' || ?1 || '%')
                ORDER BY name
                LIMIT ?2
                "#,
            )?;

            let names: Vec<(String, String)> = stmt
                .query_map(rusqlite::params![filter, limit as i64], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<std::result::Result<_, _>>()?;

            let mut out = Vec::new();
            for (name, ttype) in names {
                let count: Option<i64> = guard
                    .query_row(&format!(r#"SELECT COUNT(*) FROM "{}""#, name), [], |r| r.get(0))
                    .ok();
                out.push(TableSummary {
                    table_name: name,
                    table_type: ttype.to_uppercase(),
                    record_count: count,
                });
            }
            Ok(out)
        })
        .await?
    }

    async fn describe_table(&self, table_name: &str) -> Result<Vec<ColumnInfo>> {
        validate_identifier(table_name)?;
        let conn = Arc::clone(&self.conn);
        let table = table_name.to_uppercase();

        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().expect("mock db mutex poisoned");
            let mut stmt = guard.prepare(&format!(r#"PRAGMA table_info("{}")"#, table))?;
            let cols = stmt
                .query_map([], |r| {
                    let col_name: String = r.get(1)?;
                    let col_type: String = r.get(2)?;
                    let not_null: i64 = r.get(3)?;
                    Ok(ColumnInfo {
                        column_name: col_name,
                        data_type: col_type,
                        length: None,
                        is_nullable: not_null == 0,
                        comments: None,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(cols)
        })
        .await?
    }

    async fn list_udfs(&self, table_name: Option<&str>) -> Result<Vec<UdfInfo>> {
        if let Some(t) = table_name {
            validate_identifier(t)?;
        }
        let conn = Arc::clone(&self.conn);
        let filter = table_name.map(|s| s.to_uppercase()).unwrap_or_default();

        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().expect("mock db mutex poisoned");
            let mut stmt = guard.prepare(
                r#"
                SELECT "TableID", "AliasID", "Descr", "TypeID"
                FROM "CUFD"
                WHERE (?1 = '' OR UPPER("TableID") = ?1)
                ORDER BY "TableID", "FieldID"
                "#,
            )?;
            let rows = stmt
                .query_map([filter], |r| {
                    let table_id: String = r.get(0)?;
                    let alias_id: String = r.get(1)?;
                    let description: String = r.get(2)?;
                    let type_id: String = r.get(3)?;
                    Ok(UdfInfo {
                        table_id,
                        column_name: format!("U_{}", alias_id),
                        alias_id,
                        description,
                        type_id,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await?
    }

    async fn list_udts(&self) -> Result<Vec<UdtInfo>> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().expect("mock db mutex poisoned");
            let mut stmt = guard.prepare(
                r#"
                SELECT "TableName", "Descr", "ObjectType"
                FROM "OUTB"
                ORDER BY "TableName"
                "#,
            )?;
            let rows = stmt
                .query_map([], |r| {
                    let table_name: String = r.get(0)?;
                    let description: String = r.get(1)?;
                    let object_type: String = r.get(2)?;
                    Ok(UdtInfo {
                        db_table_name: format!("@{}", table_name),
                        table_name,
                        description,
                        object_type,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await?
    }
}

fn seed_demo_b1_data(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE "OSLP" (
            "SlpCode" INTEGER PRIMARY KEY,
            "SlpName" TEXT NOT NULL,
            "Active" TEXT NOT NULL
        );

        CREATE TABLE "OCRD" (
            "CardCode" TEXT PRIMARY KEY,
            "CardName" TEXT NOT NULL,
            "CardType" TEXT NOT NULL,
            "GroupCode" INTEGER,
            "Balance" REAL NOT NULL,
            "CreditLine" REAL NOT NULL,
            "Currency" TEXT NOT NULL,
            "Country" TEXT,
            "City" TEXT,
            "SlpCode" INTEGER,
            "validFor" TEXT NOT NULL,
            "U_Region" TEXT
        );

        CREATE TABLE "OWHS" (
            "WhsCode" TEXT PRIMARY KEY,
            "WhsName" TEXT NOT NULL,
            "Inactive" TEXT NOT NULL
        );

        CREATE TABLE "OITB" (
            "ItmsGrpCod" INTEGER PRIMARY KEY,
            "ItmsGrpNam" TEXT NOT NULL
        );

        CREATE TABLE "OITM" (
            "ItemCode" TEXT PRIMARY KEY,
            "ItemName" TEXT NOT NULL,
            "ItmsGrpCod" INTEGER,
            "OnHand" REAL NOT NULL,
            "IsCommited" REAL NOT NULL,
            "OnOrder" REAL NOT NULL,
            "AvgPrice" REAL NOT NULL,
            "validFor" TEXT NOT NULL,
            "U_Brand" TEXT
        );

        CREATE TABLE "OITW" (
            "ItemCode" TEXT NOT NULL,
            "WhsCode" TEXT NOT NULL,
            "OnHand" REAL NOT NULL,
            "IsCommited" REAL NOT NULL,
            "OnOrder" REAL NOT NULL,
            "MinStock" REAL NOT NULL,
            "AvgPrice" REAL NOT NULL,
            PRIMARY KEY ("ItemCode", "WhsCode")
        );

        CREATE TABLE "OINV" (
            "DocEntry" INTEGER PRIMARY KEY,
            "DocNum" INTEGER NOT NULL,
            "DocDate" TEXT NOT NULL,
            "DocDueDate" TEXT NOT NULL,
            "CardCode" TEXT NOT NULL,
            "CardName" TEXT NOT NULL,
            "DocStatus" TEXT NOT NULL,
            "CANCELED" TEXT NOT NULL,
            "DocTotal" REAL NOT NULL,
            "VatSum" REAL NOT NULL,
            "PaidToDate" REAL NOT NULL,
            "SlpCode" INTEGER,
            "DocCur" TEXT NOT NULL,
            "U_Channel" TEXT
        );

        CREATE TABLE "INV1" (
            "DocEntry" INTEGER NOT NULL,
            "LineNum" INTEGER NOT NULL,
            "ItemCode" TEXT NOT NULL,
            "Dscription" TEXT NOT NULL,
            "Quantity" REAL NOT NULL,
            "Price" REAL NOT NULL,
            "LineTotal" REAL NOT NULL,
            "GTotal" REAL NOT NULL,
            "WhsCode" TEXT NOT NULL,
            "GrssProfit" REAL NOT NULL,
            PRIMARY KEY ("DocEntry", "LineNum")
        );

        CREATE TABLE "ORIN" (
            "DocEntry" INTEGER PRIMARY KEY,
            "DocNum" INTEGER NOT NULL,
            "DocDate" TEXT NOT NULL,
            "CardCode" TEXT NOT NULL,
            "CardName" TEXT NOT NULL,
            "DocStatus" TEXT NOT NULL,
            "CANCELED" TEXT NOT NULL,
            "DocTotal" REAL NOT NULL,
            "VatSum" REAL NOT NULL,
            "SlpCode" INTEGER
        );

        CREATE TABLE "ORDR" (
            "DocEntry" INTEGER PRIMARY KEY,
            "DocNum" INTEGER NOT NULL,
            "DocDate" TEXT NOT NULL,
            "DocDueDate" TEXT NOT NULL,
            "CardCode" TEXT NOT NULL,
            "CardName" TEXT NOT NULL,
            "DocStatus" TEXT NOT NULL,
            "CANCELED" TEXT NOT NULL,
            "DocTotal" REAL NOT NULL,
            "SlpCode" INTEGER
        );

        CREATE TABLE "RDR1" (
            "DocEntry" INTEGER NOT NULL,
            "LineNum" INTEGER NOT NULL,
            "ItemCode" TEXT NOT NULL,
            "Dscription" TEXT NOT NULL,
            "Quantity" REAL NOT NULL,
            "OpenQty" REAL NOT NULL,
            "Price" REAL NOT NULL,
            "LineTotal" REAL NOT NULL,
            "LineStatus" TEXT NOT NULL,
            "WhsCode" TEXT NOT NULL,
            PRIMARY KEY ("DocEntry", "LineNum")
        );

        CREATE TABLE "CUFD" (
            "TableID" TEXT NOT NULL,
            "FieldID" INTEGER NOT NULL,
            "AliasID" TEXT NOT NULL,
            "Descr" TEXT NOT NULL,
            "TypeID" TEXT NOT NULL,
            PRIMARY KEY ("TableID", "FieldID")
        );

        CREATE TABLE "OUTB" (
            "TableName" TEXT PRIMARY KEY,
            "Descr" TEXT NOT NULL,
            "ObjectType" TEXT NOT NULL
        );

        -- Seed Sales Employees
        INSERT INTO "OSLP" VALUES (1, 'Maria Silva', 'Y');
        INSERT INTO "OSLP" VALUES (2, 'John Carter', 'Y');
        INSERT INTO "OSLP" VALUES (3, 'Elena Novak', 'Y');

        -- Seed Business Partners
        INSERT INTO "OCRD" VALUES ('C20000', 'Acme Manufacturing Corp', 'C', 100, 14500.00, 50000.00, 'USD', 'US', 'Chicago', 1, 'Y', 'Midwest');
        INSERT INTO "OCRD" VALUES ('C23900', 'Parameter Technology Ltd', 'C', 100, 8200.00, 40000.00, 'USD', 'US', 'Austin', 2, 'Y', 'South');
        INSERT INTO "OCRD" VALUES ('C30000', 'Nordic Logistics GmbH', 'C', 101, 0.00, 75000.00, 'EUR', 'DE', 'Hamburg', 3, 'Y', 'EMEA');
        INSERT INTO "OCRD" VALUES ('V10000', 'Global Components Supply', 'S', 102, -12000.00, 0.00, 'USD', 'US', 'Detroit', -1, 'Y', 'Midwest');

        -- Seed Warehouses & Item Groups
        INSERT INTO "OWHS" VALUES ('01', 'Main Warehouse', 'N');
        INSERT INTO "OWHS" VALUES ('02', 'West Coast Hub', 'N');
        INSERT INTO "OITB" VALUES (100, 'Hardware');
        INSERT INTO "OITB" VALUES (101, 'Industrial Sensors');

        -- Seed Items
        INSERT INTO "OITM" VALUES ('A00001', 'Industrial PLC Controller X100', 100, 85.0, 20.0, 30.0, 420.00, 'Y', 'Siemens-Compat');
        INSERT INTO "OITM" VALUES ('A00002', 'Optical Flow Sensor S20', 101, 240.0, 50.0, 0.0, 75.00, 'Y', 'OptiSense');
        INSERT INTO "OITM" VALUES ('A00003', 'High-Torque Servo Motor M5', 100, 12.0, 10.0, 25.0, 680.00, 'Y', 'DrivePro');

        -- Seed Warehouse Stock
        INSERT INTO "OITW" VALUES ('A00001', '01', 60.0, 15.0, 30.0, 20.0, 420.00);
        INSERT INTO "OITW" VALUES ('A00001', '02', 25.0, 5.0, 0.0, 10.0, 420.00);
        INSERT INTO "OITW" VALUES ('A00002', '01', 180.0, 40.0, 0.0, 50.0, 75.00);
        INSERT INTO "OITW" VALUES ('A00002', '02', 60.0, 10.0, 0.0, 25.0, 75.00);
        INSERT INTO "OITW" VALUES ('A00003', '01', 12.0, 10.0, 25.0, 15.0, 680.00);

        -- Seed A/R Invoices (including one canceled invoice to test CANCELED = 'N' filtering)
        INSERT INTO "OINV" VALUES (1, 10001, '2026-10-05', '2026-11-04', 'C20000', 'Acme Manufacturing Corp', 'C', 'N', 12100.00, 1100.00, 12100.00, 1, 'USD', 'Direct');
        INSERT INTO "OINV" VALUES (2, 10002, '2026-11-12', '2026-12-12', 'C20000', 'Acme Manufacturing Corp', 'O', 'N', 14500.00, 1318.18, 0.00, 1, 'USD', 'Direct');
        INSERT INTO "OINV" VALUES (3, 10003, '2026-11-20', '2026-12-20', 'C23900', 'Parameter Technology Ltd', 'O', 'N', 8200.00, 745.45, 0.00, 2, 'USD', 'Partner');
        INSERT INTO "OINV" VALUES (4, 10004, '2026-11-25', '2026-12-25', 'C30000', 'Nordic Logistics GmbH', 'C', 'N', 24000.00, 0.00, 24000.00, 3, 'EUR', 'Direct');
        INSERT INTO "OINV" VALUES (5, 10005, '2026-11-26', '2026-12-26', 'C20000', 'Acme Manufacturing Corp', 'C', 'Y', 99000.00, 9000.00, 0.00, 1, 'USD', 'Direct');

        -- Seed Invoice Lines
        INSERT INTO "INV1" VALUES (1, 0, 'A00001', 'Industrial PLC Controller X100', 10.0, 700.00, 7000.00, 7700.00, '01', 2800.00);
        INSERT INTO "INV1" VALUES (1, 1, 'A00002', 'Optical Flow Sensor S20', 25.0, 160.00, 4000.00, 4400.00, '01', 2125.00);
        INSERT INTO "INV1" VALUES (2, 0, 'A00003', 'High-Torque Servo Motor M5', 12.0, 1098.48, 13181.82, 14500.00, '01', 5021.82);
        INSERT INTO "INV1" VALUES (3, 0, 'A00002', 'Optical Flow Sensor S20', 46.59, 160.00, 7454.55, 8200.00, '02', 3960.30);
        INSERT INTO "INV1" VALUES (4, 0, 'A00001', 'Industrial PLC Controller X100', 30.0, 800.00, 24000.00, 24000.00, '01', 11400.00);

        -- Seed A/R Credit Memo
        INSERT INTO "ORIN" VALUES (1, 20001, '2026-11-28', 'C23900', 'Parameter Technology Ltd', 'C', 'N', 1100.00, 100.00, 2);

        -- Seed Open Sales Orders
        INSERT INTO "ORDR" VALUES (1, 50001, '2026-12-01', '2026-12-20', 'C20000', 'Acme Manufacturing Corp', 'O', 'N', 15000.00, 1);
        INSERT INTO "ORDR" VALUES (2, 50002, '2026-12-05', '2026-12-28', 'C30000', 'Nordic Logistics GmbH', 'O', 'N', 11000.00, 3);
        INSERT INTO "RDR1" VALUES (1, 0, 'A00001', 'Industrial PLC Controller X100', 20.0, 15.0, 750.00, 15000.00, 'O', '01');
        INSERT INTO "RDR1" VALUES (2, 0, 'A00003', 'High-Torque Servo Motor M5', 10.0, 10.0, 1100.00, 11000.00, 'O', '01');

        -- Seed UDF & UDT Registries
        INSERT INTO "CUFD" VALUES ('OCRD', 0, 'Region', 'Sales Territory / Region', 'A');
        INSERT INTO "CUFD" VALUES ('OITM', 0, 'Brand', 'Manufacturer Brand', 'A');
        INSERT INTO "CUFD" VALUES ('OINV', 0, 'Channel', 'Sales Channel (Direct/Partner)', 'A');
        INSERT INTO "OUTB" VALUES ('B1_SALES_TARGET', 'Monthly Sales Targets by Rep', '0');
        "#,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_backend_runs_b1_queries() {
        let db = MockB1Backend::new("SBODEMOUS").unwrap();
        let tables = db.list_tables(Some("OINV"), 20).await.unwrap();
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].table_name, "OINV");

        let res = db
            .execute_query(r#"SELECT "DocNum", "CardName" FROM "OINV" WHERE "CANCELED" = 'N' ORDER BY "DocNum""#)
            .await
            .unwrap();
        assert_eq!(res.row_count, 4);

        let udfs = db.list_udfs(Some("OCRD")).await.unwrap();
        assert_eq!(udfs.len(), 1);
        assert_eq!(udfs[0].column_name, "U_Region");
    }
}
