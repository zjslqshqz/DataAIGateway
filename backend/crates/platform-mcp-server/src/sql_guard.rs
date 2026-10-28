//! Read-only SQL guard (BE-03).
//!
//! Validation is AST based (never keyword matching): a statement is accepted
//! only if it parses to a single read-only statement, and no nested statement
//! or forbidden function appears anywhere in the tree.

use std::ops::ControlFlow;

use platform_core::{DatabaseType, PlatformError};
use sqlparser::ast::{
    Expr, Function, ObjectName, ObjectNamePart, Select, Statement, Visit, Visitor,
};
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
use sqlparser::parser::Parser;

/// Functions that must never be reachable through the gateway.
const FORBIDDEN_FUNCTIONS: &[&str] = &[
    // PostgreSQL
    "pg_sleep",
    "pg_read_file",
    "pg_read_binary_file",
    "pg_ls_dir",
    "lo_import",
    "lo_export",
    "pg_execute_server_program",
    "dblink",
    "dblink_exec",
    "pg_terminate_backend",
    "pg_cancel_backend",
    "set_config",
    // MySQL / MariaDB
    "benchmark",
    "sleep",
    "load_file",
    // SQLite
    "load_extension",
    "readfile",
    "writefile",
    // Generic / other
    "sys_eval",
    "sys_exec",
    "xp_cmdshell",
    "openrowset",
    "opendatasource",
];

/// Schemas that stay unreachable unless a data source explicitly allows them
/// (`docs/interfaces.md` §8.3).
fn system_schemas(db: DatabaseType) -> &'static [&'static str] {
    match db {
        DatabaseType::Postgres => &["pg_catalog", "information_schema", "pg_toast"],
        DatabaseType::Mysql => &["mysql", "information_schema", "performance_schema", "sys"],
        // SQLite attaches databases (`main` / `temp`), there is no system schema.
        DatabaseType::Sqlite => &[],
    }
}

/// Reject anything that is not a single read-only statement, or that touches a
/// schema outside `allowed_schemas` (`docs/interfaces.md` §8.3).
pub fn guard_sql(
    db: DatabaseType,
    sql: &str,
    allowed_schemas: &[String],
) -> Result<(), PlatformError> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err(PlatformError::SqlRejected("empty statement".into()));
    }

    let statements = Parser::parse_sql(dialect_for(db).as_ref(), trimmed)
        .map_err(|e| PlatformError::SqlParseError(e.to_string()))?;

    if statements.len() != 1 {
        return Err(PlatformError::SqlRejected(format!(
            "exactly one statement is allowed, got {}",
            statements.len()
        )));
    }

    let statement = &statements[0];
    if !is_readonly_statement(statement) {
        return Err(PlatformError::SqlRejected(format!(
            "only read-only statements are allowed, got `{}`",
            head_of(statement)
        )));
    }

    let mut guard = Guard {
        db,
        allowed_schemas,
        violation: None,
    };
    let _ = statement.visit(&mut guard);
    if let Some(reason) = guard.violation {
        return Err(PlatformError::SqlRejected(reason));
    }
    Ok(())
}

fn dialect_for(db: DatabaseType) -> Box<dyn Dialect> {
    match db {
        DatabaseType::Postgres => Box::new(PostgreSqlDialect {}),
        DatabaseType::Mysql => Box::new(MySqlDialect {}),
        DatabaseType::Sqlite => Box::new(SQLiteDialect {}),
    }
}

/// Read-only statement whitelist.
fn is_readonly_statement(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::Query(_)
            | Statement::Explain { .. }
            | Statement::ExplainTable { .. }
            | Statement::ShowFunctions { .. }
            | Statement::ShowVariable { .. }
            | Statement::ShowStatus { .. }
            | Statement::ShowVariables { .. }
            | Statement::ShowCreate { .. }
            | Statement::ShowColumns { .. }
            | Statement::ShowCatalogs { .. }
            | Statement::ShowDatabases { .. }
            | Statement::ShowProcessList { .. }
            | Statement::ShowSchemas { .. }
            | Statement::ShowCharset(_)
            | Statement::ShowObjects(_)
            | Statement::ShowTables { .. }
            | Statement::ShowViews { .. }
            | Statement::ShowCollation { .. }
    )
}

