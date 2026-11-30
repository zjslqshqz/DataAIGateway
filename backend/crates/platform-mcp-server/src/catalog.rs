//! MCP resources and prompts built from the live data dictionary
//! (interfaces v2 §12 / §12.1).
//!
//! The public API is frozen in `docs/interfaces.md` §12.1. `platform-gateway`
//! serves the MCP protocol (`resources/*`, `prompts/*`) and `platform-admin`
//! exposes the REST mirror; both delegate the **content** to [`McpCatalog`] so
//! the data-dictionary knowledge stays in one place.
//!
//! Authorization reuses the one shared rule (§11, [`GrantStore`]) — nothing here
//! adds new words to the grant vocabulary.

use std::sync::Arc;

use platform_core::{
    DatabaseType, DocsCatalog, GrantKind, GrantStore, Permission, PlatformError, TableSchema,
    TenantContext,
};
use platform_datasource::DataSourceRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// MIME type of the JSON data-dictionary resources (`schemas`, `tables`).
pub const MIME_JSON: &str = "application/json";
/// MIME type of the rendered DDL resource.
pub const MIME_SQL: &str = "application/sql";
/// MIME type of a published table document (§54.7).
pub const MIME_MARKDOWN: &str = "text/markdown";

/// Prompt name for the table-analysis template.
pub const ANALYZE_TABLE: &str = "analyze_table";
/// Prompt name for the query-explanation template.
pub const EXPLAIN_QUERY: &str = "explain_query";

/// One materialised resource (or, when `uri` carries RFC 6570 placeholders, one
/// resource template).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceSpec {
    /// `db://<datasource_id>/...`.
    pub uri: String,
    /// Display name, containing the data source it belongs to.
    pub name: String,
    pub description: String,
    /// `application/json` | `application/sql`.
    pub mime_type: String,
}

/// One argument a prompt template accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptArgument {
    pub name: String,
    pub description: String,
    pub required: bool,
}

/// One prompt template advertised to clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptSpec {
    pub name: String,
    pub description: String,
    pub arguments: Vec<PromptArgument>,
}

/// The body of a resource, ready to be returned by `resources/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceBody {
    pub uri: String,
    pub mime_type: String,
    pub text: String,
}

/// One message of a rendered prompt. `role` is `user` or `assistant`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptMessageBody {
    pub role: String,
    pub text: String,
}

/// The rendered result of a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptBody {
    pub description: String,
    pub messages: Vec<PromptMessageBody>,
}

/// Content builder for the `resources/*` and `prompts/*` MCP methods.
///
/// Cheap to clone (shares the registry and the grant snapshot).
#[derive(Clone)]
pub struct McpCatalog {
    registry: Arc<DataSourceRegistry>,
    grants: GrantStore,
    docs: Option<Arc<dyn DocsCatalog>>,
}

impl McpCatalog {
    pub fn new(registry: Arc<DataSourceRegistry>, grants: GrantStore) -> Self {
        Self {
            registry,
            grants,
            docs: None,
        }
    }

    /// §54.7: attach the published-document store. Without it, docs resources are
    /// neither listed nor readable.
    pub fn with_docs(mut self, docs: Arc<dyn DocsCatalog>) -> Self {
        self.docs = Some(docs);
        self
    }

    /// Whether `ctx` may see resources of `datasource_id`: the `datasource` layer
    /// scopes the source, the `operation` layer requires `datasource:read`.
    fn visible(&self, ctx: &TenantContext, datasource_id: &str) -> bool {
        // §18.1: tenant ownership gates visibility before any grant does.
        self.registry
            .get_for_tenant(&ctx.tenant_id, datasource_id)
            .is_some()
            && self
                .grants
                .authorize(ctx, GrantKind::Datasource, datasource_id)
            && self
                .grants
                .authorize_operation(ctx, Permission::DatasourceRead)
    }

