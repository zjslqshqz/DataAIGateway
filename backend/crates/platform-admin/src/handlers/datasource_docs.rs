//! Data-source documentation handlers (interfaces.md §54).
//!
//! P1 generates deterministic Markdown from metadata only: no SQL execution,
//! no row sampling, no model calls. Generation is asynchronous; the
//! `one_generating` partial index turns a concurrent request into a 409.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::Json;
use platform_core::{Permission, PlatformError, TenantContext};
use platform_datasource::{DatabaseAdapter, TableMetadata};
use platform_storage::{
    ArchiveOutcome, CreateRevisionOutcome, DataSourceRecord, DatasourceDocRepo, NewAdminChange,
    NewDocRevision, NewDocTable, PublishOutcome, UpdateTableOutcome,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use tracing::warn;
use uuid::Uuid;

use crate::ai::{AiClient, AiConfig, PROMPT_VERSION};
use crate::dto::{
    DatasourceDocCheckDto, DatasourceDocGenerateDto, DatasourceDocGenerateRequest,
    DatasourceDocRevisionDto, DatasourceDocTableDto, DatasourceDocTableUpdateRequest,
    DatasourceDocsDto, DocRevisionSummaryDto,
};
use crate::handlers::admin_changes::record_change;
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

pub(crate) const MAX_SCHEMAS: usize = 100;
pub(crate) const MAX_TABLES: usize = 2_000;
const METADATA_PAGE_LIMIT: usize = 200;
const MAX_TABLE_CONTENT_BYTES: usize = 16 * 1024;
const MAX_OVERVIEW_BYTES: usize = 256 * 1024;
const MAX_ERROR_CHARS: usize = 1_000;

/// Startup sweeper threshold, shared with `platform-server`.
pub const STALE_GENERATION_SECS: i64 = 30 * 60;

/// `GET /api/v1/datasources/{id}/docs` (§54.2).
pub async fn index(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<DatasourceDocsDto> {
    ensure_read(&state, &ctx, &id).await?;
    let repo = state.datasource_docs();
    let published = repo.published(&ctx.tenant_id, &id).await?;
    let latest = repo.latest(&ctx.tenant_id, &id).await?;

    // Persisted comparison only: a later revision with a different fingerprint
    // means the source changed since the published snapshot. Live drift that was
    // never generated is reported by POST /docs/check.
    let stale = match (&published, &latest) {
        (Some(published), Some(latest)) => {
            latest.id != published.id && latest.source_fingerprint != published.source_fingerprint
        }
        _ => false,
    };

    Ok(Json(ApiResponse::ok(DatasourceDocsDto {
        published: published.map(DocRevisionSummaryDto::from_record),
        latest: latest.map(DocRevisionSummaryDto::from_record),
        stale,
    })))
}

/// `POST /api/v1/datasources/{id}/docs/generate` (§54.3).
pub async fn generate(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
    body: Option<Json<DatasourceDocGenerateRequest>>,
) -> Result<(StatusCode, Json<ApiResponse<DatasourceDocGenerateDto>>), ApiError> {
    let req = body.map(|Json(req)| req).unwrap_or_default();
    let record = ensure_write(&state, &ctx, &id).await?;
    let schemas = normalize_filter(req.schemas, MAX_SCHEMAS, "schemas")?;
    let tables = normalize_filter(req.tables, MAX_TABLES, "tables")?;
    let ai = if req.use_ai {
        let config = AiConfig::from_env().ok_or_else(|| {
            PlatformError::Conflict("AI is not configured (ai_not_configured)".into())
        })?;
        Some(AiClient::new(config).map_err(|error| {
            PlatformError::Internal(format!("could not build AI client: {error}"))
        })?)
    } else {
        None
    };

    let handle = state
        .registry
        .get_for_tenant(&ctx.tenant_id, &id)
        .ok_or_else(|| PlatformError::Internal("data source pool is not ready".into()))?;
    let adapter = handle.adapter();

    // Reject an empty scope before creating a revision, so a bad request is a
    // 400 rather than a 202 followed by a failed revision.
    preflight_scope(adapter.as_ref(), &schemas, &tables).await?;

    let revision_id = Uuid::new_v4().to_string();
    let repo = state.datasource_docs();
    match repo
        .create_generating(&NewDocRevision {
            id: revision_id.clone(),
            tenant_id: ctx.tenant_id.clone(),
            datasource_id: id.clone(),
            source_fingerprint: "pending".into(),
            created_by: ctx.user_id.clone(),
        })
        .await?
    {
        CreateRevisionOutcome::Created => {}
        CreateRevisionOutcome::AlreadyGenerating => {
            return Err(PlatformError::Conflict(
                "a documentation generation is already running for this data source".into(),
            )
            .into())
        }
    }

    record_change(
        &state,
        NewAdminChange::new(
            &ctx.tenant_id,
            ctx.role.as_str(),
            "datasource.docs.generate",
        )
        .with_actor(ctx.user_id.clone())
        .with_target(format!("{id}:{revision_id}"))
        .with_after(json!({ "revision_id": revision_id, "status": "generating" })),
    )
    .await;

    let generation_repo = repo.clone();
    let generation_id = revision_id.clone();
    let source_name = record.name;
    tokio::spawn(async move {
        if let Err(error) = generate_and_store(
            &generation_repo,
            &generation_id,
            adapter,
            &source_name,
            &schemas,
            &tables,
            ai,
        )
        .await
        {
            warn!(revision = %generation_id, error = %error, "data-source documentation generation failed");
            let message = truncate_chars(&error.to_string(), MAX_ERROR_CHARS);
            if let Err(write_error) = generation_repo
                .fail_generation(&generation_id, &message)
                .await
            {
                warn!(revision = %generation_id, error = %write_error, "could not mark documentation generation failed");
            }
        }
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(ApiResponse::ok(DatasourceDocGenerateDto {
            revision_id,
            status: "generating".into(),
        })),
    ))
}

/// `GET /api/v1/datasources/{id}/docs/revisions/{revision_id}`.
pub async fn revision(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path((id, revision_id)): Path<(String, String)>,
) -> ApiResult<DatasourceDocRevisionDto> {
    ensure_read(&state, &ctx, &id).await?;
    Ok(Json(ApiResponse::ok(
        load_revision(&state, &ctx, &id, &revision_id).await?,
    )))
}

/// `GET /api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}`.
pub async fn table(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path((id, revision_id, schema, table)): Path<(String, String, String, String)>,
) -> ApiResult<DatasourceDocTableDto> {
    ensure_read(&state, &ctx, &id).await?;
    let schema_name = normalize_path_schema(&schema);
    let table = state
        .datasource_docs()
        .get_table(&ctx.tenant_id, &id, &revision_id, &schema_name, &table)
        .await?
        .ok_or_else(|| ApiError::not_found("document table not found"))?;
    Ok(Json(ApiResponse::ok(DatasourceDocTableDto {
        schema: table.schema_name,
        table: table.table_name,
        content_md: table.content_md,
    })))
}

/// `PUT /api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}`.
pub async fn update_table(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path((id, revision_id, schema, table)): Path<(String, String, String, String)>,
    Json(req): Json<DatasourceDocTableUpdateRequest>,
) -> ApiResult<DatasourceDocTableDto> {
    ensure_write(&state, &ctx, &id).await?;
    let content = req.content_md.trim();
    if content.is_empty() {
        return Err(ApiError::bad_request("`content_md` must not be empty"));
    }
    if content.len() > MAX_TABLE_CONTENT_BYTES {
        return Err(ApiError::bad_request("`content_md` exceeds 16 KiB"));
    }
    let schema_name = normalize_path_schema(&schema);
    let outcome = state
        .datasource_docs()
        .update_table(
            &ctx.tenant_id,
            &id,
            &revision_id,
            &schema_name,
            &table,
            req.content_md.as_str(),
        )
        .await?;
    match outcome {
        UpdateTableOutcome::Updated => {}
        UpdateTableOutcome::NotFound => {
            return Err(ApiError::not_found("document table not found"))
        }
        UpdateTableOutcome::NotDraft => {
            return Err(
                PlatformError::Conflict("only a draft document can be edited".into()).into(),
            )
        }
    }
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "datasource.docs.edit")
            .with_actor(ctx.user_id.clone())
            .with_target(format!("{id}:{revision_id}:{schema_name}.{table}"))
            .with_after(json!({ "schema": schema_name, "table": table })),
    )
    .await;
    Ok(Json(ApiResponse::ok(DatasourceDocTableDto {
        schema: schema_name,
        table,
        content_md: req.content_md,
    })))
}

