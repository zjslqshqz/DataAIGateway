//! Per-engine database adapters implementing [`DatabaseAdapter`] (BE-02).

use async_trait::async_trait;
use std::collections::HashMap;

use platform_core::{
    ColumnInfo, DatabaseType, ForeignKeyInfo, IndexInfo, PlatformError, QueryResult, SearchResult,
    TableInfo, TableSchema,
};
use sqlx::{AssertSqlSafe, Column, MySqlPool, PgPool, Row, SqlitePool};

/// Number of rows fetched from the database before truncation is applied.
const HARD_FETCH_CAP: usize = 10_000;

/// Outcome of one privileged statement (`docs/interfaces.md` §20.4 #8).
///
/// Only the **first** result set is returned; statements that produce no rows
/// (DDL / DML) leave `columns` and `rows` empty and report `rows_affected`.
#[derive(Debug, Clone, Default)]
pub struct StatementOutcome {
    pub rows_affected: u64,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
    pub truncated: bool,
    pub duration_ms: u64,
}

/// Read-only access to one database.
#[async_trait]
pub trait DatabaseAdapter: Send + Sync {
    fn db_type(&self) -> DatabaseType;

    /// Cheap liveness probe used by health checks.
    async fn ping(&self) -> Result<(), PlatformError>;

    async fn list_schemas(&self) -> Result<Vec<String>, PlatformError>;

    async fn list_tables(&self, schema: Option<&str>) -> Result<Vec<TableInfo>, PlatformError>;

    async fn describe_table(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<TableSchema, PlatformError>;

    /// Executes an already-validated read-only statement, truncating to `limit` rows.
    async fn execute_readonly(&self, sql: &str, limit: usize)
        -> Result<QueryResult, PlatformError>;

    /// Execute **one** already-classified write statement on the writable pool
    /// (§20.4). Callers split and vet the SQL; this only runs it. `max_bytes`
    /// caps the size of the returned `rows` array (same accounting as §19.1).
    ///
    /// `expect_rows` selects the streaming path (statements that return a result
    /// set, e.g. `CALL` or `DML ... RETURNING`); otherwise the driver's
    /// `rows_affected` is returned without buffering anything.
    async fn execute_statement(
        &self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError>;

    async fn sample_data(
        &self,
        schema: Option<&str>,
        table: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError>;

    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError>;
}

// ---------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------

/// Reject identifiers that are not plain SQL identifiers (prevents injection in
/// statements where we must interpolate a table name).
fn safe_ident(name: &str) -> Result<(), PlatformError> {
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ok {
        Ok(())
    } else {
        Err(PlatformError::SqlRejected(format!(
            "invalid identifier `{name}`"
        )))
    }
}

fn guarded_schema<'a>(
    allowed: &[String],
    schema: Option<&'a str>,
    default: &'a str,
) -> Result<&'a str, PlatformError> {
    let schema = schema.unwrap_or(default);
    if !allowed.is_empty() && !allowed.iter().any(|s| s == schema) {
        return Err(PlatformError::Forbidden);
    }
    Ok(schema)
}

/// Whether a discovery tool may surface `schema` (§8.3 #5).
fn schema_visible(allowed: &[String], schema: &str) -> bool {
    allowed.is_empty() || allowed.iter().any(|s| s == schema)
}

fn truncate(
    columns: Vec<String>,
    rows: Vec<Vec<serde_json::Value>>,
    limit: usize,
) -> (QueryResult, bool) {
    let truncated = rows.len() > limit;
    let rows = rows.into_iter().take(limit).collect::<Vec<_>>();
    let row_count = rows.len();
    (
        QueryResult {
            columns,
            rows,
            row_count,
            truncated,
            duration_ms: 0,
        },
        truncated,
    )
}

macro_rules! try_value {
    ($row:expr, $idx:expr, $($t:ty),+ $(,)?) => {
        $(
            if let Ok(v) = $row.try_get::<Option<$t>, _>($idx) {
                return match v {
                    Some(x) => serde_json::json!(x),
                    None => serde_json::Value::Null,
                };
            }
        )+
    };
}

fn pg_value(row: &sqlx::postgres::PgRow, idx: usize) -> serde_json::Value {
    try_value!(row, idx, i16, i32, i64, f32, f64, bool, String);
    if let Ok(v) = row.try_get::<Option<serde_json::Value>, _>(idx) {
        return v.unwrap_or(serde_json::Value::Null);
    }
    if let Ok(v) = row.try_get::<Option<uuid::Uuid>, _>(idx) {
        return v
            .map(|u| serde_json::json!(u.to_string()))
            .unwrap_or(serde_json::Value::Null);
    }
    if let Ok(v) = row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>(idx) {
        return v
            .map(|t| serde_json::json!(t.to_rfc3339()))
            .unwrap_or(serde_json::Value::Null);
    }
    if let Ok(v) = row.try_get::<Option<chrono::NaiveDateTime>, _>(idx) {
        return v
            .map(|t| serde_json::json!(t.to_string()))
            .unwrap_or(serde_json::Value::Null);
    }
    serde_json::Value::Null
}

fn mysql_value(row: &sqlx::mysql::MySqlRow, idx: usize) -> serde_json::Value {
    try_value!(row, idx, i8, i16, i32, i64, u8, u16, u32, u64, f32, f64, bool, String);
    if let Ok(v) = row.try_get::<Option<chrono::NaiveDateTime>, _>(idx) {
        return v
            .map(|t| serde_json::json!(t.to_string()))
            .unwrap_or(serde_json::Value::Null);
    }
    serde_json::Value::Null
}

fn sqlite_value(row: &sqlx::sqlite::SqliteRow, idx: usize) -> serde_json::Value {
    try_value!(row, idx, i64, f64, bool, String);
    serde_json::Value::Null
}

/// Drain a statement row stream into (columns, rows, truncated), capped by
/// max_bytes -- the same accounting as the read path (section 20.4 #8).
macro_rules! collect_write {
    ($stream:expr, $max_bytes:expr, $convert:expr) => {{
        let max_bytes = $max_bytes.max(1);
        let mut columns: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<serde_json::Value>> = Vec::new();
        let mut bytes = 2usize;
        let mut truncated = false;
        let mut failure: Option<PlatformError> = None;

        let stream = $stream;
        futures_util::pin_mut!(stream);
        while let Some(item) = futures_util::StreamExt::next(&mut stream).await {
            let row = match item {
                Ok(row) => row,
                Err(err) => {
                    failure = Some(err.into());
                    break;
                }
            };
            if columns.is_empty() {
                columns = row.columns().iter().map(|c| c.name().to_string()).collect();
            }
            if rows.len() >= HARD_FETCH_CAP {
                truncated = true;
                break;
            }
            let values: Vec<serde_json::Value> = (0..row.columns().len())
                .map(|i| $convert(&row, i))
                .collect();
            let len = serde_json::to_string(&values).map(|s| s.len()).unwrap_or(0);
            let sep = if rows.is_empty() { 0 } else { 1 };
            if !rows.is_empty() && bytes + sep + len > max_bytes {
                truncated = true;
                break;
            }
            bytes += sep + len;
            let oversize = bytes > max_bytes;
            rows.push(values);
            if oversize {
                truncated = true;
                break;
            }
        }

        match failure {
            Some(err) => Err(err),
            None => Ok((columns, rows, truncated)),
        }
    }};
}

pub struct PgAdapter {
    pool: PgPool,
    allowed_schemas: Vec<String>,
    timeout_secs: u64,
    readonly: bool,
}

impl PgAdapter {
    pub fn new(
        pool: PgPool,
        allowed_schemas: Vec<String>,
        timeout_secs: u64,
        readonly: bool,
    ) -> Self {
        Self {
            pool,
            allowed_schemas,
            timeout_secs,
            readonly,
        }
    }

