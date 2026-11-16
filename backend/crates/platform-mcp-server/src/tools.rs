//! The six database MCP tools (BE-04), grouped per data source.
//!
//! Tool names exposed to agents are `<datasource_id>_<base>` (see
//! `docs/interfaces.md` §8.2) so that routing can recover the target.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use platform_core::{
    DatabaseType, GrantKind, GrantStore, Permission, PlatformError, PolicyStore, TenantContext,
    ToolPolicy,
};
use platform_datasource::{
    DataSourceHandle, DataSourceRegistry, DatabaseAdapter, QueryLimits, StatementOutcome,
    TableMetadata,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::sql_guard::{
    cursor_capable, guard_sql, guard_statements, StatementKind, VettedStatement,
};
use crate::transactions::{
    record_transaction_metric, TransactionConfig, TransactionStore, TxEntry, TxState,
};

/// Result-size limits applied to every tool call.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_rows: usize,
    pub max_bytes: usize,
    pub timeout_secs: u64,
    /// Global master switch for the privileged write tool (section 20.1).
    pub privileged_write_enabled: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rows: 1000,
            max_bytes: 5 * 1024 * 1024,
            timeout_secs: 15,
            privileged_write_enabled: false,
        }
    }
}

/// Description of one exposed tool.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    /// JSON Schema for the tool's `structured_content` result (interfaces v2
    /// §16.2). `None` when no shape is declared.
    pub output_schema: Option<Value>,
}

/// Base tool names (without the data source prefix).
pub const BASE_TOOLS: [&str; 11] = [
    "list_schemas",
    "list_tables",
    "describe_table",
    "execute_query",
    "sample_data",
    "search_schema",
    "search_schema_page",
    "inspect_metadata",
    "sample_tables",
    "table_stats",
    "schema_snapshot",
];

/// The global diagnostics tool (interfaces.md §8.5). It has no `<ds>_`
/// prefix and is listed even when the caller has no data sources.
pub const GATEWAY_STATUS: &str = "gateway_status";

/// The privileged write tool (interfaces.md section 20.1). Not part of
/// BASE_TOOLS: it is gated by four independent switches and never listed by
/// default.
pub const WRITE_TOOL: &str = "execute_statement";

fn describe_base(base: &str) -> &'static str {
    match base {
        "list_schemas" => "List the schemas available in this data source.",
        "list_tables" => "List tables and views in a schema.",
        "describe_table" => "Describe a table: columns, nullability, defaults and indexes.",
        "execute_query" => "Run a read-only SQL query (SELECT / SHOW / EXPLAIN only).",
        "sample_data" => "Return a small sample of rows from a table.",
        "search_schema" => "Search tables and columns by keyword.",
        "inspect_metadata" => {
            "Inspect table metadata: columns, primary key, indexes and foreign keys."
        }
        "execute_statement" => {
            "Execute SQL statements with write access (DML/DDL). Dangerous: requires db:write."
        }
        _ => "Database tool.",
    }
}

/// Section 20.7 #5: the write tool's description gains the transaction usage
/// only when the switch is on, so a default deployment is byte-identical to P1.
fn write_description(session_transactions: bool) -> &'static str {
    if session_transactions {
        "Execute SQL statements with write access (DML/DDL). Dangerous: requires db:write.          Transactions: send a single BEGIN to open one and receive `transaction_id`; send          further statements with that id; end with COMMIT or ROLLBACK carrying the same id."
    } else {
        "Execute SQL statements with write access (DML/DDL). Dangerous: requires db:write."
    }
}

fn schema_for(base: &str) -> Value {
    let mut schema = match base {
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
                "limit": { "type": "integer", "minimum": 1 },
                "max_bytes": {
                    "type": "integer",
                    "minimum": 1024,
                    "description": "Per-call byte budget for the returned rows. Must not exceed the policy limit."
                },
                "cursor": {
                    "type": "string",
                    "description": "Opaque continuation cursor from a previous truncated execute_query result. Resend the original sql with it."
                }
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
        "search_schema_page" => json!({
            "type": "object",
            "properties": {
                "keyword": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1 },
                "cursor": { "type": "string" }
            },
            "required": ["keyword"],
            "additionalProperties": false
        }),
        "inspect_metadata" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": ["string", "null"] },
                "tables": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 50
                },
                "cursor": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
            },
            "additionalProperties": false
        }),
        "sample_tables" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": ["string", "null"] },
                "tables": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "maxItems": 20
                },
                "limit": { "type": "integer", "minimum": 1, "maximum": 1000 },
                "max_bytes": { "type": "integer", "minimum": 1024 }
            },
            "required": ["tables"],
            "additionalProperties": false
        }),
        "table_stats" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": ["string", "null"] },
                "table": { "type": "string" },
                "checksum": { "type": "boolean" }
            },
            "required": ["table"],
            "additionalProperties": false
        }),
        "schema_snapshot" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": ["string", "null"] },
                "tables": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 50
                }
            },
            "additionalProperties": false
        }),
        "execute_statement" => json!({
            "type": "object",
            "properties": {
                "sql": { "type": "string" },
                // Section 20.5.2 #1: additive, optional, and ignored by P1
                // clients. Meaningful only when session transactions are on.
                "transaction_id": {
                    "type": "string",
                    "description": "Handle returned by a single BEGIN call; send it back with every statement that belongs to the transaction."
                }
            },
            "required": ["sql"],
            "additionalProperties": false
        }),
        _ => json!({ "type": "object", "additionalProperties": false }),
    };

    // §10: `confirm_required` policies are satisfied by `{"confirm": true}`, so
    // every tool must accept that key even though `additionalProperties: false`.
    if let Some(root) = schema.as_object_mut() {
        let properties = root.entry("properties").or_insert_with(|| json!({}));
        if let Some(map) = properties.as_object_mut() {
            map.insert(
                "confirm".into(),
                json!({
                    "type": "boolean",
                    "description": "Set true to acknowledge a tool whose policy requires confirmation."
                }),
            );
        }
    }
    schema
}

/// JSON Schema for a tool's result, matching the real `structured_content`
/// shape (interfaces v2 §16.2). No validation library is involved — this is
/// declared for agents and asserted structurally in tests.
fn output_schema_for(base: &str) -> Option<Value> {
    let schema = match base {
        "list_schemas" => json!({
            "type": "array",
            "items": { "type": "string" }
        }),
        "list_tables" => json!({
            "type": "array",
            "items": {
                "type": "object",
                "properties": { "schema": {}, "name": {}, "table_type": {} }
            }
        }),
        "search_schema" => json!({
            "type": "array",
            "items": {
                "type": "object",
                "properties": { "schema": {}, "table": {}, "column": {}, "match_type": {} }
            }
        }),
        "search_schema_page" => json!({
            "type": "object",
            "properties": {
                "matches": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": { "schema": {}, "table": {}, "column": {}, "match_type": {} }
                    }
                },
                "truncated": { "type": "boolean" },
                "next_cursor": { "type": ["string", "null"] }
            }
        }),
        "inspect_metadata" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": "string" },
                "tables": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "schema": { "type": "string" },
                            "table": { "type": "string" },
                            "table_type": { "type": ["string", "null"] },
                            "engine": { "type": ["string", "null"] },
                            "charset": { "type": ["string", "null"] },
                            "comment": { "type": ["string", "null"] },
                            "estimated_rows": { "type": ["integer", "null"] },
                            "data_length": { "type": ["integer", "null"] },
                            "index_length": { "type": ["integer", "null"] },
                            "columns": { "type": "array" },
                            "primary_key": { "type": "array" },
                            "indexes": { "type": "array" },
                            "foreign_keys": { "type": "array" }
                        }
                    }
                },
                "truncated": { "type": "boolean" },
                "next_cursor": { "type": ["string", "null"] }
            }
        }),
        "describe_table" => json!({
            "type": "object",
            "properties": {
                "schema": {},
                "name": {},
                "columns": { "type": "array" },
                "indexes": { "type": "array" },
                "foreign_keys": { "type": "array" },
                "estimated_rows": {}
            }
        }),
        "execute_query" => json!({
            "type": "object",
            "properties": {
                "columns": { "type": "array" },
                "rows": { "type": "array" },
                "row_count": { "type": "integer" },
                "truncated": { "type": "boolean" },
                "duration_ms": { "type": "integer" },
                "next_cursor": { "type": ["string", "null"] },
                "truncation_reason": { "type": ["string", "null"] },
                "no_cursor_reason": { "type": ["string", "null"] },
                "largest_row_bytes": { "type": ["integer", "null"] },
                "response_bytes": { "type": "integer" },
                "effective_max_bytes": { "type": "integer" }
            }
        }),
        "sample_data" => json!({
            "type": "object",
            "properties": {
                "columns": { "type": "array" },
                "rows": { "type": "array" },
                "row_count": { "type": "integer" },
                "truncated": { "type": "boolean" },
                "duration_ms": { "type": "integer" }
            }
        }),
        "sample_tables" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": "string" },
                "samples": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "table": { "type": "string" },
                            "columns": { "type": "array" },
                            "rows": { "type": "array" },
                            "row_count": { "type": "integer" },
                            "truncated": { "type": "boolean" },
                            "error": { "type": ["object", "null"] }
                        }
                    }
                },
                "truncated": { "type": "boolean" }
            }
        }),
        "table_stats" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": "string" },
                "table": { "type": "string" },
                "engine": { "type": ["string", "null"] },
                "estimated_rows": { "type": ["integer", "null"] },
                "data_length": { "type": ["integer", "null"] },
                "index_length": { "type": ["integer", "null"] },
                "auto_increment": { "type": ["integer", "null"] },
                "checksum": { "type": ["string", "null"] }
            }
        }),
        "schema_snapshot" => json!({
            "type": "object",
            "properties": {
                "schema": { "type": "string" },
                "hash": { "type": "string" },
                "table_count": { "type": "integer" },
                "tables": { "type": "array" }
            }
        }),
        "execute_statement" => json!({
            "type": "object",
            "properties": {
                "committed": { "type": "string" },
                // Present only on calls that involve a transaction (§20.5.2 #2).
                "transaction": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "state": { "type": "string" },
                        "idle_expires_in_secs": { "type": "integer" },
                        "lifetime_expires_in_secs": { "type": "integer" }
                    }
                },
                "statements": { "type": "array" }
            }
        }),
        _ => return None,
    };
    Some(schema)
}

