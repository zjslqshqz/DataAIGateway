//! MCP handlers: tool listing / calling (`/api/v1/mcp/tools*`) and external
//! federated targets (`/api/v1/mcp/external*`).
//!
//! Tool listing and dispatch are delegated to `platform-gateway`'s
//! [`McpRouter`](platform_gateway::McpRouter), which resolves `<target>_<tool>`
//! names and enforces tenant authorization.

use axum::extract::{Extension, Path, State};
use axum::Json;
use platform_core::{DatabaseType, Permission, PlatformError, TenantContext};
use platform_gateway::resolve_tool_name;
use platform_mcp_server::{guard_sql, PromptBody, ResourceBody, BASE_TOOLS, WRITE_TOOL};
use platform_storage::{
    DataSourceFilter, ExternalTarget, NewAdminChange, NewExternalTarget, NewToolPolicy,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::dto::{
    ExternalTargetRequest, PromptsDto, ReadResourceRequest, RenderPromptRequest, ResourcesDto,
    SqlPrecheckRequest, SqlPrecheckResult, ToolCallRequest, ToolDescriptorDto, ToolPolicyDto,
    ToolPolicyRequest,
};
use crate::handlers::admin_changes::record_change;
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// `GET /api/v1/mcp/tools` — tools visible to the caller, grouped implicitly by
/// their `<target>_` prefix.
pub async fn list_tools(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<Vec<ToolDescriptorDto>> {
    state.authorize(&ctx, Permission::ToolCall)?;

    let tools = state
        .mcp
        .list_tools(&ctx)
        .into_iter()
        .map(|desc| ToolDescriptorDto {
            name: desc.name,
            description: desc.description,
            input_schema: desc.input_schema,
            output_schema: desc.output_schema,
        })
        .collect();

    Ok(Json(ApiResponse::ok(tools)))
}

/// `POST /api/v1/mcp/tools/{name}/call` — invoke one tool. The router resolves
/// the target, checks the caller may reach it (`403`), and delegates to the
/// executor; its [`GatewayError`](platform_gateway::GatewayError) maps straight
/// onto the envelope (including `429`).
pub async fn call_tool(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
    Json(req): Json<ToolCallRequest>,
) -> ApiResult<Value> {
    state.authorize(&ctx, Permission::ToolCall)?;

    let result = state.mcp.dispatch(&name, req.arguments, &ctx).await?;
    Ok(Json(ApiResponse::ok(result)))
}

/// Redact an inline credential before it leaves the process (§18.3):
/// `inline` is only accepted under `PLATFORM_ALLOW_INLINE_CREDENTIALS` for local
/// tests, and its plaintext must never be echoed back.
/// §22.8 snapshot: no `auth_ref` material — only its `type` (`auth_kind`).
fn external_snapshot(target: &ExternalTarget) -> Value {
    let auth_kind = target
        .auth_ref
        .as_ref()
        .and_then(|value| value.get("type"))
        .and_then(Value::as_str);
    json!({
        "name": target.name,
        "url": target.url,
        "transport": target.transport,
        "enabled": target.enabled,
        "auth_kind": auth_kind,
    })
}

fn redact_auth_ref(mut target: ExternalTarget) -> ExternalTarget {
    if let Some(Value::Object(map)) = target.auth_ref.as_mut() {
        if map.get("type").and_then(Value::as_str) == Some("inline") {
            map.insert("value".to_string(), Value::String("***".to_string()));
        }
    }
    target
}

/// `GET /api/v1/mcp/external` — list federated external MCP targets.
///
/// This is the registration view: a target that the federation backend has
/// degraded (unreachable / bad credential) still shows up here — only
/// `tools/list` and `tools/call` hide it (§18.3).
pub async fn list_external(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<Vec<ExternalTarget>> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    let targets = state
        .external
        .list_by_tenant(&ctx.tenant_id)
        .await?
        .into_iter()
        .map(redact_auth_ref)
        .collect();
    Ok(Json(ApiResponse::ok(targets)))
}

/// `POST /api/v1/mcp/external` — register an external MCP target.
pub async fn create_external(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<ExternalTargetRequest>,
) -> ApiResult<ExternalTarget> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;
    // §18.3 entry checks: stdio, name regex, url scheme, auth_ref shape — all
    // 400 before anything is written.
    req.validate(state.allow_inline_credentials)?;

    // Friendly 409 before the insert. The unique index (migration 009) is what
    // actually guarantees uniqueness under concurrency; `save` maps a lost race
    // to the same 409.
    let taken = state.external.name_taken(&req.name).await?;
    if taken.external_target {
        return Err(PlatformError::Conflict(format!(
            "external target name `{}` already exists",
            req.name
        ))
        .into());
    }
    if taken.data_source {
        return Err(PlatformError::Conflict(format!(
            "name `{}` is already used by a data source",
            req.name
        ))
        .into());
    }

    let id = Uuid::new_v4().to_string();
    let target = NewExternalTarget {
        id: id.clone(),
        tenant_id: ctx.tenant_id.clone(),
        name: req.name,
        url: req.url,
        transport: req.transport,
        auth_ref: req.auth_ref,
        enabled: req.enabled,
    };
    state.external.save(&target).await?;

    // §18.3: the new tools must be visible when this response returns. A
    // refresh failure is logged only — the row is committed.
    state.refresh_federation().await;

    let saved = state
        .external
        .get(&id)
        .await?
        .ok_or_else(|| PlatformError::Internal("external target vanished after save".into()))?;
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "mcp_external.create")
            .with_actor(ctx.user_id.clone())
            .with_target(&saved.id)
            .with_after(external_snapshot(&saved))
            .reversible(true),
    )
    .await;
    Ok(Json(ApiResponse::ok(redact_auth_ref(saved))))
}