    async fn fetch(&self, sql: &str) -> Result<QueryResult, PlatformError> {
        let started = std::time::Instant::now();
        let mut tx = self.pool.begin().await?;
        // Statement-level timeout, scoped to this transaction.
        let timeout_ms = (self.timeout_secs.max(1) * 1000) as i64;
        sqlx::query(AssertSqlSafe(format!(
            "SET LOCAL statement_timeout = {timeout_ms}"
        )))
        .execute(&mut *tx)
        .await?;
        if self.readonly {
            sqlx::query("SET LOCAL default_transaction_read_only = on")
                .execute(&mut *tx)
                .await?;
        }
        let rows = sqlx::query(AssertSqlSafe(sql.to_string()))
            .fetch_all(&mut *tx)
            .await?;
        // Drop without commit: read-only, nothing to persist.
        drop(tx);
        let columns = rows
            .first()
            .map(|r| r.columns().iter().map(|c| c.name().to_string()).collect())
            .unwrap_or_default();
        let values = rows
            .iter()
            .map(|r| (0..r.columns().len()).map(|i| pg_value(r, i)).collect())
            .collect();
        let mut result = truncate(columns, values, usize::MAX).0;
        result.duration_ms = started.elapsed().as_millis() as u64;
        Ok(result)
    }
}

#[async_trait]
impl DatabaseAdapter for PgAdapter {
    fn db_type(&self) -> DatabaseType {
        DatabaseType::Postgres
    }

    async fn ping(&self) -> Result<(), PlatformError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    async fn list_schemas(&self) -> Result<Vec<String>, PlatformError> {
        let rows = sqlx::query(
            "SELECT schema_name FROM information_schema.schemata \
             WHERE schema_name NOT IN ('pg_catalog','information_schema') \
             ORDER BY schema_name",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| r.get::<String, _>(0))
            .filter(|s| schema_visible(&self.allowed_schemas, s))
            .collect())
    }

