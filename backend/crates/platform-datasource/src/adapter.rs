//! Per-engine database adapters implementing [`DatabaseAdapter`] (BE-02).

use async_trait::async_trait;
use std::collections::{HashMap, HashSet};

use platform_core::{
    ColumnInfo, DatabaseType, ForeignKeyInfo, IndexInfo, PlatformError, QueryResult, SearchResult,
    TableInfo, TableSchema, TruncationReason,
};
use serde::{Deserialize, Serialize};
use sqlx::{AssertSqlSafe, Column, MySqlPool, PgPool, Row, SqlitePool};
use tokio::sync::OnceCell;

/// Hard ceiling on rows read from the database, whatever the caller asks for.
const HARD_FETCH_CAP: usize = 10_000;

/// One page of `inspect_metadata` output (interfaces §41).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataPage {
    pub schema: String,
    pub tables: Vec<TableMetadata>,
    pub truncated: bool,
}

/// Aggregated metadata for one table (§41.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableMetadata {
    pub schema: String,
    pub table: String,
    pub table_type: Option<String>,
    pub engine: Option<String>,
    pub charset: Option<String>,
    pub comment: Option<String>,
    pub estimated_rows: Option<i64>,
    pub data_length: Option<i64>,
    pub index_length: Option<i64>,
    pub columns: Vec<MetadataColumn>,
    pub primary_key: Vec<String>,
    pub indexes: Vec<MetadataIndex>,
    pub foreign_keys: Vec<MetadataForeignKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataColumn {
    pub name: String,
    pub ordinal: usize,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub comment: Option<String>,
    pub charset: Option<String>,
    pub collation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataIndex {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableStats {
    pub schema: String,
    pub table: String,
    pub engine: Option<String>,
    pub estimated_rows: Option<i64>,
    pub data_length: Option<i64>,
    pub index_length: Option<i64>,
    pub auto_increment: Option<i64>,
    pub checksum: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataForeignKey {
    pub name: Option<String>,
    pub columns: Vec<String>,
    pub referenced_schema: Option<String>,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
}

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
    /// Result sets the statement produced beyond the first (`CALL` on MySQL).
    /// Only the first set's `columns` / `rows` are returned (§20.4 #8).
    pub additional_result_sets: u32,
    pub duration_ms: u64,
}

/// Row/byte budget for one read (`docs/interfaces.md` §19.1).
///
/// The adapter never materialises more than this plus the single row it peeks
/// at to decide whether the result was truncated, and it never rewrites the
/// caller's SQL (no implicit `LIMIT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryLimits {
    /// Maximum rows to return; clamped to `HARD_FETCH_CAP`.
    pub max_rows: usize,
    /// Maximum serialized length of the `rows` array, in bytes.
    pub max_bytes: usize,
}

impl Default for QueryLimits {
    /// Mirrors the `mcp.max_result_rows` / `mcp.max_result_bytes` defaults.
    fn default() -> Self {
        Self {
            max_rows: 1000,
            max_bytes: 5 * 1024 * 1024,
        }
    }
}

/// Counter incremented once per read that a limit cut short (§19.1 #8).
pub const ROWS_DROPPED_METRIC: &str = "platform_query_rows_dropped_total";

#[cfg(test)]
thread_local! {
    /// Rows actually pulled off the cursor on this thread. Unit tests use it to
    /// prove a capped read stops early instead of materialising the whole
    /// result (the reverse case required by §19.1).
    pub(crate) static PULLED_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Read-only access to one database.
#[async_trait]
pub trait DatabaseAdapter: Send + Sync {
    fn db_type(&self) -> DatabaseType;

    /// Cheap liveness probe used by health checks.
    async fn ping(&self) -> Result<(), PlatformError>;

    /// §48: best-effort server version for display (`None` when unavailable).
    /// Errors must never turn a healthy probe unhealthy; callers treat them as
    /// "unknown" and leave the field empty.
    async fn server_version(&self) -> Result<Option<String>, PlatformError> {
        Ok(None)
    }

    async fn list_schemas(&self) -> Result<Vec<String>, PlatformError>;

    async fn list_tables(&self, schema: Option<&str>) -> Result<Vec<TableInfo>, PlatformError>;

    async fn describe_table(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<TableSchema, PlatformError>;

    /// Executes an already-validated read-only statement, reading at most
    /// `limits.max_rows` rows / `limits.max_bytes` bytes (§19.1).
    async fn execute_readonly(
        &self,
        sql: &str,
        limits: QueryLimits,
    ) -> Result<QueryResult, PlatformError>;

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

    /// Pin one writable connection for a platform-issued transaction
    /// (docs/interfaces.md section 20.5.1). The caller sends BEGIN / COMMIT /
    /// ROLLBACK as ordinary statements on the returned session; this method
    /// only takes the connection out of the pool, so the SQL the caller sees is
    /// the SQL the database runs.
    async fn begin_session(&self) -> Result<Box<dyn StatementSession>, PlatformError>;

    async fn sample_data(
        &self,
        schema: Option<&str>,
        table: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError>;

    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError>;

    /// §8.3 #8: whether a schema / attached database exists. Defaults to true
    /// so test doubles that only implement the legacy surface keep compiling.
    async fn schema_exists(&self, _schema: &str) -> Result<bool, PlatformError> {
        Ok(true)
    }

    /// §8.4: deduplicated search results, paginated. The default implementation
    /// keeps compatibility for test doubles; real adapters override it.
    async fn search_schema_page(
        &self,
        keyword: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SearchResult>, bool), PlatformError> {
        let all = self.search_schema(keyword).await?;
        let truncated = all.len() > offset.saturating_add(limit);
        let page = all.into_iter().skip(offset).take(limit).collect();
        Ok((page, truncated))
    }

    /// §41: aggregated table metadata. `after` is the last table of the
    /// previous page (keyset cursor); real adapters override this.
    async fn inspect_metadata(
        &self,
        _schema: Option<&str>,
        _tables: &[String],
        _after: Option<&str>,
        _limit: usize,
    ) -> Result<MetadataPage, PlatformError> {
        Err(PlatformError::Internal(
            "inspect_metadata is not implemented for this adapter".into(),
        ))
    }

    /// §43: table size / row estimate / engine statistics.
    async fn table_stats(
        &self,
        _schema: Option<&str>,
        _table: &str,
        _checksum: bool,
    ) -> Result<TableStats, PlatformError> {
        Err(PlatformError::Internal(
            "table_stats is not implemented for this adapter".into(),
        ))
    }
}

/// One connection pinned for the lifetime of a platform-issued transaction
/// (docs/interfaces.md section 20.5). `COMMIT` / `ROLLBACK` are sent by the
/// caller as ordinary statements so they are audited like any other statement;
/// this type only guarantees the connection is never handed back to the pool
/// with an open transaction still on it.
#[async_trait]
pub trait StatementSession: Send {
    fn db_type(&self) -> DatabaseType;

    /// Run one already-vetted statement on the pinned connection, **without**
    /// an implicit commit (that is the whole point of a session).
    async fn execute(
        &mut self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError>;

    /// Best-effort ROLLBACK. When the rollback itself fails the connection is
    /// closed instead of being returned to the pool, so a half-dead
    /// transaction can never leak into the next borrower (section 20.5.4 #3).
    async fn rollback(&mut self) -> Result<(), PlatformError>;
}

// ---------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------

/// Reject identifiers that are not plain SQL identifiers (prevents injection in
/// statements where we must interpolate a table name).
/// Whether the MySQL derived-table wrapper can contain `sql` (§32.2).
///
/// Only projections can be a subquery; `SHOW` / `DESCRIBE` / `EXPLAIN` and the
/// like run as-is. Leading whitespace, `--` line comments and `/* */` blocks are
/// skipped so a commented statement is classified by its real first keyword.
fn mysql_wrappable(sql: &str) -> bool {
    let mut rest = sql.trim_start();
    loop {
        if let Some(tail) = rest.strip_prefix("--") {
            rest = tail
                .split_once('\n')
                .map_or("", |(_, after)| after)
                .trim_start();
        } else if let Some(tail) = rest.strip_prefix('#') {
            rest = tail
                .split_once('\n')
                .map_or("", |(_, after)| after)
                .trim_start();
        } else if let Some(tail) = rest.strip_prefix("/*") {
            rest = tail
                .split_once("*/")
                .map_or("", |(_, after)| after)
                .trim_start();
        } else {
            break;
        }
    }
    let head = rest.get(..6).unwrap_or(rest).to_ascii_lowercase();
    head.starts_with("select")
        || rest
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("with"))
}

/// Reject empty identifiers up front; any non-empty name is legal and must be
/// quoted by the dialect-specific helpers below (§47.1).
fn require_ident(kind: &str, name: &str) -> Result<(), PlatformError> {
    if name.is_empty() {
        Err(PlatformError::BadRequest(format!(
            "invalid {kind} identifier `{name}`"
        )))
    } else {
        Ok(())
    }
}

/// PostgreSQL / SQLite identifier quoting: double quotes, embedded `"` doubled.
fn quote_double_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// MySQL identifier quoting: backticks, embedded `` ` `` doubled.
fn quote_backtick_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// `START TRANSACTION READ ONLY` landed in MySQL 5.6.5; MariaDB supports it from
/// 10.0. Unknown / unparsable versions keep the old behaviour (assume supported).
fn mysql_readonly_txn_supported(version: &str) -> bool {
    let leading = version.trim().split(['-', '+']).next().unwrap_or("");
    let mut it = leading.split('.').map(str::parse::<u64>);
    let Some(v) = (|| Some((it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?)))() else {
        return true;
    };
    if version.to_ascii_lowercase().contains("mariadb") {
        v >= (10, 0, 0)
    } else {
        v >= (5, 6, 5)
    }
}

fn guarded_schema(
    allowed: &[String],
    schema: Option<&str>,
    default: &str,
) -> Result<String, PlatformError> {
    let schema = schema.unwrap_or(default);
    if !allowed.is_empty() && !allowed.iter().any(|s| s == schema) {
        return Err(PlatformError::Forbidden);
    }
    Ok(schema.to_string())
}

/// §8.3 #5: when the caller omits `schema`, the data source's first allowed
/// schema is the configured default. The dialect default only applies when the
/// allow-list is empty (PG `current_schema()`, MySQL `DATABASE()`, SQLite
/// `main`). The previous code hard-coded `public` for both PG and MySQL, so a
/// data source whose allow-list did not contain `public` returned 403 / no rows.
fn allow_list_default<'a>(allowed: &'a [String], dialect_default: &'a str) -> &'a str {
    allowed
        .first()
        .map(String::as_str)
        .unwrap_or(dialect_default)
}

/// Budget for discovery tools that already bake their row cap into the SQL
/// (`sample_data`); their row semantics are unchanged (§19.1 #7), and the byte
/// budget stays on the platform default.
fn discovery_limits(limit: usize) -> QueryLimits {
    QueryLimits {
        max_rows: limit,
        max_bytes: QueryLimits::default().max_bytes,
    }
}

/// §8.3 #9: one table hit per (schema, table), one column hit per
/// (schema, table, column). Rows come from information_schema.columns, so a
/// table-name hit repeats for every column; deduplication happens here.
fn search_results_from_rows<I>(keyword: &str, rows: I) -> Vec<SearchResult>
where
    I: IntoIterator<Item = (String, String, String)>,
{
    let lower = keyword.to_ascii_lowercase();
    let mut seen: HashSet<(String, String, Option<String>, &'static str)> = HashSet::new();
    let mut results = Vec::new();
    for (schema, table, column) in rows {
        let table_matches = table.to_ascii_lowercase().contains(&lower);
        let column_matches = column.to_ascii_lowercase().contains(&lower);
        if table_matches {
            let key = (schema.clone(), table.clone(), None, "table");
            if seen.insert(key) {
                results.push(SearchResult {
                    schema: Some(schema.clone()),
                    table: table.clone(),
                    column: None,
                    match_type: "table".into(),
                });
            }
        }
        if column_matches {
            let key = (
                schema.clone(),
                table.clone(),
                Some(column.clone()),
                "column",
            );
            if seen.insert(key) {
                results.push(SearchResult {
                    schema: Some(schema),
                    table,
                    column: Some(column),
                    match_type: "column".into(),
                });
            }
        }
    }
    results.sort_by(|a, b| {
        a.schema
            .cmp(&b.schema)
            .then_with(|| a.table.cmp(&b.table))
            .then_with(|| a.column.cmp(&b.column))
            .then_with(|| a.match_type.cmp(&b.match_type))
    });
    results
}

/// Whether a discovery tool may surface `schema` (§8.3 #5).
fn schema_visible(allowed: &[String], schema: &str) -> bool {
    allowed.is_empty() || allowed.iter().any(|s| s == schema)
}

/// Shared `inspect_metadata` implementation: page the table list, then reuse
/// `describe_table` for each selected table. The schema is already resolved and
/// allow-list checked by the caller.
async fn inspect_metadata_impl(
    adapter: &dyn DatabaseAdapter,
    schema: &str,
    tables: &[String],
    after: Option<&str>,
    limit: usize,
) -> Result<MetadataPage, PlatformError> {
    let mut available = adapter.list_tables(Some(schema)).await?;
    if !tables.is_empty() {
        let wanted: HashSet<&str> = tables.iter().map(String::as_str).collect();
        available.retain(|table| wanted.contains(table.name.as_str()));
    }
    available.sort_by(|a, b| a.name.cmp(&b.name));
    available.dedup_by(|a, b| a.name == b.name);
    if let Some(after) = after {
        available.retain(|table| table.name.as_str() > after);
    }

    let limit = limit.max(1);
    let truncated = available.len() > limit;
    let mut page = Vec::new();
    for info in available.into_iter().take(limit) {
        let table_schema = info.schema.clone().unwrap_or_else(|| schema.to_string());
        let described = adapter
            .describe_table(Some(&table_schema), &info.name)
            .await?;
        page.push(table_metadata(info, &table_schema, described));
    }
    Ok(MetadataPage {
        schema: schema.to_string(),
        tables: page,
        truncated,
    })
}

fn table_metadata(info: TableInfo, schema: &str, described: TableSchema) -> TableMetadata {
    let primary_key = described
        .columns
        .iter()
        .filter(|column| column.primary_key)
        .map(|column| column.name.clone())
        .collect();
    let columns = described
        .columns
        .into_iter()
        .enumerate()
        .map(|(index, column)| MetadataColumn {
            name: column.name,
            ordinal: index + 1,
            data_type: column.data_type,
            nullable: column.nullable,
            default: column.default,
            comment: column.comment,
            charset: None,
            collation: None,
        })
        .collect();
    TableMetadata {
        schema: info.schema.unwrap_or_else(|| schema.to_string()),
        table: info.name,
        table_type: info.table_type,
        engine: None,
        charset: None,
        comment: None,
        estimated_rows: described.estimated_rows,
        data_length: None,
        index_length: None,
        columns,
        primary_key,
        indexes: described
            .indexes
            .into_iter()
            .map(|index| MetadataIndex {
                name: index.name,
                unique: index.unique,
                columns: index.columns,
            })
            .collect(),
        foreign_keys: described
            .foreign_keys
            .into_iter()
            .map(|foreign_key| MetadataForeignKey {
                name: foreign_key.name,
                columns: foreign_key.columns,
                referenced_schema: None,
                referenced_table: foreign_key.referenced_table,
                referenced_columns: foreign_key.referenced_columns,
            })
            .collect(),
    }
}

/// Drain a sqlx row stream into `(columns, rows, truncated)` without buffering
/// more than the budget (§19.1).
///
/// Yields `Result` so callers can fall back — MySQL wraps statements in a
/// derived table and re-runs the raw form when the wrapper is rejected.
macro_rules! collect_stream {
    ($stream:expr, $limits:expr, $db_type:expr, $convert:expr) => {{
        let limits = $limits;
        let max_rows = limits.max_rows.clamp(1, HARD_FETCH_CAP);
        let max_bytes = limits.max_bytes.max(1);
        let mut columns: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<serde_json::Value>> = Vec::new();
        // Length of `serde_json::to_string(&rows)` so far (`[]` is 2 bytes) —
        // the same accounting `enforce_byte_limit` uses in platform-mcp-server.
        let mut bytes = 2usize;
        let mut truncated = false;
        let mut reason: Option<TruncationReason> = None;
        let mut largest_row_bytes = 0usize;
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
            #[cfg(test)]
            PULLED_ROWS.with(|pulled| pulled.set(pulled.get() + 1));
            if columns.is_empty() {
                columns = row.columns().iter().map(|c| c.name().to_string()).collect();
            }
            // Peeking one row past the cap is what distinguishes "exactly at
            // the limit" from "there was more" (§19.1 #2).
            if rows.len() >= max_rows {
                truncated = true;
                reason.get_or_insert(TruncationReason::RowLimit);
                break;
            }
            let values: Vec<serde_json::Value> =
                (0..row.columns().len()).map(|i| $convert(&row, i)).collect();
            let len = serde_json::to_string(&values).map(|s| s.len()).unwrap_or(0);
            largest_row_bytes = largest_row_bytes.max(len);
            let sep = if rows.is_empty() { 0 } else { 1 };
            if !rows.is_empty() && bytes + sep + len > max_bytes {
                truncated = true;
                reason.get_or_insert(TruncationReason::ByteBudget);
                break;
            }
            bytes += sep + len;
            let oversize = bytes > max_bytes;
            rows.push(values);
            // A first row larger than the budget is still returned so the
            // caller sees something; we just stop there (§19.1 #5).
            if oversize {
                truncated = true;
                reason.get_or_insert(TruncationReason::ByteBudget);
                break;
            }
        }

        match failure {
            Some(err) => Err(err),
            None => {
                if truncated {
                    metrics::counter!(ROWS_DROPPED_METRIC, "db_type" => $db_type.as_str())
                        .increment(1);
                }
                Ok((columns, rows, truncated, reason, largest_row_bytes))
            }
        }
    }};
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
    // `numeric` has no lossless JSON number form; emit an exact, canonical
    // decimal string (normalized: no insignificant trailing zeros, dialect
    // independent) instead of falling through to null (interfaces §19.1.2).
    if let Ok(v) = row.try_get::<Option<bigdecimal::BigDecimal>, _>(idx) {
        return v
            .map(|d| serde_json::Value::String(d.normalized().to_string()))
            .unwrap_or(serde_json::Value::Null);
    }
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
    // Same exact-decimal rule as `pg_value` for `DECIMAL` columns (interfaces §19.1.2).
    if let Ok(v) = row.try_get::<Option<bigdecimal::BigDecimal>, _>(idx) {
        return v
            .map(|d| serde_json::Value::String(d.normalized().to_string()))
            .unwrap_or(serde_json::Value::Null);
    }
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

/// Collect the **first** result set of a `fetch_many` stream and count the
/// rest (§20.4 #8). The stream is always drained — an unread result set would
/// poison the pooled connection — but only the first set's rows are kept.
macro_rules! collect_first_set {
    ($stream:expr, $max_bytes:expr, $convert:expr) => {{
        let max_bytes = $max_bytes.max(1);
        let mut columns: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<serde_json::Value>> = Vec::new();
        let mut bytes = 2usize;
        let mut truncated = false;
        let mut set_index: u32 = 0;
        let mut failure: Option<PlatformError> = None;

        let stream = $stream;
        futures_util::pin_mut!(stream);
        while let Some(item) = futures_util::StreamExt::next(&mut stream).await {
            match item {
                Err(err) => {
                    failure = Some(err.into());
                    break;
                }
                // A result set ended: anything after this belongs to the next one.
                Ok(sqlx::Either::Left(_done)) => set_index += 1,
                Ok(sqlx::Either::Right(row)) => {
                    if set_index > 0 {
                        continue; // count only; keep draining
                    }
                    if columns.is_empty() {
                        columns = row.columns().iter().map(|c| c.name().to_string()).collect();
                    }
                    if truncated {
                        continue;
                    }
                    if rows.len() >= HARD_FETCH_CAP {
                        truncated = true;
                        continue;
                    }
                    let values: Vec<serde_json::Value> = (0..row.columns().len())
                        .map(|i| $convert(&row, i))
                        .collect();
                    let len = serde_json::to_string(&values).map(|s| s.len()).unwrap_or(0);
                    let sep = if rows.is_empty() { 0 } else { 1 };
                    if !rows.is_empty() && bytes + sep + len > max_bytes {
                        truncated = true;
                        continue;
                    }
                    bytes += sep + len;
                    let oversize = bytes > max_bytes;
                    rows.push(values);
                    if oversize {
                        truncated = true;
                    }
                }
            }
        }

        match failure {
            Some(err) => Err(err),
            None => Ok((columns, rows, truncated, set_index.saturating_sub(1))),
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

    /// §8.3 #5: a configured allow-list makes its first entry the default;
    /// otherwise follow the connection's `search_path` instead of hard-coding
    /// `public`.
    async fn default_schema(&self) -> Result<String, PlatformError> {
        if let Some(first) = self.allowed_schemas.first() {
            return Ok(first.clone());
        }
        let current: Option<String> = sqlx::query_scalar("SELECT current_schema()::text")
            .fetch_one(&self.pool)
            .await?;
        Ok(current.unwrap_or_else(|| "public".into()))
    }

    async fn fetch(&self, sql: &str, limits: QueryLimits) -> Result<QueryResult, PlatformError> {
        let started = std::time::Instant::now();
        let mut tx = self.pool.begin().await?;
        if self.readonly {
            // `SET TRANSACTION` must be the first statement in the
            // transaction. `SET LOCAL default_transaction_read_only` is *not*
            // equivalent: that GUC is only consulted when a transaction
            // starts, so setting it inside the open transaction left the
            // session writable (caught by the §20.9 reverse case).
            sqlx::query("SET TRANSACTION READ ONLY")
                .execute(&mut *tx)
                .await?;
        }
        // Statement-level timeout, scoped to this transaction.
        let timeout_ms = (self.timeout_secs.max(1) * 1000) as i64;
        sqlx::query(AssertSqlSafe(format!(
            "SET LOCAL statement_timeout = {timeout_ms}"
        )))
        .execute(&mut *tx)
        .await?;
        // Streamed rather than fetched wholesale: the cursor stops as soon as
        // the budget is exhausted (§19.1).
        let (columns, rows, truncated, truncation_reason, largest_row_bytes) = {
            let stream = sqlx::query(AssertSqlSafe(sql.to_string())).fetch(&mut *tx);
            collect_stream!(stream, limits, DatabaseType::Postgres, pg_value)?
        };
        // Drop without commit: read-only, nothing to persist.
        drop(tx);
        Ok(QueryResult {
            columns,
            row_count: rows.len(),
            rows,
            truncated,
            truncation_reason,
            largest_row_bytes: if truncation_reason == Some(TruncationReason::ByteBudget) {
                Some(largest_row_bytes)
            } else {
                None
            },
            duration_ms: started.elapsed().as_millis() as u64,
        })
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

    /// §48: short version string, e.g. `16.16`.
    async fn server_version(&self) -> Result<Option<String>, PlatformError> {
        let version: String = sqlx::query_scalar("SELECT current_setting('server_version')")
            .fetch_one(&self.pool)
            .await?;
        Ok(Some(version))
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
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        let rows = sqlx::query(
            "SELECT table_schema, table_name, table_type FROM information_schema.tables \
             WHERE table_schema = $1 ORDER BY table_name",
        )
        .bind(&schema)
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
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;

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
        .bind(&schema)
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
        .bind(&schema)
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
        .bind(&schema)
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
        .bind(&schema)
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
        .bind(&schema)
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
        limits: QueryLimits,
    ) -> Result<QueryResult, PlatformError> {
        self.fetch(sql, limits).await
    }

    async fn execute_statement(
        &self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let timeout_ms = (self.timeout_secs.max(1) * 1000) as i64;
        sqlx::query(AssertSqlSafe(format!(
            "SET LOCAL statement_timeout = {timeout_ms}"
        )))
        .execute(&mut *tx)
        .await?;
        match pg_statement(&mut tx, sql, expect_rows, max_bytes).await {
            Ok(outcome) => {
                // One statement per call: committing is the autocommit of section 20.4 #3.
                tx.commit().await?;
                Ok(outcome)
            }
            Err(err) => {
                let _ = tx.rollback().await;
                Err(err)
            }
        }
    }

    async fn begin_session(&self) -> Result<Box<dyn StatementSession>, PlatformError> {
        // `BEGIN` itself is executed by the caller as an ordinary statement, so
        // the connection is taken as-is: no implicit transaction is opened here
        // (section 20.5.3 #1).
        Ok(Box::new(PgSession::new(self.pool.acquire().await?)))
    }

    async fn sample_data(
        &self,
        schema: Option<&str>,
        table: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;
        let limit = limit.clamp(1, HARD_FETCH_CAP);
        let sql = format!(
            "SELECT * FROM {}.{} LIMIT {limit}",
            quote_double_ident(&schema),
            quote_double_ident(table)
        );
        self.fetch(&sql, discovery_limits(limit)).await
    }

    async fn schema_exists(&self, schema: &str) -> Result<bool, PlatformError> {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_namespace WHERE nspname = $1)")
                .bind(schema)
                .fetch_one(&self.pool)
                .await?;
        Ok(exists)
    }

    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError> {
        Ok(self.search_schema_page(keyword, 200, 0).await?.0)
    }

    async fn search_schema_page(
        &self,
        keyword: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SearchResult>, bool), PlatformError> {
        let pattern = format!("%{keyword}%");
        // No LIMIT: allow-list filtering and dedup must see every match before
        // pagination (§8.3 #10 / §8.4). A fixed cap could starve visible rows.
        let rows = sqlx::query(
            "SELECT table_schema, table_name, column_name \
             FROM information_schema.columns \
             WHERE table_schema NOT IN ('pg_catalog','information_schema') \
               AND (table_name ILIKE $1 OR column_name ILIKE $1) \
             ORDER BY table_schema, table_name, column_name",
        )
        .bind(&pattern)
        .fetch_all(&self.pool)
        .await?;

        let all = search_results_from_rows(
            keyword,
            rows.iter()
                .filter(|r| schema_visible(&self.allowed_schemas, &r.get::<String, _>(0)))
                .map(|r| (r.get(0), r.get(1), r.get(2))),
        );
        let truncated = all.len() > offset.saturating_add(limit);
        let page = all.into_iter().skip(offset).take(limit).collect();
        Ok((page, truncated))
    }

    async fn inspect_metadata(
        &self,
        schema: Option<&str>,
        tables: &[String],
        after: Option<&str>,
        limit: usize,
    ) -> Result<MetadataPage, PlatformError> {
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        inspect_metadata_impl(self, &schema, tables, after, limit).await
    }

    async fn table_stats(
        &self,
        schema: Option<&str>,
        table: &str,
        _checksum: bool,
    ) -> Result<TableStats, PlatformError> {
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;
        let row = sqlx::query(
            "SELECT c.reltuples::bigint, pg_relation_size(c.oid)::bigint, \
                    pg_indexes_size(c.oid)::bigint \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2 \
               AND c.relkind IN ('r','p','v','m','f')",
        )
        .bind(&schema)
        .bind(table)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Err(PlatformError::BadRequest(format!(
                "table_not_found: {table}"
            )));
        };
        Ok(TableStats {
            schema,
            table: table.to_string(),
            engine: None,
            estimated_rows: row.try_get::<i64, _>(0).ok().filter(|rows| *rows >= 0),
            data_length: row.try_get::<i64, _>(1).ok(),
            index_length: row.try_get::<i64, _>(2).ok(),
            auto_increment: None,
            checksum: None,
        })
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
    /// §47.4: lazily-cached `START TRANSACTION READ ONLY` support.
    readonly_txn: OnceCell<bool>,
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
            readonly_txn: OnceCell::new(),
        }
    }

    /// §47.4: cache whether this server supports `START TRANSACTION READ ONLY`
    /// (MySQL >= 5.6.5 / MariaDB >= 10.0). Unknown versions keep the old path.
    async fn readonly_txn_supported(&self) -> Result<bool, PlatformError> {
        let supported = self
            .readonly_txn
            .get_or_try_init(|| async {
                let version: String = sqlx::query_scalar("SELECT VERSION()")
                    .fetch_one(&self.pool)
                    .await?;
                Ok::<bool, PlatformError>(mysql_readonly_txn_supported(&version))
            })
            .await?;
        Ok(*supported)
    }

    /// §8.3 #5: allow-list first, then the connection's current database
    /// (`DATABASE()`). MySQL has no `public` schema; the old hard-coded value
    /// made an omitted `schema` query `information_schema` with no matches.
    async fn default_schema(&self) -> Result<String, PlatformError> {
        if let Some(first) = self.allowed_schemas.first() {
            return Ok(first.clone());
        }
        let current: Option<String> = sqlx::query_scalar("SELECT DATABASE()")
            .fetch_one(&self.pool)
            .await?;
        current.ok_or_else(|| {
            PlatformError::BadRequest(
                "missing_default_schema: no database selected; pass `schema` or set the data source `database`".into(),
            )
        })
    }

    async fn fetch(&self, sql: &str, limits: QueryLimits) -> Result<QueryResult, PlatformError> {
        let started = std::time::Instant::now();
        // MySQL has no transaction-scoped statement timeout; use a per-connection hint.
        let timeout_ms = self.timeout_secs.max(1) * 1000;
        // A trailing semicolon is legal in the raw statement but not inside the
        // derived-table wrapper, so it is stripped before wrapping (§32.2).
        let body = sql.trim().trim_end_matches(';');
        let sql_with_hint =
            format!("SELECT /*+ MAX_EXECUTION_TIME({timeout_ms}) */ * FROM ({body}) AS _guarded");

        // §47.4: ask the server once (cached) whether READ ONLY is available.
        // Resolve this before acquiring the connection so a 1-connection pool
        // cannot deadlock on the version probe.
        let in_readonly_txn = self.readonly && self.readonly_txn_supported().await?;
        let mut conn = self.pool.acquire().await?;
        if in_readonly_txn {
            // Defence in depth: the guard is the primary mechanism, this is a second lock.
            // MySQL rejects this statement in the prepared-statement protocol
            // (error 1295), so it must go over the simple protocol.
            sqlx::raw_sql("START TRANSACTION READ ONLY")
                .execute(&mut *conn)
                .await?;
        }
        let attempt = {
            let stream = sqlx::query(AssertSqlSafe(sql_with_hint)).fetch(&mut *conn);
            collect_stream!(stream, limits, DatabaseType::Mysql, mysql_value)
        };
        let collected = match attempt {
            Ok(collected) => Ok(collected),
            // §32.2: only statements the wrapper cannot contain (SHOW /
            // DESCRIBE / EXPLAIN …) may run raw. A wrappable SELECT that failed
            // — most importantly the timeout (MySQL 3024) — must **not** be
            // retried, because the retry has no MAX_EXECUTION_TIME and would
            // silently let the query run unbounded.
            Err(err) if mysql_wrappable(sql) => Err(err),
            Err(_) => {
                let stream = sqlx::query(AssertSqlSafe(sql.to_string())).fetch(&mut *conn);
                collect_stream!(stream, limits, DatabaseType::Mysql, mysql_value)
            }
        };
        if in_readonly_txn {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        }
        let (columns, rows, truncated, truncation_reason, largest_row_bytes) = collected?;
        Ok(QueryResult {
            columns,
            row_count: rows.len(),
            rows,
            truncated,
            truncation_reason,
            largest_row_bytes: if truncation_reason == Some(TruncationReason::ByteBudget) {
                Some(largest_row_bytes)
            } else {
                None
            },
            duration_ms: started.elapsed().as_millis() as u64,
        })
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

    /// §48: `VERSION()`, e.g. `8.0.36` or `5.5.62-log`.
    async fn server_version(&self) -> Result<Option<String>, PlatformError> {
        let version: String = sqlx::query_scalar("SELECT VERSION()")
            .fetch_one(&self.pool)
            .await?;
        Ok(Some(version))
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
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        let rows = sqlx::query(
            "SELECT table_schema, table_name, table_type FROM information_schema.tables \
             WHERE table_schema = ? ORDER BY table_name",
        )
        .bind(&schema)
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
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;

        let col_rows = sqlx::query(
            "SELECT column_name, column_type, is_nullable, column_default, column_key, column_comment \
             FROM information_schema.columns WHERE table_schema = ? AND table_name = ? \
             ORDER BY ordinal_position",
        )
        .bind(&schema)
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
        .bind(&schema)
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
        .bind(&schema)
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
        .bind(&schema)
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
        limits: QueryLimits,
    ) -> Result<QueryResult, PlatformError> {
        self.fetch(sql, limits).await
    }

    async fn execute_statement(
        &self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let mut conn = self.pool.acquire().await?;
        // No READ ONLY here: this pool exists to write (section 20.2).
        sqlx::raw_sql("START TRANSACTION")
            .execute(&mut *conn)
            .await?;
        match mysql_statement(&mut conn, sql, expect_rows, max_bytes).await {
            Ok(outcome) => {
                sqlx::raw_sql("COMMIT").execute(&mut *conn).await?;
                Ok(outcome)
            }
            Err(err) => {
                let _ = sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await;
                Err(err)
            }
        }
    }

    async fn begin_session(&self) -> Result<Box<dyn StatementSession>, PlatformError> {
        Ok(Box::new(MySqlSession::new(self.pool.acquire().await?)))
    }

    async fn sample_data(
        &self,
        schema: Option<&str>,
        table: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;
        let limit = limit.clamp(1, HARD_FETCH_CAP);
        let sql = format!(
            "SELECT * FROM {}.{} LIMIT {limit}",
            quote_backtick_ident(&schema),
            quote_backtick_ident(table)
        );
        self.fetch(&sql, discovery_limits(limit)).await
    }

    async fn schema_exists(&self, schema: &str) -> Result<bool, PlatformError> {
        let exists: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM information_schema.schemata WHERE schema_name = ?)",
        )
        .bind(schema)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists != 0)
    }

    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError> {
        Ok(self.search_schema_page(keyword, 200, 0).await?.0)
    }

    async fn search_schema_page(
        &self,
        keyword: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SearchResult>, bool), PlatformError> {
        let pattern = format!("%{keyword}%");
        // No LIMIT: allow-list filtering and dedup must see every match before
        // pagination (§8.3 #10 / §8.4). A fixed cap could starve visible rows.
        let rows = sqlx::query(
            "SELECT table_schema, table_name, column_name FROM information_schema.columns \
             WHERE table_schema NOT IN ('mysql','information_schema','performance_schema','sys') \
               AND (table_name LIKE ? OR column_name LIKE ?) \
             ORDER BY table_schema, table_name, column_name",
        )
        .bind(&pattern)
        .bind(&pattern)
        .fetch_all(&self.pool)
        .await?;

        let all = search_results_from_rows(
            keyword,
            rows.iter()
                .filter(|r| schema_visible(&self.allowed_schemas, &r.get::<String, _>(0)))
                .map(|r| (r.get(0), r.get(1), r.get(2))),
        );
        let truncated = all.len() > offset.saturating_add(limit);
        let page = all.into_iter().skip(offset).take(limit).collect();
        Ok((page, truncated))
    }

    async fn inspect_metadata(
        &self,
        schema: Option<&str>,
        tables: &[String],
        after: Option<&str>,
        limit: usize,
    ) -> Result<MetadataPage, PlatformError> {
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        inspect_metadata_impl(self, &schema, tables, after, limit).await
    }

    async fn table_stats(
        &self,
        schema: Option<&str>,
        table: &str,
        checksum: bool,
    ) -> Result<TableStats, PlatformError> {
        let default_schema = if schema.is_none() {
            Some(self.default_schema().await?)
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;
        let row = sqlx::query(
            "SELECT engine, CAST(table_rows AS SIGNED), CAST(data_length AS SIGNED), \
                    CAST(index_length AS SIGNED), CAST(auto_increment AS SIGNED) \
             FROM information_schema.tables \
             WHERE table_schema = ? AND table_name = ?",
        )
        .bind(&schema)
        .bind(table)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Err(PlatformError::BadRequest(format!(
                "table_not_found: {table}"
            )));
        };
        let checksum = if checksum {
            let sql = format!(
                "CHECKSUM TABLE {}.{}",
                quote_backtick_ident(&schema),
                quote_backtick_ident(table)
            );
            let row = sqlx::query(AssertSqlSafe(sql))
                .fetch_one(&self.pool)
                .await?;
            row.try_get::<Option<i64>, _>(1)
                .ok()
                .flatten()
                .map(|value| value.to_string())
        } else {
            None
        };
        Ok(TableStats {
            schema,
            table: table.to_string(),
            engine: row.try_get::<Option<String>, _>(0).ok().flatten(),
            estimated_rows: row.try_get::<Option<i64>, _>(1).ok().flatten(),
            data_length: row.try_get::<Option<i64>, _>(2).ok().flatten(),
            index_length: row.try_get::<Option<i64>, _>(3).ok().flatten(),
            auto_increment: row.try_get::<Option<i64>, _>(4).ok().flatten(),
            checksum,
        })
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

    /// §8.3 #5: SQLite's dialect default is `main`; an allow-list still makes
    /// its first entry the default (attached databases are addressed as
    /// `<schema>.sqlite_master` / `PRAGMA <schema>.table_info(...)`).
    fn default_schema(&self) -> String {
        allow_list_default(&self.allowed_schemas, "main").to_string()
    }

    async fn fetch(&self, sql: &str, limits: QueryLimits) -> Result<QueryResult, PlatformError> {
        let started = std::time::Instant::now();
        // SQLite has no statement timeout; the whole streamed read shares one
        // budget, as the previous `fetch_all` future did.
        let (columns, rows, truncated, truncation_reason, largest_row_bytes) =
            tokio::time::timeout(
                std::time::Duration::from_secs(self.timeout_secs.max(1)),
                async {
                    let stream = sqlx::query(AssertSqlSafe(sql.to_string())).fetch(&self.pool);
                    collect_stream!(stream, limits, DatabaseType::Sqlite, sqlite_value)
                },
            )
            .await
            .map_err(|_| PlatformError::Internal("query timed out".into()))??;
        Ok(QueryResult {
            columns,
            row_count: rows.len(),
            rows,
            truncated,
            truncation_reason,
            largest_row_bytes: if truncation_reason == Some(TruncationReason::ByteBudget) {
                Some(largest_row_bytes)
            } else {
                None
            },
            duration_ms: started.elapsed().as_millis() as u64,
        })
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

    /// §48: `sqlite_version()`, e.g. `3.45.1`.
    async fn server_version(&self) -> Result<Option<String>, PlatformError> {
        let version: String = sqlx::query_scalar("SELECT sqlite_version()")
            .fetch_one(&self.pool)
            .await?;
        Ok(Some(version))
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
        let default_schema = if schema.is_none() {
            Some(self.default_schema())
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT name, type FROM {}.sqlite_master \
             WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
            quote_double_ident(&schema)
        )))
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
        let default_schema = if schema.is_none() {
            Some(self.default_schema())
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;

        let col_rows = sqlx::query(AssertSqlSafe(format!(
            "PRAGMA {}.table_info({})",
            quote_double_ident(&schema),
            quote_double_ident(table)
        )))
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

        let idx_rows = sqlx::query(AssertSqlSafe(format!(
            "PRAGMA {}.index_list({})",
            quote_double_ident(&schema),
            quote_double_ident(table)
        )))
        .fetch_all(&self.pool)
        .await?;
        let mut indexes = Vec::new();
        for r in &idx_rows {
            let name: String = r.get(1);
            let unique = r.get::<i64, _>(2) != 0;
            require_ident("index", &name)?;
            let info = sqlx::query(AssertSqlSafe(format!(
                "PRAGMA {}.index_info({})",
                quote_double_ident(&schema),
                quote_double_ident(&name)
            )))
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
            "PRAGMA {}.foreign_key_list({})",
            quote_double_ident(&schema),
            quote_double_ident(table)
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
        limits: QueryLimits,
    ) -> Result<QueryResult, PlatformError> {
        self.fetch(sql, limits).await
    }

    async fn execute_statement(
        &self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let mut conn = self.pool.acquire().await?;
        tokio::time::timeout(
            std::time::Duration::from_secs(self.timeout_secs.max(1)),
            sqlite_statement(&mut conn, sql, expect_rows, max_bytes),
        )
        .await
        .map_err(|_| PlatformError::Internal("statement timed out".into()))?
    }

    async fn begin_session(&self) -> Result<Box<dyn StatementSession>, PlatformError> {
        Ok(Box::new(SqliteSession::new(self.pool.acquire().await?)))
    }

    async fn sample_data(
        &self,
        schema: Option<&str>,
        table: &str,
        limit: usize,
    ) -> Result<QueryResult, PlatformError> {
        // Attached databases are addressed as `<schema>.<table>`; the default
        // follows the allow-list (§8.3 #5).
        let default_schema = if schema.is_none() {
            Some(self.default_schema())
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;
        let limit = limit.clamp(1, HARD_FETCH_CAP);
        let sql = format!(
            "SELECT * FROM {}.{} LIMIT {limit}",
            quote_double_ident(&schema),
            quote_double_ident(table)
        );
        self.fetch(&sql, discovery_limits(limit)).await
    }

    async fn schema_exists(&self, schema: &str) -> Result<bool, PlatformError> {
        let rows = sqlx::query("PRAGMA database_list")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.iter().any(|r| r.get::<String, _>(1) == schema))
    }

    async fn search_schema(&self, keyword: &str) -> Result<Vec<SearchResult>, PlatformError> {
        Ok(self.search_schema_page(keyword, 200, 0).await?.0)
    }

    async fn search_schema_page(
        &self,
        keyword: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SearchResult>, bool), PlatformError> {
        let databases = sqlx::query("PRAGMA database_list")
            .fetch_all(&self.pool)
            .await?;
        let mut rows: Vec<(String, String, String)> = Vec::new();
        for database in &databases {
            let schema: String = database.get(1);
            if !schema_visible(&self.allowed_schemas, &schema) {
                continue;
            }
            let tables = sqlx::query(AssertSqlSafe(format!(
                "SELECT name FROM {}.sqlite_master \
                 WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
                quote_double_ident(&schema)
            )))
            .fetch_all(&self.pool)
            .await?;
            for table in &tables {
                let table_name: String = table.get(0);
                let columns = sqlx::query(AssertSqlSafe(format!(
                    "PRAGMA {}.table_info({})",
                    quote_double_ident(&schema),
                    quote_double_ident(&table_name)
                )))
                .fetch_all(&self.pool)
                .await?;
                if columns.is_empty() {
                    rows.push((schema.clone(), table_name, String::new()));
                } else {
                    for column in &columns {
                        rows.push((schema.clone(), table_name.clone(), column.get(1)));
                    }
                }
            }
        }
        let all = search_results_from_rows(keyword, rows);
        let truncated = all.len() > offset.saturating_add(limit);
        let page = all.into_iter().skip(offset).take(limit).collect();
        Ok((page, truncated))
    }

    async fn inspect_metadata(
        &self,
        schema: Option<&str>,
        tables: &[String],
        after: Option<&str>,
        limit: usize,
    ) -> Result<MetadataPage, PlatformError> {
        let default_schema = if schema.is_none() {
            Some(self.default_schema())
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        inspect_metadata_impl(self, &schema, tables, after, limit).await
    }

    async fn table_stats(
        &self,
        schema: Option<&str>,
        table: &str,
        _checksum: bool,
    ) -> Result<TableStats, PlatformError> {
        let default_schema = if schema.is_none() {
            Some(self.default_schema())
        } else {
            None
        };
        let schema = guarded_schema(
            &self.allowed_schemas,
            schema,
            default_schema.as_deref().unwrap_or(""),
        )?;
        if !self.schema_exists(&schema).await? {
            return Err(PlatformError::BadRequest(format!(
                "missing_schema: {schema}"
            )));
        }
        require_ident("table", table)?;
        let sql = format!(
            "SELECT name FROM {}.sqlite_master \
             WHERE type IN ('table','view') AND name = ?",
            quote_double_ident(&schema)
        );
        let exists: Option<String> = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(table)
            .fetch_optional(&self.pool)
            .await?;
        if exists.is_none() {
            return Err(PlatformError::BadRequest(format!(
                "table_not_found: {table}"
            )));
        }
        Ok(TableStats {
            schema,
            table: table.to_string(),
            engine: None,
            estimated_rows: None,
            data_length: None,
            index_length: None,
            auto_increment: None,
            checksum: None,
        })
    }
}

// ---------------------------------------------------------------------------
// privileged statement runners (section 20.4) — shared by the autocommit path
// and by pinned sessions, so both produce the exact same result shape.
// ---------------------------------------------------------------------------

async fn pg_statement(
    conn: &mut sqlx::PgConnection,
    sql: &str,
    expect_rows: bool,
    max_bytes: usize,
) -> Result<StatementOutcome, PlatformError> {
    let started = std::time::Instant::now();
    let outcome = if expect_rows {
        let stream = sqlx::query(AssertSqlSafe(sql.to_string())).fetch(conn);
        let (columns, rows, truncated) = collect_write!(stream, max_bytes, pg_value)?;
        StatementOutcome {
            columns,
            rows,
            truncated,
            ..StatementOutcome::default()
        }
    } else {
        let result = sqlx::query(AssertSqlSafe(sql.to_string()))
            .execute(conn)
            .await?;
        StatementOutcome {
            rows_affected: result.rows_affected(),
            ..StatementOutcome::default()
        }
    };
    Ok(StatementOutcome {
        duration_ms: started.elapsed().as_millis() as u64,
        ..outcome
    })
}

async fn mysql_statement(
    conn: &mut sqlx::MySqlConnection,
    sql: &str,
    expect_rows: bool,
    max_bytes: usize,
) -> Result<StatementOutcome, PlatformError> {
    let started = std::time::Instant::now();
    let outcome = if expect_rows {
        // Simple protocol on purpose: `CALL` yields one result set per
        // `SELECT`, and prepared statements do not expose the extras.
        let stream = sqlx::raw_sql(AssertSqlSafe(sql.to_string())).fetch_many(&mut *conn);
        let (columns, rows, truncated, sets_seen) =
            collect_first_set!(stream, max_bytes, mysql_value)?;
        // MySQL closes a `CALL` with its own status packet, which shows up as
        // one extra result-set boundary; it is not a result set.
        let trailing_ok = u32::from(sql.trim_start().to_ascii_uppercase().starts_with("CALL"));
        // `sets_seen` is already "beyond the first set".
        StatementOutcome {
            rows_affected: 0,
            columns,
            rows,
            truncated,
            additional_result_sets: sets_seen.saturating_sub(trailing_ok),
            duration_ms: 0,
        }
    } else {
        // §20.5 / §47.4: MySQL rejects several write-path commands on the
        // prepared-statement protocol (error 1295) — notably BEGIN / COMMIT /
        // ROLLBACK and some DDL (e.g. CREATE PROCEDURE). Session transactions
        // send TCL as ordinary statements, so the write path must use the
        // simple protocol. `rows_affected` is still available.
        let result = sqlx::raw_sql(AssertSqlSafe(sql.to_string()))
            .execute(&mut *conn)
            .await?;
        StatementOutcome {
            rows_affected: result.rows_affected(),
            ..StatementOutcome::default()
        }
    };
    Ok(StatementOutcome {
        duration_ms: started.elapsed().as_millis() as u64,
        ..outcome
    })
}

async fn sqlite_statement(
    conn: &mut sqlx::SqliteConnection,
    sql: &str,
    expect_rows: bool,
    max_bytes: usize,
) -> Result<StatementOutcome, PlatformError> {
    let started = std::time::Instant::now();
    let outcome = if expect_rows {
        let stream = sqlx::query(AssertSqlSafe(sql.to_string())).fetch(&mut *conn);
        let (columns, rows, truncated) = collect_write!(stream, max_bytes, sqlite_value)?;
        StatementOutcome {
            columns,
            rows,
            truncated,
            ..StatementOutcome::default()
        }
    } else {
        let result = sqlx::query(AssertSqlSafe(sql.to_string()))
            .execute(&mut *conn)
            .await?;
        StatementOutcome {
            rows_affected: result.rows_affected(),
            ..StatementOutcome::default()
        }
    };
    Ok(StatementOutcome {
        duration_ms: started.elapsed().as_millis() as u64,
        ..outcome
    })
}

/// One pooled connection whose transaction is controlled by the caller
/// (section 20.5). Every session closes the connection when ROLLBACK fails, so
/// the pool never receives a connection with an open transaction.
pub struct PgSession {
    conn: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
}

impl PgSession {
    fn new(conn: sqlx::pool::PoolConnection<sqlx::Postgres>) -> Self {
        Self { conn: Some(conn) }
    }
}

#[async_trait]
impl StatementSession for PgSession {
    fn db_type(&self) -> DatabaseType {
        DatabaseType::Postgres
    }

    async fn execute(
        &mut self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let conn = self
            .conn
            .as_mut()
            .ok_or_else(|| PlatformError::Internal("transaction connection is closed".into()))?;
        pg_statement(conn, sql, expect_rows, max_bytes).await
    }

    async fn rollback(&mut self) -> Result<(), PlatformError> {
        let Some(conn) = self.conn.as_mut() else {
            return Ok(());
        };
        match sqlx::raw_sql("ROLLBACK").execute(&mut **conn).await {
            Ok(_) => Ok(()),
            Err(err) => {
                if let Some(conn) = self.conn.take() {
                    let _ = conn.close().await;
                }
                Err(err.into())
            }
        }
    }
}

pub struct MySqlSession {
    conn: Option<sqlx::pool::PoolConnection<sqlx::MySql>>,
}

impl MySqlSession {
    fn new(conn: sqlx::pool::PoolConnection<sqlx::MySql>) -> Self {
        Self { conn: Some(conn) }
    }
}

#[async_trait]
impl StatementSession for MySqlSession {
    fn db_type(&self) -> DatabaseType {
        DatabaseType::Mysql
    }

    async fn execute(
        &mut self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let conn = self
            .conn
            .as_mut()
            .ok_or_else(|| PlatformError::Internal("transaction connection is closed".into()))?;
        mysql_statement(conn, sql, expect_rows, max_bytes).await
    }

    async fn rollback(&mut self) -> Result<(), PlatformError> {
        let Some(conn) = self.conn.as_mut() else {
            return Ok(());
        };
        match sqlx::raw_sql("ROLLBACK").execute(&mut **conn).await {
            Ok(_) => Ok(()),
            Err(err) => {
                if let Some(conn) = self.conn.take() {
                    let _ = conn.close().await;
                }
                Err(err.into())
            }
        }
    }
}

pub struct SqliteSession {
    conn: Option<sqlx::pool::PoolConnection<sqlx::Sqlite>>,
}

impl SqliteSession {
    fn new(conn: sqlx::pool::PoolConnection<sqlx::Sqlite>) -> Self {
        Self { conn: Some(conn) }
    }
}

#[async_trait]
impl StatementSession for SqliteSession {
    fn db_type(&self) -> DatabaseType {
        DatabaseType::Sqlite
    }

    async fn execute(
        &mut self,
        sql: &str,
        expect_rows: bool,
        max_bytes: usize,
    ) -> Result<StatementOutcome, PlatformError> {
        let conn = self
            .conn
            .as_mut()
            .ok_or_else(|| PlatformError::Internal("transaction connection is closed".into()))?;
        sqlite_statement(conn, sql, expect_rows, max_bytes).await
    }

    async fn rollback(&mut self) -> Result<(), PlatformError> {
        let Some(conn) = self.conn.as_mut() else {
            return Ok(());
        };
        match sqlx::raw_sql("ROLLBACK").execute(&mut **conn).await {
            Ok(_) => Ok(()),
            Err(err) => {
                if let Some(conn) = self.conn.take() {
                    let _ = conn.close().await;
                }
                Err(err.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    /// §32.2: only projections may be wrapped; everything else runs raw.
    #[test]
    fn mysql_wrappable_classifies_statements() {
        for sql in [
            "SELECT 1",
            "  select * from t",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "-- leading comment\nSELECT 1",
            "/* block */ SELECT 1",
        ] {
            assert!(mysql_wrappable(sql), "should be wrappable: {sql:?}");
        }
        for sql in [
            "SHOW TABLES",
            "DESCRIBE t",
            "EXPLAIN SELECT 1",
            "  show databases",
        ] {
            assert!(!mysql_wrappable(sql), "must run raw: {sql:?}");
        }
    }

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
            .execute_readonly(
                "SELECT name FROM users ORDER BY name",
                QueryLimits {
                    max_rows: 10,
                    ..QueryLimits::default()
                },
            )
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

    /// §8.3 #5: an omitted schema resolves to `allowed_schemas[0]`, not the
    /// hard-coded `main`. Before the fix this returned `Forbidden` because
    /// `main` was not in the allow-list.
    #[tokio::test]
    async fn sqlite_default_schema_uses_first_allowed() {
        let pool = mem_pool().await;
        sqlx::query("ATTACH DATABASE ':memory:' AS app")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE app.widgets (id INTEGER PRIMARY KEY, name TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO app.widgets (name) VALUES ('w1')")
            .execute(&pool)
            .await
            .unwrap();

        let adapter = SqliteAdapter::new(pool, 5).with_allowed_schemas(vec!["app".into()]);

        let tables = adapter.list_tables(None).await.unwrap();
        assert!(tables.iter().any(|t| t.name == "widgets"), "{tables:?}");

        let schema = adapter.describe_table(None, "widgets").await.unwrap();
        assert!(schema.columns.iter().any(|c| c.name == "name"));

        let sample = adapter.sample_data(None, "widgets", 10).await.unwrap();
        assert_eq!(sample.row_count, 1);

        // Explicit values outside the allow-list are still forbidden.
        assert!(adapter.list_tables(Some("main")).await.is_err());
    }

    /// 500 rows — large enough that buffering the whole result is visible.
    const MANY_ROWS: &str = "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq \
                             WHERE n < 500) SELECT n FROM seq";

    fn pulled() -> usize {
        PULLED_ROWS.with(|p| p.get())
    }

    /// §19.1 reverse case: reverting the collector to `fetch_all` pulls 500
    /// rows (or zero, since nothing streams) instead of the 11 asserted here.
    #[tokio::test]
    async fn rows_exceeding_max_rows_stop_reading() {
        let adapter = SqliteAdapter::new(mem_pool().await, 5);
        PULLED_ROWS.with(|p| p.set(0));
        let out = adapter
            .execute_readonly(
                MANY_ROWS,
                QueryLimits {
                    max_rows: 10,
                    max_bytes: 5 * 1024 * 1024,
                },
            )
            .await
            .unwrap();
        assert_eq!(out.row_count, 10);
        assert_eq!(out.rows.len(), 10);
        assert!(out.truncated);
        // Ten kept rows plus the single peek that proves there was more.
        assert_eq!(pulled(), 11);
    }

    /// §19.1 #2: `truncated` is true *iff* the cursor had more rows — reading
    /// exactly to the cap must not flag anything.
    #[tokio::test]
    async fn result_exactly_at_the_limit_is_not_truncated() {
        let adapter = SqliteAdapter::new(mem_pool().await, 5);
        PULLED_ROWS.with(|p| p.set(0));
        let out = adapter
            .execute_readonly(
                "SELECT 1 UNION ALL SELECT 2",
                QueryLimits {
                    max_rows: 2,
                    max_bytes: 64,
                },
            )
            .await
            .unwrap();
        assert_eq!(out.row_count, 2);
        assert!(!out.truncated);
        assert_eq!(pulled(), 2, "the cursor was read past the end");
    }

    #[tokio::test]
    async fn bytes_exceeding_max_bytes_stop_reading() {
        let adapter = SqliteAdapter::new(mem_pool().await, 5);
        PULLED_ROWS.with(|p| p.set(0));
        let out = adapter
            .execute_readonly(
                MANY_ROWS,
                QueryLimits {
                    max_rows: 1000,
                    max_bytes: 60,
                },
            )
            .await
            .unwrap();
        assert!(out.truncated);
        assert!(
            out.row_count > 0 && out.row_count < 500,
            "{}",
            out.row_count
        );
        let serialized = serde_json::to_string(&out.rows).unwrap().len();
        assert!(serialized <= 60, "{serialized} > 60");
        assert_eq!(pulled(), out.row_count + 1);
    }

    /// §19.1 #5: a single oversized row is still returned, then reading stops.
    #[tokio::test]
    async fn oversized_first_row_is_returned_once() {
        let adapter = SqliteAdapter::new(mem_pool().await, 5);
        PULLED_ROWS.with(|p| p.set(0));
        let out = adapter
            .execute_readonly(
                MANY_ROWS,
                QueryLimits {
                    max_rows: 1000,
                    max_bytes: 4,
                },
            )
            .await
            .unwrap();
        assert_eq!(out.row_count, 1);
        assert!(out.truncated);
        assert_eq!(pulled(), 1);
    }

    #[test]
    fn query_limits_defaults_match_the_platform_defaults() {
        let limits = QueryLimits::default();
        assert_eq!(limits.max_rows, 1000);
        assert_eq!(limits.max_bytes, 5 * 1024 * 1024);
    }

    #[test]
    fn identifiers_are_quoted_per_dialect() {
        assert!(require_ident("table", "users").is_ok());
        assert!(require_ident("table", "images-keyword").is_ok());
        assert!(require_ident("table", "").is_err());

        assert_eq!(quote_double_ident("a\"b"), "\"a\"\"b\"");
        assert_eq!(quote_double_ident("函数说明"), "\"函数说明\"");
        assert_eq!(quote_backtick_ident("a`b"), "`a``b`");
        assert_eq!(quote_backtick_ident("images-keyword"), "`images-keyword`");
    }

    #[test]
    fn mysql_readonly_txn_support_is_version_gated() {
        assert!(!mysql_readonly_txn_supported("5.5.62-log"));
        assert!(!mysql_readonly_txn_supported("5.6.4"));
        assert!(mysql_readonly_txn_supported("5.6.5"));
        assert!(mysql_readonly_txn_supported("8.0.36"));
        assert!(mysql_readonly_txn_supported(
            "10.11.6-MariaDB-1:10.11.6+maria~ubu2204"
        ));
        assert!(mysql_readonly_txn_supported("9.9-MariaDB"));
        assert!(mysql_readonly_txn_supported("unknown"));
    }

    #[test]
    fn schema_allow_list_is_enforced() {
        let allowed = vec!["public".to_string()];
        assert!(guarded_schema(&allowed, Some("public"), "public").is_ok());
        assert!(guarded_schema(&allowed, Some("secret"), "public").is_err());
        assert!(guarded_schema(&[], Some("anything"), "public").is_ok());
    }

    /// §8.3 #8 v2: an explicit schema that does not exist is reported exactly
    /// like a missing default — never a silent empty result.
    #[tokio::test]
    async fn sqlite_missing_explicit_schema_is_reported() {
        let adapter = SqliteAdapter::new(mem_pool().await, 5);
        let errors = [
            adapter.list_tables(Some("nope")).await.unwrap_err(),
            adapter
                .describe_table(Some("nope"), "users")
                .await
                .unwrap_err(),
            adapter
                .sample_data(Some("nope"), "users", 1)
                .await
                .unwrap_err(),
        ];
        for err in errors {
            assert!(matches!(err, PlatformError::BadRequest(_)), "{err}");
            assert!(err.to_string().contains("missing_schema"), "{err}");
        }
    }

    #[tokio::test]
    async fn sqlite_missing_default_schema_is_reported() {
        let adapter =
            SqliteAdapter::new(mem_pool().await, 5).with_allowed_schemas(vec!["other".into()]);
        let err = adapter.list_tables(None).await.unwrap_err();
        assert!(matches!(err, PlatformError::BadRequest(_)));
        assert!(err.to_string().contains("missing_schema"), "{err}");
    }

    #[tokio::test]
    async fn sqlite_search_schema_is_deduplicated_and_paged() {
        let adapter = SqliteAdapter::new(mem_pool().await, 5);
        // `users` (table hit) + `orders.user_id` (column hit) = exactly two.
        let (first, truncated) = adapter.search_schema_page("user", 1, 0).await.unwrap();
        assert_eq!(first.len(), 1);
        assert!(truncated);
        let (second, truncated) = adapter.search_schema_page("user", 1, 1).await.unwrap();
        assert_eq!(second.len(), 1);
        assert!(!truncated);
        assert_eq!(adapter.search_schema("user").await.unwrap().len(), 2);
    }

    /// §41: aggregate columns / primary key / indexes / foreign keys, with a
    /// keyset page bounded by the table name.
    #[tokio::test]
    async fn sqlite_inspect_metadata_aggregates_and_pages() {
        let adapter = SqliteAdapter::new(mem_pool().await, 5);
        let page = adapter.inspect_metadata(None, &[], None, 10).await.unwrap();
        assert_eq!(page.schema, "main");
        assert_eq!(page.tables.len(), 2);
        assert!(!page.truncated);
        assert_eq!(page.tables[0].table, "orders");
        assert_eq!(page.tables[0].primary_key, vec!["id"]);
        assert_eq!(page.tables[0].columns[0].ordinal, 1);
        assert_eq!(
            page.tables[0].foreign_keys[0].referenced_table, "users",
            "orders.user_id -> users.id"
        );
        assert_eq!(page.tables[1].table, "users");
        assert_eq!(page.tables[1].primary_key, vec!["id"]);

        let first = adapter.inspect_metadata(None, &[], None, 1).await.unwrap();
        assert_eq!(first.tables.len(), 1);
        assert!(first.truncated);
        let second = adapter
            .inspect_metadata(None, &[], Some(&first.tables[0].table), 1)
            .await
            .unwrap();
        assert_eq!(second.tables[0].table, "users");
        assert!(!second.truncated);

        let unknown = adapter
            .inspect_metadata(None, &["missing".into()], None, 10)
            .await
            .unwrap();
        assert!(unknown.tables.is_empty());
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
        // §8.3 #5 (2026-11-06): an omitted schema now resolves to
        // `allowed_schemas[0]` (`other`), so the explicit-value cases below
        // are what prove the allow-list still rejects `main`.
        for result in [
            denied.list_tables(Some("main")).await.map(|_| ()),
            denied
                .describe_table(Some("main"), "users")
                .await
                .map(|_| ()),
            denied
                .sample_data(Some("main"), "users", 5)
                .await
                .map(|_| ()),
        ] {
            assert!(
                matches!(result, Err(PlatformError::Forbidden)),
                "should be forbidden, got {result:?}"
            );
        }
        assert!(denied.search_schema("user").await.unwrap().is_empty());
    }

    /// §47.1: real MySQL schemas contain `-`, spaces and CJK names. SQLite is a
    /// cheap dialect-level check that the metadata path quotes instead of
    /// rejecting, and that quote-shaped input cannot inject SQL.
    #[tokio::test]
    async fn sqlite_accepts_identifiers_that_need_quoting() {
        let pool = mem_pool().await;
        for ddl in [
            "CREATE TABLE \"images-keyword\" (id INTEGER PRIMARY KEY, \"odd-name\" TEXT)",
            "CREATE TABLE \"函数说明\" (id INTEGER)",
            "CREATE TABLE \"a\"\"b\" (id INTEGER)",
            "INSERT INTO \"images-keyword\" (id, \"odd-name\") VALUES (1, 'x')",
        ] {
            sqlx::query(ddl).execute(&pool).await.unwrap();
        }
        let adapter = SqliteAdapter::new(pool, 5);

        let schema = adapter
            .describe_table(None, "images-keyword")
            .await
            .unwrap();
        assert!(schema.columns.iter().any(|c| c.name == "odd-name"));
        let rows = adapter
            .sample_data(None, "images-keyword", 10)
            .await
            .unwrap();
        assert_eq!(rows.row_count, 1);
        let stats = adapter
            .table_stats(None, "images-keyword", false)
            .await
            .unwrap();
        assert_eq!(stats.table, "images-keyword");
        assert!(adapter.describe_table(None, "函数说明").await.is_ok());
        assert!(adapter.describe_table(None, "a\"b").await.is_ok());
        // sample_data interpolates identifiers: the embedded quote must be doubled.
        assert!(adapter.sample_data(None, "a\"b", 5).await.is_ok());

        let (matches, _) = adapter.search_schema_page("images-k", 10, 0).await.unwrap();
        assert!(matches.iter().any(|m| m.table == "images-keyword"));

        // Quote-shaped input is treated as a name, never as SQL.
        let empty = adapter
            .describe_table(None, "users; DROP TABLE users")
            .await
            .unwrap();
        assert!(empty.columns.is_empty());
        assert!(adapter
            .list_tables(None)
            .await
            .unwrap()
            .iter()
            .any(|t| t.name == "users"));
        assert!(adapter.describe_table(None, "").await.is_err());
    }
}