/// `DELETE /api/v1/mcp/external/:id`.
pub async fn delete_external(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(id): Path<String>,
) -> ApiResult<()> {
    state.authorize(&ctx, Permission::DatasourceWrite)?;

    let target = match state.external.get(&id).await? {
        Some(target) if target.tenant_id == ctx.tenant_id => target,
        _ => return Err(PlatformError::ToolNotFound(id).into()),
    };
    if !state.external.delete(&id).await? {
        return Err(PlatformError::ToolNotFound(id).into());
    }
    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "mcp_external.delete")
            .with_actor(ctx.user_id.clone())
            .with_target(&target.id)
            .with_before(external_snapshot(&target)),
    )
    .await;
    // §18.3: the deleted target's tools must be gone when this response
    // returns; a refresh failure must not turn the successful delete into a 5xx.
    state.refresh_federation().await;
    Ok(Json(ApiResponse::ok(())))
}

// ---------------------------------------------------------------------------
// Tool policies (`docs/interfaces.md` §10)
// ---------------------------------------------------------------------------

/// Split a qualified `<target>_<tool>` name against the tenant's two tool
/// namespaces: data source ids and external MCP target names (§18.3).
///
/// Both share the `<target>_<tool>` wire shape, so resolution needs the union —
/// longest-prefix matching (inside `resolve_tool_name`) keeps ids that contain
/// underscores correct. The returned target is what the policy row stores as
/// `datasource_id`: a data source id, or the federation target name plus the
/// bare remote tool name — exactly the pair `McpRouter::dispatch` feeds to
/// `ToolGovernor`, so the endpoint and the enforcement path cannot diverge.
async fn resolve_qualified(
    state: &AdminState,
    ctx: &TenantContext,
    name: &str,
) -> Result<(String, String), ApiError> {
    let sources = state
        .datasources
        .list_by_tenant(&ctx.tenant_id, &DataSourceFilter::default())
        .await?;
    let datasource_ids: Vec<String> = sources.into_iter().map(|s| s.id).collect();
    // The registration view (§18.3): a target the federation backend degraded
    // because it is unreachable still accepts a policy — otherwise a temporarily
    // offline target could never be pre-configured.
    let external_names: Vec<String> = state
        .external
        .list_by_tenant(&ctx.tenant_id)
        .await?
        .into_iter()
        .map(|t| t.name)
        .collect();

    let mut namespace = datasource_ids.clone();
    namespace.extend(external_names);

    let qualified = resolve_tool_name(name, &namespace);
    let Some(target) = qualified.target else {
        return Err(ApiError::bad_request(format!(
            "`{name}` is not a qualified tool name (`<target>_<tool>`)"
        )));
    };
    if qualified.tool.is_empty() {
        return Err(ApiError::bad_request(format!(
            "`{name}` is not a qualified tool name (`<target>_<tool>`)"
        )));
    }
    // Data sources expose exactly the six base tools; external targets pass the
    // remote tool name through unchanged, so any non-empty suffix is a valid key.
    // A name that is both (only possible when a data source was registered after
    // a target of the same name) routes to the data source in `dispatch`, so it
    // is validated as one here too.
    let known_tool = BASE_TOOLS.contains(&qualified.tool.as_str()) || qualified.tool == WRITE_TOOL;
    if datasource_ids.contains(&target) && !known_tool {
        return Err(ApiError::bad_request(format!(
            "unknown tool `{}` (expected one of: {})",
            qualified.tool,
            BASE_TOOLS.join(", ")
        )));
    }
    Ok((target, qualified.tool))
}