/// `POST /api/v1/datasources/{id}/docs/revisions/{revision_id}/publish`.
pub async fn publish(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path((id, revision_id)): Path<(String, String)>,
) -> ApiResult<DatasourceDocRevisionDto> {
    ensure_write(&state, &ctx, &id).await?;
    let repo = state.datasource_docs();
    match repo
        .publish(&ctx.tenant_id, &id, &revision_id, ctx.user_id.as_deref())
        .await?
    {
        PublishOutcome::Published => {}
        PublishOutcome::NotFound => return Err(ApiError::not_found("document revision not found")),
        PublishOutcome::NotDraft => {
            return Err(
                PlatformError::Conflict("only a draft document can be published".into()).into(),
            )
        }
        PublishOutcome::NoTables => {
            return Err(PlatformError::Conflict(
                "a document without tables cannot be published".into(),
            )
            .into())
        }
    }
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "datasource.docs.publish")
            .with_actor(ctx.user_id.clone())
            .with_target(format!("{id}:{revision_id}"))
            .with_after(json!({ "revision_id": revision_id, "status": "published" })),
    )
    .await;
    Ok(Json(ApiResponse::ok(
        load_revision(&state, &ctx, &id, &revision_id).await?,
    )))
}

/// `POST /api/v1/datasources/{id}/docs/revisions/{revision_id}/archive`.
pub async fn archive(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path((id, revision_id)): Path<(String, String)>,
) -> ApiResult<DatasourceDocRevisionDto> {
    ensure_write(&state, &ctx, &id).await?;
    match state
        .datasource_docs()
        .archive(&ctx.tenant_id, &id, &revision_id)
        .await?
    {
        ArchiveOutcome::Archived => {}
        ArchiveOutcome::NotFound => return Err(ApiError::not_found("document revision not found")),
        ArchiveOutcome::Published => {
            return Err(PlatformError::Conflict(
                "the published document must be replaced, not archived".into(),
            )
            .into())
        }
        ArchiveOutcome::NotArchiveable => {
            return Err(PlatformError::Conflict(
                "only a draft or failed document can be archived".into(),
            )
            .into())
        }
    }
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "datasource.docs.archive")
            .with_actor(ctx.user_id.clone())
            .with_target(format!("{id}:{revision_id}"))
            .with_after(json!({ "revision_id": revision_id, "status": "archived" })),
    )
    .await;
    Ok(Json(ApiResponse::ok(
        load_revision(&state, &ctx, &id, &revision_id).await?,
    )))
}