    /// Visible data-source ids, deterministic (sorted) order.
    fn visible_ids(&self, ctx: &TenantContext) -> Vec<String> {
        let mut ids = self.registry.ids();
        ids.sort();
        ids.retain(|id| self.visible(ctx, id));
        ids
    }

    /// The materialised resources visible to `ctx`: `schemas` and `tables` for
    /// every visible data source, plus `docs` when a document store is attached
    /// (§54.7).
    pub fn list_resources(&self, ctx: &TenantContext) -> Vec<ResourceSpec> {
        let mut out = Vec::new();
        for id in self.visible_ids(ctx) {
            out.push(ResourceSpec {
                uri: format!("db://{id}/schemas"),
                name: format!("{id}/schemas"),
                description: format!("Schemas exposed by data source `{id}`."),
                mime_type: MIME_JSON.into(),
            });
            out.push(ResourceSpec {
                uri: format!("db://{id}/tables"),
                name: format!("{id}/tables"),
                description: format!("Tables and views in data source `{id}`."),
                mime_type: MIME_JSON.into(),
            });
            if self.docs.is_some() {
                out.push(ResourceSpec {
                    uri: format!("db://{id}/docs"),
                    name: format!("{id}/docs"),
                    description: format!("Published documentation for data source `{id}`."),
                    mime_type: MIME_JSON.into(),
                });
            }
        }
        out
    }

    /// The resource templates visible to `ctx`: per-table DDL, plus per-table
    /// documentation when a document store is attached (§54.7).
    pub fn list_templates(&self, ctx: &TenantContext) -> Vec<ResourceSpec> {
        let mut out = Vec::new();
        for id in self.visible_ids(ctx) {
            out.push(ResourceSpec {
                uri: format!("db://{id}/table/{{schema}}/{{table}}/ddl"),
                name: format!("{id}/table/ddl"),
                description: format!("`CREATE TABLE` sketch for a table in data source `{id}`."),
                mime_type: MIME_SQL.into(),
            });
            if self.docs.is_some() {
                out.push(ResourceSpec {
                    uri: format!("db://{id}/table/{{schema}}/{{table}}/doc"),
                    name: format!("{id}/table/doc"),
                    description: format!(
                        "Published documentation for a table in data source `{id}`."
                    ),
                    mime_type: MIME_MARKDOWN.into(),
                });
            }
        }
        out
    }

    /// Read one resource by URI.
    ///
    /// Errors: a malformed URI or an unknown data source is a `404`; a resource
    /// the caller is not authorized for is a `403`.
    pub async fn read(
        &self,
        ctx: &TenantContext,
        uri: &str,
    ) -> Result<ResourceBody, PlatformError> {
        let target = parse_uri(uri)?;
        let datasource_id = target.datasource_id();
        // §18.1: another tenant's source reads as absent (404), a denied grant as 403.
        let handle = self
            .registry
            .get_for_tenant(&ctx.tenant_id, datasource_id)
            .ok_or_else(|| PlatformError::DataSourceNotFound(datasource_id.to_string()))?;
        if !self.visible(ctx, datasource_id) {
            return Err(PlatformError::Forbidden);
        }
        let adapter = handle.adapter();

        match target {
            ResourceUri::Schemas(_) => {
                let schemas = adapter.list_schemas().await?;
                Ok(ResourceBody {
                    uri: uri.to_string(),
                    mime_type: MIME_JSON.into(),
                    text: json!({ "schemas": schemas }).to_string(),
                })
            }
            ResourceUri::Tables(_) => {
                let tables = adapter.list_tables(None).await?;
                let text = serde_json::to_string(&tables)
                    .map_err(|e| PlatformError::Internal(e.to_string()))?;
                Ok(ResourceBody {
                    uri: uri.to_string(),
                    mime_type: MIME_JSON.into(),
                    text,
                })
            }
            ResourceUri::Ddl { schema, table, .. } => {
                let described = adapter.describe_table(Some(schema), table).await?;
                Ok(ResourceBody {
                    uri: uri.to_string(),
                    mime_type: MIME_SQL.into(),
                    text: render_ddl(handle.db_type(), &described),
                })
            }
            ResourceUri::Docs(_) => {
                let docs = self
                    .docs
                    .as_ref()
                    .ok_or_else(|| not_found(uri))?
                    .published_docs(&ctx.tenant_id, datasource_id)
                    .await?
                    .ok_or_else(|| not_found(uri))?;
                let tables: Vec<Value> = docs
                    .tables
                    .iter()
                    .map(|table| {
                        json!({
                            "schema": table.schema,
                            "table": table.table,
                            "table_type": table.table_type,
                            "summary": table.summary,
                            "uri": table_doc_uri(datasource_id, &table.schema, &table.table),
                        })
                    })
                    .collect();
                Ok(ResourceBody {
                    uri: uri.to_string(),
                    mime_type: MIME_JSON.into(),
                    text: json!({
                        "revision_id": docs.revision_id,
                        "generated_at": docs.generated_at,
                        "stale": docs.stale,
                        "overview_md": docs.overview_md,
                        "tables": tables,
                    })
                    .to_string(),
                })
            }
            ResourceUri::TableDoc { schema, table, .. } => {
                let schema = normalize_schema(schema);
                let doc = self
                    .docs
                    .as_ref()
                    .ok_or_else(|| not_found(uri))?
                    .published_table_doc(&ctx.tenant_id, datasource_id, &schema, table)
                    .await?
                    .ok_or_else(|| not_found(uri))?;
                Ok(ResourceBody {
                    uri: uri.to_string(),
                    mime_type: MIME_MARKDOWN.into(),
                    text: doc.content_md,
                })
            }
        }
    }