/// Reload the shared in-memory policy snapshot so the change applies to the very
/// next tool call (no restart, no cache wait).
pub(crate) async fn refresh_policies(state: &AdminState) -> Result<(), ApiError> {
    let table = state.tool_policies.load_table().await?;
    state.policies.replace(table);
    Ok(())
}

/// `GET /api/v1/mcp/tools/{name}/policy` — the composed policy for one tool
/// (stored row if present, otherwise the global defaults).
pub async fn get_tool_policy(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
) -> ApiResult<ToolPolicyDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;
    let (datasource_id, tool) = resolve_qualified(&state, &ctx, &name).await?;

    let mut policy = state
        .policies
        .resolve(&ctx.tenant_id, &datasource_id, &tool);
    // §20.1 #2: an unconfigured privileged write tool is *disabled* — the one
    // exception to §10 ("unconfigured ⇒ enabled"). Report the effective state so
    // the console cannot show an enabled switch for a tool that is absent from
    // `tools/list` and answers 404.
    if tool == WRITE_TOOL
        && !state
            .policies
            .is_configured(&ctx.tenant_id, &datasource_id, &tool)
    {
        policy.enabled = false;
    }
    Ok(Json(ApiResponse::ok(ToolPolicyDto::new(
        &name,
        &datasource_id,
        &tool,
        &policy,
    ))))
}

/// `PUT /api/v1/mcp/tools/{name}/policy` — overwrite one tool's policy. Sending
/// `enabled: true` with every limit omitted restores default behaviour (there is
/// deliberately no `DELETE`).
pub async fn put_tool_policy(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
    Json(req): Json<ToolPolicyRequest>,
) -> ApiResult<ToolPolicyDto> {
    state.authorize(&ctx, Permission::SettingsManage)?;
    req.validate()?;
    let (datasource_id, tool) = resolve_qualified(&state, &ctx, &name).await?;

    // §22.7: snapshot the previous policy before overwriting it. A missing row
    // means "no override", which the rollback restores by deleting the new row.
    let before = state
        .tool_policies
        .get(&ctx.tenant_id, &datasource_id, &tool)
        .await?
        .map(|record| record.policy());

    let policy = req.into_policy();
    state
        .tool_policies
        .upsert(&NewToolPolicy::new(
            &ctx.tenant_id,
            &datasource_id,
            &tool,
            policy,
        ))
        .await?;
    refresh_policies(&state).await?;

    record_change(
        &state,
        NewAdminChange::new(&ctx.tenant_id, ctx.role.as_str(), "tool_policy.update")
            .with_actor(ctx.user_id.clone())
            .with_target(&name)
            .with_before(json!({
                "datasource_id": datasource_id,
                "tool": tool,
                "policy": before,
            }))
            .with_after(json!({
                "datasource_id": datasource_id,
                "tool": tool,
                "policy": policy,
            }))
            .reversible(true),
    )
    .await;

    Ok(Json(ApiResponse::ok(ToolPolicyDto::new(
        &name,
        &datasource_id,
        &tool,
        &policy,
    ))))
}

