//! M10 P0-3 — HTTP regression for per-tool policies on **federated** tools
//! (`GET/PUT /api/v1/mcp/tools/{name}/policy`, `docs/interfaces.md` §18.3
//! "策略维度").
//!
//! Background: the execution path already keyed federation policies correctly —
//! `McpRouter::dispatch` hands `ToolGovernor` the federation **target name** as
//! the `datasource_id` and the **bare remote tool** as the tool name — but
//! `handlers::mcp::resolve_qualified` only knew data source ids and the six
//! `BASE_TOOLS`, so every `<target>_<remote_tool>` policy request answered `400`.
//! These tests pin the two halves together: the split recorded by the endpoint
//! is exactly the `(target name, bare tool)` key the router enforces.
//!
//! Every case reads rows from two namespaces (data sources and external
//! targets), so they need the platform DB and return early unless
//! `TEST_DATABASE_URL` is set — no `DATABASE_URL` fallback, same convention as
//! `tests/api_keys_http.rs`. Each test creates its own tenant, so assertions can
//! be exact instead of "not empty".

mod support;

use chrono::Utc;
use platform_core::{DataSourceStatus, DatabaseType, GrantStore, Role};
use platform_storage::{
    DataSourceRecord, DataSourceRepo, ExternalTargetRepo, ExternalTransport, NewExternalTarget,
    NewTenant, TenantRepo, ToolPolicyRepo,
};
use serde_json::json;
use sqlx::PgPool;

use support::{build_state, get_json, live_pool, put_json, Harness};

fn policy_path(name: &str) -> String {
    format!("/api/v1/mcp/tools/{name}/policy")
}