    /// The prompt templates this server offers. Prompts are global — they do not
    /// vary by data source.
    pub fn list_prompts(&self) -> Vec<PromptSpec> {
        vec![
            PromptSpec {
                name: ANALYZE_TABLE.into(),
                description: "Analyse a table: its purpose, key columns and useful queries.".into(),
                arguments: vec![
                    PromptArgument {
                        name: "datasource_id".into(),
                        description: "Data source the table lives in.".into(),
                        required: true,
                    },
                    PromptArgument {
                        name: "schema".into(),
                        description: "Schema of the table (optional).".into(),
                        required: false,
                    },
                    PromptArgument {
                        name: "table".into(),
                        description: "Table to analyse.".into(),
                        required: true,
                    },
                ],
            },
            PromptSpec {
                name: EXPLAIN_QUERY.into(),
                description: "Explain a read-only SQL query and its result shape.".into(),
                arguments: vec![
                    PromptArgument {
                        name: "datasource_id".into(),
                        description: "Data source the query targets.".into(),
                        required: true,
                    },
                    PromptArgument {
                        name: "sql".into(),
                        description: "The read-only SQL to explain.".into(),
                        required: true,
                    },
                ],
            },
        ]
    }

    /// Render one prompt.
    ///
    /// Authorization (§12.1): the `tool:call` operation grant gates prompts, and
    /// — because rendering reads a specific source's schema — the `datasource`
    /// layer is enforced too, for the source named by `datasource_id`.
    ///
    /// Errors: an unknown prompt name or data source is a `404`; a denied caller
    /// is a `403`; a missing required argument is a `400`.
    pub async fn render_prompt(
        &self,
        ctx: &TenantContext,
        name: &str,
        args: &Value,
    ) -> Result<PromptBody, PlatformError> {
        if !self.grants.authorize_operation(ctx, Permission::ToolCall) {
            return Err(PlatformError::Forbidden);
        }
        // Validate the name before touching arguments, so an unknown prompt is a
        // 404 rather than a 400.
        if name != ANALYZE_TABLE && name != EXPLAIN_QUERY {
            return Err(PlatformError::ToolNotFound(name.to_string()));
        }
        // Both templates require `datasource_id`; a missing one is a 400.
        let datasource_id = req_arg(args, "datasource_id")?;
        // §18.1 first: another tenant's source is a 404, not a 403.
        if self
            .registry
            .get_for_tenant(&ctx.tenant_id, &datasource_id)
            .is_none()
        {
            return Err(PlatformError::DataSourceNotFound(datasource_id));
        }
        // Second layer: a caller scoped away from this source must not read its
        // schema through a prompt (§12.1).
        if !self
            .grants
            .authorize(ctx, GrantKind::Datasource, &datasource_id)
        {
            return Err(PlatformError::Forbidden);
        }
        match name {
            ANALYZE_TABLE => self.render_analyze_table(&datasource_id, args).await,
            _ => self.render_explain_query(&datasource_id, args),
        }
    }

