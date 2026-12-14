use crate::metadata::RolePolicy;
use sqlparser::ast::{
    Expr, LimitClause, ObjectName, Query, SelectItem, SetExpr, Statement, TopQuantity, Value,
    Visit, Visitor,
};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use std::collections::HashSet;
use std::ops::ControlFlow;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SqlGuardError {
    #[error("SQL query cannot be empty")]
    EmptyQuery,

    #[error("SQL syntax error: {0}")]
    ParseError(String),

    #[error("Only a single SQL statement is allowed per query (found {0})")]
    MultipleStatements(usize),

    #[error("Write or administrative SQL statement is not allowed (read-only mode): {0}")]
    DisallowedStatement(String),

    #[error("Query contains a disallowed clause: {0}")]
    DisallowedClause(String),

    #[error("Access denied by active role: table '{0}' is not permitted")]
    DisallowedTable(String),

    #[error("Access denied by active role: column '{0}' is restricted")]
    DisallowedColumn(String),

    #[error("Access denied by active role: SELECT * / table.* is not allowed when column restrictions are active; please select explicit columns")]
    WildcardNotAllowed,
}

#[derive(Debug, Clone)]
pub struct ValidatedSql {
    pub sql: String,
    pub limit_applied: usize,
    pub was_rewritten: bool,
}

/// Validates that `raw_sql` is a single, read-only SELECT / WITH...SELECT statement,
/// enforces optional role-based table/column restrictions across the full AST,
/// and ensures a row limit no larger than `max_rows` is enforced.
pub fn validate_and_limit(
    raw_sql: &str,
    max_rows: usize,
    policy: Option<&RolePolicy>,
) -> Result<ValidatedSql, SqlGuardError> {
    let trimmed = raw_sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(SqlGuardError::EmptyQuery);
    }

    let dialect = GenericDialect {};
    let mut statements =
        Parser::parse_sql(&dialect, trimmed).map_err(|e| SqlGuardError::ParseError(e.to_string()))?;

    if statements.is_empty() {
        return Err(SqlGuardError::EmptyQuery);
    }
    if statements.len() > 1 {
        return Err(SqlGuardError::MultipleStatements(statements.len()));
    }

    let stmt = statements.remove(0);
    let mut query = match stmt {
        Statement::Query(q) => q,
        other => {
            return Err(SqlGuardError::DisallowedStatement(
                statement_kind(&other).to_string(),
            ));
        }
    };

    // Disallow locking clauses (FOR UPDATE / FOR SHARE)
    if !query.locks.is_empty() {
        return Err(SqlGuardError::DisallowedClause(
            "FOR UPDATE / locking clauses are not allowed".to_string(),
        ));
    }

    // Disallow SELECT ... INTO (creates tables / writes data)
    check_set_expr_safe(&query.body)?;

    // Enforce optional role-based table, column, and wildcard restrictions across the full AST
    if let Some(role_policy) = policy {
        enforce_role_policy(&query, role_policy)?;
    }

    // Enforce max_rows: handle HANA `SELECT TOP N` (cannot combine TOP and LIMIT in SAP HANA!)
    let mut was_rewritten = false;
    let top_limit = cap_select_top(&mut query.body, max_rows, &mut was_rewritten);

    let effective_limit = if let Some(top_n) = top_limit {
        // Query already uses SELECT TOP N (capped to max_rows); do not append LIMIT
        // because SAP HANA rejects combining TOP and LIMIT in the same SELECT.
        top_n
    } else {
        match &mut query.limit_clause {
            Some(LimitClause::LimitOffset { limit: Some(expr), .. }) => {
                if let Some(n) = extract_usize_literal(expr) {
                    if n > max_rows {
                        *expr = Expr::value(Value::Number(max_rows.to_string(), false));
                        was_rewritten = true;
                        max_rows
                    } else {
                        n
                    }
                } else {
                    *expr = Expr::value(Value::Number(max_rows.to_string(), false));
                    was_rewritten = true;
                    max_rows
                }
            }
            Some(LimitClause::LimitOffset { limit: None, .. }) => {
                query.limit_clause = Some(LimitClause::LimitOffset {
                    limit: Some(Expr::value(Value::Number(max_rows.to_string(), false))),
                    offset: None,
                    limit_by: vec![],
                });
                was_rewritten = true;
                max_rows
            }
            Some(LimitClause::OffsetCommaLimit { limit, .. }) => {
                if let Some(n) = extract_usize_literal(limit) {
                    if n > max_rows {
                        *limit = Expr::value(Value::Number(max_rows.to_string(), false));
                        was_rewritten = true;
                        max_rows
                    } else {
                        n
                    }
                } else {
                    *limit = Expr::value(Value::Number(max_rows.to_string(), false));
                    was_rewritten = true;
                    max_rows
                }
            }
            None => {
                query.limit_clause = Some(LimitClause::LimitOffset {
                    limit: Some(Expr::value(Value::Number(max_rows.to_string(), false))),
                    offset: None,
                    limit_by: vec![],
                });
                was_rewritten = true;
                max_rows
            }
        }
    };

    let final_sql = if was_rewritten {
        Statement::Query(query).to_string()
    } else {
        trimmed.to_string()
    };

    Ok(ValidatedSql {
        sql: final_sql,
        limit_applied: effective_limit,
        was_rewritten,
    })
}

