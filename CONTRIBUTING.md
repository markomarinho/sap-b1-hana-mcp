# Contributing to `sap-b1-hana-mcp`

Contributions from both **SAP Business One consultants** and **Rust developers** are very welcome!

## Contributing SAP B1 Knowledge (No Rust Required)

You can improve SQL accuracy for everyone just by editing the YAML/Markdown files in `metadata/`:

1. **`metadata/tables.yaml`** — Add missing SAP B1 tables (e.g., Production `OWOR`/`WOR1`, Service `OSCL`, Fixed Assets, Batches/Serials `OBTN`/`OSRN`) or enrich key column descriptions and gotchas.
2. **`metadata/joins.yaml`** — Add battle-tested HANA SQL join patterns for common B1 reports.
3. **`metadata/hana_sql_guide.md`** — Add HANA-specific functions or B1 edge cases.

### Validating your YAML changes

Run the test suite to verify your YAML parses cleanly:

```bash
cargo test
```

## Contributing Rust Code

1. Run unit and integration tests (no live SAP HANA server needed):
   ```bash
   cargo test
   ```
2. Keep the read-only SQL guard strict: never allow DML, DDL, stored procedure calls, or multi-statement execution in `src/sql_guard.rs`.
3. Never write logs to `stdout`—MCP uses `stdout` exclusively for JSON-RPC frames. Always log to `stderr` via `tracing`.