    async fn render_analyze_table(
        &self,
        datasource_id: &str,
        args: &Value,
    ) -> Result<PromptBody, PlatformError> {
        let table = req_arg(args, "table")?;
        let schema = opt_arg(args, "schema");

        // The rendered text must carry the real column list, so a missing data
        // source is a 404 rather than a generic instruction.
        let handle = self
            .registry
            .get(datasource_id)
            .ok_or_else(|| PlatformError::DataSourceNotFound(datasource_id.to_string()))?;
        let described = handle
            .adapter()
            .describe_table(schema.as_deref(), &table)
            .await?;
        let qualified = qualify(&described);

        let mut columns = String::new();
        for column in &described.columns {
            columns.push_str("- ");
            columns.push_str(&column.name);
            columns.push(' ');
            columns.push_str(&column.data_type);
            if !column.nullable {
                columns.push_str(" NOT NULL");
            }
            if column.primary_key {
                columns.push_str(" PRIMARY KEY");
            }
            if let Some(default) = &column.default {
                columns.push_str(&format!(" DEFAULT {default}"));
            }
            columns.push('\n');
        }

        let text = format!(
            "Analyse the table `{qualified}` from data source `{datasource_id}`.\n\n\
             Columns:\n{columns}\n\
             Explain what the table likely stores, the meaning of its key columns and any \
             data-quality considerations, then suggest two or three useful read-only queries. \
             Use the `{datasource_id}_list_tables` / `{datasource_id}_describe_table` tools when \
             you need more context."
        );
        Ok(PromptBody {
            description: format!("Analyse table `{qualified}`."),
            messages: vec![PromptMessageBody {
                role: "user".into(),
                text,
            }],
        })
    }

    fn render_explain_query(
        &self,
        datasource_id: &str,
        args: &Value,
    ) -> Result<PromptBody, PlatformError> {
        let sql = req_arg(args, "sql")?;
        if !self.registry.contains(datasource_id) {
            return Err(PlatformError::DataSourceNotFound(datasource_id.to_string()));
        }

        let text = format!(
            "Explain the following read-only SQL query for data source `{datasource_id}`.\n\n\
             ```sql\n{sql}\n```\n\n\
             Describe what it returns, walk through each clause, and flag correctness or \
             performance concerns. Do not modify the query."
        );
        Ok(PromptBody {
            description: "Explain a read-only SQL query.".into(),
            messages: vec![PromptMessageBody {
                role: "user".into(),
                text,
            }],
        })
    }
}