/// `POST /api/v1/datasources/{id}/docs/check`.
pub async fn check(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<DatasourceDocCheckDto> {
    ensure_read(&state, &ctx, &id).await?;
    let handle = state
        .registry
        .get_for_tenant(&ctx.tenant_id, &id)
        .ok_or_else(|| PlatformError::Internal("data source pool is not ready".into()))?;
    let (metadata, _) = collect_metadata(handle.adapter().as_ref(), &[], &[]).await?;
    let current_fingerprint = fingerprint_metadata(&metadata);
    let published = state
        .datasource_docs()
        .published(&ctx.tenant_id, &id)
        .await?;
    let (stale, published_fingerprint) = match published {
        Some(published) => (
            published.source_fingerprint != current_fingerprint,
            Some(published.source_fingerprint),
        ),
        None => (true, None),
    };
    Ok(Json(ApiResponse::ok(DatasourceDocCheckDto {
        stale,
        current_fingerprint,
        published_fingerprint,
    })))
}

// --- helpers ---------------------------------------------------------------

async fn ensure_read(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
) -> Result<DataSourceRecord, ApiError> {
    state.authorize(ctx, Permission::DatasourceRead)?;
    let record = owned_source(state, ctx, id).await?;
    state.authorize_datasource(ctx, id)?;
    Ok(record)
}

async fn ensure_write(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
) -> Result<DataSourceRecord, ApiError> {
    state.authorize(ctx, Permission::DatasourceWrite)?;
    let record = owned_source(state, ctx, id).await?;
    state.authorize_datasource(ctx, id)?;
    Ok(record)
}

async fn owned_source(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
) -> Result<DataSourceRecord, ApiError> {
    match state.datasources.get(id).await? {
        Some(record) if record.tenant_id == ctx.tenant_id => Ok(record),
        _ => Err(PlatformError::DataSourceNotFound(id.to_string()).into()),
    }
}

async fn load_revision(
    state: &AdminState,
    ctx: &TenantContext,
    id: &str,
    revision_id: &str,
) -> Result<DatasourceDocRevisionDto, ApiError> {
    let repo = state.datasource_docs();
    let revision = repo
        .get(&ctx.tenant_id, id, revision_id)
        .await?
        .ok_or_else(|| ApiError::not_found("document revision not found"))?;
    let tables = repo.list_tables(revision_id).await?;
    Ok(DatasourceDocRevisionDto::from_parts(revision, tables))
}

/// `_` is the path spelling of an empty schema; everything else is literal.
fn normalize_path_schema(schema: &str) -> String {
    if schema == "_" {
        String::new()
    } else {
        schema.to_string()
    }
}

pub(crate) fn normalize_filter(
    values: Vec<String>,
    max: usize,
    label: &str,
) -> Result<Vec<String>, ApiError> {
    let mut set = BTreeSet::new();
    for value in values {
        let value = value.trim();
        if !value.is_empty() {
            set.insert(value.to_string());
        }
    }
    if set.len() > max {
        return Err(ApiError::bad_request(format!(
            "`{label}` has {} entries; the maximum is {max}",
            set.len()
        )));
    }
    Ok(set.into_iter().collect())
}

/// Validate the requested scope without describing every table. This makes an
/// empty or unknown scope a 400 before a `generating` revision is created.
async fn preflight_scope(
    adapter: &dyn DatabaseAdapter,
    schemas: &[String],
    tables: &[String],
) -> Result<(), ApiError> {
    let mut all_schemas = adapter.list_schemas().await?;
    all_schemas.sort();
    all_schemas.dedup();

    let selected: Vec<String> = if schemas.is_empty() {
        all_schemas.into_iter().take(MAX_SCHEMAS).collect()
    } else {
        for schema in schemas {
            if !all_schemas.iter().any(|visible| visible == schema) {
                return Err(ApiError::bad_request(format!("unknown schema `{schema}`")));
            }
        }
        schemas.to_vec()
    };

    let wanted: BTreeSet<&str> = tables.iter().map(String::as_str).collect();
    for schema in &selected {
        let available = adapter.list_tables(Some(schema)).await?;
        let found = if wanted.is_empty() {
            available.len()
        } else {
            available
                .iter()
                .filter(|table| wanted.contains(table.name.as_str()))
                .count()
        };
        if found > 0 {
            return Ok(());
        }
    }
    Err(ApiError::bad_request("no tables matched"))
}

/// Scan metadata within the §54.3 caps. `inspect_metadata` already pages 200
/// tables at a time and reuses `describe_table` per table.
pub(crate) async fn collect_metadata(
    adapter: &dyn DatabaseAdapter,
    schemas: &[String],
    tables: &[String],
) -> Result<(Vec<TableMetadata>, bool), PlatformError> {
    let mut all_schemas = adapter.list_schemas().await?;
    all_schemas.sort();
    all_schemas.dedup();
    let selected: Vec<String> = if schemas.is_empty() {
        all_schemas.iter().take(MAX_SCHEMAS).cloned().collect()
    } else {
        schemas.to_vec()
    };

    let mut truncated = schemas.is_empty() && all_schemas.len() > MAX_SCHEMAS;
    let mut collected = Vec::new();
    'schemas: for schema in &selected {
        let mut cursor: Option<String> = None;
        loop {
            let page = adapter
                .inspect_metadata(Some(schema), tables, cursor.as_deref(), METADATA_PAGE_LIMIT)
                .await?;
            let page_truncated = page.truncated;
            let next = page.tables.last().map(|table| table.table.clone());
            for table in page.tables {
                if collected.len() >= MAX_TABLES {
                    truncated = true;
                    break 'schemas;
                }
                collected.push(table);
            }
            if !page_truncated {
                break;
            }
            if next.is_none() || next == cursor {
                truncated = true;
                break;
            }
            cursor = next;
        }
    }
    collected.sort_by(|a, b| a.schema.cmp(&b.schema).then(a.table.cmp(&b.table)));
    Ok((collected, truncated))
}