fn head_of(statement: &Statement) -> String {
    statement
        .to_string()
        .split_whitespace()
        .next()
        .unwrap_or("?")
        .to_ascii_uppercase()
}

fn function_name(function: &Function) -> String {
    let full = function.name.to_string().to_ascii_lowercase();
    full.rsplit('.')
        .next()
        .unwrap_or(&full)
        .trim_matches('"')
        .to_string()
}

/// Schema component of a (possibly multi-part) relation name.
///
/// `schema.table` -> `schema`; MySQL's `db.schema.table` -> `schema` (the
/// second-to-last part). Unqualified names follow the connection's
/// `search_path`, so they are not checked (§8.3 #3); computed names
/// (`TABLE(func(...))`) cannot be resolved statically either.
fn relation_schema(name: &ObjectName) -> Option<&str> {
    let mut idents: Vec<&str> = Vec::with_capacity(name.0.len());
    for part in &name.0 {
        match part {
            ObjectNamePart::Identifier(ident) => idents.push(ident.value.as_str()),
            ObjectNamePart::Function(_) => return None,
        }
    }
    if idents.len() < 2 {
        return None;
    }
    idents.get(idents.len() - 2).copied()
}

/// Walks the tree and records the first forbidden construct.
struct Guard<'a> {
    db: DatabaseType,
    allowed_schemas: &'a [String],
    violation: Option<String>,
}

impl Guard<'_> {
    /// Empty allow-list means "any schema except the system ones"; a non-empty
    /// one is an exact allow-list (`docs/interfaces.md` §8.3 #1/#2).
    fn schema_allowed(&self, schema: &str) -> bool {
        if self.allowed_schemas.iter().any(|s| s == schema) {
            return true;
        }
        self.allowed_schemas.is_empty()
            && !system_schemas(self.db)
                .iter()
                .any(|s| s.eq_ignore_ascii_case(schema))
    }
}