// ---------------------------------------------------------------------------
// Resources / prompts (`docs/interfaces.md` §12 / §12.1)
// ---------------------------------------------------------------------------
//
// The REST mirror of the MCP `resources/*` and `prompts/*` methods. Content is
// built by `platform-mcp-server::McpCatalog` (the one place with schema
// introspection); these handlers only apply the HTTP-layer permission and wrap
// the result in the shared envelope. Authorization follows §12.1 exactly: the
// list endpoints need `datasource:read`, reading/rendering needs `tool:call`
// (the same gates the MCP side applies). Data-source-level visibility is
// enforced *inside* the catalog, which is also where a denied `read` becomes a
// `403` and an unknown URI / prompt a `404`.

/// `GET /api/v1/mcp/resources` — visible resources (`items`) plus templates.
pub async fn list_resources(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<ResourcesDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;

    Ok(Json(ApiResponse::ok(ResourcesDto {
        items: state.catalog.list_resources(&ctx),
        templates: state.catalog.list_templates(&ctx),
    })))
}

/// `POST /api/v1/mcp/resources/read` — read one `db://…` resource.
pub async fn read_resource(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<ReadResourceRequest>,
) -> ApiResult<ResourceBody> {
    state.authorize(&ctx, Permission::ToolCall)?;

    let body = state.catalog.read(&ctx, &req.uri).await?;
    Ok(Json(ApiResponse::ok(body)))
}