async fn generate_and_store(
    repo: &DatasourceDocRepo,
    revision_id: &str,
    adapter: Arc<dyn DatabaseAdapter>,
    source_name: &str,
    schemas: &[String],
    tables: &[String],
    ai: Option<AiClient>,
) -> Result<(), PlatformError> {
    let (metadata, truncated) = collect_metadata(adapter.as_ref(), schemas, tables).await?;
    if metadata.is_empty() {
        return Err(PlatformError::BadRequest("no tables matched".into()));
    }
    let fingerprint = fingerprint_metadata(&metadata);
    let mut docs: Vec<NewDocTable> = metadata
        .iter()
        .map(|table| NewDocTable {
            schema_name: table.schema.clone(),
            table_name: table.table.clone(),
            table_type: table.table_type.clone(),
            summary: table_summary(table),
            content_md: truncate_utf8(
                render_table(table),
                MAX_TABLE_CONTENT_BYTES,
                "\n\n_Truncated at 16 KiB._\n",
            ),
        })
        .collect();
    let overview = truncate_utf8(
        render_overview(source_name, &metadata, truncated),
        MAX_OVERVIEW_BYTES,
        "\n\n_Truncated at 256 KiB._\n",
    );

    let mut generator = "deterministic";
    let mut model = None;
    let mut prompt_version = None;
    let mut ai_error = None;
    if let Some(ai) = ai {
        match ai.enrich_docs(&metadata).await {
            Ok(enrichments) => {
                let by_table: BTreeMap<(String, String), (String, String)> = enrichments
                    .into_iter()
                    .map(|item| ((item.schema, item.table), (item.summary, item.notes)))
                    .collect();
                for doc in &mut docs {
                    let Some((summary, notes)) =
                        by_table.get(&(doc.schema_name.clone(), doc.table_name.clone()))
                    else {
                        continue;
                    };
                    if !summary.is_empty() {
                        doc.summary = truncate_chars(summary, 200);
                    }
                    let addition = if !notes.is_empty() {
                        format!("\n\n## AI notes\n\n{notes}\n")
                    } else if !summary.is_empty() {
                        format!("\n\n## AI notes\n\n{summary}\n")
                    } else {
                        String::new()
                    };
                    if !addition.is_empty() {
                        doc.content_md = truncate_utf8(
                            format!("{}{}", doc.content_md.trim_end(), addition),
                            MAX_TABLE_CONTENT_BYTES,
                            "\n\n_Truncated at 16 KiB._\n",
                        );
                    }
                }
                generator = "ai";
                model = Some(ai.model().to_string());
                prompt_version = Some(PROMPT_VERSION);
            }
            Err(error) => {
                ai_error = Some(error.code().to_string());
            }
        }
    }

    if !repo
        .complete_generation(
            revision_id,
            &overview,
            &docs,
            truncated,
            &fingerprint,
            generator,
            model.as_deref(),
            prompt_version,
            ai_error.as_deref(),
        )
        .await?
    {
        return Err(PlatformError::Conflict(
            "documentation revision is no longer generating".into(),
        ));
    }
    Ok(())
}

