//! The six database MCP tools (BE-04), grouped per data source.
//!
//! Tool names exposed to agents are `<datasource_id>_<base>` (see
//! `docs/interfaces.md` §8.2) so that routing can recover the target.

use std::sync::Arc;

use platform_core::{PlatformError, TenantContext};
use platform_datasource::DataSourceRegistry;
use serde_json::{json, Value};

use crate::sql_guard::guard_sql;

/// Result-size limits applied to every tool call.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_rows: usize,
    pub max_bytes: usize,
    pub timeout_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rows: 1000,
            max_bytes: 5 * 1024 * 1024,
            timeout_secs: 15,
        }
    }
}

/// Description of one exposed tool.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Base tool names (without the data source prefix).
pub const BASE_TOOLS: [&str; 6] = [
    "list_schemas",
    "list_tables",
    "describe_table",
    "execute_query",
    "sample_data",
    "search_schema",
];

fn describe_base(base: &str) -> &'static str {
    match base {
        "list_schemas" => "List the schemas available in this data source.",
        "list_tables" => "List tables and views in a schema.",
        "describe_table" => "Describe a table: columns, nullability, defaults and indexes.",
        "execute_query" => "Run a read-only SQL query (SELECT / SHOW / EXPLAIN only).",
        "sample_data" => "Return a small sample of rows from a table.",
        "search_schema" => "Search tables and columns by keyword.",
        _ => "Database tool.",
    }
}

fn schema_for(base: &str) -> Value {
    match base {
        "list_tables" => json!({
            "type": "object",
            "properties": { "schema": { "type": ["string", "null"] } },
            "additionalProperties": false
        }),
        "describe_table" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": ["string", "null"] },
                "table": { "type": "string" }
            },
            "required": ["table"],
            "additionalProperties": false
        }),
        "execute_query" => json!({
            "type": "object",
            "properties": {
                "sql": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1 }
            },
            "required": ["sql"],
            "additionalProperties": false
        }),
        "sample_data" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": ["string", "null"] },
                "table": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1 }
            },
            "required": ["table"],
            "additionalProperties": false
        }),
        "search_schema" => json!({
            "type": "object",
            "properties": { "keyword": { "type": "string" } },
            "required": ["keyword"],
            "additionalProperties": false
        }),
        _ => json!({ "type": "object", "additionalProperties": false }),
    }
}

/// Registry-backed tool dispatcher shared by the gateway and the admin API.
#[derive(Clone)]
pub struct DatabaseTools {
    registry: Arc<DataSourceRegistry>,
    limits: Limits,
}

impl DatabaseTools {
    pub fn new(registry: Arc<DataSourceRegistry>, limits: Limits) -> Self {
        Self { registry, limits }
    }