/// `GET /api/v1/mcp/prompts` — the global prompt templates.
pub async fn list_prompts(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<PromptsDto> {
    state.authorize(&ctx, Permission::DatasourceRead)?;

    Ok(Json(ApiResponse::ok(PromptsDto {
        items: state.catalog.list_prompts(),
    })))
}

/// `POST /api/v1/mcp/prompts/{name}/render` — render one prompt to messages.
pub async fn render_prompt(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Path(name): Path<String>,
    Json(req): Json<RenderPromptRequest>,
) -> ApiResult<PromptBody> {
    state.authorize(&ctx, Permission::ToolCall)?;

    let body = state
        .catalog
        .render_prompt(&ctx, &name, &req.arguments)
        .await?;
    Ok(Json(ApiResponse::ok(body)))
}

// ---------------------------------------------------------------------------
// SQL read-only precheck (`docs/interfaces.md` §15.1)
// ---------------------------------------------------------------------------

/// Map a data-source dialect + statement through the shared read-only guard to
/// the precheck payload. Pure so the verdict contract is unit-tested here
/// without standing up a full `AdminState`.
fn precheck_verdict(
    db_type: DatabaseType,
    sql: &str,
    allowed_schemas: &[String],
) -> SqlPrecheckResult {
    match guard_sql(db_type, sql, allowed_schemas) {
        Ok(()) => SqlPrecheckResult {
            allowed: true,
            reason: None,
        },
        Err(e) => SqlPrecheckResult {
            allowed: false,
            reason: Some(e.to_string()),
        },
    }
}

/// `POST /api/v1/mcp/sql/precheck` — run the read-only guard on a statement
/// **without executing it**. The call panel uses this as the user types so a
/// rejected statement turns red immediately.
///
/// The verdict comes from the very same [`guard_sql`] the MCP `execute_query`
/// tool uses (the §11「单一来源」rule applies to the guard too), so a statement
/// the precheck allows can never be rejected later for a different reason. The
/// `datasource_id` only selects the SQL dialect; a data source outside the
/// caller's tenant is a `404`, same as elsewhere.
pub async fn sql_precheck(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
    Json(req): Json<SqlPrecheckRequest>,
) -> ApiResult<SqlPrecheckResult> {
    state.authorize(&ctx, Permission::ToolCall)?;
    let SqlPrecheckRequest { datasource_id, sql } = req;

    let record = match state.datasources.get(&datasource_id).await? {
        Some(record) if record.tenant_id == ctx.tenant_id => record,
        _ => return Err(PlatformError::DataSourceNotFound(datasource_id).into()),
    };

    Ok(Json(ApiResponse::ok(precheck_verdict(
        record.db_type,
        &sql,
        &record.allowed_schemas,
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_allows_a_read_only_statement() {
        let r = precheck_verdict(DatabaseType::Sqlite, "SELECT 1", &[]);
        assert!(r.allowed);
        assert_eq!(r.reason, None);
    }

    #[test]
    fn verdict_rejects_a_write_with_the_guard_reason() {
        let r = precheck_verdict(DatabaseType::Sqlite, "DROP TABLE t", &[]);
        assert!(!r.allowed);
        assert!(
            r.reason
                .as_deref()
                .is_some_and(|m| m.contains("read-only guard")),
            "reason should carry the guard wording, got {:?}",
            r.reason
        );
    }

    #[test]
    fn verdict_rejects_an_empty_statement() {
        // §15.1 (revised): blank input is a 200 + `allowed:false`, never a 400,
        // so the panel's debounced calls do not spray error toasts.
        let r = precheck_verdict(DatabaseType::Sqlite, "   ", &[]);
        assert!(!r.allowed);
        assert!(r.reason.as_deref().is_some_and(|m| m.contains("empty")));
    }

    /// §8.3 #6: the precheck uses the data source's own allow-list, so a
    /// statement it rejects can never be accepted later by `execute_query`.
    #[test]
    fn verdict_applies_the_datasource_schema_allow_list() {
        let allowed = vec!["public".to_string()];
        assert!(
            precheck_verdict(
                DatabaseType::Postgres,
                "SELECT * FROM public.users",
                &allowed
            )
            .allowed
        );
        let r = precheck_verdict(
            DatabaseType::Postgres,
            "SELECT * FROM secret.users",
            &allowed,
        );
        assert!(!r.allowed);
        assert!(
            r.reason
                .as_deref()
                .is_some_and(|m| m.contains("schema `secret` is not allowed")),
            "reason: {:?}",
            r.reason
        );
    }

    #[test]
    fn success_payload_omits_reason_on_the_wire() {
        let ok =
            serde_json::to_value(precheck_verdict(DatabaseType::Sqlite, "SELECT 1", &[])).unwrap();
        assert_eq!(ok, serde_json::json!({ "allowed": true }));
        let rejected =
            serde_json::to_value(precheck_verdict(DatabaseType::Sqlite, "DELETE FROM t", &[]))
                .unwrap();
        assert_eq!(rejected["allowed"], serde_json::json!(false));
        assert!(rejected["reason"].is_string());
    }

    /// §16.2: the REST mirror carries the tool's declared output shape as an
    /// optional field — present when the tool declares one, absent otherwise.
    #[test]
    fn tool_descriptor_mirrors_output_schema_when_present() {
        let declared = ToolDescriptorDto {
            name: "execute_query".into(),
            description: "run SQL".into(),
            input_schema: serde_json::json!({ "type": "object" }),
            output_schema: Some(serde_json::json!({ "type": "object" })),
        };
        assert!(serde_json::to_value(&declared).unwrap()["output_schema"].is_object());

        let undeclared = ToolDescriptorDto {
            name: "ext_remote_tool".into(),
            description: "federated".into(),
            input_schema: serde_json::json!({ "type": "object" }),
            output_schema: None,
        };
        assert!(serde_json::to_value(&undeclared)
            .unwrap()
            .get("output_schema")
            .is_none());
    }
}