fn table_summary(table: &TableMetadata) -> String {
    let qualified = qualify(&table.schema, &table.table);
    format!("{qualified}: {} columns", table.columns.len())
}

fn qualify(schema: &str, table: &str) -> String {
    if schema.is_empty() {
        table.to_string()
    } else {
        format!("{schema}.{table}")
    }
}

fn render_overview(source_name: &str, tables: &[TableMetadata], truncated: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Data source `{source_name}`");
    let _ = writeln!(
        out,
        "\n- Tables documented: {}\n- Truncated: {truncated}\n",
        tables.len()
    );
    let _ = writeln!(out, "## Tables\n");
    for table in tables {
        let _ = writeln!(
            out,
            "- {} ({})",
            qualify(&table.schema, &table.table),
            table.table_type.as_deref().unwrap_or("TABLE")
        );
    }
    out
}

fn render_table(table: &TableMetadata) -> String {
    let mut out = String::new();
    let qualified = qualify(&table.schema, &table.table);
    let _ = writeln!(out, "# `{qualified}`\n");
    let _ = writeln!(
        out,
        "- Type: {}\n- Estimated rows: {}",
        table.table_type.as_deref().unwrap_or("TABLE"),
        table
            .estimated_rows
            .map(|rows| rows.to_string())
            .unwrap_or_else(|| "unknown".into())
    );
    if let Some(comment) = &table.comment {
        let _ = writeln!(out, "- Comment: {}", one_line(comment));
    }

    let _ = writeln!(out, "\n## Columns\n");
    let _ = writeln!(out, "| Column | Type | Nullable | Default | Comment |");
    let _ = writeln!(out, "|---|---|---|---|---|");
    for column in &table.columns {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} |",
            md_cell(&column.name),
            md_cell(&column.data_type),
            if column.nullable { "yes" } else { "no" },
            md_cell(column.default.as_deref().unwrap_or("")),
            md_cell(column.comment.as_deref().unwrap_or(""))
        );
    }

    let _ = writeln!(out, "\n## Primary key\n");
    if table.primary_key.is_empty() {
        let _ = writeln!(out, "_None._");
    } else {
        let _ = writeln!(out, "`{}`", table.primary_key.join(", "));
    }

    let _ = writeln!(out, "\n## Indexes\n");
    if table.indexes.is_empty() {
        let _ = writeln!(out, "_None._");
    } else {
        for index in &table.indexes {
            let _ = writeln!(
                out,
                "- `{}` ({}) on `{}`",
                index.name,
                if index.unique { "unique" } else { "non-unique" },
                index.columns.join(", ")
            );
        }
    }

    let _ = writeln!(out, "\n## Foreign keys\n");
    if table.foreign_keys.is_empty() {
        let _ = writeln!(out, "_None._");
    } else {
        for foreign_key in &table.foreign_keys {
            let referenced_schema = foreign_key
                .referenced_schema
                .as_deref()
                .unwrap_or(&table.schema);
            let _ = writeln!(
                out,
                "- `{}` → `{}` (`{}`)",
                foreign_key.columns.join(", "),
                qualify(referenced_schema, &foreign_key.referenced_table),
                foreign_key.referenced_columns.join(", ")
            );
        }
    }
    out
}