impl Visitor for Guard<'_> {
    type Break = ();

    fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<()> {
        if let Some(schema) = relation_schema(relation) {
            if !self.schema_allowed(schema) {
                self.violation = Some(format!("schema `{schema}` is not allowed"));
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        if is_readonly_statement(statement) {
            ControlFlow::Continue(())
        } else {
            self.violation = Some(format!(
                "nested non-read-only statement `{}` is not allowed",
                head_of(statement)
            ));
            ControlFlow::Break(())
        }
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        if select.into.is_some() {
            self.violation = Some("SELECT ... INTO is not allowed".into());
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if let Expr::Function(function) = expr {
            let name = function_name(function);
            if FORBIDDEN_FUNCTIONS.contains(&name.as_str()) {
                self.violation = Some(format!("function `{name}` is not allowed"));
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(sql: &str) -> Result<(), PlatformError> {
        guard_sql(DatabaseType::Postgres, sql, &[])
    }

    fn check_in(db: DatabaseType, allowed: &[&str], sql: &str) -> Result<(), PlatformError> {
        let allowed: Vec<String> = allowed.iter().map(|s| (*s).to_string()).collect();
        guard_sql(db, sql, &allowed)
    }

    #[test]
    fn allows_plain_select() {
        assert!(check("SELECT id, name FROM users WHERE id = 1").is_ok());
    }

    #[test]
    fn allows_read_only_show_and_explain() {
        assert!(check("SHOW TABLES").is_ok());
        assert!(check("EXPLAIN SELECT 1").is_ok());
    }

    #[test]
    fn allows_cte_select_and_subquery() {
        assert!(check("WITH a AS (SELECT 1 AS x) SELECT x FROM a").is_ok());
        assert!(check("SELECT * FROM (SELECT 1 AS x) t").is_ok());
    }

    #[test]
    fn rejects_writes() {
        for sql in [
            "INSERT INTO users (id) VALUES (1)",
            "UPDATE users SET name = 'x'",
            "DELETE FROM users",
            "DROP TABLE users",
            "CREATE TABLE t (id int)",
            "ALTER TABLE users ADD COLUMN x int",
            "TRUNCATE users",
            "GRANT ALL ON users TO bob",
        ] {
            assert!(check(sql).is_err(), "should reject: {sql}");
        }
    }

    #[test]
    fn rejects_multiple_statements() {
        let err = check("SELECT 1; SELECT 2").unwrap_err();
        assert!(matches!(err, PlatformError::SqlRejected(_)));
        let err = check("SELECT 1; DROP TABLE users").unwrap_err();
        assert!(matches!(
            err,
            PlatformError::SqlRejected(_) | PlatformError::SqlParseError(_)
        ));
    }

    #[test]
    fn rejects_write_inside_cte() {
        let err =
            check("WITH x AS (INSERT INTO users (id) VALUES (1) RETURNING id) SELECT * FROM x")
                .unwrap_err();
        assert!(matches!(err, PlatformError::SqlRejected(_)));
    }

    #[test]
    fn rejects_forbidden_functions() {
        for sql in [
            "SELECT pg_sleep(10)",
            "SELECT pg_read_file('/etc/passwd')",
            "SELECT dblink('host=evil', 'SELECT 1')",
            "SELECT load_extension('evil.so')",
        ] {
            let err = check(sql).unwrap_err();
            assert!(
                matches!(err, PlatformError::SqlRejected(_)),
                "should reject: {sql}"
            );
        }
    }

    #[test]
    fn system_schemas_are_denied_by_default() {
        for sql in [
            "SELECT * FROM pg_catalog.pg_class",
            "SELECT * FROM information_schema.tables",
            "SELECT table_name FROM pg_toast.pg_toast_1",
        ] {
            let err = check(sql).unwrap_err();
            assert!(
                matches!(&err, PlatformError::SqlRejected(reason) if reason.contains("is not allowed")),
                "should reject {sql}: {err}"
            );
        }
        // MySQL's own system schemas take the same path.
        assert!(check_in(DatabaseType::Mysql, &[], "SELECT * FROM mysql.user").is_err());
        assert!(check_in(
            DatabaseType::Mysql,
            &[],
            "SELECT * FROM performance_schema.threads"
        )
        .is_err());
    }

    #[test]
    fn system_schemas_can_be_allowed_explicitly() {
        assert!(check_in(
            DatabaseType::Postgres,
            &["pg_catalog"],
            "SELECT * FROM pg_catalog.pg_class"
        )
        .is_ok());
        assert!(check_in(
            DatabaseType::Postgres,
            &["information_schema"],
            "SELECT * FROM information_schema.tables"
        )
        .is_ok());
    }

    #[test]
    fn allow_list_rejects_other_qualified_schemas() {
        let allowed = ["public"];
        // Reverse case for §8.3: without the relation check every one of these
        // statements is a valid single read-only statement.
        for sql in [
            "SELECT * FROM secret.users",
            "SELECT * FROM public.users JOIN secret.payments p ON p.id = users.id",
            "WITH x AS (SELECT * FROM secret.users) SELECT * FROM x",
            "SELECT * FROM (SELECT * FROM secret.users) t",
            "EXPLAIN SELECT * FROM secret.users",
            "SELECT * FROM \"secret\".\"users\"",
        ] {
            let err = check_in(DatabaseType::Postgres, &allowed, sql).unwrap_err();
            assert!(
                matches!(&err, PlatformError::SqlRejected(reason) if reason.contains("schema `secret` is not allowed")),
                "should reject {sql}: {err}"
            );
        }
    }

    #[test]
    fn allow_list_accepts_listed_and_unqualified_names() {
        let allowed = ["public"];
        for sql in [
            "SELECT * FROM public.users",
            "SELECT * FROM \"public\".\"users\"",
            "SELECT * FROM users",
            "WITH x AS (SELECT * FROM public.users) SELECT * FROM x",
            "EXPLAIN SELECT * FROM public.users",
        ] {
            assert!(
                check_in(DatabaseType::Postgres, &allowed, sql).is_ok(),
                "should allow {sql}"
            );
        }
    }

    #[test]
    fn mysql_three_part_names_check_the_second_to_last_part() {
        assert!(check_in(
            DatabaseType::Mysql,
            &["public"],
            "SELECT * FROM app.public.users"
        )
        .is_ok());
        assert!(check_in(
            DatabaseType::Mysql,
            &["public"],
            "SELECT * FROM app.secret.users"
        )
        .is_err());
    }

    #[test]
    fn rejects_empty_and_garbage() {
        assert!(matches!(check("   "), Err(PlatformError::SqlRejected(_))));
        assert!(matches!(
            check("NOT SQL AT ALL"),
            Err(PlatformError::SqlParseError(_))
        ));
    }
}