/// Registry-backed tool dispatcher shared by the gateway and the admin API.
///
/// Per-tool governance (`docs/interfaces.md` §10) is optional: without
/// [`DatabaseTools::with_policies`] every tool behaves exactly as before.
#[derive(Clone)]
pub struct DatabaseTools {
    registry: Arc<DataSourceRegistry>,
    limits: Limits,
    policies: PolicyStore,
    grants: GrantStore,
    /// Session transactions (section 20.5). Disabled by default: an instance
    /// built with `new` behaves exactly like P1, TCL included.
    transactions: Arc<TransactionStore>,
}

impl DatabaseTools {
    pub fn new(registry: Arc<DataSourceRegistry>, limits: Limits) -> Self {
        Self {
            registry,
            limits,
            policies: PolicyStore::new(),
            grants: GrantStore::new(),
            transactions: Arc::new(TransactionStore::new(TransactionConfig::default())),
        }
    }

    /// Attach the per-tool policy store (interfaces v2 §10). Additive: the
    /// v1 constructor keeps its exact behaviour (no policy = no overrides).
    pub fn with_policies(mut self, policies: PolicyStore) -> Self {
        self.policies = policies;
        self
    }

    /// Attach the shared authorization rule (interfaces v2 §11). Additive: with
    /// no grants configured it falls back to the legacy role matrix.
    pub fn with_grants(mut self, grants: GrantStore) -> Self {
        self.grants = grants;
        self
    }

    /// Enable session transactions (section 20.5). Without this call the store
    /// keeps its disabled default, so every TCL statement stays a 400.
    pub fn with_transactions(mut self, cfg: TransactionConfig) -> Self {
        self.transactions = Arc::new(TransactionStore::new(cfg));
        self
    }

    /// The transaction table, shared with the server so it can run the 30s
    /// expiry sweep against the same handles the tools use.
    pub fn transactions(&self) -> Arc<TransactionStore> {
        self.transactions.clone()
    }

    pub fn registry(&self) -> &Arc<DataSourceRegistry> {
        &self.registry
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Tools this principal may call: only accessible data sources, and — when a
    /// policy disables a tool — that tool is left out entirely (§10).
    pub fn list(&self, ctx: &TenantContext) -> Vec<ToolSpec> {
        // §18.1 hard boundary first: the registry holds every tenant's handles,
        // so the tenant filter must precede the grant filter — a grant can never
        // widen visibility across tenants.
        let mut ids = self.registry.ids_for_tenant(&ctx.tenant_id);
        ids.sort();
        let mut tools = Vec::new();
        for id in ids {
            if !self.grants.authorize(ctx, GrantKind::Datasource, &id) {
                continue;
            }
            for base in BASE_TOOLS {
                if !self.policies.is_enabled(&ctx.tenant_id, &id, base) {
                    continue;
                }
                if !self.grants.authorize(ctx, GrantKind::Tool, base) {
                    continue;
                }
                tools.push(ToolSpec {
                    name: format!("{id}_{base}"),
                    description: format!("{} (data source `{id}`)", describe_base(base)),
                    input_schema: schema_for(base),
                    output_schema: output_schema_for(base),
                });
            }
            if let Some(handle) = self.registry.get_for_tenant(&ctx.tenant_id, &id) {
                if self.write_tool_allowed(ctx, &handle) {
                    tools.push(ToolSpec {
                        name: format!("{id}_{WRITE_TOOL}"),
                        description: format!(
                            "{} (data source `{id}`)",
                            write_description(self.transactions.enabled())
                        ),
                        input_schema: schema_for(WRITE_TOOL),
                        output_schema: output_schema_for(WRITE_TOOL),
                    });
                }
            }
        }
        tools
    }

    /// §8.5: tenant-scoped diagnostics for the global `gateway_status` tool.
    ///
    /// Counts are computed from the same registry / policy / grant stores the
    /// per-data-source tools use, so the answer matches what `list` would show.
    pub async fn status(&self, ctx: &TenantContext) -> Result<Value, PlatformError> {
        if !self.grants.authorize_operation(ctx, Permission::ToolCall) {
            return Err(PlatformError::Forbidden);
        }

        // §8.5 (2026-11-06 v2): counts are scoped to the credential. A key bound
        // to specific data sources must never learn how many other sources exist
        // in the tenant; an unbound credential (JWT or all-tenant key) keeps the
        // tenant-wide view.
        let tenant_ids = self.registry.ids_for_tenant(&ctx.tenant_id);
        let ids: Vec<String> = if ctx.datasource_ids.is_empty() {
            tenant_ids
        } else {
            ctx.datasource_ids
                .iter()
                .filter(|id| tenant_ids.contains(id))
                .cloned()
                .collect()
        };
        let scope = if ctx.datasource_ids.is_empty() {
            "tenant"
        } else {
            "key"
        };
        let bound_ids_missing = !ctx.datasource_ids.is_empty() && ids.is_empty();
        let mut datasource_visible = 0usize;
        let mut tool_total = 0usize;
        let mut tool_disabled = 0usize;
        let mut tool_denied = 0usize;
        let mut datasources = Vec::new();

        for id in &ids {
            let datasource_visible_here = self.grants.authorize(ctx, GrantKind::Datasource, id);
            if datasource_visible_here {
                datasource_visible += 1;
                if let Some(handle) = self.registry.get_for_tenant(&ctx.tenant_id, id) {
                    // §50: the per-handle cache makes this one query per process
                    // per source; a failure/timeout stays `null` and is retried
                    // on the next status call (the cache only stores successes).
                    let version =
                        match tokio::time::timeout(Duration::from_secs(2), handle.server_version())
                            .await
                        {
                            Ok(Ok(version)) => version,
                            _ => None,
                        };
                    datasources.push(json!({
                        "id": id,
                        "db_type": handle.db_type(),
                        "server_version": version,
                    }));
                }
            }
            for base in BASE_TOOLS {
                if !self.policies.is_enabled(&ctx.tenant_id, id, base) {
                    tool_disabled += 1;
                } else if !datasource_visible_here
                    || !self.grants.authorize(ctx, GrantKind::Tool, base)
                {
                    tool_denied += 1;
                } else {
                    tool_total += 1;
                }
            }
        }

        let candidates = ids.len() * BASE_TOOLS.len();
        let reason = if bound_ids_missing {
            "datasource_not_found"
        } else if ids.is_empty() {
            "no_datasource"
        } else if tool_total == 0 {
            if candidates > 0 && tool_disabled == candidates {
                "all_tools_disabled"
            } else {
                "all_tools_denied"
            }
        } else {
            "ok"
        };

        Ok(json!({
            "tenant_id": ctx.tenant_id,
            "build_version": platform_core::BUILD_VERSION,
            // max_bytes is added once PR3 lands; the name is frozen and will not
            // change, but we must not advertise an unimplemented capability.
            "features": ["max_bytes", "next_cursor", "default_schema", "gateway_status", "server_version"],
            "scope": scope,
            "datasource_total": ids.len(),
            "datasource_visible": datasource_visible,
            "datasources": datasources,
            "tool_total": tool_total,
            "tool_disabled": tool_disabled,
            "tool_denied": tool_denied,
            "reason": reason,
        }))
    }

    /// Execute one tool call, enforcing tenant scoping, the SQL guard and limits.
    pub async fn call(
        &self,
        ctx: &TenantContext,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, PlatformError> {
        let (datasource_id, base) = split_tool_name(tool_name)?;
        // §18.1 hard boundary, *before* authorization: another tenant's data
        // source is indistinguishable from a missing one (404, never 403).
        let handle = self
            .registry
            .get_for_tenant(&ctx.tenant_id, datasource_id)
            .ok_or_else(|| PlatformError::DataSourceNotFound(datasource_id.to_string()))?;
        if base == WRITE_TOOL {
            return self.call_write(ctx, &handle, tool_name, args).await;
        }
        // §11: the data source layer and the tool layer both apply, through the
        // one shared rule (which falls back to the legacy matrix when no grant is
        // configured).
        if !self
            .grants
            .authorize(ctx, GrantKind::Datasource, datasource_id)
            || !self.grants.authorize(ctx, GrantKind::Tool, base)
        {
            return Err(PlatformError::Forbidden);
        }

        // §10: a policy overrides the global `config.mcp.*` defaults.
        let policy = self.policies.resolve(&ctx.tenant_id, datasource_id, base);
        if !policy.enabled {
            // The tool is hidden from `tools/list`, so a direct call is "not found".
            return Err(PlatformError::ToolNotFound(tool_name.to_string()));
        }
        if policy.confirm_required && !confirmed(args) {
            return Err(PlatformError::ConfirmationRequired(base.to_string()));
        }

        let adapter = handle.adapter();
        let limit = self.row_limit(args, &policy);
        let policy_max_bytes = policy.bytes_limit(self.limits.max_bytes);
        let effective_max_bytes = if base == "execute_query" {
            match args.get("max_bytes") {
                None => policy_max_bytes,
                Some(value) => {
                    let requested = value.as_u64().ok_or_else(|| {
                        PlatformError::BadRequest("max_bytes must be an integer".into())
                    })? as usize;
                    if requested < 1024 {
                        return Err(PlatformError::BadRequest(
                            "max_bytes must be at least 1024".into(),
                        ));
                    }
                    if requested > policy_max_bytes {
                        return Err(PlatformError::BadRequest(format!(
                            "max_bytes_exceeds_limit: requested={requested}, \
                             limit={policy_max_bytes}, effective_max_bytes={policy_max_bytes}"
                        )));
                    }
                    requested
                }
            }
        } else {
            policy_max_bytes
        };
        let schema = opt_str(args, "schema");

        // A policy may cap the wall-clock for the whole call; the adapter's own
        // statement timeout was fixed when the pool was registered.
        let timeout = policy.timeout_secs_or(self.limits.timeout_secs);
        let mut continuation: Option<(String, usize)> = None;
        let call = async {
            let value = match base {
                "list_schemas" => json!(adapter.list_schemas().await?),
                "list_tables" => json!(adapter.list_tables(schema.as_deref()).await?),
                "describe_table" => {
                    let table = req_str(args, "table")?;
                    json!(adapter.describe_table(schema.as_deref(), &table).await?)
                }
                "execute_query" => {
                    let sql = req_str(args, "sql")?;
                    guard_sql(handle.db_type(), &sql, handle.allowed_schemas())?;
                    let offset = match opt_str(args, "cursor") {
                        Some(raw) => {
                            if !cursor_capable(handle.db_type(), &sql) {
                                return Err(PlatformError::BadRequest(
                                    "cursor cannot be applied to this statement".into(),
                                ));
                            }
                            decode_cursor(&raw, datasource_id, &sql, now_secs())?
                        }
                        None => 0,
                    };
                    let exec_sql = if offset == 0 {
                        sql.clone()
                    } else {
                        page_sql(handle.db_type(), &sql, offset)
                    };
                    // §19.1: the adapter stops reading at the budget instead of
                    // materialising the whole result; `enforce_byte_limit`
                    // below stays as the second line of defence.
                    let result = adapter
                        .execute_readonly(
                            &exec_sql,
                            QueryLimits {
                                max_rows: limit,
                                max_bytes: effective_max_bytes,
                            },
                        )
                        .await?;
                    continuation = Some((sql, offset));
                    json!(result)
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
                "search_schema_page" => {
                    let keyword = req_str(args, "keyword")?;
                    let cap = policy.rows_limit(self.limits.max_rows).clamp(1, 1000);
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|v| v as usize)
                        .unwrap_or(200)
                        .clamp(1, cap);
                    let cursor_key = format!("search_schema_page:{keyword}");
                    let offset = match opt_str(args, "cursor") {
                        Some(raw) => decode_cursor(&raw, datasource_id, &cursor_key, now_secs())?,
                        None => 0,
                    };
                    let (matches, truncated) =
                        adapter.search_schema_page(&keyword, limit, offset).await?;
                    let count = matches.len();
                    let mut value = json!({ "matches": matches, "truncated": truncated });
                    let next = if truncated {
                        json!(encode_cursor(datasource_id, &cursor_key, offset + count))
                    } else {
                        Value::Null
                    };
                    if let Some(map) = value.as_object_mut() {
                        map.insert("next_cursor".into(), next);
                    }
                    value
                }
                "inspect_metadata" => {
                    let schema = opt_str(args, "schema");
                    let tables = metadata_tables(args)?;
                    let tables_key = metadata_tables_key(&tables);
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|value| value as usize)
                        .unwrap_or(50)
                        .clamp(1, 200);
                    let (schema, after) = match opt_str(args, "cursor") {
                        Some(raw) => {
                            let (cursor_schema, last_table) = decode_metadata_cursor(
                                &raw,
                                datasource_id,
                                &tables_key,
                                now_secs(),
                            )?;
                            if let Some(explicit) = schema.as_deref() {
                                if explicit != cursor_schema {
                                    return Err(PlatformError::BadRequest(
                                        "cursor does not match the schema".into(),
                                    ));
                                }
                            }
                            (Some(cursor_schema), Some(last_table))
                        }
                        None => (schema, None),
                    };
                    let page = adapter
                        .inspect_metadata(schema.as_deref(), &tables, after.as_deref(), limit)
                        .await?;
                    let next = if page.truncated {
                        page.tables.last().map_or(Value::Null, |table| {
                            json!(encode_metadata_cursor(
                                datasource_id,
                                &page.schema,
                                &table.table,
                                &tables_key,
                            ))
                        })
                    } else {
                        Value::Null
                    };
                    let mut value = json!(page);
                    if let Some(map) = value.as_object_mut() {
                        map.insert("next_cursor".into(), next);
                    }
                    value
                }
                "sample_tables" => {
                    let schema = opt_str(args, "schema");
                    let tables = sample_tables_arg(args)?;
                    let cap = policy.rows_limit(self.limits.max_rows).clamp(1, 1000);
                    let limit = args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|value| value as usize)
                        .unwrap_or(100)
                        .clamp(1, cap);
                    let policy_max_bytes = policy.bytes_limit(self.limits.max_bytes);
                    let max_bytes = match args.get("max_bytes") {
                        None => policy_max_bytes,
                        Some(value) => {
                            let requested = value.as_u64().ok_or_else(|| {
                                PlatformError::BadRequest("max_bytes must be an integer".into())
                            })? as usize;
                            if requested < 1024 {
                                return Err(PlatformError::BadRequest(
                                    "max_bytes must be at least 1024".into(),
                                ));
                            }
                            if requested > policy_max_bytes {
                                return Err(PlatformError::BadRequest(format!(
                                    "max_bytes_exceeds_limit: requested={requested}, \
                                     limit={policy_max_bytes}, effective_max_bytes={policy_max_bytes}"
                                )));
                            }
                            requested
                        }
                    };

                    let available = adapter.list_tables(schema.as_deref()).await?;
                    let names: HashSet<String> =
                        available.iter().map(|table| table.name.clone()).collect();
                    let resolved_schema = schema
                        .clone()
                        .or_else(|| available.first().and_then(|table| table.schema.clone()))
                        .unwrap_or_default();
                    let mut samples = Vec::with_capacity(tables.len());
                    let mut used = 0usize;
                    let mut budget_hit = false;
                    for table in &tables {
                        if budget_hit {
                            samples.push(sample_error(
                                table,
                                "budget_exceeded",
                                "total max_bytes budget exceeded",
                            ));
                            continue;
                        }
                        if !names.contains(table) {
                            samples.push(sample_error(
                                table,
                                "table_not_found",
                                format!("table `{table}` not found"),
                            ));
                            continue;
                        }
                        match adapter.sample_data(schema.as_deref(), table, limit).await {
                            Ok(result) => {
                                let bytes = serde_json::to_string(&result.rows)
                                    .map(|rows| rows.len())
                                    .unwrap_or(0);
                                if used > 0 && used + bytes > max_bytes {
                                    budget_hit = true;
                                    samples.push(sample_error(
                                        table,
                                        "budget_exceeded",
                                        "total max_bytes budget exceeded",
                                    ));
                                    continue;
                                }
                                used += bytes;
                                samples.push(json!({
                                    "table": table,
                                    "columns": result.columns,
                                    "rows": result.rows,
                                    "row_count": result.row_count,
                                    "truncated": result.truncated,
                                    "error": Value::Null
                                }));
                            }
                            Err(err) => {
                                samples.push(sample_error(table, "query_failed", err.to_string()));
                            }
                        }
                    }
                    json!({
                        "schema": resolved_schema,
                        "samples": samples,
                        "truncated": budget_hit
                    })
                }
                "table_stats" => {
                    let table = req_str(args, "table")?;
                    let checksum = args
                        .get("checksum")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    json!(
                        adapter
                            .table_stats(schema.as_deref(), &table, checksum)
                            .await?
                    )
                }
                "schema_snapshot" => {
                    let schema = opt_str(args, "schema");
                    let tables = metadata_tables(args)?;
                    let mut all = Vec::new();
                    let mut after: Option<String> = None;
                    let mut resolved;
                    loop {
                        let page = adapter
                            .inspect_metadata(schema.as_deref(), &tables, after.as_deref(), 200)
                            .await?;
                        resolved = page.schema.clone();
                        if page.tables.is_empty() {
                            break;
                        }
                        let last = page.tables.last().map(|table| table.table.clone());
                        all.extend(page.tables);
                        if !page.truncated {
                            break;
                        }
                        if all.len() >= 10_000 {
                            return Err(PlatformError::BadRequest(
                                "schema_too_large: more than 10000 tables".into(),
                            ));
                        }
                        after = last;
                        if after.is_none() {
                            break;
                        }
                    }
                    let normalized = normalize_snapshot(all);
                    let hash = snapshot_hash(&resolved, &normalized);
                    json!({
                        "schema": resolved,
                        "hash": hash,
                        "table_count": normalized.len(),
                        "tables": normalized
                    })
                }
                other => return Err(PlatformError::ToolNotFound(other.to_string())),
            };
            Ok::<Value, PlatformError>(value)
        };

        match tokio::time::timeout(Duration::from_secs(timeout), call).await {
            Ok(result) => {
                let mut value = enforce_byte_limit(result?, effective_max_bytes);
                if let Some((sql, offset)) = continuation {
                    decorate_execute_query(
                        &mut value,
                        datasource_id,
                        &sql,
                        offset,
                        effective_max_bytes,
                        handle.db_type(),
                    );
                }
                Ok(value)
            }
            Err(_) => Err(PlatformError::Internal(format!(
                "tool `{base}` timed out after {timeout}s"
            ))),
        }
    }