    async fn list_tables(&self, schema: Option<&str>) -> Result<Vec<TableInfo>, PlatformError> {
        let schema = guarded_schema(&self.allowed_schemas, schema, "public")?;
        let rows = sqlx::query(
            "SELECT table_schema, table_name, table_type FROM information_schema.tables \
             WHERE table_schema = $1 ORDER BY table_name",
        )
        .bind(schema)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| TableInfo {
                schema: Some(r.get::<String, _>(0)),
                name: r.get::<String, _>(1),
                table_type: r.get::<Option<String>, _>(2),
            })
            .collect())
    }

    async fn describe_table(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<TableSchema, PlatformError> {
        let schema = guarded_schema(&self.allowed_schemas, schema, "public")?;
        safe_ident(table)?;

        let col_rows = sqlx::query(
            "SELECT c.column_name, c.data_type, c.is_nullable, c.column_default, \
                    (pk.column_name IS NOT NULL) AS is_pk \
             FROM information_schema.columns c \
             LEFT JOIN ( \
                 SELECT kcu.column_name \
                 FROM information_schema.table_constraints tc \
                 JOIN information_schema.key_column_usage kcu \
                   ON tc.constraint_name = kcu.constraint_name AND tc.table_schema = kcu.table_schema \
                 WHERE tc.constraint_type = 'PRIMARY KEY' AND tc.table_schema = $1 AND tc.table_name = $2 \
             ) pk ON pk.column_name = c.column_name \
             WHERE c.table_schema = $1 AND c.table_name = $2 \
             ORDER BY c.ordinal_position",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&self.pool)
        .await?;

        // §15.2: column comments live in `pg_description`, not information_schema.
        let comment_rows = sqlx::query(
            "SELECT a.attname, col_description(a.attrelid, a.attnum) \
             FROM pg_attribute a \
             JOIN pg_class c ON c.oid = a.attrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&self.pool)
        .await?;
        let comments: HashMap<String, Option<String>> = comment_rows
            .iter()
            .map(|r| (r.get::<String, _>(0), r.get::<Option<String>, _>(1)))
            .collect();

        let columns = col_rows
            .iter()
            .map(|r| {
                let name: String = r.get(0);
                let comment = comments.get(&name).cloned().flatten();
                ColumnInfo {
                    name,
                    data_type: r.get::<String, _>(1),
                    nullable: r.get::<String, _>(2).eq_ignore_ascii_case("YES"),
                    default: r.get::<Option<String>, _>(3),
                    primary_key: r.get::<Option<bool>, _>(4).unwrap_or(false),
                    comment,
                }
            })
            .collect::<Vec<_>>();

        let idx_rows = sqlx::query(
            "SELECT i.relname AS index_name, a.attname AS column_name, ix.indisunique, k.ord \
             FROM pg_class t \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             JOIN pg_index ix ON t.oid = ix.indrelid \
             JOIN pg_class i ON i.oid = ix.indexrelid \
             JOIN unnest(ix.indkey) WITH ORDINALITY AS k(attnum, ord) ON TRUE \
             JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum \
             WHERE n.nspname = $1 AND t.relname = $2 \
             ORDER BY i.relname, k.ord",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&self.pool)
        .await?;

        let mut indexes: Vec<IndexInfo> = Vec::new();
        for r in &idx_rows {
            let name: String = r.get(0);
            let column: String = r.get(1);
            let unique: bool = r.get(2);
            match indexes.last_mut() {
                Some(last) if last.name == name => last.columns.push(column),
                _ => indexes.push(IndexInfo {
                    name,
                    columns: vec![column],
                    unique,
                }),
            }
        }

        // §15.2: foreign keys from pg_constraint.
        let fk_rows = sqlx::query(
            "SELECT con.conname, att.attname, fcl.relname, fatt.attname \
             FROM pg_constraint con \
             JOIN pg_class cl ON cl.oid = con.conrelid \
             JOIN pg_namespace n ON n.oid = cl.relnamespace \
             JOIN pg_class fcl ON fcl.oid = con.confrelid \
             JOIN unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord) ON TRUE \
             JOIN pg_attribute att ON att.attrelid = con.conrelid AND att.attnum = k.attnum \
             JOIN unnest(con.confkey) WITH ORDINALITY AS fk(attnum, ord) ON fk.ord = k.ord \
             JOIN pg_attribute fatt ON fatt.attrelid = con.confrelid AND fatt.attnum = fk.attnum \
             WHERE con.contype = 'f' AND n.nspname = $1 AND cl.relname = $2 \
             ORDER BY con.conname, k.ord",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&self.pool)
        .await?;

        let mut foreign_keys: Vec<ForeignKeyInfo> = Vec::new();
        for r in &fk_rows {
            let name: String = r.get(0);
            let column: String = r.get(1);
            let referenced_table: String = r.get(2);
            let referenced_column: String = r.get(3);
            match foreign_keys.last_mut() {
                Some(last) if last.name.as_deref() == Some(name.as_str()) => {
                    last.columns.push(column);
                    last.referenced_columns.push(referenced_column);
                }
                _ => foreign_keys.push(ForeignKeyInfo {
                    name: Some(name),
                    columns: vec![column],
                    referenced_table,
                    referenced_columns: vec![referenced_column],
                }),
            }
        }

        // §15.2: `reltuples` is an estimate and is -1 when never analysed.
        let est_rows = sqlx::query(
            "SELECT reltuples::bigint FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2",
        )
        .bind(schema)
        .bind(table)
        .fetch_optional(&self.pool)
        .await?;
        let estimated_rows = est_rows
            .and_then(|r| r.try_get::<i64, _>(0).ok())
            .filter(|rows| *rows >= 0);

        Ok(TableSchema {
            schema: Some(schema.to_string()),
            name: table.to_string(),
            columns,
            indexes,
            foreign_keys,
            estimated_rows,
        })
    }

    async fn execute_readonly(
        &self,
        sql: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        let mut result = self.fetch(sql).await?;
        let truncated = result.rows.len() > limit;
        result.rows.truncate(limit);
        result.row_count = result.rows.len();
        result.truncated = truncated;
        Ok(result)
    }

    async fn execute_statement(
        &self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let started = std::time::Instant::now();
        let mut tx = self.pool.begin().await?;
        let timeout_ms = (self.timeout_secs.max(1) * 1000) as i64;
        sqlx::query(AssertSqlSafe(format!(
            "SET LOCAL statement_timeout = {timeout_ms}"
        )))
        .execute(&mut *tx)
        .await?;
        let (rows_affected, columns, rows, truncated) = if expect_rows {
            let stream = sqlx::query(AssertSqlSafe(sql.to_string())).fetch(&mut *tx);
            let (columns, rows, truncated) = collect_write!(stream, max_bytes, pg_value)?;
            (0, columns, rows, truncated)
        } else {
            let result = sqlx::query(AssertSqlSafe(sql.to_string()))
                .execute(&mut *tx)
                .await?;
            (result.rows_affected(), Vec::new(), Vec::new(), false)
        };
        // One statement per call: committing is the autocommit of section 20.4 #3.
        tx.commit().await?;
        Ok(StatementOutcome {
            rows_affected,
            columns,
            rows,
            truncated,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn sample_data(
        &self,
        schema: Option<&str>,
        table: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        let schema = guarded_schema(&self.allowed_schemas, schema, "public")?;
        safe_ident(table)?;
        let limit = limit.clamp(1, HARD_FETCH_CAP);
        let sql = format!("SELECT * FROM \"{schema}\".\"{table}\" LIMIT {limit}");
        self.fetch(&sql).await
    }

    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError> {
        let pattern = format!("%{keyword}%");
        let rows = sqlx::query(
            "SELECT table_schema, table_name, column_name \
             FROM information_schema.columns \
             WHERE table_schema NOT IN ('pg_catalog','information_schema') \
               AND (table_name ILIKE $1 OR column_name ILIKE $1) \
             ORDER BY table_schema, table_name, column_name LIMIT 200",
        )
        .bind(&pattern)
        .fetch_all(&self.pool)
        .await?;

        let lower = keyword.to_ascii_lowercase();
        Ok(rows
            .iter()
            .filter(|r| schema_visible(&self.allowed_schemas, &r.get::<String, _>(0)))
            .map(|r| {
                let table: String = r.get(1);
                let column: String = r.get(2);
                let table_matches = table.to_ascii_lowercase().contains(&lower);
                SearchResult {
                    schema: Some(r.get::<String, _>(0)),
                    table,
                    column: if table_matches { None } else { Some(column) },
                    match_type: if table_matches { "table" } else { "column" }.to_string(),
                }
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// MySQL
// ---------------------------------------------------------------------------

pub struct MySqlAdapter {
    pool: MySqlPool,
    allowed_schemas: Vec<String>,
    timeout_secs: u64,
    readonly: bool,
}

impl MySqlAdapter {
    pub fn new(
        pool: MySqlPool,
        allowed_schemas: Vec<String>,
        timeout_secs: u64,
        readonly: bool,
    ) -> Self {
        Self {
            pool,
            allowed_schemas,
            timeout_secs,
            readonly,
        }
    }

    async fn fetch(&self, sql: &str) -> Result<QueryResult, PlatformError> {
        let started = std::time::Instant::now();
        // MySQL has no transaction-scoped statement timeout; use a per-connection hint.
        let timeout_ms = self.timeout_secs.max(1) * 1000;
        let sql_with_hint =
            format!("SELECT /*+ MAX_EXECUTION_TIME({timeout_ms}) */ * FROM ({sql}) AS _guarded");

        let mut conn = self.pool.acquire().await?;
        if self.readonly {
            // Defence in depth: the guard is the primary mechanism, this is a second lock.
            sqlx::query("START TRANSACTION READ ONLY")
                .execute(&mut *conn)
                .await?;
        }
        let result = match sqlx::query(AssertSqlSafe(sql_with_hint))
            .fetch_all(&mut *conn)
            .await
        {
            Ok(rows) => Ok(rows),
            // Statements such as SHOW cannot be wrapped; run them directly.
            Err(_) => {
                sqlx::query(AssertSqlSafe(sql.to_string()))
                    .fetch_all(&mut *conn)
                    .await
            }
        };
        if self.readonly {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        }
        let rows = result?;
        let columns = rows
            .first()
            .map(|r| r.columns().iter().map(|c| c.name().to_string()).collect())
            .unwrap_or_default();
        let values = rows
            .iter()
            .map(|r| (0..r.columns().len()).map(|i| mysql_value(r, i)).collect())
            .collect();
        let mut result = truncate(columns, values, usize::MAX).0;
        result.duration_ms = started.elapsed().as_millis() as u64;
        Ok(result)
    }
}

#[async_trait]
impl DatabaseAdapter for MySqlAdapter {
    fn db_type(&self) -> DatabaseType {
        DatabaseType::Mysql
    }

    async fn ping(&self) -> Result<(), PlatformError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    async fn list_schemas(&self) -> Result<Vec<String>, PlatformError> {
        let rows = sqlx::query(
            "SELECT schema_name FROM information_schema.schemata \
             WHERE schema_name NOT IN ('mysql','information_schema','performance_schema','sys') \
             ORDER BY schema_name",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| r.get::<String, _>(0))
            .filter(|s| schema_visible(&self.allowed_schemas, s))
            .collect())
    }

    async fn list_tables(&self, schema: Option<&str>) -> Result<Vec<TableInfo>, PlatformError> {
        let schema = guarded_schema(&self.allowed_schemas, schema, "public")?;
        let rows = sqlx::query(
            "SELECT table_schema, table_name, table_type FROM information_schema.tables \
             WHERE table_schema = ? ORDER BY table_name",
        )
        .bind(schema)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| TableInfo {
                schema: Some(r.get::<String, _>(0)),
                name: r.get::<String, _>(1),
                table_type: r.get::<Option<String>, _>(2),
            })
            .collect())
    }

    async fn describe_table(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<TableSchema, PlatformError> {
        let schema = guarded_schema(&self.allowed_schemas, schema, "public")?;
        safe_ident(table)?;

        let col_rows = sqlx::query(
            "SELECT column_name, column_type, is_nullable, column_default, column_key, column_comment \
             FROM information_schema.columns WHERE table_schema = ? AND table_name = ? \
             ORDER BY ordinal_position",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&self.pool)
        .await?;

        let columns = col_rows
            .iter()
            .map(|r| ColumnInfo {
                name: r.get::<String, _>(0),
                data_type: r.get::<String, _>(1),
                nullable: r.get::<String, _>(2).eq_ignore_ascii_case("YES"),
                default: r.get::<Option<String>, _>(3),
                primary_key: r.get::<String, _>(4).eq_ignore_ascii_case("PRI"),
                // MySQL reports '' when a column has no comment.
                comment: r
                    .get::<Option<String>, _>(5)
                    .filter(|comment| !comment.is_empty()),
            })
            .collect::<Vec<_>>();

        let idx_rows = sqlx::query(
            "SELECT index_name, column_name, non_unique FROM information_schema.statistics \
             WHERE table_schema = ? AND table_name = ? ORDER BY index_name, seq_in_index",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&self.pool)
        .await?;

        let mut indexes: Vec<IndexInfo> = Vec::new();
        for r in &idx_rows {
            let name: String = r.get(0);
            let column: String = r.get(1);
            let unique = r.get::<i64, _>(2) == 0;
            match indexes.last_mut() {
                Some(last) if last.name == name => last.columns.push(column),
                _ => indexes.push(IndexInfo {
                    name,
                    columns: vec![column],
                    unique,
                }),
            }
        }

        // §15.2: foreign keys from key_column_usage.
        let fk_rows = sqlx::query(
            "SELECT constraint_name, column_name, referenced_table_name, referenced_column_name \
             FROM information_schema.key_column_usage \
             WHERE table_schema = ? AND table_name = ? AND referenced_table_name IS NOT NULL \
             ORDER BY constraint_name, ordinal_position",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&self.pool)
        .await?;

        let mut foreign_keys: Vec<ForeignKeyInfo> = Vec::new();
        for r in &fk_rows {
            let name: String = r.get(0);
            let column: String = r.get(1);
            let referenced_table: String = r.get(2);
            let referenced_column: String = r.get(3);
            match foreign_keys.last_mut() {
                Some(last) if last.name.as_deref() == Some(name.as_str()) => {
                    last.columns.push(column);
                    last.referenced_columns.push(referenced_column);
                }
                _ => foreign_keys.push(ForeignKeyInfo {
                    name: Some(name),
                    columns: vec![column],
                    referenced_table,
                    referenced_columns: vec![referenced_column],
                }),
            }
        }

        // §15.2: `TABLE_ROWS` is an estimate and may be NULL.
        let est_row = sqlx::query(
            "SELECT table_rows FROM information_schema.tables \
             WHERE table_schema = ? AND table_name = ?",
        )
        .bind(schema)
        .bind(table)
        .fetch_optional(&self.pool)
        .await?;
        let estimated_rows = est_row.and_then(|r| {
            r.try_get::<Option<u64>, _>(0)
                .ok()
                .flatten()
                .and_then(|rows| i64::try_from(rows).ok())
        });

        Ok(TableSchema {
            schema: Some(schema.to_string()),
            name: table.to_string(),
            columns,
            indexes,
            foreign_keys,
            estimated_rows,
        })
    }

    async fn execute_readonly(
        &self,
        sql: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        let mut result = self.fetch(sql).await?;
        let truncated = result.rows.len() > limit;
        result.rows.truncate(limit);
        result.row_count = result.rows.len();
        result.truncated = truncated;
        Ok(result)
    }

    async fn execute_statement(
        &self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let started = std::time::Instant::now();
        let mut conn = self.pool.acquire().await?;
        // No READ ONLY here: this pool exists to write (section 20.2).
        sqlx::raw_sql("START TRANSACTION")
            .execute(&mut *conn)
            .await?;
        let outcome = async {
            if expect_rows {
                let stream = sqlx::query(AssertSqlSafe(sql.to_string())).fetch(&mut *conn);
                let (columns, rows, truncated) = collect_write!(stream, max_bytes, mysql_value)?;
                Ok::<StatementOutcome, PlatformError>(StatementOutcome {
                    rows_affected: 0,
                    columns,
                    rows,
                    truncated,
                    duration_ms: 0,
                })
            } else {
                let result = sqlx::query(AssertSqlSafe(sql.to_string()))
                    .execute(&mut *conn)
                    .await?;
                Ok::<StatementOutcome, PlatformError>(StatementOutcome {
                    rows_affected: result.rows_affected(),
                    duration_ms: 0,
                    ..StatementOutcome::default()
                })
            }
        }
        .await;
        let outcome: StatementOutcome = match outcome {
            Ok(outcome) => {
                sqlx::raw_sql("COMMIT").execute(&mut *conn).await?;
                outcome
            }
            Err(err) => {
                let _ = sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await;
                return Err(err);
            }
        };
        Ok(StatementOutcome {
            duration_ms: started.elapsed().as_millis() as u64,
            ..outcome
        })
    }

    async fn sample_data(
        &self,
        schema: Option<&str>,
        table: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        let schema = guarded_schema(&self.allowed_schemas, schema, "public")?;
        safe_ident(table)?;
        let limit = limit.clamp(1, HARD_FETCH_CAP);
        let sql = format!("SELECT * FROM `{schema}`.`{table}` LIMIT {limit}");
        self.fetch(&sql).await
    }

    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError> {
        let pattern = format!("%{keyword}%");
        let rows = sqlx::query(
            "SELECT table_schema, table_name, column_name FROM information_schema.columns \
             WHERE table_schema NOT IN ('mysql','information_schema','performance_schema','sys') \
               AND (table_name LIKE ? OR column_name LIKE ?) \
             ORDER BY table_schema, table_name, column_name LIMIT 200",
        )
        .bind(&pattern)
        .bind(&pattern)
        .fetch_all(&self.pool)
        .await?;

        let lower = keyword.to_ascii_lowercase();
        Ok(rows
            .iter()
            .filter(|r| schema_visible(&self.allowed_schemas, &r.get::<String, _>(0)))
            .map(|r| {
                let table: String = r.get(1);
                let column: String = r.get(2);
                let table_matches = table.to_ascii_lowercase().contains(&lower);
                SearchResult {
                    schema: Some(r.get::<String, _>(0)),
                    table,
                    column: if table_matches { None } else { Some(column) },
                    match_type: if table_matches { "table" } else { "column" }.to_string(),
                }
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// SQLite
// ---------------------------------------------------------------------------

pub struct SqliteAdapter {
    pool: SqlitePool,
    timeout_secs: u64,
    /// Attached database names the data source may surface (§8.3 #5).
    allowed_schemas: Vec<String>,
}

impl SqliteAdapter {
    pub fn new(pool: SqlitePool, timeout_secs: u64) -> Self {
        Self {
            pool,
            timeout_secs,
            allowed_schemas: Vec::new(),
        }
    }

    pub fn with_allowed_schemas(mut self, allowed_schemas: Vec<String>) -> Self {
        self.allowed_schemas = allowed_schemas;
        self
    }

    async fn fetch(&self, sql: &str) -> Result<QueryResult, PlatformError> {
        let started = std::time::Instant::now();
        let fut = sqlx::query(AssertSqlSafe(sql.to_string())).fetch_all(&self.pool);
        let rows = tokio::time::timeout(
            std::time::Duration::from_secs(self.timeout_secs.max(1)),
            fut,
        )
        .await
        .map_err(|_| PlatformError::Internal("query timed out".into()))??;
        let columns = rows
            .first()
            .map(|r| r.columns().iter().map(|c| c.name().to_string()).collect())
            .unwrap_or_default();
        let values = rows
            .iter()
            .map(|r| (0..r.columns().len()).map(|i| sqlite_value(r, i)).collect())
            .collect();
        let mut result = truncate(columns, values, usize::MAX).0;
        result.duration_ms = started.elapsed().as_millis() as u64;
        Ok(result)
    }
}

#[async_trait]
impl DatabaseAdapter for SqliteAdapter {
    fn db_type(&self) -> DatabaseType {
        DatabaseType::Sqlite
    }

    async fn ping(&self) -> Result<(), PlatformError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    async fn list_schemas(&self) -> Result<Vec<String>, PlatformError> {
        let rows = sqlx::query("PRAGMA database_list")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .iter()
            .map(|r| r.get::<String, _>(1))
            .filter(|s| schema_visible(&self.allowed_schemas, s))
            .collect())
    }

    async fn list_tables(&self, schema: Option<&str>) -> Result<Vec<TableInfo>, PlatformError> {
        let schema = guarded_schema(&self.allowed_schemas, schema, "main")?;
        let rows = sqlx::query(
            "SELECT name, type FROM sqlite_master \
             WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| TableInfo {
                schema: Some(schema.to_string()),
                name: r.get::<String, _>(0),
                table_type: Some(r.get::<String, _>(1)),
            })
            .collect())
    }

    async fn describe_table(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<TableSchema, PlatformError> {
        let schema = guarded_schema(&self.allowed_schemas, schema, "main")?;
        safe_ident(table)?;

        let col_rows = sqlx::query(AssertSqlSafe(format!("PRAGMA table_info(\"{table}\")")))
            .fetch_all(&self.pool)
            .await?;
        let columns = col_rows
            .iter()
            .map(|r| ColumnInfo {
                name: r.get::<String, _>(1),
                data_type: r
                    .get::<Option<String>, _>(2)
                    .unwrap_or_else(|| "TEXT".into()),
                nullable: r.get::<i64, _>(3) == 0,
                default: r.get::<Option<String>, _>(4),
                primary_key: r.get::<i64, _>(5) > 0,
                // SQLite has no column-comment facility (§15.2).
                comment: None,
            })
            .collect::<Vec<_>>();

        let idx_rows = sqlx::query(AssertSqlSafe(format!("PRAGMA index_list(\"{table}\")")))
            .fetch_all(&self.pool)
            .await?;
        let mut indexes = Vec::new();
        for r in &idx_rows {
            let name: String = r.get(1);
            let unique = r.get::<i64, _>(2) != 0;
            safe_ident(&name)?;
            let info = sqlx::query(AssertSqlSafe(format!("PRAGMA index_info(\"{name}\")")))
                .fetch_all(&self.pool)
                .await?;
            let columns = info
                .iter()
                .filter_map(|row| row.get::<Option<String>, _>(2))
                .collect::<Vec<_>>();
            indexes.push(IndexInfo {
                name,
                columns,
                unique,
            });
        }

        // §15.2: SQLite names no constraints; group `foreign_key_list` rows by id.
        let fk_rows = sqlx::query(AssertSqlSafe(format!(
            "PRAGMA foreign_key_list(\"{table}\")"
        )))
        .fetch_all(&self.pool)
        .await?;
        let mut foreign_keys: Vec<ForeignKeyInfo> = Vec::new();
        let mut fk_index: HashMap<i64, usize> = HashMap::new();
        for r in &fk_rows {
            let id: i64 = r.get(0);
            let referenced_table: String = r.get(2);
            let column: String = r.get(3);
            let referenced_column: String = r.get::<Option<String>, _>(4).unwrap_or_default();
            match fk_index.get(&id) {
                Some(&position) => {
                    foreign_keys[position].columns.push(column);
                    foreign_keys[position]
                        .referenced_columns
                        .push(referenced_column);
                }
                None => {
                    fk_index.insert(id, foreign_keys.len());
                    foreign_keys.push(ForeignKeyInfo {
                        name: None,
                        columns: vec![column],
                        referenced_table,
                        referenced_columns: vec![referenced_column],
                    });
                }
            }
        }

        Ok(TableSchema {
            schema: Some(schema.to_string()),
            name: table.to_string(),
            columns,
            indexes,
            foreign_keys,
            // SQLite offers no cheap row-count estimate.
            estimated_rows: None,
        })
    }

    async fn execute_readonly(
        &self,
        sql: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        let mut result = self.fetch(sql).await?;
        let truncated = result.rows.len() > limit;
        result.rows.truncate(limit);
        result.row_count = result.rows.len();
        result.truncated = truncated;
        Ok(result)
    }

    async fn execute_statement(
        &self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(self.timeout_secs.max(1)),
            async {
                if expect_rows {
                    let stream = sqlx::query(AssertSqlSafe(sql.to_string())).fetch(&self.pool);
                    let (columns, rows, truncated) =
                        collect_write!(stream, max_bytes, sqlite_value)?;
                    Ok::<StatementOutcome, PlatformError>(StatementOutcome {
                        rows_affected: 0,
                        columns,
                        rows,
                        truncated,
                        duration_ms: 0,
                    })
                } else {
                    let result = sqlx::query(AssertSqlSafe(sql.to_string()))
                        .execute(&self.pool)
                        .await?;
                    Ok::<StatementOutcome, PlatformError>(StatementOutcome {
                        rows_affected: result.rows_affected(),
                        duration_ms: 0,
                        ..StatementOutcome::default()
                    })
                }
            },
        )
        .await
        .map_err(|_| PlatformError::Internal("statement timed out".into()))??;
        Ok(StatementOutcome {
            duration_ms: started.elapsed().as_millis() as u64,
            ..outcome
        })
    }

    async fn sample_data(
        &self,
        schema: Option<&str>,
        table: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        // Single-file database: the schema is always `main`, but the allow-list
        // still applies (§8.3 #5).
        let _ = guarded_schema(&self.allowed_schemas, schema, "main")?;
        safe_ident(table)?;
        let limit = limit.clamp(1, HARD_FETCH_CAP);
        let sql = format!("SELECT * FROM \"{table}\" LIMIT {limit}");
        self.fetch(&sql).await
    }

    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError> {
        if !schema_visible(&self.allowed_schemas, "main") {
            return Ok(Vec::new());
        }
        let lower = keyword.to_ascii_lowercase();
        let tables = sqlx::query(
            "SELECT name FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await?;

        let mut results = Vec::new();
        for t in &tables {
            let table: String = t.get(0);
            if table.to_ascii_lowercase().contains(&lower) {
                results.push(SearchResult {
                    schema: Some("main".into()),
                    table: table.clone(),
                    column: None,
                    match_type: "table".into(),
                });
            }
            if !table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let cols = sqlx::query(AssertSqlSafe(format!("PRAGMA table_info(\"{table}\")")))
                .fetch_all(&self.pool)
                .await?;
            for c in &cols {
                let column: String = c.get(1);
                if column.to_ascii_lowercase().contains(&lower) {
                    results.push(SearchResult {
                        schema: Some("main".into()),
                        table: table.clone(),
                        column: Some(column),
                        match_type: "column".into(),
                    });
                }
            }
        }
        results.truncate(200);
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, age INTEGER)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER REFERENCES users(id))",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO users (name, age) VALUES ('ada', 36), ('grace', 45)")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    #[tokio::test]
    async fn sqlite_full_roundtrip() {
        let adapter = SqliteAdapter::new(mem_pool().await, 5);
        adapter.ping().await.unwrap();

        let tables = adapter.list_tables(None).await.unwrap();
        assert!(tables.iter().any(|t| t.name == "users"));

        let schema = adapter.describe_table(None, "users").await.unwrap();
        assert_eq!(schema.columns.len(), 3);
        assert!(schema
            .columns
            .iter()
            .any(|c| c.name == "id" && c.primary_key));
        assert!(
            !schema
                .columns
                .iter()
                .find(|c| c.name == "name")
                .unwrap()
                .nullable
        );

        // §15.2: SQLite has no comments or row estimate, and `users` has no FK.
        assert!(schema.columns.iter().all(|column| column.comment.is_none()));
        assert!(schema.foreign_keys.is_empty());
        assert_eq!(schema.estimated_rows, None);

        let orders = adapter.describe_table(None, "orders").await.unwrap();
        assert_eq!(orders.foreign_keys.len(), 1);
        let fk = &orders.foreign_keys[0];
        assert_eq!(fk.name, None);
        assert_eq!(fk.columns, vec!["user_id".to_string()]);
        assert_eq!(fk.referenced_table, "users");
        assert_eq!(fk.referenced_columns, vec!["id".to_string()]);
        assert_eq!(orders.estimated_rows, None);

        let out = adapter
            .execute_readonly("SELECT name FROM users ORDER BY name", 10)
            .await
            .unwrap();
        assert_eq!(out.row_count, 2);
        assert_eq!(out.columns, vec!["name"]);
        assert_eq!(out.rows[0][0], serde_json::json!("ada"));

        let sample = adapter.sample_data(None, "users", 1).await.unwrap();
        assert_eq!(sample.row_count, 1);
        // `sample_data` applies LIMIT in SQL, so the result is not flagged truncated.
        assert!(!sample.truncated);

        let found = adapter.search_schema("ame").await.unwrap();
        assert!(found.iter().any(|r| r.column.as_deref() == Some("name")));
        assert!(found.iter().any(|r| r.table == "users"));
    }

    #[test]
    fn identifier_guard_rejects_injection() {
        assert!(safe_ident("users").is_ok());
        assert!(safe_ident("users; DROP TABLE x").is_err());
        assert!(safe_ident("a\"b").is_err());
    }

    #[test]
    fn schema_allow_list_is_enforced() {
        let allowed = vec!["public".to_string()];
        assert!(guarded_schema(&allowed, Some("public"), "public").is_ok());
        assert!(guarded_schema(&allowed, Some("secret"), "public").is_err());
        assert!(guarded_schema(&[], Some("anything"), "public").is_ok());
    }

    /// §8.3 #5: discovery tools must honour the allow-list. Reverse case —
    /// before B1 these calls ignored `allowed_schemas` entirely.
    #[tokio::test]
    async fn sqlite_schema_allow_list_filters_discovery() {
        let allowed =
            SqliteAdapter::new(mem_pool().await, 5).with_allowed_schemas(vec!["main".into()]);
        assert_eq!(allowed.list_schemas().await.unwrap(), vec!["main"]);
        assert!(allowed.list_tables(None).await.is_ok());
        assert!(!allowed.search_schema("user").await.unwrap().is_empty());

        let denied =
            SqliteAdapter::new(mem_pool().await, 5).with_allowed_schemas(vec!["other".into()]);
        assert!(denied.list_schemas().await.unwrap().is_empty());
        for result in [
            denied.list_tables(None).await.map(|_| ()),
            denied.describe_table(None, "users").await.map(|_| ()),
            denied.sample_data(None, "users", 5).await.map(|_| ()),
        ] {
            assert!(
                matches!(result, Err(PlatformError::Forbidden)),
                "should be forbidden, got {result:?}"
            );
        }
        assert!(denied.search_schema("user").await.unwrap().is_empty());
    }
}
