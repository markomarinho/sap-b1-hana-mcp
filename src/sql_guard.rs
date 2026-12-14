use sqlparser::ast::{Expr, LimitClause, SetExpr, Statement, TopQuantity, Value};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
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
}

#[derive(Debug, Clone)]
pub struct ValidatedSql {
    pub sql: String,
    pub limit_applied: usize,
    pub was_rewritten: bool,
}

/// Validates that `raw_sql` is a single, read-only SELECT / WITH...SELECT statement
/// and ensures a row limit no larger than `max_rows` is enforced.
pub fn validate_and_limit(raw_sql: &str, max_rows: usize) -> Result<ValidatedSql, SqlGuardError> {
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

    #[test]
    fn allows_select_and_injects_limit() {
        let res = validate_and_limit(r#"SELECT "DocNum", "CardName" FROM "OINV""#, 100).unwrap();
        assert!(res.was_rewritten);
        assert_eq!(res.limit_applied, 100);
        assert!(res.sql.to_uppercase().contains("LIMIT 100"));
    }

    #[test]
    fn preserves_smaller_limit() {
        let res =
            validate_and_limit(r#"SELECT "DocNum" FROM "OINV" LIMIT 10"#, 200).unwrap();
        assert!(!res.was_rewritten);
        assert_eq!(res.limit_applied, 10);
    }

    #[test]
    fn caps_excessive_limit() {
        let res =
            validate_and_limit(r#"SELECT "DocNum" FROM "OINV" LIMIT 50000"#, 200).unwrap();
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
        let res = validate_and_limit(sql, 50).unwrap();
        assert_eq!(res.limit_applied, 50);
    }

    #[test]
    fn blocks_dml_and_ddl() {
        assert!(validate_and_limit(r#"DELETE FROM "OINV""#, 100).is_err());
        assert!(validate_and_limit(r#"UPDATE "OCRD" SET "Balance" = 0"#, 100).is_err());
        assert!(validate_and_limit(r#"DROP TABLE "OINV""#, 100).is_err());
        assert!(validate_and_limit(r#"INSERT INTO "OCRD" VALUES ('C1')"#, 100).is_err());
        assert!(validate_and_limit(r#"CALL MY_PROC()"#, 100).is_err());
    }

    #[test]
    fn blocks_multi_statement_injection() {
        let sql = r#"SELECT 1 FROM "OINV"; DROP TABLE "OINV""#;
        assert!(validate_and_limit(sql, 100).is_err());
    }

    #[test]
    fn handles_hana_select_top_without_appending_limit() {
        let res =
            validate_and_limit(r#"SELECT TOP 25 "DocNum" FROM "ORCT" WHERE "Canceled" = 'N'"#, 200)
                .unwrap();
        assert!(!res.was_rewritten);
        assert_eq!(res.limit_applied, 25);
        assert!(!res.sql.to_uppercase().contains("LIMIT"));

        let capped =
            validate_and_limit(r#"SELECT TOP 5000 "DocNum" FROM "ORCT""#, 200).unwrap();
        assert!(capped.was_rewritten);
        assert_eq!(capped.limit_applied, 200);
        assert!(capped.sql.contains("TOP 200"));
        assert!(!capped.sql.to_uppercase().contains("LIMIT"));
    }

    #[test]
    fn blocks_comment_obfuscated_writes() {
        assert!(validate_and_limit(r#"/* benign */ DELETE FROM "OCRD""#, 100).is_err());
        assert!(validate_and_limit("SELECT 1 FROM \"OINV\"; -- comment\nDROP TABLE \"OINV\"", 100).is_err());
    }
}