fn fingerprint_metadata(metadata: &[TableMetadata]) -> String {
    let mut sorted: Vec<&TableMetadata> = metadata.iter().collect();
    sorted.sort_by(|a, b| a.schema.cmp(&b.schema).then(a.table.cmp(&b.table)));
    let mut input = String::new();
    for table in sorted {
        let _ = writeln!(
            input,
            "T|{}|{}|{:?}|",
            table.schema, table.table, table.table_type
        );
        for column in &table.columns {
            let _ = writeln!(
                input,
                "C|{}|{}|{}|{:?}|{:?}",
                column.name, column.data_type, column.nullable, column.default, column.comment
            );
        }
        let _ = writeln!(input, "P|{}", table.primary_key.join(","));
        let mut indexes: Vec<&platform_datasource::MetadataIndex> = table.indexes.iter().collect();
        indexes.sort_by(|a, b| a.name.cmp(&b.name));
        for index in indexes {
            let _ = writeln!(
                input,
                "I|{}|{}|{}",
                index.name,
                index.unique,
                index.columns.join(",")
            );
        }
        let mut foreign_keys: Vec<&platform_datasource::MetadataForeignKey> =
            table.foreign_keys.iter().collect();
        foreign_keys.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then(a.columns.cmp(&b.columns))
                .then(a.referenced_table.cmp(&b.referenced_table))
        });
        for foreign_key in foreign_keys {
            let _ = writeln!(
                input,
                "F|{:?}|{}|{:?}|{}|{}",
                foreign_key.name,
                foreign_key.columns.join(","),
                foreign_key.referenced_schema,
                foreign_key.referenced_table,
                foreign_key.referenced_columns.join(",")
            );
        }
    }
    let digest = Sha256::digest(input.as_bytes());
    let mut fingerprint = String::with_capacity(7 + digest.len() * 2);
    fingerprint.push_str("sha256:");
    for byte in digest {
        let _ = write!(fingerprint, "{byte:02x}");
    }
    fingerprint
}

fn md_cell(value: &str) -> String {
    one_line(value).replace('|', "\\|")
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(value: &str, max: usize) -> String {
    let mut out: String = value.chars().take(max).collect();
    if value.chars().count() > max {
        out.push('…');
    }
    out
}

fn truncate_utf8(mut value: String, max: usize, suffix: &str) -> String {
    if value.len() <= max {
        return value;
    }
    let mut end = max;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
    value.push_str(suffix);
    value
}