    /// Four gates of section 20.1: global switch, writable data source,
    /// db:write, and an explicitly configured policy that is enabled.
    fn write_tool_allowed(&self, ctx: &TenantContext, handle: &DataSourceHandle) -> bool {
        if !self.limits.privileged_write_enabled || handle.write_adapter().is_none() {
            return false;
        }
        if !self
            .grants
            .authorize(ctx, GrantKind::Datasource, handle.id())
        {
            return false;
        }
        if !self.grants.authorize_operation(ctx, Permission::DbWrite) {
            return false;
        }
        self.policies
            .is_configured(&ctx.tenant_id, handle.id(), WRITE_TOOL)
            && self
                .policies
                .is_enabled(&ctx.tenant_id, handle.id(), WRITE_TOOL)
    }

    /// Run a vetted statement list on the writable pool (section 20.4).
    ///
    /// Three shapes arrive here: a plain autocommit batch (P1), a single `BEGIN`
    /// that opens a transaction, and a follow-up carrying a handle. Everything
    /// decidable without the database (TCL shape, nested BEGIN) is decided
    /// before a connection is reserved.
    async fn call_write(
        &self,
        ctx: &TenantContext,
        handle: &DataSourceHandle,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, PlatformError> {
        let transaction_id = opt_str(args, "transaction_id");
        // Section 20.5.4 #6: the four gates are re-checked on every call that
        // carries a handle. A closed gate rolls that transaction back rather
        // than leaving a handle nobody can end.
        if !self.write_tool_allowed(ctx, handle) {
            if let Some(id) = transaction_id.as_deref() {
                self.abort_handle(ctx, handle.id(), id).await;
            }
            record_statement_metric(handle.db_type(), "unknown", "denied");
            return Err(PlatformError::ToolNotFound(tool_name.to_string()));
        }
        let policy = self
            .policies
            .resolve(&ctx.tenant_id, handle.id(), WRITE_TOOL);
        if policy.confirm_required && !confirmed(args) {
            return Err(PlatformError::ConfirmationRequired(WRITE_TOOL.to_string()));
        }
        let sql = req_str(args, "sql")?;
        let vetted = guard_statements(
            handle.db_type(),
            &sql,
            handle.allowed_schemas(),
            self.transactions.enabled(),
        )
        .inspect_err(|_| record_statement_metric(handle.db_type(), "unknown", "denied"))?;
        let adapter = handle
            .write_adapter()
            .ok_or_else(|| PlatformError::ToolNotFound(tool_name.to_string()))?;
        let max_bytes = policy.bytes_limit(self.limits.max_bytes);
        let timeout = policy.timeout_secs_or(self.limits.timeout_secs);

        // Section 20.5.4 #1: a TCL statement must be the whole call. Partial
        // execution would leave "did the transaction open?" undecidable.
        let tcl = vetted
            .iter()
            .find(|statement| statement.kind == StatementKind::Tcl);
        if tcl.is_some() && vetted.len() > 1 {
            return Err(PlatformError::TransactionRejected(
                "transaction control must be sent as a single-statement call".into(),
            ));
        }

        match transaction_id {
            Some(id) => {
                self.continue_transaction(ctx, handle, &id, &vetted, max_bytes, timeout)
                    .await
            }
            None => match tcl {
                Some(statement) => {
                    if !statement.is_begin() {
                        return Err(PlatformError::TransactionRejected(
                            "only BEGIN starts a transaction; COMMIT / ROLLBACK / SAVEPOINT need an existing transaction_id"
                                .into(),
                        ));
                    }
                    self.open_transaction(ctx, handle, &adapter, statement, max_bytes, timeout)
                        .await
                }
                None => {
                    self.run_autocommit(handle, &adapter, &vetted, max_bytes, timeout)
                        .await
                }
            },
        }
    }

    /// Autocommit path, unchanged from P1: each statement is its own
    /// transaction and the connection goes back to the pool immediately.
    async fn run_autocommit(
        &self,
        handle: &DataSourceHandle,
        adapter: &Arc<dyn DatabaseAdapter>,
        vetted: &[VettedStatement],
        max_bytes: usize,
        timeout: u64,
    ) -> Result<Value, PlatformError> {
        let mut statements = Vec::with_capacity(vetted.len());
        let mut committed = "all";
        for (index, statement) in vetted.iter().enumerate() {
            let started = Instant::now();
            let outcome = tokio::time::timeout(
                Duration::from_secs(timeout),
                adapter.execute_statement(&statement.sql, statement.expect_rows, max_bytes),
            )
            .await;
            match outcome {
                Ok(Ok(result)) => {
                    record_statement_metric(handle.db_type(), statement.kind.as_str(), "ok");
                    statements.push(statement_json(index, statement, &result));
                }
                Ok(Err(err)) => {
                    record_statement_metric(handle.db_type(), statement.kind.as_str(), "error");
                    statements.push(failed_statement(index, statement, &err, started));
                    committed = if index == 0 { "none" } else { "partial" };
                    break;
                }
                Err(_) => {
                    record_statement_metric(handle.db_type(), statement.kind.as_str(), "error");
                    let err =
                        PlatformError::Internal(format!("statement timed out after {timeout}s"));
                    statements.push(failed_statement(index, statement, &err, started));
                    committed = if index == 0 { "none" } else { "partial" };
                    break;
                }
            }
        }
        Ok(json!({ "committed": committed, "statements": statements }))
    }

    /// Open a transaction from a single `BEGIN` (§20.5.3 #1). The slot is
    /// reserved before the connection is acquired, so exceeding the cap is a
    /// prompt 409 instead of an `acquire_timeout` five seconds later.
    async fn open_transaction(
        &self,
        ctx: &TenantContext,
        handle: &DataSourceHandle,
        adapter: &Arc<dyn DatabaseAdapter>,
        statement: &VettedStatement,
        max_bytes: usize,
        timeout: u64,
    ) -> Result<Value, PlatformError> {
        let limit = self.transactions.effective_limit(handle);
        if let Err(err) = self.transactions.reserve(handle.id(), limit).await {
            record_transaction_metric(handle.db_type(), "rejected");
            return Err(err);
        }
        let mut session = match adapter.begin_session().await {
            Ok(session) => session,
            Err(err) => {
                self.transactions.release(handle.id()).await;
                record_statement_metric(handle.db_type(), statement.kind.as_str(), "error");
                return Err(err);
            }
        };
        let started = Instant::now();
        let outcome = tokio::time::timeout(
            Duration::from_secs(timeout),
            session.execute(&statement.sql, statement.expect_rows, max_bytes),
        )
        .await;
        let result = match outcome {
            Ok(Ok(result)) => result,
            Ok(Err(err)) => {
                let _ = session.rollback().await;
                self.transactions.release(handle.id()).await;
                record_statement_metric(handle.db_type(), statement.kind.as_str(), "error");
                record_transaction_metric(handle.db_type(), "aborted");
                return Err(err);
            }
            Err(_) => {
                let _ = session.rollback().await;
                self.transactions.release(handle.id()).await;
                record_statement_metric(handle.db_type(), statement.kind.as_str(), "error");
                record_transaction_metric(handle.db_type(), "aborted");
                return Err(PlatformError::Internal(format!(
                    "statement timed out after {timeout}s"
                )));
            }
        };

        let now = Instant::now();
        let cfg = *self.transactions.config();
        let id = TransactionStore::new_id();
        let entry = TxEntry {
            id: id.clone(),
            tenant_id: ctx.tenant_id.clone(),
            user_id: ctx.user_id.clone(),
            datasource_id: handle.id().to_string(),
            db_type: handle.db_type(),
            created: now,
            last_used: now,
            state: TxState::Open,
            session: Some(session),
        };
        self.transactions.insert_reserved(entry).await;
        record_statement_metric(handle.db_type(), statement.kind.as_str(), "ok");
        record_transaction_metric(handle.db_type(), "began");
        let elapsed = started.elapsed().as_millis() as u64;
        let result = StatementOutcome {
            duration_ms: elapsed,
            ..result
        };
        Ok(tx_result(
            "pending",
            Some(json!({
                "id": id,
                "state": TxState::Open.as_str(),
                "idle_expires_in_secs": cfg.idle_timeout_secs,
                "lifetime_expires_in_secs": cfg.max_lifetime_secs,
            })),
            vec![statement_json(0, statement, &result)],
        ))
    }

    /// Continue a transaction: identity and expiry are checked first, then the
    /// statements run on the pinned connection (§20.5.3 #2/#3).
    async fn continue_transaction(
        &self,
        ctx: &TenantContext,
        handle: &DataSourceHandle,
        id: &str,
        vetted: &[VettedStatement],
        max_bytes: usize,
        timeout: u64,
    ) -> Result<Value, PlatformError> {
        let not_found = || PlatformError::TransactionNotFound(id.to_string());
        let shared = self.transactions.get(id).await.ok_or_else(not_found)?;
        let mut entry = shared.lock().await;
        // Section 20.5.4 #2: another tenant's / user's / source's handle is
        // indistinguishable from a missing one, and is never rolled back here
        // (that would be a cross-tenant kill switch).
        if entry.tenant_id != ctx.tenant_id
            || entry.user_id != ctx.user_id
            || entry.datasource_id != handle.id()
            || entry.state != TxState::Open
        {
            return Err(not_found());
        }

        let cfg = *self.transactions.config();
        if entry.is_expired(Instant::now(), &cfg) {
            let datasource_id = entry.datasource_id.clone();
            let db_type = entry.db_type;
            TransactionStore::abort_locked(&mut entry).await;
            drop(entry);
            if self.transactions.remove(id, &datasource_id).await {
                record_transaction_metric(db_type, "expired");
            }
            return Err(not_found());
        }

        // Section 20.5.4 #5: dialects disagree about a nested BEGIN (PG only
        // warns, MySQL commits), so reject it before it reaches the database.
        if vetted.len() == 1 && vetted[0].is_begin() {
            return Err(PlatformError::TransactionRejected(
                "nested BEGIN is not supported; COMMIT or ROLLBACK the open transaction first"
                    .into(),
            ));
        }

        let mut statements = Vec::with_capacity(vetted.len());
        let mut committed = "pending";
        let mut final_state = TxState::Open;
        for (index, statement) in vetted.iter().enumerate() {
            let started = Instant::now();
            let outcome = match entry.session.as_mut() {
                Some(session) => {
                    tokio::time::timeout(
                        Duration::from_secs(timeout),
                        session.execute(&statement.sql, statement.expect_rows, max_bytes),
                    )
                    .await
                }
                None => {
                    return Err(PlatformError::Internal(
                        "transaction connection is closed".into(),
                    ))
                }
            };
            match outcome {
                Ok(Ok(result)) => {
                    record_statement_metric(handle.db_type(), statement.kind.as_str(), "ok");
                    statements.push(statement_json(index, statement, &result));
                    entry.last_used = Instant::now();
                    if statement.is_commit() {
                        committed = "all";
                        final_state = TxState::Committed;
                    } else if statement.is_full_rollback() {
                        committed = "none";
                        final_state = TxState::RolledBack;
                    }
                }
                Ok(Err(err)) => {
                    record_statement_metric(handle.db_type(), statement.kind.as_str(), "error");
                    statements.push(failed_statement(index, statement, &err, started));
                    TransactionStore::abort_locked(&mut entry).await;
                    committed = "none";
                    final_state = TxState::Aborted;
                    break;
                }
                Err(_) => {
                    record_statement_metric(handle.db_type(), statement.kind.as_str(), "error");
                    let err =
                        PlatformError::Internal(format!("statement timed out after {timeout}s"));
                    statements.push(failed_statement(index, statement, &err, started));
                    // Section 20.5.4 #3: a failed or timed-out statement aborts
                    // the whole transaction; the connection is not trustworthy.
                    TransactionStore::abort_locked(&mut entry).await;
                    committed = "none";
                    final_state = TxState::Aborted;
                    break;
                }
            }
        }

        if final_state == TxState::Open {
            let (idle_left, life_left) = entry.remaining(Instant::now(), &cfg);
            return Ok(tx_result(
                committed,
                Some(json!({
                    "id": id,
                    "state": TxState::Open.as_str(),
                    "idle_expires_in_secs": idle_left,
                    "lifetime_expires_in_secs": life_left,
                })),
                statements,
            ));
        }

        // Terminal: drop the pinned connection (COMMIT / ROLLBACK already ran,
        // or abort_locked rolled it back) and free the slot.
        entry.session = None;
        entry.state = final_state;
        let datasource_id = entry.datasource_id.clone();
        let db_type = entry.db_type;
        drop(entry);
        if self.transactions.remove(id, &datasource_id).await {
            let outcome = match final_state {
                TxState::Committed => "committed",
                TxState::RolledBack => "rolled_back",
                _ => "aborted",
            };
            record_transaction_metric(db_type, outcome);
        }
        Ok(tx_result(
            committed,
            Some(json!({ "id": id, "state": final_state.as_str() })),
            statements,
        ))
    }

    /// Roll a handle back because a gate closed under it (§20.5.4 #6). Never
    /// touches another tenant's / data source's handle.
    async fn abort_handle(&self, ctx: &TenantContext, datasource_id: &str, id: &str) {
        let Some(shared) = self.transactions.get(id).await else {
            return;
        };
        let mut entry = shared.lock().await;
        if entry.tenant_id != ctx.tenant_id || entry.datasource_id != datasource_id {
            return;
        }
        let db_type = entry.db_type;
        TransactionStore::abort_locked(&mut entry).await;
        drop(entry);
        if self.transactions.remove(id, datasource_id).await {
            record_transaction_metric(db_type, "aborted");
        }
    }

    fn row_limit(&self, args: &Value, policy: &ToolPolicy) -> usize {
        // A policy that caps at 0 rows is meaningless — keep the clamp bounds valid.
        let cap = policy.rows_limit(self.limits.max_rows).max(1);
        args.get("limit")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(cap)
            .clamp(1, cap)
    }
}

/// One successful statement in the section 20.4 result shape.
fn statement_json(index: usize, statement: &VettedStatement, result: &StatementOutcome) -> Value {
    json!({
        "index": index,
        "kind": statement.kind.as_str(),
        "sql": statement.sql,
        "rows_affected": result.rows_affected,
        "duration_ms": result.duration_ms,
        "columns": result.columns,
        "rows": result.rows,
        "truncated": result.truncated,
        "additional_result_sets": result.additional_result_sets,
        "error": Value::Null,
    })
}

/// Build the result envelope, adding `transaction` only when the call involved
/// one (section 20.5.2 #2 keeps autocommit responses byte-identical to P1).
fn tx_result(committed: &str, transaction: Option<Value>, statements: Vec<Value>) -> Value {
    let mut map = Map::new();
    map.insert("committed".into(), json!(committed));
    if let Some(transaction) = transaction {
        map.insert("transaction".into(), transaction);
    }
    map.insert("statements".into(), Value::Array(statements));
    Value::Object(map)
}

/// §10: a `confirm_required` tool only runs when the call carries
/// `{"confirm": true}`.
/// One failed statement in the section 20.4 result shape.
fn failed_statement(
    index: usize,
    statement: &VettedStatement,
    err: &PlatformError,
    started: Instant,
) -> Value {
    json!({
        "index": index,
        "kind": statement.kind.as_str(),
        "sql": statement.sql,
        "rows_affected": 0,
        "duration_ms": started.elapsed().as_millis() as u64,
        "columns": Vec::<String>::new(),
        "rows": Vec::<Vec<Value>>::new(),
        "truncated": false,
        "additional_result_sets": 0,
        "error": { "code": error_code(err), "message": err.to_string() },
    })
}

fn error_code(err: &PlatformError) -> &'static str {
    match err {
        PlatformError::SqlRejected(_) => "SqlRejected",
        PlatformError::SqlParseError(_) => "SqlParseError",
        PlatformError::Forbidden => "Forbidden",
        PlatformError::BadRequest(_) => "BadRequest",
        PlatformError::ConfirmationRequired(_) => "ConfirmationRequired",
        PlatformError::ToolNotFound(_) => "ToolNotFound",
        PlatformError::TransactionNotFound(_) => "TransactionNotFound",
        PlatformError::TransactionRejected(_) => "TransactionRejected",
        PlatformError::TransactionLimitReached { .. } => "TransactionLimitReached",
        PlatformError::Internal(_) => "Internal",
        _ => "Error",
    }
}