/// A parsed `db://` resource URI.
#[derive(Debug)]
enum ResourceUri<'a> {
    Schemas(&'a str),
    Tables(&'a str),
    Ddl {
        datasource: &'a str,
        schema: &'a str,
        table: &'a str,
    },
    Docs(&'a str),
    TableDoc {
        datasource: &'a str,
        schema: &'a str,
        table: &'a str,
    },
}

impl<'a> ResourceUri<'a> {
    fn datasource_id(&self) -> &'a str {
        match self {
            ResourceUri::Schemas(id) | ResourceUri::Tables(id) | ResourceUri::Docs(id) => id,
            ResourceUri::Ddl { datasource, .. } | ResourceUri::TableDoc { datasource, .. } => {
                datasource
            }
        }
    }
}

/// Parse `db://<ds>/schemas`, `db://<ds>/tables`, `db://<ds>/docs`,
/// `db://<ds>/table/<schema>/<table>/ddl` or
/// `db://<ds>/table/<schema>/<table>/doc`. A malformed URI is a `404` (§12.1).
fn parse_uri(uri: &str) -> Result<ResourceUri<'_>, PlatformError> {
    let rest = uri.strip_prefix("db://").ok_or_else(|| not_found(uri))?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        [ds, "schemas"] if !ds.is_empty() => Ok(ResourceUri::Schemas(ds)),
        [ds, "tables"] if !ds.is_empty() => Ok(ResourceUri::Tables(ds)),
        [ds, "docs"] if !ds.is_empty() => Ok(ResourceUri::Docs(ds)),
        [ds, "table", schema, table, "ddl"]
            if !ds.is_empty() && !schema.is_empty() && !table.is_empty() =>
        {
            Ok(ResourceUri::Ddl {
                datasource: ds,
                schema,
                table,
            })
        }
        [ds, "table", schema, table, "doc"]
            if !ds.is_empty() && !schema.is_empty() && !table.is_empty() =>
        {
            Ok(ResourceUri::TableDoc {
                datasource: ds,
                schema,
                table,
            })
        }
        _ => Err(not_found(uri)),
    }
}

/// `_` is the URI spelling of an empty schema (§54.7).
fn normalize_schema(schema: &str) -> String {
    if schema == "_" {
        String::new()
    } else {
        schema.to_string()
    }
}

fn table_doc_uri(datasource_id: &str, schema: &str, table: &str) -> String {
    let schema = if schema.is_empty() { "_" } else { schema };
    format!("db://{datasource_id}/table/{schema}/{table}/doc")
}

/// An unknown resource URI / prompt is reported as not-found (`404`).
fn not_found(what: &str) -> PlatformError {
    PlatformError::ToolNotFound(what.to_string())
}

fn qualify(table: &TableSchema) -> String {
    match &table.schema {
        Some(schema) if !schema.is_empty() => format!("{schema}.{}", table.name),
        _ => table.name.clone(),
    }
}

/// Quote an identifier for the target dialect.
fn quote(db: DatabaseType, ident: &str) -> String {
    match db {
        DatabaseType::Mysql => format!("`{}`", ident.replace('`', "``")),
        _ => format!("\"{}\"", ident.replace('"', "\"\"")),
    }
}

/// Render a `CREATE TABLE` sketch (columns + primary key) from a described
/// table. Indexes are appended as SQL comments — this is a sketch, not a
/// migration.
fn render_ddl(db: DatabaseType, table: &TableSchema) -> String {
    let name = match &table.schema {
        Some(schema) if !schema.is_empty() => {
            format!("{}.{}", quote(db, schema), quote(db, &table.name))
        }
        _ => quote(db, &table.name),
    };

    let mut lines: Vec<String> = table
        .columns
        .iter()
        .map(|column| {
            let mut line = format!("    {} {}", quote(db, &column.name), column.data_type);
            if !column.nullable {
                line.push_str(" NOT NULL");
            }
            if let Some(default) = &column.default {
                line.push_str(&format!(" DEFAULT {default}"));
            }
            line
        })
        .collect();

    let primary: Vec<String> = table
        .columns
        .iter()
        .filter(|column| column.primary_key)
        .map(|column| quote(db, &column.name))
        .collect();
    if !primary.is_empty() {
        lines.push(format!("    PRIMARY KEY ({})", primary.join(", ")));
    }

    let mut ddl = format!("CREATE TABLE {name} (\n{}\n);", lines.join(",\n"));
    for index in &table.indexes {
        let columns = index
            .columns
            .iter()
            .map(|column| quote(db, column))
            .collect::<Vec<_>>()
            .join(", ");
        let unique = if index.unique { "UNIQUE " } else { "" };
        ddl.push_str(&format!(
            "\n-- CREATE {unique}INDEX {} ON {name} ({columns});",
            quote(db, &index.name)
        ));
    }
    ddl
}