/// Unique, regex-legal (`^[a-z0-9][a-z0-9_-]{0,63}$`) suffix for names that are
/// unique platform-wide, so the suite can be re-run against the same database.
fn unique(prefix: &str) -> String {
    format!(
        "{prefix}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

/// A fresh tenant per test: exact-count assertions then only see this test's rows.
async fn fresh_tenant(pool: &PgPool, label: &str) -> String {
    let id = format!("{label}-{}", uuid::Uuid::new_v4());
    TenantRepo::new(pool.clone())
        .create(NewTenant::new(&id, label))
        .await
        .expect("tenant should be created")
        .id
}

fn admin_token(harness: &Harness, tenant: &str) -> String {
    harness
        .auth
        .issue_token("m10-user", tenant, Role::Admin, Vec::new())
        .expect("token should sign")
}

/// Register an external target. The URL is deliberately unreachable: the policy
/// endpoints work off the registration view (§18.3), so a degraded target must
/// stay configurable. No federation backend is attached in this harness, so no
/// refresh attempt is made.
async fn register_target(pool: &PgPool, tenant: &str, name: &str) {
    ExternalTargetRepo::new(pool.clone())
        .save(&NewExternalTarget {
            id: format!("tgt-{}", uuid::Uuid::new_v4()),
            tenant_id: tenant.into(),
            name: name.into(),
            url: "http://127.0.0.1:1/mcp".into(),
            transport: ExternalTransport::Http,
            auth_ref: None,
            enabled: true,
        })
        .await
        .expect("external target should be registered");
}

/// A minimal enabled Postgres source owned by `tenant`.
fn sample_source(id: &str, tenant: &str) -> DataSourceRecord {
    DataSourceRecord {
        id: id.into(),
        tenant_id: tenant.into(),
        name: "local-ds".into(),
        db_type: DatabaseType::Postgres,
        host: Some("pg.internal".into()),
        port: Some(5432),
        database: Some("app".into()),
        username: Some("readonly".into()),
        credential_ref: json!({ "type": "env", "var": "PG_PASSWORD" }),
        credential_enc: None,
        key_version: None,
        pool_config: json!({}),
        readonly: true,
        write_enabled: false,
        ssh_tunnel: None,
        ssh_secret_enc: None,
        ssh_key_version: None,
        allowed_schemas: vec!["public".into()],
        status: DataSourceStatus::Enabled,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        tags: Vec::new(),
    }
}

/// §18.3: a federated tool is `<target>_<remote_tool>`. The policy row must be
/// stored under the target name + bare remote tool — the same pair
/// `ToolGovernor` resolves at call time — and `GET` must read it back.
#[tokio::test]
async fn federation_policy_round_trip_uses_target_name_and_bare_tool() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "m10-fed-policy").await;
    let target = unique("remote");
    register_target(&pool, &tenant, &target).await;
    let harness = build_state(pool.clone(), GrantStore::new());
    let bearer = admin_token(&harness, &tenant);
    let tool_name = format!("{target}_echo");

    let (status, saved) = put_json(
        &harness.app,
        &policy_path(&tool_name),
        Some(&bearer),
        json!({ "enabled": false, "max_rows": 7 }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {saved}");
    let payload = &saved["data"];
    assert_eq!(payload["name"], tool_name.as_str());
    assert_eq!(payload["datasource_id"], target.as_str());
    assert_eq!(payload["tool"], "echo");
    assert_eq!(payload["enabled"].as_bool(), Some(false));
    assert_eq!(payload["max_rows"].as_u64(), Some(7));

    let (status, fetched) = get_json(&harness.app, &policy_path(&tool_name), Some(&bearer)).await;
    assert_eq!(status.as_u16(), 200, "envelope: {fetched}");
    assert_eq!(fetched["data"]["enabled"].as_bool(), Some(false));
    assert_eq!(fetched["data"]["max_rows"].as_u64(), Some(7));

    // The persisted key is what the governor reads on the next call.
    let row = ToolPolicyRepo::new(pool.clone())
        .get(&tenant, &target, "echo")
        .await
        .expect("policy row should be readable")
        .expect("policy row should exist under (target, bare tool)");
    assert!(!row.enabled);
    assert_eq!(row.max_rows, Some(7));
}

/// Targets may contain underscores and remote tool names are passed through
/// unchanged, so resolution must match the **longest** target prefix and keep
/// the whole suffix. An unconfigured tool still answers the global defaults.
#[tokio::test]
async fn federation_names_with_underscores_resolve_by_longest_prefix() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "m10-fed-prefix").await;
    let target = unique("remote_pg");
    register_target(&pool, &tenant, &target).await;
    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant);

    let (status, defaulted) = get_json(
        &harness.app,
        &policy_path(&format!("{target}_list_tables")),
        Some(&bearer),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {defaulted}");
    assert_eq!(defaulted["data"]["datasource_id"], target.as_str());
    assert_eq!(defaulted["data"]["tool"], "list_tables");
    assert_eq!(defaulted["data"]["enabled"].as_bool(), Some(true));
    assert!(
        defaulted["data"]["qps"].is_null(),
        "unconfigured ⇒ no ceiling"
    );

    let (status, saved) = put_json(
        &harness.app,
        &policy_path(&format!("{target}_read_thing_paged")),
        Some(&bearer),
        json!({ "qps": 3 }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {saved}");
    assert_eq!(saved["data"]["datasource_id"], target.as_str());
    assert_eq!(saved["data"]["tool"], "read_thing_paged");
    assert_eq!(saved["data"]["qps"].as_u64(), Some(3));
}

/// Reverse guard: the data source side must keep rejecting anything outside
/// `BASE_TOOLS`. If the federation branch had simply dropped the tool check,
/// this case would pass instead of returning `400`.
#[tokio::test]
async fn data_source_targets_still_reject_non_base_tools() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "m10-ds-policy").await;
    let source = unique("pg-main");
    DataSourceRepo::new(pool.clone())
        .save(&sample_source(&source, &tenant))
        .await
        .expect("seed data source");
    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant);

    let (status, accepted) = put_json(
        &harness.app,
        &policy_path(&format!("{source}_list_tables")),
        Some(&bearer),
        json!({ "max_rows": 5 }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {accepted}");
    assert_eq!(accepted["data"]["datasource_id"], source.as_str());
    assert_eq!(accepted["data"]["tool"], "list_tables");

    let (status, rejected) = put_json(
        &harness.app,
        &policy_path(&format!("{source}_drop_all")),
        Some(&bearer),
        json!({ "max_rows": 5 }),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "envelope: {rejected}");
    let message = rejected["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("unknown tool `drop_all`"),
        "unexpected message: {message}"
    );
}

/// Another tenant's target is not addressable: both namespaces are filtered by
/// `ctx.tenant_id`, so the name is simply unknown here (400, the existing
/// "not a qualified tool name" answer — no cross-tenant existence probe).
#[tokio::test]
async fn another_tenants_target_is_not_addressable() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let owner = fresh_tenant(&pool, "m10-fed-owner").await;
    let other = fresh_tenant(&pool, "m10-fed-other").await;
    let target = unique("remote");
    register_target(&pool, &owner, &target).await;
    let harness = build_state(pool, GrantStore::new());
    let tool_name = format!("{target}_echo");

    let (status, envelope) = put_json(
        &harness.app,
        &policy_path(&tool_name),
        Some(&admin_token(&harness, &other)),
        json!({ "enabled": false }),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "envelope: {envelope}");

    let (status, envelope) = get_json(
        &harness.app,
        &policy_path(&tool_name),
        Some(&admin_token(&harness, &owner)),
    )
    .await;
    assert_eq!(
        status.as_u16(),
        200,
        "owner must still resolve it: {envelope}"
    );
    assert_eq!(envelope["data"]["datasource_id"], target.as_str());
}