    pub fn registry(&self) -> &Arc<DataSourceRegistry> {
        &self.registry
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Tools this principal may call (only data sources it can access).
    pub fn list(&self, ctx: &TenantContext) -> Vec<ToolSpec> {
        let mut ids = self.registry.ids();
        ids.sort();
        let mut tools = Vec::new();
        for id in ids {
            if !ctx.allows_datasource(&id) {
                continue;
            }
            for base in BASE_TOOLS {
                tools.push(ToolSpec {
                    name: format!("{id}_{base}"),
                    description: format!("{} (data source `{id}`)", describe_base(base)),
                    input_schema: schema_for(base),
                });
            }
        }
        tools
    }

    /// Execute one tool call, enforcing tenant scoping, the SQL guard and limits.
    pub async fn call(
        &self,
        ctx: &TenantContext,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, PlatformError> {
        let (datasource_id, base) = split_tool_name(tool_name)?;
        if !ctx.allows_datasource(datasource_id) {
            return Err(PlatformError::Forbidden);
        }
        let handle = self
            .registry
            .get(datasource_id)
            .ok_or_else(|| PlatformError::DataSourceNotFound(datasource_id.to_string()))?;
        let adapter = handle.adapter();
        let limit = self.row_limit(args);
        let schema = opt_str(args, "schema");

        let value = match base {
            "list_schemas" => json!(adapter.list_schemas().await?),
            "list_tables" => json!(adapter.list_tables(schema.as_deref()).await?),
            "describe_table" => {
                let table = req_str(args, "table")?;
                json!(adapter.describe_table(schema.as_deref(), &table).await?)
            }
            "execute_query" => {
                let sql = req_str(args, "sql")?;
                guard_sql(handle.db_type(), &sql)?;
                json!(adapter.execute_readonly(&sql, limit).await?)
            }
            "sample_data" => {
                let table = req_str(args, "table")?;
                json!(
                    adapter
                        .sample_data(schema.as_deref(), &table, limit)
                        .await?
                )
            }
            "search_schema" => {
                let keyword = req_str(args, "keyword")?;
                json!(adapter.search_schema(&keyword).await?)
            }
            other => return Err(PlatformError::ToolNotFound(other.to_string())),
        };

        Ok(enforce_byte_limit(value, self.limits.max_bytes))
    }

    fn row_limit(&self, args: &Value) -> usize {
        args.get("limit")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(self.limits.max_rows)
            .clamp(1, self.limits.max_rows)
    }
}

/// Split `<datasource_id>_<base>` by matching known base-tool suffixes, so that
/// data source ids containing underscores still route correctly.
fn split_tool_name(tool_name: &str) -> Result<(&str, &str), PlatformError> {
    for base in BASE_TOOLS {
        if let Some(id) = tool_name.strip_suffix(base) {
            if let Some(id) = id.strip_suffix('_') {
                if !id.is_empty() {
                    return Ok((id, base));
                }
            }
        }
    }
    Err(PlatformError::ToolNotFound(tool_name.to_string()))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn req_str(args: &Value, key: &str) -> Result<String, PlatformError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| PlatformError::SqlRejected(format!("missing required argument `{key}`")))
}

/// Trim a `QueryResult`-shaped value until it fits the byte budget.
fn enforce_byte_limit(value: Value, max_bytes: usize) -> Value {
    if serde_json::to_string(&value).map(|s| s.len()).unwrap_or(0) <= max_bytes {
        return value;
    }
    let Value::Object(mut map) = value else {
        return value;
    };
    if let Some(Value::Array(rows)) = map.get_mut("rows") {
        while !rows.is_empty()
            && serde_json::to_string(rows).map(|s| s.len()).unwrap_or(0) > max_bytes
        {
            rows.pop();
        }
        let remaining = rows.len();
        map.insert("row_count".into(), json!(remaining));
        map.insert("truncated".into(), json!(true));
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;

    #[test]
    fn splits_prefixed_tool_names() {
        assert_eq!(
            split_tool_name("prod_pg_list_tables").unwrap(),
            ("prod_pg", "list_tables")
        );
        assert_eq!(
            split_tool_name("local_execute_query").unwrap(),
            ("local", "execute_query")
        );
        assert!(split_tool_name("nope").is_err());
    }

    #[test]
    fn byte_limit_truncates_rows() {
        let value = json!({
            "columns": ["a"],
            "rows": (0..100).map(|i| json!([i])).collect::<Vec<_>>(),
            "row_count": 100,
            "truncated": false
        });
        let trimmed = enforce_byte_limit(value, 200);
        let rows = trimmed.get("rows").unwrap().as_array().unwrap();
        assert!(rows.len() < 100);
        assert_eq!(trimmed.get("truncated").unwrap(), &json!(true));
        assert_eq!(
            trimmed.get("row_count").unwrap().as_u64().unwrap() as usize,
            rows.len()
        );
    }

    #[test]
    fn list_requires_datasource_scope() {
        let registry = Arc::new(DataSourceRegistry::new());
        let tools = DatabaseTools::new(registry, Limits::default());
        // No registered sources -> no tools, for any context.
        let ctx = TenantContext::new("t1", Role::Admin);
        assert!(tools.list(&ctx).is_empty());
    }
}