/// A required string argument; missing or empty is a `400`.
fn req_arg(args: &Value, key: &str) -> Result<String, PlatformError> {
    opt_arg(args, key)
        .ok_or_else(|| PlatformError::BadRequest(format!("missing required argument `{key}`")))
}

/// An optional string argument; missing or empty yields `None`.
fn opt_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;
    use platform_datasource::{DataSourceRegistry, DataSourceSpec, EnvResolver};
    use serde_json::json;

    /// A registry holding one SQLite data source named `local`, so the catalog
    /// exercises the real adapter path without a server.
    async fn catalog_with_sqlite() -> (McpCatalog, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.db");
        let path_str = path.to_string_lossy().to_string();
        {
            let opts = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&path_str)
                .create_if_missing(true);
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .connect_with(opts)
                .await
                .unwrap();
            sqlx::query(
                "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, age INTEGER)",
            )
            .execute(&pool)
            .await
            .unwrap();
        }

        let mut spec = DataSourceSpec::new(
            "local",
            "t1",
            DatabaseType::Sqlite,
            platform_datasource::CredentialRef::Env {
                var: "UNUSED".into(),
            },
        );
        spec.database = Some(path_str);
        spec.readonly = false;

        let registry = Arc::new(DataSourceRegistry::new());
        registry
            .register_from_spec(&spec, &EnvResolver)
            .await
            .unwrap();
        (McpCatalog::new(registry, GrantStore::new()), dir)
    }

    /// §18.1: another tenant's resources are invisible, unreadable and
    /// unrenderable — even for that tenant's admin.
    #[tokio::test]
    async fn another_tenants_resources_are_invisible_and_unreadable() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let intruder = TenantContext::new("t2", Role::Admin);

        assert!(catalog.list_resources(&intruder).is_empty());
        assert!(catalog.list_templates(&intruder).is_empty());

        let err = catalog
            .read(&intruder, "db://local/tables")
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::DataSourceNotFound(_)));
        assert_eq!(err.http_status(), 404);

        let err = catalog
            .render_prompt(
                &intruder,
                "analyze_table",
                &json!({ "datasource_id": "local", "table": "users" }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::DataSourceNotFound(_)));
    }

    #[test]
    fn parses_the_three_uri_shapes() {
        assert!(matches!(
            parse_uri("db://prod-pg/schemas"),
            Ok(ResourceUri::Schemas("prod-pg"))
        ));
        assert!(matches!(
            parse_uri("db://prod-pg/tables"),
            Ok(ResourceUri::Tables("prod-pg"))
        ));
        assert!(matches!(
            parse_uri("db://prod-pg/table/public/users/ddl"),
            Ok(ResourceUri::Ddl {
                datasource: "prod-pg",
                schema: "public",
                table: "users"
            })
        ));

        for bad in [
            "",
            "prod-pg/schemas",
            "db://prod-pg",
            "db:///schemas",
            "db://prod-pg/table/public/users",
            "db://prod-pg/table//users/ddl",
        ] {
            let err = parse_uri(bad).unwrap_err();
            assert_eq!(err.http_status(), 404, "`{bad}` must be a 404");
        }
    }

    #[tokio::test]
    async fn lists_two_resources_and_one_template_per_visible_source() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let ctx = TenantContext::new("t1", Role::Viewer);

        let resources: Vec<String> = catalog
            .list_resources(&ctx)
            .into_iter()
            .map(|r| r.uri)
            .collect();
        assert_eq!(resources, vec!["db://local/schemas", "db://local/tables"]);

        let templates = catalog.list_templates(&ctx);
        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0].uri, "db://local/table/{schema}/{table}/ddl");
        assert_eq!(templates[0].mime_type, MIME_SQL);
    }

    #[tokio::test]
    async fn reads_schemas_tables_and_ddl() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let ctx = TenantContext::new("t1", Role::Viewer);

        let schemas = catalog.read(&ctx, "db://local/schemas").await.unwrap();
        assert_eq!(schemas.mime_type, MIME_JSON);
        assert!(schemas.text.contains("main"), "schemas: {}", schemas.text);

        let tables = catalog.read(&ctx, "db://local/tables").await.unwrap();
        assert!(tables.text.contains("users"), "tables: {}", tables.text);

        let ddl = catalog
            .read(&ctx, "db://local/table/main/users/ddl")
            .await
            .unwrap();
        assert_eq!(ddl.mime_type, MIME_SQL);
        assert!(ddl.text.contains("CREATE TABLE"), "ddl: {}", ddl.text);
        assert!(ddl.text.contains("users"));
        assert!(ddl.text.contains("PRIMARY KEY"), "ddl: {}", ddl.text);
    }

    #[tokio::test]
    async fn read_errors_map_to_404_and_403() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let ctx = TenantContext::new("t1", Role::Viewer);

        // Unknown data source.
        let err = catalog.read(&ctx, "db://ghost/schemas").await.unwrap_err();
        assert_eq!(err.http_status(), 404);
        // Malformed URI.
        let err = catalog.read(&ctx, "not-a-db-uri").await.unwrap_err();
        assert_eq!(err.http_status(), 404);

        // A data-source grant denies the resource.
        let mut table = platform_core::GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            platform_core::Grant::new(platform_core::GrantKind::Datasource, "local", false),
        );
        let grants = GrantStore::new();
        grants.replace(table);
        let denied = McpCatalog::new(catalog.registry.clone(), grants);

        assert!(denied.list_resources(&ctx).is_empty());
        let err = denied.read(&ctx, "db://local/schemas").await.unwrap_err();
        assert_eq!(err.http_status(), 403);
    }

    #[tokio::test]
    async fn datasource_read_operation_denial_hides_resources() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let mut table = platform_core::GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            platform_core::Grant::new(
                platform_core::GrantKind::Operation,
                "datasource:read",
                false,
            ),
        );
        let grants = GrantStore::new();
        grants.replace(table);
        let scoped = McpCatalog::new(catalog.registry.clone(), grants);
        let ctx = TenantContext::new("t1", Role::Viewer);

        assert!(scoped.list_resources(&ctx).is_empty());
        let err = scoped.read(&ctx, "db://local/tables").await.unwrap_err();
        assert_eq!(err.http_status(), 403);
    }

    #[test]
    fn lists_the_two_prompts_with_their_arguments() {
        let catalog = McpCatalog::new(Arc::new(DataSourceRegistry::new()), GrantStore::new());
        let prompts = catalog.list_prompts();
        let names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec![ANALYZE_TABLE, EXPLAIN_QUERY]);

        let analyze = &prompts[0];
        let required: Vec<(&str, bool)> = analyze
            .arguments
            .iter()
            .map(|a| (a.name.as_str(), a.required))
            .collect();
        assert_eq!(
            required,
            vec![("datasource_id", true), ("schema", false), ("table", true)]
        );

        let explain = &prompts[1];
        assert_eq!(
            explain
                .arguments
                .iter()
                .map(|a| (a.name.as_str(), a.required))
                .collect::<Vec<_>>(),
            vec![("datasource_id", true), ("sql", true)]
        );
    }

    #[tokio::test]
    async fn renders_analyze_table_with_the_real_columns() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let ctx = TenantContext::new("t1", Role::Viewer);

        let body = catalog
            .render_prompt(
                &ctx,
                ANALYZE_TABLE,
                &json!({"datasource_id": "local", "table": "users"}),
            )
            .await
            .unwrap();
        assert_eq!(body.messages.len(), 1);
        assert_eq!(body.messages[0].role, "user");
        // The real context (column list) must be present.
        assert!(body.messages[0].text.contains("id"));
        assert!(body.messages[0].text.contains("name"));
        assert!(body.messages[0].text.contains("NOT NULL"));
    }

    #[tokio::test]
    async fn renders_explain_query_with_the_sql() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let ctx = TenantContext::new("t1", Role::Viewer);

        let body = catalog
            .render_prompt(
                &ctx,
                EXPLAIN_QUERY,
                &json!({"datasource_id": "local", "sql": "SELECT count(*) FROM users"}),
            )
            .await
            .unwrap();
        assert!(body.messages[0].text.contains("SELECT count(*) FROM users"));
    }

    #[tokio::test]
    async fn prompt_errors_map_to_403_400_and_404() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let ctx = TenantContext::new("t1", Role::Viewer);

        // Missing required argument → 400.
        let err = catalog
            .render_prompt(&ctx, ANALYZE_TABLE, &json!({"datasource_id": "local"}))
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 400);

        // Unknown prompt → 404.
        let err = catalog
            .render_prompt(&ctx, "nope", &json!({}))
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 404);

        // Unknown data source → 404.
        let err = catalog
            .render_prompt(
                &ctx,
                EXPLAIN_QUERY,
                &json!({"datasource_id": "ghost", "sql": "SELECT 1"}),
            )
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 404);

        // A tool:call operation grant denies rendering → 403.
        let mut table = platform_core::GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            platform_core::Grant::new(platform_core::GrantKind::Operation, "tool:call", false),
        );
        let grants = GrantStore::new();
        grants.replace(table);
        let denied = McpCatalog::new(catalog.registry.clone(), grants);
        let err = denied
            .render_prompt(
                &ctx,
                EXPLAIN_QUERY,
                &json!({"datasource_id": "local", "sql": "SELECT 1"}),
            )
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 403);
    }

    /// §12.1: prompts gate on `tool:call` **and** the data-source layer for the
    /// `datasource_id` they name — a scoped caller must not read a denied
    /// source's schema through a prompt.
    #[tokio::test]
    async fn a_datasource_grant_denies_prompt_rendering() {
        let (catalog, _dir) = catalog_with_sqlite().await;
        let mut table = platform_core::GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            platform_core::Grant::new(platform_core::GrantKind::Datasource, "local", false),
        );
        let grants = GrantStore::new();
        grants.replace(table);
        let denied = McpCatalog::new(catalog.registry.clone(), grants);
        let ctx = TenantContext::new("t1", Role::Viewer);

        // `tool:call` is granted, but the data-source layer denies `local`.
        let err = denied
            .render_prompt(
                &ctx,
                EXPLAIN_QUERY,
                &json!({"datasource_id": "local", "sql": "SELECT 1"}),
            )
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 403);

        let err = denied
            .render_prompt(
                &ctx,
                ANALYZE_TABLE,
                &json!({"datasource_id": "local", "table": "users"}),
            )
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 403);

        // A different (ungranted) source is unaffected by the deny above — it
        // gets past the gate and fails on the empty registry instead.
        let err = denied
            .render_prompt(
                &ctx,
                EXPLAIN_QUERY,
                &json!({"datasource_id": "other", "sql": "SELECT 1"}),
            )
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 404);
    }

    #[test]
    fn ddl_uses_the_dialect_quoting() {
        let table = TableSchema {
            schema: Some("main".into()),
            name: "users".into(),
            columns: vec![platform_core::ColumnInfo {
                name: "id".into(),
                data_type: "INTEGER".into(),
                nullable: false,
                default: None,
                primary_key: true,
                comment: None,
            }],
            indexes: vec![platform_core::IndexInfo {
                name: "idx_name".into(),
                columns: vec!["name".into()],
                unique: true,
            }],
            foreign_keys: Vec::new(),
            estimated_rows: None,
        };
        let pg = render_ddl(DatabaseType::Postgres, &table);
        assert!(pg.contains("CREATE TABLE \"main\".\"users\""));
        assert!(pg.contains("PRIMARY KEY (\"id\")"));
        assert!(pg.contains("-- CREATE UNIQUE INDEX \"idx_name\""));

        let mysql = render_ddl(DatabaseType::Mysql, &table);
        assert!(mysql.contains("CREATE TABLE `main`.`users`"));
    }
}
