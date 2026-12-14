# SAP HANA SQL & SAP Business One Query Guide

Follow these rules whenever generating SQL for SAP Business One on SAP HANA:

## 1. Identifier Quoting (CRITICAL)
- SAP HANA is **case-sensitive** for quoted identifiers and uppercases unquoted identifiers.
- SAP B1 column names are mixed-case (`"CardCode"`, `"DocEntry"`, `"DocDate"`, `"LineTotal"`).
- **ALWAYS wrap table names and column names in double quotes**, e.g.:
  ```sql
  SELECT T0."DocNum", T0."CardName", T0."DocTotal"
  FROM "OINV" T0
  WHERE T0."CANCELED" = 'N'
  ```
- String literals MUST use **single quotes**: `'N'`, `'C'`, `'2026-01-01'`.

## 2. SAP B1 Domain Conventions
- **Canceled documents:** Marketing documents (`OINV`, `ORIN`, `ORDR`, `ODLN`, `OPOR`, `OPCH`, etc.) have `"CANCELED"`. Always filter `WHERE "CANCELED" = 'N'` unless the user specifically asks for canceled documents.
- **Document joins:** Always join header and line tables on `"DocEntry"` (internal key), NEVER `"DocNum"` (which can repeat across numbering series).
- **Net Sales:** A/R Invoices (`OINV`) are positive; A/R Credit Memos (`ORIN`) are stored as positive numbers too and must be **subtracted** to get net sales.
- **Business Partner types (`OCRD."CardType"`):** `'C'` = Customer, `'S'` = Supplier/Vendor, `'L'` = Lead.
- **User-Defined Fields (UDFs):** Custom columns start with `"U_"` (e.g., `"U_Region"`). Use the `list_udfs` tool to discover UDFs before referencing them.
- **User-Defined Tables (UDTs):** Custom tables start with `"@"` (e.g., `"@MY_TABLE"`).

## 3. SAP HANA SQL Syntax
- Use `LIMIT N` (or `SELECT TOP N`) to bound results. `LIMIT N` is preferred for compatibility.
- Current date/timestamp: `CURRENT_DATE`, `CURRENT_TIMESTAMP`.
- Date arithmetic in HANA: `ADD_DAYS(CURRENT_DATE, -30)`, `ADD_MONTHS(CURRENT_DATE, -1)`, `DAYS_BETWEEN("DocDueDate", CURRENT_DATE)`.
- String concatenation: `||` (e.g., `T0."CardCode" || ' - ' || T0."CardName"`).
- Null handling: `COALESCE("PaidToDate", 0)` or `IFNULL("PaidToDate", 0)`.
- Date formatting in HANA: `TO_VARCHAR("DocDate", 'YYYY-MM')` or `YEAR("DocDate")`, `MONTH("DocDate")`.

## 4. Safety & Performance
- Only `SELECT` / `WITH ... SELECT` read-only queries are permitted.
- Prefer selecting explicit columns over `SELECT *` on wide SAP B1 tables (tables like `OINV` and `OITM` have 200+ columns).
- Always inspect table schemas (`describe_table`) or search the B1 dictionary (`search_b1_tables`) if you are unsure of a column name.