/// interfaces.md section 20.6 #4: one counter per statement outcome.
fn record_statement_metric(db: platform_core::DatabaseType, kind: &str, outcome: &str) {
    metrics::counter!(
        "platform_privileged_statements_total",
        "db_type" => db.as_str(),
        "kind" => kind.to_string(),
        "outcome" => outcome.to_string()
    )
    .increment(1);
}

fn confirmed(args: &Value) -> bool {
    args.get("confirm").and_then(Value::as_bool) == Some(true)
}

/// Split `<datasource_id>_<base>` by matching known base-tool suffixes, so that
/// data source ids containing underscores still route correctly.
fn split_tool_name(tool_name: &str) -> Result<(&str, &str), PlatformError> {
    for base in BASE_TOOLS
        .iter()
        .copied()
        .chain(std::iter::once(WRITE_TOOL))
    {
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
/// §19.1.1: continuation cursors are stateless and bound to one data source
/// and one SQL string. 600s is long enough for a human to fetch the next page,
/// short enough that a leaked cursor is not a durable capability.
const CURSOR_TTL_SECS: u64 = 600;

#[derive(serde::Serialize, serde::Deserialize)]
struct CursorPayload {
    v: u8,
    d: String,
    q: String,
    o: usize,
    e: u64,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Some(out)
}

fn sql_digest(sql: &str) -> String {
    to_hex(Sha256::digest(sql.as_bytes()).as_slice())
}

fn encode_cursor(datasource_id: &str, sql: &str, offset: usize) -> String {
    let payload = CursorPayload {
        v: 1,
        d: datasource_id.to_string(),
        q: sql_digest(sql),
        o: offset,
        e: now_secs() + CURSOR_TTL_SECS,
    };
    to_hex(&serde_json::to_vec(&payload).expect("cursor serialises"))
}

fn decode_cursor(
    raw: &str,
    datasource_id: &str,
    sql: &str,
    now: u64,
) -> Result<usize, PlatformError> {
    let bytes = from_hex(raw).ok_or_else(|| PlatformError::BadRequest("invalid cursor".into()))?;
    let payload: CursorPayload = serde_json::from_slice(&bytes)
        .map_err(|_| PlatformError::BadRequest("invalid cursor".into()))?;
    if payload.v != 1 {
        return Err(PlatformError::BadRequest("invalid cursor".into()));
    }
    if payload.e < now {
        return Err(PlatformError::BadRequest(
            "cursor expired; rerun the query".into(),
        ));
    }
    if payload.d != datasource_id {
        return Err(PlatformError::BadRequest(
            "cursor does not belong to this datasource".into(),
        ));
    }
    if payload.q != sql_digest(sql) {
        return Err(PlatformError::BadRequest(
            "cursor does not match the query; resend the original request".into(),
        ));
    }
    if payload.o == 0 {
        return Err(PlatformError::BadRequest("invalid cursor".into()));
    }
    Ok(payload.o)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct MetadataCursor {
    v: u8,
    d: String,
    k: String,
    s: String,
    t: String,
    e: u64,
}

/// Stable hash of the requested `tables` filter, so a cursor cannot be reused
/// with a different filter (§41.2).
fn metadata_tables_key(tables: &[String]) -> String {
    let mut sorted = tables.to_vec();
    sorted.sort();
    sorted.dedup();
    sql_digest(&sorted.join("\u{1f}"))
}

fn encode_metadata_cursor(datasource_id: &str, schema: &str, table: &str, key: &str) -> String {
    let payload = MetadataCursor {
        v: 1,
        d: datasource_id.to_string(),
        k: key.to_string(),
        s: schema.to_string(),
        t: table.to_string(),
        e: now_secs() + CURSOR_TTL_SECS,
    };
    to_hex(&serde_json::to_vec(&payload).expect("metadata cursor serialises"))
}

fn decode_metadata_cursor(
    raw: &str,
    datasource_id: &str,
    key: &str,
    now: u64,
) -> Result<(String, String), PlatformError> {
    let bytes = from_hex(raw).ok_or_else(|| PlatformError::BadRequest("invalid cursor".into()))?;
    let payload: MetadataCursor = serde_json::from_slice(&bytes)
        .map_err(|_| PlatformError::BadRequest("invalid cursor".into()))?;
    if payload.v != 1 {
        return Err(PlatformError::BadRequest("invalid cursor".into()));
    }
    if payload.e < now {
        return Err(PlatformError::BadRequest(
            "cursor expired; rerun the request".into(),
        ));
    }
    if payload.d != datasource_id {
        return Err(PlatformError::BadRequest(
            "cursor does not belong to this datasource".into(),
        ));
    }
    if payload.k != key {
        return Err(PlatformError::BadRequest(
            "cursor does not match the tables filter".into(),
        ));
    }
    if payload.s.is_empty() || payload.t.is_empty() {
        return Err(PlatformError::BadRequest("invalid cursor".into()));
    }
    Ok((payload.s, payload.t))
}

fn metadata_tables(args: &Value) -> Result<Vec<String>, PlatformError> {
    let Some(value) = args.get("tables") else {
        return Ok(Vec::new());
    };
    let items = value
        .as_array()
        .ok_or_else(|| PlatformError::BadRequest("tables must be an array".into()))?;
    if items.len() > 50 {
        return Err(PlatformError::BadRequest(
            "tables must contain at most 50 entries".into(),
        ));
    }
    let mut seen = HashSet::new();
    let mut tables = Vec::new();
    for item in items {
        let name = item
            .as_str()
            .ok_or_else(|| PlatformError::BadRequest("table names must be strings".into()))?;
        // §47.1: any non-empty name is legal; adapters quote it per dialect.
        if name.is_empty() {
            return Err(PlatformError::BadRequest(format!(
                "invalid table identifier `{name}`"
            )));
        }
        if seen.insert(name.to_string()) {
            tables.push(name.to_string());
        }
    }
    Ok(tables)
}

fn sample_tables_arg(args: &Value) -> Result<Vec<String>, PlatformError> {
    let items = args
        .get("tables")
        .and_then(Value::as_array)
        .ok_or_else(|| PlatformError::BadRequest("tables is required".into()))?;
    if items.is_empty() {
        return Err(PlatformError::BadRequest(
            "tables must contain at least one entry".into(),
        ));
    }
    if items.len() > 20 {
        return Err(PlatformError::BadRequest(
            "tables must contain at most 20 entries".into(),
        ));
    }
    let mut seen = HashSet::new();
    let mut tables = Vec::new();
    for item in items {
        let name = item
            .as_str()
            .ok_or_else(|| PlatformError::BadRequest("table names must be strings".into()))?;
        // §47.1: any non-empty name is legal; adapters quote it per dialect.
        if name.is_empty() {
            return Err(PlatformError::BadRequest(format!(
                "invalid table identifier `{name}`"
            )));
        }
        if !seen.insert(name.to_string()) {
            return Err(PlatformError::BadRequest(format!(
                "duplicate table `{name}`"
            )));
        }
        tables.push(name.to_string());
    }
    Ok(tables)
}

fn normalize_snapshot(mut tables: Vec<TableMetadata>) -> Vec<Value> {
    tables.sort_by(|a, b| {
        (a.schema.as_str(), a.table.as_str()).cmp(&(b.schema.as_str(), b.table.as_str()))
    });
    tables
        .into_iter()
        .map(|table| {
            let mut columns = table.columns;
            columns.sort_by_key(|column| column.ordinal);
            let mut indexes = table.indexes;
            indexes.sort_by(|a, b| a.name.cmp(&b.name));
            let mut foreign_keys = table.foreign_keys;
            foreign_keys.sort_by(|a, b| {
                (a.name.as_deref(), a.referenced_table.as_str())
                    .cmp(&(b.name.as_deref(), b.referenced_table.as_str()))
            });
            json!({
                "schema": table.schema,
                "table": table.table,
                "table_type": table.table_type,
                "columns": columns.into_iter().map(|column| json!({
                    "name": column.name,
                    "ordinal": column.ordinal,
                    "data_type": column.data_type.trim().to_ascii_lowercase(),
                    "nullable": column.nullable,
                    "default": column.default,
                    "comment": column.comment
                })).collect::<Vec<_>>(),
                "primary_key": table.primary_key,
                "indexes": indexes.into_iter().map(|index| json!({
                    "name": index.name,
                    "unique": index.unique,
                    "columns": index.columns
                })).collect::<Vec<_>>(),
                "foreign_keys": foreign_keys.into_iter().map(|foreign_key| json!({
                    "name": foreign_key.name,
                    "columns": foreign_key.columns,
                    "referenced_schema": foreign_key.referenced_schema,
                    "referenced_table": foreign_key.referenced_table,
                    "referenced_columns": foreign_key.referenced_columns
                })).collect::<Vec<_>>()
            })
        })
        .collect()
}

fn snapshot_hash(schema: &str, tables: &[Value]) -> String {
    let payload = json!({ "schema": schema, "tables": tables });
    let bytes = serde_json::to_vec(&payload).expect("snapshot serialises");
    let digest = Sha256::digest(&bytes);
    format!("sha256:{}", to_hex(digest.as_slice()))
}

fn sample_error(table: &str, code: &str, message: impl Into<String>) -> Value {
    json!({
        "table": table,
        "columns": [],
        "rows": [],
        "row_count": 0,
        "truncated": false,
        "error": { "code": code, "message": message.into() }
    })
}

/// §19.1.1: re-run the original statement with an offset. Only a top-level
/// SELECT reaches here (cursor_capable), so wrapping it in a derived table is
/// valid for all three dialects.
fn page_sql(db: DatabaseType, sql: &str, offset: usize) -> String {
    let body = sql.trim().trim_end_matches(';');
    match db {
        DatabaseType::Postgres => format!("SELECT * FROM ({body}) AS _cursor_page OFFSET {offset}"),
        DatabaseType::Mysql => format!(
            "SELECT * FROM ({body}) AS _cursor_page LIMIT 18446744073709551615 OFFSET {offset}"
        ),
        DatabaseType::Sqlite => {
            format!("SELECT * FROM ({body}) AS _cursor_page LIMIT -1 OFFSET {offset}")
        }
    }
}

/// §19.1.1: add budget / truncation metadata after byte-limit enforcement, so
/// the cursor offset counts the rows the caller actually received.
fn decorate_execute_query(
    value: &mut Value,
    datasource_id: &str,
    sql: &str,
    offset: usize,
    effective_max_bytes: usize,
    db: DatabaseType,
) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    map.insert("effective_max_bytes".into(), json!(effective_max_bytes));

    let truncated = map
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if truncated {
        if map
            .get("truncation_reason")
            .and_then(Value::as_str)
            .is_none()
        {
            map.insert("truncation_reason".into(), json!("byte_budget"));
        }
        let row_count = map.get("row_count").and_then(Value::as_u64).unwrap_or(0) as usize;
        if cursor_capable(db, sql) && row_count > 0 {
            map.insert(
                "next_cursor".into(),
                json!(encode_cursor(datasource_id, sql, offset + row_count)),
            );
        } else {
            map.insert("next_cursor".into(), Value::Null);
            let reason = if cursor_capable(db, sql) {
                "byte_budget_zero_rows"
            } else {
                "statement_not_paginable"
            };
            map.insert("no_cursor_reason".into(), json!(reason));
        }
    }

    // response_bytes excludes itself: serialise the object before inserting it.
    let bytes = serde_json::to_string(&value).map(|s| s.len()).unwrap_or(0);
    if let Some(map) = value.as_object_mut() {
        map.insert("response_bytes".into(), json!(bytes));
    }
}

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

    #[tokio::test]
    async fn inspect_metadata_tool_pages_and_binds_cursor() {
        let (tools, dir) = sqlite_tools().await;
        let path = dir.path().join("tools.db").to_string_lossy().to_string();
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&format!("sqlite://{path}"))
            .await
            .unwrap();
        for sql in [
            "CREATE TABLE alpha (id INTEGER PRIMARY KEY, name TEXT)",
            "CREATE TABLE beta (id INTEGER PRIMARY KEY)",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        let ctx = TenantContext::new("t1", Role::Viewer);

        let first = tools
            .call(&ctx, "prod-pg_inspect_metadata", &json!({ "limit": 1 }))
            .await
            .unwrap();
        assert_eq!(first["schema"], "main");
        assert_eq!(first["tables"].as_array().unwrap().len(), 1);
        assert_eq!(first["tables"][0]["table"], "alpha");
        assert!(first["truncated"].as_bool().unwrap());
        let cursor = first["next_cursor"].as_str().unwrap();

        let second = tools
            .call(
                &ctx,
                "prod-pg_inspect_metadata",
                &json!({ "limit": 1, "cursor": cursor }),
            )
            .await
            .unwrap();
        assert_eq!(second["tables"][0]["table"], "beta");
        assert!(!second["truncated"].as_bool().unwrap());

        // Cursor is bound to the tables filter (§41.2).
        let err = tools
            .call(
                &ctx,
                "prod-pg_inspect_metadata",
                &json!({ "limit": 1, "cursor": cursor, "tables": ["alpha"] }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::BadRequest(_)), "{err:?}");
        assert!(err.to_string().contains("tables filter"), "{err}");
    }

    #[tokio::test]
    async fn sample_tables_returns_per_table_errors_and_budget() {
        let (tools, dir) = sqlite_tools().await;
        let path = dir.path().join("tools.db").to_string_lossy().to_string();
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&format!("sqlite://{path}"))
            .await
            .unwrap();
        sqlx::query("CREATE TABLE alpha (id INTEGER PRIMARY KEY, name TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE beta (id INTEGER PRIMARY KEY)")
            .execute(&pool)
            .await
            .unwrap();
        for id in 0..100 {
            sqlx::query("INSERT INTO alpha (id, name) VALUES (?, ?)")
                .bind(id)
                .bind("x".repeat(100))
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO beta (id) VALUES (1)")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = TenantContext::new("t1", Role::Viewer);

        let value = tools
            .call(
                &ctx,
                "prod-pg_sample_tables",
                &json!({ "tables": ["alpha", "missing", "beta"], "limit": 10 }),
            )
            .await
            .unwrap();
        assert_eq!(value["schema"], "main");
        assert_eq!(value["samples"].as_array().unwrap().len(), 3);
        assert!(value["samples"][0]["error"].is_null());
        assert_eq!(value["samples"][1]["error"]["code"], "table_not_found");
        assert!(value["samples"][2]["error"].is_null());

        let budget = tools
            .call(
                &ctx,
                "prod-pg_sample_tables",
                &json!({
                    "tables": ["alpha", "beta"],
                    "limit": 100,
                    "max_bytes": 1024
                }),
            )
            .await
            .unwrap();
        assert!(budget["samples"][0]["error"].is_null());
        assert_eq!(budget["samples"][1]["error"]["code"], "budget_exceeded");
        assert!(budget["truncated"].as_bool().unwrap());

        let dup = tools
            .call(
                &ctx,
                "prod-pg_sample_tables",
                &json!({ "tables": ["alpha", "alpha"] }),
            )
            .await
            .unwrap_err();
        assert!(matches!(dup, PlatformError::BadRequest(_)), "{dup:?}");
    }

    #[tokio::test]
    async fn table_stats_reports_nulls_for_sqlite() {
        let (tools, dir) = sqlite_tools().await;
        let path = dir.path().join("tools.db").to_string_lossy().to_string();
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&format!("sqlite://{path}"))
            .await
            .unwrap();
        sqlx::query("CREATE TABLE stats_table (id INTEGER PRIMARY KEY)")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = TenantContext::new("t1", Role::Viewer);
        let value = tools
            .call(
                &ctx,
                "prod-pg_table_stats",
                &json!({ "table": "stats_table", "checksum": true }),
            )
            .await
            .unwrap();
        assert_eq!(value["schema"], "main");
        assert_eq!(value["table"], "stats_table");
        for field in [
            "engine",
            "estimated_rows",
            "data_length",
            "index_length",
            "auto_increment",
            "checksum",
        ] {
            assert!(value[field].is_null(), "{field} should be null: {value}");
        }

        let err = tools
            .call(&ctx, "prod-pg_table_stats", &json!({ "table": "missing" }))
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::BadRequest(_)), "{err:?}");
        assert!(err.to_string().contains("table_not_found"), "{err}");
    }

    #[tokio::test]
    async fn schema_snapshot_is_stable_and_tracks_ddl() {
        let (tools, dir) = sqlite_tools().await;
        let path = dir.path().join("tools.db").to_string_lossy().to_string();
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&format!("sqlite://{path}"))
            .await
            .unwrap();
        sqlx::query("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = TenantContext::new("t1", Role::Viewer);
        let first = tools
            .call(
                &ctx,
                "prod-pg_schema_snapshot",
                &json!({ "tables": ["items"] }),
            )
            .await
            .unwrap();
        let second = tools
            .call(
                &ctx,
                "prod-pg_schema_snapshot",
                &json!({ "tables": ["items"] }),
            )
            .await
            .unwrap();
        assert_eq!(first["schema"], "main");
        assert_eq!(first["table_count"], 1);
        assert_eq!(first["hash"], second["hash"]);
        assert!(first["hash"].as_str().unwrap().starts_with("sha256:"));

        sqlx::query("ALTER TABLE items ADD COLUMN extra TEXT")
            .execute(&pool)
            .await
            .unwrap();
        let third = tools
            .call(
                &ctx,
                "prod-pg_schema_snapshot",
                &json!({ "tables": ["items"] }),
            )
            .await
            .unwrap();
        assert_ne!(first["hash"], third["hash"]);
    }

    #[test]
    fn list_requires_datasource_scope() {
        let registry = Arc::new(DataSourceRegistry::new());
        let tools = DatabaseTools::new(registry, Limits::default());
        // No registered sources -> no tools, for any context.
        let ctx = TenantContext::new("t1", Role::Admin);
        assert!(tools.list(&ctx).is_empty());
    }

    /// A dispatcher over a real SQLite handle (`prod-pg`, tenant `t1`). Tests
    /// that must reach the gates *behind* the §18.1 tenant boundary need a
    /// registered handle; an empty registry would now 404 before them.
    async fn sqlite_tools() -> (DatabaseTools, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tools.db").to_string_lossy().to_string();
        let mut spec = platform_datasource::DataSourceSpec::new(
            "prod-pg",
            "t1",
            platform_core::DatabaseType::Sqlite,
            platform_datasource::CredentialRef::Env {
                var: "UNUSED".into(),
            },
        );
        spec.database = Some(path);
        spec.readonly = false;
        let registry = Arc::new(DataSourceRegistry::new());
        registry
            .register_from_spec(&spec, &platform_datasource::EnvResolver)
            .await
            .unwrap();
        (DatabaseTools::new(registry, Limits::default()), dir)
    }

    #[tokio::test]
    async fn status_without_datasources_is_diagnosable() {
        let tools = DatabaseTools::new(
            Arc::new(platform_datasource::DataSourceRegistry::new()),
            Limits::default(),
        );
        let status = tools
            .status(&TenantContext::new("t1", Role::Viewer))
            .await
            .unwrap();
        assert_eq!(status["reason"], "no_datasource");
        assert_eq!(status["datasource_total"], 0);
        assert_eq!(status["tool_total"], 0);
        assert_eq!(status["datasources"], json!([]));
        let features = status["features"].as_array().unwrap();
        assert!(features.iter().any(|f| f == "gateway_status"));
        assert!(features.iter().any(|f| f == "server_version"));
    }

    /// §50: the status payload carries the cached server version per visible
    /// source; a second call reuses the cache and returns the same value.
    #[tokio::test]
    async fn status_reports_server_version_for_visible_sources() {
        let (tools, _dir) = sqlite_tools().await;
        let ctx = TenantContext::new("t1", Role::Viewer);
        let first = tools.status(&ctx).await.unwrap();
        let datasources = first["datasources"].as_array().unwrap();
        assert_eq!(datasources.len(), 1);
        assert_eq!(datasources[0]["id"], "prod-pg");
        assert_eq!(datasources[0]["db_type"], "sqlite");
        let version = datasources[0]["server_version"]
            .as_str()
            .expect("sqlite server version");
        assert!(version.starts_with("3."), "unexpected version {version}");

        let second = tools.status(&ctx).await.unwrap();
        assert_eq!(second["datasources"], first["datasources"]);
    }

    /// Two sources in one tenant, for scope tests (§8.5 v2).
    async fn sqlite_two_sources() -> (DatabaseTools, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(platform_datasource::DataSourceRegistry::new());
        for id in ["ds-a", "ds-b"] {
            let path = dir
                .path()
                .join(format!("{id}.db"))
                .to_string_lossy()
                .to_string();
            let mut spec = platform_datasource::DataSourceSpec::new(
                id,
                "t1",
                platform_core::DatabaseType::Sqlite,
                platform_datasource::CredentialRef::Env {
                    var: "UNUSED".into(),
                },
            );
            spec.database = Some(path);
            spec.readonly = false;
            registry
                .register_from_spec(&spec, &platform_datasource::EnvResolver)
                .await
                .unwrap();
        }
        (DatabaseTools::new(registry, Limits::default()), dir)
    }

    /// §8.5 v2: a data-source-scoped key only sees its own counts; a missing
    /// binding is `datasource_not_found`, never a tenant-wide `no_datasource`.
    #[tokio::test]
    async fn status_counts_are_scoped_to_the_key() {
        let (tools, _dir) = sqlite_two_sources().await;

        let mut key = TenantContext::new("t1", Role::Viewer);
        key.datasource_ids = vec!["ds-a".into()];
        let status = tools.status(&key).await.unwrap();
        assert_eq!(status["scope"], "key");
        assert_eq!(status["datasource_total"], 1);
        assert_eq!(status["datasource_visible"], 1);
        assert_eq!(status["tool_total"], BASE_TOOLS.len());
        assert_eq!(status["tool_denied"], 0, "must not count invisible sources");
        assert_eq!(status["reason"], "ok");
        assert_eq!(status["datasources"].as_array().unwrap().len(), 1);
        assert_eq!(status["datasources"][0]["id"], "ds-a");

        // A tenant-wide credential keeps the full view.
        let tenant = TenantContext::new("t1", Role::Viewer);
        let status = tools.status(&tenant).await.unwrap();
        assert_eq!(status["scope"], "tenant");
        assert_eq!(status["datasource_total"], 2);
        assert_eq!(status["datasources"].as_array().unwrap().len(), 2);

        // Bound ids that no longer exist must not fall back to tenant stats.
        let mut missing = TenantContext::new("t1", Role::Viewer);
        missing.datasource_ids = vec!["gone".into()];
        let status = tools.status(&missing).await.unwrap();
        assert_eq!(status["scope"], "key");
        assert_eq!(status["datasource_total"], 0);
        assert_eq!(status["tool_denied"], 0);
        assert_eq!(status["reason"], "datasource_not_found");
        assert_eq!(status["datasources"], json!([]));
    }
    #[tokio::test]
    async fn status_reports_all_tools_disabled() {
        let (tools, _dir) = sqlite_tools().await;
        let mut table = platform_core::PolicyTable::new();
        for base in BASE_TOOLS {
            table.insert(
                "t1",
                "prod-pg",
                base,
                ToolPolicy {
                    enabled: false,
                    ..ToolPolicy::default()
                },
            );
        }
        let policies = PolicyStore::new();
        policies.replace(table);
        let tools = tools.with_policies(policies);

        let status = tools
            .status(&TenantContext::new("t1", Role::Viewer))
            .await
            .unwrap();
        assert_eq!(status["reason"], "all_tools_disabled");
        assert_eq!(status["tool_total"], 0);
        assert_eq!(status["tool_disabled"], BASE_TOOLS.len());
    }

    #[test]
    fn cursor_round_trips_and_rejects_mismatches() {
        let cursor = encode_cursor("prod-pg", "SELECT 1", 2);
        assert_eq!(
            decode_cursor(&cursor, "prod-pg", "SELECT 1", now_secs()).unwrap(),
            2
        );
        assert!(decode_cursor(&cursor, "other", "SELECT 1", now_secs()).is_err());
        assert!(decode_cursor(&cursor, "prod-pg", "SELECT 2", now_secs()).is_err());
        assert!(decode_cursor("zz", "prod-pg", "SELECT 1", now_secs()).is_err());
    }

    #[test]
    fn expired_cursor_is_rejected() {
        let payload = CursorPayload {
            v: 1,
            d: "prod-pg".into(),
            q: sql_digest("SELECT 1"),
            o: 2,
            e: 1,
        };
        let raw = to_hex(&serde_json::to_vec(&payload).unwrap());
        let err = decode_cursor(&raw, "prod-pg", "SELECT 1", now_secs()).unwrap_err();
        assert!(err.to_string().contains("cursor expired"), "{err}");
    }

    #[test]
    fn cursor_capable_only_accepts_top_level_selects() {
        assert!(cursor_capable(DatabaseType::Sqlite, "SELECT 1"));
        assert!(cursor_capable(
            DatabaseType::Sqlite,
            "WITH x AS (SELECT 1) SELECT * FROM x"
        ));
        assert!(!cursor_capable(DatabaseType::Sqlite, "SHOW TABLES"));
        assert!(!cursor_capable(DatabaseType::Sqlite, "EXPLAIN SELECT 1"));
    }

    /// §19.1.1 reverse case: without the OFFSET wrapper the second page repeats
    /// rows 1-2 instead of returning 3-4.
    #[tokio::test]
    async fn execute_query_pages_with_next_cursor() {
        let (tools, _dir) = sqlite_tools().await;
        let ctx = TenantContext::new("t1", Role::Viewer);
        let sql =
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 5) \
                   SELECT n FROM seq ORDER BY n";

        let first = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": sql, "limit": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(first["row_count"], json!(2));
        assert_eq!(first["truncated"], json!(true));
        assert_eq!(first["rows"], json!([[1], [2]]));
        let cursor = first["next_cursor"]
            .as_str()
            .expect("first next_cursor")
            .to_string();

        let second = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": sql, "limit": 2, "cursor": cursor }),
            )
            .await
            .unwrap();
        assert_eq!(second["rows"], json!([[3], [4]]));
        let cursor = second["next_cursor"]
            .as_str()
            .expect("second next_cursor")
            .to_string();

        let third = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": sql, "limit": 2, "cursor": cursor }),
            )
            .await
            .unwrap();
        assert_eq!(third["rows"], json!([[5]]));
        assert_eq!(third["truncated"], json!(false));
        assert!(third.get("next_cursor").is_none());
    }

    #[tokio::test]
    async fn max_bytes_over_policy_is_rejected() {
        let (tools, _dir) = sqlite_tools().await;
        let ctx = TenantContext::new("t1", Role::Viewer);
        let err = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": "SELECT 1", "max_bytes": 6 * 1024 * 1024 }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::BadRequest(_)));
        assert!(err.to_string().contains("max_bytes_exceeds_limit"), "{err}");
    }

    #[tokio::test]
    async fn max_bytes_below_the_floor_is_rejected() {
        let (tools, _dir) = sqlite_tools().await;
        let ctx = TenantContext::new("t1", Role::Viewer);
        let err = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": "SELECT 1", "max_bytes": 1 }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::BadRequest(_)));
        assert!(err.to_string().contains("at least 1024"), "{err}");
    }

    #[tokio::test]
    async fn execute_query_reports_row_limit_truncation() {
        let (tools, _dir) = sqlite_tools().await;
        let ctx = TenantContext::new("t1", Role::Viewer);
        let sql =
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 5) \
                   SELECT n FROM seq ORDER BY n";
        let value = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": sql, "limit": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(value["truncated"], json!(true));
        assert_eq!(value["truncation_reason"], json!("row_limit"));
        assert!(value["next_cursor"].is_string());
        assert!(value["effective_max_bytes"].as_u64().unwrap() >= 1024);
        assert!(value["response_bytes"].as_u64().unwrap() > 0);
    }

    #[tokio::test]
    async fn execute_query_reports_zero_row_byte_budget() {
        let (tools, _dir) = sqlite_tools().await;
        let ctx = TenantContext::new("t1", Role::Viewer);
        let value = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": "SELECT hex(randomblob(2000))", "max_bytes": 1024 }),
            )
            .await
            .unwrap();
        assert_eq!(value["truncated"], json!(true));
        assert_eq!(value["truncation_reason"], json!("byte_budget"));
        assert_eq!(value["next_cursor"], Value::Null);
        assert_eq!(value["no_cursor_reason"], json!("byte_budget_zero_rows"));
        assert!(value["largest_row_bytes"].as_u64().unwrap() > 1024);
    }

    #[tokio::test]
    async fn response_bytes_excludes_itself() {
        let (tools, _dir) = sqlite_tools().await;
        let ctx = TenantContext::new("t1", Role::Viewer);
        let value = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": "SELECT 1", "max_bytes": 1024 }),
            )
            .await
            .unwrap();
        let mut copy = value.clone();
        copy.as_object_mut().unwrap().remove("response_bytes");
        let expected = serde_json::to_string(&copy).unwrap().len() as u64;
        assert_eq!(value["response_bytes"], json!(expected));
        assert_eq!(value["effective_max_bytes"], json!(1024));
    }

    #[tokio::test]
    async fn search_schema_page_tool_pages_and_dedups() {
        let (tools, dir) = sqlite_tools().await;
        let path = dir.path().join("tools.db");
        let pool = sqlx::SqlitePool::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        sqlx::query("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER)")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = TenantContext::new("t1", Role::Viewer);
        let first = tools
            .call(
                &ctx,
                "prod-pg_search_schema_page",
                &json!({ "keyword": "user", "limit": 1 }),
            )
            .await
            .unwrap();
        assert_eq!(first["matches"].as_array().unwrap().len(), 1);
        assert_eq!(first["truncated"], json!(true));
        let cursor = first["next_cursor"].as_str().unwrap().to_string();

        let second = tools
            .call(
                &ctx,
                "prod-pg_search_schema_page",
                &json!({ "keyword": "user", "limit": 1, "cursor": cursor }),
            )
            .await
            .unwrap();
        assert_eq!(second["matches"].as_array().unwrap().len(), 1);
        assert_eq!(second["truncated"], json!(false));
        assert_eq!(second["next_cursor"], Value::Null);

        let all = tools
            .call(&ctx, "prod-pg_search_schema", &json!({ "keyword": "user" }))
            .await
            .unwrap();
        assert_eq!(all.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn cursor_is_bound_to_the_original_sql() {
        let (tools, _dir) = sqlite_tools().await;
        let ctx = TenantContext::new("t1", Role::Viewer);
        let sql = "SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3";
        let first = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": sql, "limit": 2 }),
            )
            .await
            .unwrap();
        let cursor = first["next_cursor"].as_str().unwrap().to_string();

        let err = tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": "SELECT 1", "limit": 2, "cursor": cursor }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::BadRequest(_)));
        assert!(err.to_string().contains("cursor does not match"), "{err}");
    }

    /// §19.1.1 #6: the cursor mismatch message is shared with the paginated
    /// search tool, so it must not claim the request was SQL.
    #[tokio::test]
    async fn search_schema_page_cursor_is_bound_to_the_keyword() {
        let (tools, dir) = sqlite_tools().await;
        let pool =
            sqlx::SqlitePool::connect(&format!("sqlite:{}", dir.path().join("tools.db").display()))
                .await
                .unwrap();
        sqlx::query("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER)")
            .execute(&pool)
            .await
            .unwrap();
        let ctx = TenantContext::new("t1", Role::Viewer);
        let first = tools
            .call(
                &ctx,
                "prod-pg_search_schema_page",
                &json!({ "keyword": "user", "limit": 1 }),
            )
            .await
            .unwrap();
        let cursor = first["next_cursor"].as_str().unwrap().to_string();

        let err = tools
            .call(
                &ctx,
                "prod-pg_search_schema_page",
                &json!({ "keyword": "orders", "limit": 1, "cursor": cursor }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::BadRequest(_)));
        assert!(
            err.to_string().contains("cursor does not match the query"),
            "{err}"
        );
        assert!(!err.to_string().contains("sql"), "{err}");
    }

    /// §18.1: another tenant's data source is invisible (list) and absent (call).
    #[tokio::test]
    async fn another_tenants_datasource_is_invisible_and_absent() {
        let (tools, _dir) = sqlite_tools().await;
        let intruder = TenantContext::new("t2", Role::Admin);

        // Even an admin of t2 sees nothing of t1's sources.
        assert!(tools.list(&intruder).is_empty());
        let err = tools
            .call(&intruder, "prod-pg_list_tables", &json!({}))
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::DataSourceNotFound(_)));
        assert_eq!(err.http_status(), 404);

        // The owner still sees and reaches it.
        let owner = TenantContext::new("t1", Role::Viewer);
        assert_eq!(tools.list(&owner).len(), BASE_TOOLS.len());
        assert!(
            tools
                .call(&owner, "prod-pg_list_tables", &json!({}))
                .await
                .is_ok(),
            "the tenant boundary must not block the owner"
        );
    }

    /// A dispatcher whose only policy is the one passed in. The registry is
    /// empty on purpose: the policy gate runs *before* any registry lookup, so
    /// these tests need no database.
    fn policy_store(tenant: &str, datasource: &str, tool: &str, policy: ToolPolicy) -> PolicyStore {
        let mut table = platform_core::PolicyTable::new();
        table.insert(tenant, datasource, tool, policy);
        let store = PolicyStore::new();
        store.replace(table);
        store
    }

    fn with_policy(
        tenant: &str,
        datasource: &str,
        tool: &str,
        policy: ToolPolicy,
    ) -> DatabaseTools {
        DatabaseTools::new(Arc::new(DataSourceRegistry::new()), Limits::default())
            .with_policies(policy_store(tenant, datasource, tool, policy))
    }

    #[tokio::test]
    async fn disabled_tool_call_is_reported_as_not_found() {
        let (tools, _dir) = sqlite_tools().await;
        let tools = tools.with_policies(policy_store(
            "t1",
            "prod-pg",
            "execute_query",
            ToolPolicy {
                enabled: false,
                ..ToolPolicy::default()
            },
        ));
        let ctx = TenantContext::new("t1", Role::Viewer);
        let err = tools
            .call(&ctx, "prod-pg_execute_query", &json!({ "sql": "SELECT 1" }))
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::ToolNotFound(_)));
        assert_eq!(err.http_status(), 404);
    }

    #[tokio::test]
    async fn confirm_required_tool_needs_the_flag() {
        let (tools, _dir) = sqlite_tools().await;
        let tools = tools.with_policies(policy_store(
            "t1",
            "prod-pg",
            "execute_query",
            ToolPolicy {
                confirm_required: true,
                ..ToolPolicy::default()
            },
        ));
        let ctx = TenantContext::new("t1", Role::Viewer);

        let err = tools
            .call(&ctx, "prod-pg_execute_query", &json!({ "sql": "SELECT 1" }))
            .await
            .unwrap_err();
        assert!(matches!(&err, PlatformError::ConfirmationRequired(_)));
        assert_eq!(err.http_status(), 409);

        // With the flag the gate opens and the read-only query actually runs,
        // proving the policy no longer blocks the call.
        assert!(tools
            .call(
                &ctx,
                "prod-pg_execute_query",
                &json!({ "sql": "SELECT 1", "confirm": true }),
            )
            .await
            .is_ok());
    }

    #[test]
    fn policy_caps_the_row_limit() {
        let tools = with_policy(
            "t1",
            "prod-pg",
            "execute_query",
            ToolPolicy {
                max_rows: Some(25),
                ..ToolPolicy::default()
            },
        );
        let policy = tools.policies.resolve("t1", "prod-pg", "execute_query");

        // No explicit limit: the policy cap applies, not the global 1000.
        assert_eq!(tools.row_limit(&json!({}), &policy), 25);
        // A larger explicit limit is clamped down to the cap.
        assert_eq!(tools.row_limit(&json!({ "limit": 5000 }), &policy), 25);
        // A smaller one is honoured.
        assert_eq!(tools.row_limit(&json!({ "limit": 5 }), &policy), 5);
    }

    #[test]
    fn a_zero_row_policy_does_not_panic() {
        let tools = with_policy(
            "t1",
            "prod-pg",
            "list_tables",
            ToolPolicy {
                max_rows: Some(0),
                ..ToolPolicy::default()
            },
        );
        let policy = tools.policies.resolve("t1", "prod-pg", "list_tables");
        assert_eq!(tools.row_limit(&json!({}), &policy), 1);
    }

    #[test]
    fn every_tool_schema_accepts_a_confirm_flag() {
        for base in BASE_TOOLS {
            let schema = schema_for(base);
            assert_eq!(
                schema["properties"]["confirm"]["type"],
                json!("boolean"),
                "`{base}` must accept a confirm flag for §10"
            );
        }
    }

    #[test]
    fn every_tool_declares_an_output_schema_type() {
        for base in BASE_TOOLS {
            let schema = output_schema_for(base).expect("a declared output schema");
            let declared = schema["type"].as_str().expect("top-level type");
            let expected = match base {
                "list_schemas" | "list_tables" | "search_schema" => "array",
                _ => "object",
            };
            assert_eq!(declared, expected, "`{base}` top-level type");
        }
    }

    /// §11: a `tool` grant denies the call through the shared rule, even for a
    /// caller that reaches `DatabaseTools` directly.
    #[tokio::test]
    async fn a_tool_grant_denies_the_direct_call() {
        let mut table = platform_core::GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            platform_core::Grant::new(platform_core::GrantKind::Tool, "execute_query", false),
        );
        let grants = GrantStore::new();
        grants.replace(table);

        let (tools, _dir) = sqlite_tools().await;
        let tools = tools.with_grants(grants);
        let ctx = TenantContext::new("t1", Role::Viewer);

        let err = tools
            .call(&ctx, "prod-pg_execute_query", &json!({ "sql": "SELECT 1" }))
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 403);

        // A neighbouring tool is unaffected — it gets past both the tenant
        // boundary and the grant gate and actually runs.
        assert!(tools
            .call(&ctx, "prod-pg_list_tables", &json!({}))
            .await
            .is_ok());
    }

    /// §47.1: names that only needed quoting used to be rejected as "invalid".
    #[test]
    fn metadata_tables_accept_any_non_empty_name() {
        let args = json!({
            "tables": ["images-keyword", "system-goto page path", "函数说明", "a`b", "a\"b"]
        });
        let tables = metadata_tables(&args).unwrap();
        assert_eq!(tables.len(), 5);
        assert!(metadata_tables(&json!({ "tables": [""] })).is_err());
    }

    #[test]
    fn sample_tables_arg_accepts_any_non_empty_name() {
        let args = json!({ "tables": ["images-keyword", "函数说明"] });
        assert_eq!(sample_tables_arg(&args).unwrap().len(), 2);
        assert!(sample_tables_arg(&json!({ "tables": [""] })).is_err());
        assert!(sample_tables_arg(&json!({ "tables": ["a", "a"] })).is_err());
    }
}
