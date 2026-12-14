# sap-b1-hana-mcp

An open-source **Model Context Protocol (MCP)** server for **SAP Business One on SAP HANA**, written in Rust.

Ask questions in plain English using Claude Desktop, Cursor, Antigravity, or any MCP-compatible client—the server gives the LLM curated SAP B1 schema knowledge, custom UDF/UDT discovery, and HANA SQL dialect rules so it generates accurate **read-only SAP HANA SQL** and returns live data safely.

## Key Features

- **Single standalone binary (Rust):** Zero Python/Node.js runtime dependencies and no SAP HANA Client/ODBC installation required (uses pure-Rust [`hdbconnect`](https://crates.io/crates/hdbconnect)).
- **Curated SAP B1 Schema Metadata (YAML):** Built-in dictionary of core SAP B1 tables (`OINV`, `INV1`, `ORIN`, `ORDR`, `RDR1`, `OCRD`, `OITM`, `OITW`, `OJDT`, `JDT1`, `CUFD`, `OUTB`, etc.) plus standard join patterns and HANA SQL rules. Easily extensible via `--metadata-dir` without recompiling.
- **Automatic UDF & UDT Discovery:** Dynamically reads `CUFD` and `OUTB` so the LLM knows your company's custom `"U_..."` fields and `"@..."` tables.
- **Strict Read-Only SQL Guardrails & Role-Based Access Control:** Every query is parsed into an AST (`sqlparser-rs`) before execution—blocking all DML/DDL (`INSERT`, `UPDATE`, `DELETE`, `DROP`, `ALTER`, `CALL`, etc.), multi-statement injections, `SELECT ... INTO`, and locking clauses, while automatically enforcing row limits, timeouts, and optional **role-based table/column allowlists & denylists** (`--role sales_rep`, `--role warehouse`, etc., defined in `metadata/roles.yaml`).
- **Offline Mock Mode (`--mock`):** Ships with an embedded in-memory SAP B1 demo database (powered by bundled SQLite) so anyone can test and contribute without needing a live SAP HANA server.

---

## Quick Start

### 1. Build from source

```bash
cargo build --release
```

The binary will be at `target/release/sap-b1-hana-mcp`.

### 2. Try it immediately in offline Mock Mode

```bash
./target/release/sap-b1-hana-mcp --mock
```

### 3. Connect to a live SAP Business One on HANA server

Copy `.env.example` to `.env` and fill in your **read-only** SAP HANA user credentials:

```bash
cp .env.example .env
```

> **Security Recommendation:** Always create a dedicated **read-only** SAP HANA database user with `SELECT` privileges limited to your SAP B1 company schema (e.g., `SBODEMOUS`). Never use `SYSTEM` or `B1ADMIN`.

---

## MCP Client Configuration

### Claude Desktop / Cursor / Antigravity (`mcpServers`)

#### Offline Mock Mode (try without HANA)
```json
{
  "mcpServers": {
    "sap-b1-hana": {
      "command": "/path/to/sap-b1-hana-mcp",
      "args": ["--mock"]
    }
  }
}
```

#### Live SAP HANA Mode
```json
{
  "mcpServers": {
    "sap-b1-hana": {
      "command": "/path/to/sap-b1-hana-mcp",
      "env": {
        "HANA_HOST": "hanab1.example.com",
        "HANA_PORT": "30015",
        "HANA_USER": "B1_READONLY",
        "HANA_PASSWORD": "your_readonly_password",
        "HANA_SCHEMA": "SBODEMOUS",
        "HANA_TLS": "false",
        "B1_MCP_MAX_ROWS": "200"
      }
    }
  }
}
```

---

## Available MCP Tools

| Tool | Purpose |
|---|---|
| `search_b1_tables` | Search the curated SAP B1 table dictionary by keyword or module (`Sales`, `Purchasing`, `Inventory`, `Business Partners`, `Finance`, `Banking`, `System`). |
| `list_db_tables` | List actual tables in the connected SAP HANA (or mock) schema with record counts. |
| `describe_table` | Inspect live database columns enriched with curated SAP B1 descriptions, notes, and custom UDF descriptions (`CUFD`). |
| `list_udfs` | Discover User-Defined Fields (`CUFD`, `"U_..."` columns) for a table or across the schema. |
| `list_udts` | Discover User-Defined Tables (`OUTB`, `"@..."` tables). |
| `get_b1_join_patterns` | Retrieve battle-tested SAP B1 SQL join recipes (net sales, open order backlog, warehouse availability, A/R aging). |
| `get_hana_sql_guide` | Return SAP HANA SQL dialect rules and SAP B1 domain conventions. |
| `validate_sql` | Dry-run validate a HANA SQL query against the read-only AST guard without executing it. |
| `run_query` | Validate and execute a read-only HANA SQL query, returning structured JSON rows. |

---

## Role-Based Table & Column Restrictions (No HANA Views Required)

You can restrict which SAP B1 tables and sensitive columns (such as `AvgPrice`, `GrossBuyPr`, `GrssProfit`, or Finance/G/L tables) an MCP client can inspect or query by passing `--role <name>` (or `B1_MCP_ROLE=<name>`):

```bash
./target/release/sap-b1-hana-mcp --mock --role sales_rep
```

Built-in roles in [`metadata/roles.yaml`](metadata/roles.yaml):
- `sales_rep` — Sales, CRM, Customers, and Warehouse stock levels; blocks Finance/Purchasing tables (`OACT`, `OJDT`, `JDT1`, `OPOR`, `OPCH`, `OWOR`) and cost/margin columns (`AvgPrice`, `GrossBuyPr`, `GrssProfit`, `LastPurPrc`, `StockValue`).
- `warehouse` — Inventory, Pick Lists, Deliveries, Orders, POs, and Production; blocks Finance/Invoice tables and financial/cost columns.
- `finance` — Full read-only access across modules.

When a role defines `denied_columns`, `SELECT *` / `SELECT T0.*` is automatically blocked in the SQL AST guard to prevent leaking restricted columns, and those columns are also hidden from `describe_table` and `search_b1_tables`.

---

## Customizing SAP B1 Metadata (No Rust Required!)

All SAP B1 domain knowledge lives in [`metadata/`](metadata/):
- `metadata/tables.yaml` — Table & column descriptions, primary keys, and B1 gotchas
- `metadata/joins.yaml` — Common reporting join patterns
- `metadata/roles.yaml` — Role-based table/column access policies
- `metadata/hana_sql_guide.md` — HANA SQL dialect rules

These files are embedded into the binary at compile time, and you can override or extend them at runtime by passing `--metadata-dir /path/to/your/metadata` (or setting `B1_MCP_METADATA_DIR`).

---

## Example Prompts to Try

- *"What are our top customers by net sales (invoices minus credit memos)?"*
- *"Show all open sales orders with remaining undelivered quantity and open value."*
- *"Which items have available stock below minimum stock in Warehouse 01?"*
- *"What custom UDFs exist on OCRD and OINV? Break down invoice totals by sales channel (`U_Channel`)."*

## Microsoft Teams Bot Integration

Want to expose this to your team inside **Microsoft Teams** without giving employees HANA credentials? See [`teams-bot/README.md`](teams-bot/README.md) for the included **MS Teams + Gemini API** bot with per-user role mapping (`user_roles.yaml`), Docker Compose setup, and Teams app manifest.

## License

MIT — see [LICENSE](LICENSE).