fn enforce_role_policy(query: &Query, policy: &RolePolicy) -> Result<(), SqlGuardError> {
    // 1. Collect CTE names so references to CTEs are not treated as physical DB tables
    let mut cte_names = HashSet::new();
    collect_cte_names(query, &mut cte_names);

    // 2. Walk the entire AST checking relations, expressions, and wildcard projections
    struct PolicyVisitor<'a> {
        policy: &'a RolePolicy,
        cte_names: &'a HashSet<String>,
    }

    impl<'a> Visitor for PolicyVisitor<'a> {
        type Break = SqlGuardError;

        fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<Self::Break> {
            if let Some(last_part) = relation.0.last() {
                let raw_name = last_part
                    .as_ident()
                    .map(|i| i.value.clone())
                    .unwrap_or_else(|| last_part.to_string().trim_matches('"').to_string());
                let upper = raw_name.to_uppercase();
                if !self.cte_names.contains(&upper) && !self.policy.is_table_allowed(&raw_name) {
                    return ControlFlow::Break(SqlGuardError::DisallowedTable(raw_name));
                }
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
            match expr {
                Expr::Identifier(ident) => {
                    if self.policy.is_column_denied(&ident.value) {
                        return ControlFlow::Break(SqlGuardError::DisallowedColumn(
                            ident.value.clone(),
                        ));
                    }
                }
                Expr::CompoundIdentifier(idents) => {
                    if let Some(col) = idents.last() {
                        if self.policy.is_column_denied(&col.value) {
                            return ControlFlow::Break(SqlGuardError::DisallowedColumn(
                                col.value.clone(),
                            ));
                        }
                    }
                }
                _ => {}
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<Self::Break> {
            if !self.policy.allows_wildcard() {
                if let Err(err) = check_no_wildcards(&q.body) {
                    return ControlFlow::Break(err);
                }
            }
            ControlFlow::Continue(())
        }
    }

    let mut visitor = PolicyVisitor {
        policy,
        cte_names: &cte_names,
    };

    if let ControlFlow::Break(err) = query.visit(&mut visitor) {
        return Err(err);
    }

    Ok(())
}

fn collect_cte_names(query: &Query, out: &mut HashSet<String>) {
    if let Some(with) = &query.with {
        for cte in &with.cte_tables {
            out.insert(cte.alias.name.value.to_uppercase());
            collect_cte_names(&cte.query, out);
        }
    }
    collect_cte_names_in_set_expr(&query.body, out);
}

fn collect_cte_names_in_set_expr(body: &SetExpr, out: &mut HashSet<String>) {
    match body {
        SetExpr::Query(q) => collect_cte_names(q, out),
        SetExpr::SetOperation { left, right, .. } => {
            collect_cte_names_in_set_expr(left, out);
            collect_cte_names_in_set_expr(right, out);
        }
        _ => {}
    }
}

fn check_no_wildcards(body: &SetExpr) -> Result<(), SqlGuardError> {
    match body {
        SetExpr::Select(select) => {
            for item in &select.projection {
                match item {
                    SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => {
                        return Err(SqlGuardError::WildcardNotAllowed);
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        SetExpr::Query(q) => check_no_wildcards(&q.body),
        SetExpr::SetOperation { left, right, .. } => {
            check_no_wildcards(left)?;
            check_no_wildcards(right)
        }
        _ => Ok(()),
    }
}

fn cap_select_top(body: &mut SetExpr, max_rows: usize, was_rewritten: &mut bool) -> Option<usize> {
    if let SetExpr::Select(select) = body {
        if let Some(top) = &mut select.top {
            if let Some(qty) = &mut top.quantity {
                match qty {
                    TopQuantity::Constant(n) => {
                        let n_usize = *n as usize;
                        if n_usize > max_rows {
                            *n = max_rows as u64;
                            *was_rewritten = true;
                            return Some(max_rows);
                        }
                        return Some(n_usize);
                    }
                    TopQuantity::Expr(expr) => {
                        if let Some(n) = extract_usize_literal(expr) {
                            if n > max_rows {
                                *expr = Expr::value(Value::Number(max_rows.to_string(), false));
                                *was_rewritten = true;
                                return Some(max_rows);
                            }
                            return Some(n);
                        } else {
                            *expr = Expr::value(Value::Number(max_rows.to_string(), false));
                            *was_rewritten = true;
                            return Some(max_rows);
                        }
                    }
                }
            }
        }
    }
    None
}

fn check_set_expr_safe(body: &SetExpr) -> Result<(), SqlGuardError> {
    match body {
        SetExpr::Select(select) => {
            if select.into.is_some() {
                return Err(SqlGuardError::DisallowedClause(
                    "SELECT ... INTO is not allowed".to_string(),
                ));
            }
            Ok(())
        }
        SetExpr::Query(q) => check_set_expr_safe(&q.body),
        SetExpr::SetOperation { left, right, .. } => {
            check_set_expr_safe(left)?;
            check_set_expr_safe(right)
        }
        _ => Ok(()),
    }
}

fn extract_usize_literal(expr: &Expr) -> Option<usize> {
    if let Expr::Value(v) = expr {
        if let Value::Number(s, _) = &v.value {
            return s.parse::<usize>().ok();
        }
    }
    None
}

fn statement_kind(stmt: &Statement) -> &'static str {
    match stmt {
        Statement::Insert(_) => "INSERT",
        Statement::Update(_) => "UPDATE",
        Statement::Delete(_) => "DELETE",
        Statement::Drop { .. } => "DROP",
        Statement::AlterTable { .. } => "ALTER TABLE",
        Statement::CreateTable(_) => "CREATE TABLE",
        Statement::Truncate { .. } => "TRUNCATE",
        Statement::Grant { .. } => "GRANT",
        Statement::Revoke { .. } => "REVOKE",
        Statement::Execute { .. } => "EXECUTE",
        Statement::Call(_) => "CALL",
        _ => "NON-SELECT",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::B1Metadata;

    #[test]
    fn allows_select_and_injects_limit() {
        let res =
            validate_and_limit(r#"SELECT "DocNum", "CardName" FROM "OINV""#, 100, None).unwrap();
        assert!(res.was_rewritten);
        assert_eq!(res.limit_applied, 100);
        assert!(res.sql.to_uppercase().contains("LIMIT 100"));
    }

    #[test]
    fn preserves_smaller_limit() {
        let res =
            validate_and_limit(r#"SELECT "DocNum" FROM "OINV" LIMIT 10"#, 200, None).unwrap();
        assert!(!res.was_rewritten);
        assert_eq!(res.limit_applied, 10);
    }

    #[test]
    fn caps_excessive_limit() {
        let res =
            validate_and_limit(r#"SELECT "DocNum" FROM "OINV" LIMIT 50000"#, 200, None).unwrap();
        assert!(res.was_rewritten);
        assert_eq!(res.limit_applied, 200);
        assert!(res.sql.contains("LIMIT 200"));
    }

    #[test]
    fn allows_cte_queries() {
        let sql = r#"
            WITH Sales AS (
                SELECT "CardCode", "DocTotal" FROM "OINV" WHERE "CANCELED" = 'N'
            )
            SELECT "CardCode", SUM("DocTotal") AS "Total" FROM Sales GROUP BY "CardCode"
        "#;
        let res = validate_and_limit(sql, 50, None).unwrap();
        assert_eq!(res.limit_applied, 50);
    }

    #[test]
    fn blocks_dml_and_ddl() {
        assert!(validate_and_limit(r#"DELETE FROM "OINV""#, 100, None).is_err());
        assert!(validate_and_limit(r#"UPDATE "OCRD" SET "Balance" = 0"#, 100, None).is_err());
        assert!(validate_and_limit(r#"DROP TABLE "OINV""#, 100, None).is_err());
        assert!(validate_and_limit(r#"INSERT INTO "OCRD" VALUES ('C1')"#, 100, None).is_err());
        assert!(validate_and_limit(r#"CALL MY_PROC()"#, 100, None).is_err());
    }

    #[test]
    fn blocks_multi_statement_injection() {
        let sql = r#"SELECT 1 FROM "OINV"; DROP TABLE "OINV""#;
        assert!(validate_and_limit(sql, 100, None).is_err());
    }

    #[test]
    fn handles_hana_select_top_without_appending_limit() {
        let res = validate_and_limit(
            r#"SELECT TOP 25 "DocNum" FROM "ORCT" WHERE "Canceled" = 'N'"#,
            200,
            None,
        )
        .unwrap();
        assert!(!res.was_rewritten);
        assert_eq!(res.limit_applied, 25);
        assert!(!res.sql.to_uppercase().contains("LIMIT"));

        let capped =
            validate_and_limit(r#"SELECT TOP 5000 "DocNum" FROM "ORCT""#, 200, None).unwrap();
        assert!(capped.was_rewritten);
        assert_eq!(capped.limit_applied, 200);
        assert!(capped.sql.contains("TOP 200"));
        assert!(!capped.sql.to_uppercase().contains("LIMIT"));
    }

    #[test]
    fn blocks_comment_obfuscated_writes() {
        assert!(validate_and_limit(r#"/* benign */ DELETE FROM "OCRD""#, 100, None).is_err());
        assert!(validate_and_limit(
            "SELECT 1 FROM \"OINV\"; -- comment\nDROP TABLE \"OINV\"",
            100,
            None
        )
        .is_err());
    }

    #[test]
    fn enforces_role_table_column_and_wildcard_policies() {
        let meta = B1Metadata::load(None).unwrap();
        let sales_rep = meta.get_role("sales_rep").expect("sales_rep role exists");

        // Allowed sales query with explicit columns + CTE works
        let ok_sql = r#"
            WITH TopSales AS (
                SELECT T0."CardCode", T0."DocTotal" FROM "OINV" T0 WHERE T0."CANCELED" = 'N'
            )
            SELECT "CardCode", SUM("DocTotal") AS "Total" FROM TopSales GROUP BY "CardCode"
        "#;
        assert!(validate_and_limit(ok_sql, 100, Some(sales_rep)).is_ok());

        // Denied finance table blocked (direct & inside subquery)
        assert!(matches!(
            validate_and_limit(r#"SELECT "AcctCode" FROM "OACT""#, 100, Some(sales_rep)),
            Err(SqlGuardError::DisallowedTable(_))
        ));
        assert!(matches!(
            validate_and_limit(
                r#"SELECT "CardCode" FROM "OCRD" WHERE "CardCode" IN (SELECT "ShortName" FROM "JDT1")"#,
                100,
                Some(sales_rep)
            ),
            Err(SqlGuardError::DisallowedTable(_))
        ));

        // Denied cost/margin column blocked even inside expressions or WHERE
        assert!(matches!(
            validate_and_limit(r#"SELECT "ItemCode", "AvgPrice" FROM "OITM""#, 100, Some(sales_rep)),
            Err(SqlGuardError::DisallowedColumn(_))
        ));
        assert!(matches!(
            validate_and_limit(
                r#"SELECT T0."ItemCode", (T0."LineTotal" - T0."GrossBuyPr" * T0."Quantity") FROM "RDR1" T0"#,
                100,
                Some(sales_rep)
            ),
            Err(SqlGuardError::DisallowedColumn(_))
        ));

        // SELECT * and SELECT T0.* blocked when column restrictions are active
        assert!(matches!(
            validate_and_limit(r#"SELECT * FROM "OITM""#, 100, Some(sales_rep)),
            Err(SqlGuardError::WildcardNotAllowed)
        ));
        assert!(matches!(
            validate_and_limit(r#"SELECT T0.* FROM "OINV" T0"#, 100, Some(sales_rep)),
            Err(SqlGuardError::WildcardNotAllowed)
        ));
    }
}