/// Names that resolve to no target at all — and a target with an empty tool
/// suffix — stay `400` (unchanged wire contract for this endpoint).
#[tokio::test]
async fn bare_unknown_and_empty_tool_names_are_400() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "m10-fed-bad-name").await;
    let target = unique("remote");
    register_target(&pool, &tenant, &target).await;
    let empty_tool = format!("{target}_");
    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant);

    for name in ["list_tables", "nosuch_list_tables", empty_tool.as_str()] {
        let (status, envelope) = put_json(
            &harness.app,
            &policy_path(name),
            Some(&bearer),
            json!({ "enabled": true }),
        )
        .await;
        assert_eq!(
            status.as_u16(),
            400,
            "`{name}` should be rejected: {envelope}"
        );
    }
}

/// §20.1 #2 / §20.7 #2 — the privileged write tool is the one tool whose
/// *unconfigured* policy means "disabled" (the single exception to §10). `GET`
/// must report that effective state, otherwise the console shows an enabled
/// switch — and a "reset to default" that silently keeps the tool hidden — for
/// a tool that is absent from `tools/list` and answers 404.
///
/// Reverse guard: drop the effective-state branch in `get_tool_policy` and the
/// first assertion below flips to `true`.
#[tokio::test]
async fn write_tool_policy_is_disabled_until_explicitly_configured() {
    let Some(pool) = live_pool().await else {
        return;
    };
    let tenant = fresh_tenant(&pool, "m12-write-policy").await;
    let source = unique("pg-write");
    let mut record = sample_source(&source, &tenant);
    // A writable source: `write_enabled` requires `readonly = false` (§20.2 #2).
    record.readonly = false;
    record.write_enabled = true;
    DataSourceRepo::new(pool.clone())
        .save(&record)
        .await
        .expect("seed writable data source");
    let harness = build_state(pool, GrantStore::new());
    let bearer = admin_token(&harness, &tenant);
    let tool_name = format!("{source}_execute_statement");

    let (status, unconfigured) =
        get_json(&harness.app, &policy_path(&tool_name), Some(&bearer)).await;
    assert_eq!(status.as_u16(), 200, "envelope: {unconfigured}");
    assert_eq!(unconfigured["data"]["tool"], "execute_statement");
    assert_eq!(
        unconfigured["data"]["enabled"].as_bool(),
        Some(false),
        "an unconfigured write tool must read as disabled (§20.1 #2)"
    );

    let (status, saved) = put_json(
        &harness.app,
        &policy_path(&tool_name),
        Some(&bearer),
        json!({ "enabled": true, "confirm_required": true }),
    )
    .await;
    assert_eq!(status.as_u16(), 200, "envelope: {saved}");
    assert_eq!(saved["data"]["enabled"].as_bool(), Some(true));

    let (status, fetched) = get_json(&harness.app, &policy_path(&tool_name), Some(&bearer)).await;
    assert_eq!(status.as_u16(), 200, "envelope: {fetched}");
    assert_eq!(
        fetched["data"]["enabled"].as_bool(),
        Some(true),
        "a stored row wins over the effective default"
    );
}
