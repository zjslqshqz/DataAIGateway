//! Repository integration tests against a real PostgreSQL instance.
//!
//! These are skipped (early return) unless `TEST_DATABASE_URL` is set, so
//! `cargo test` stays green without a database. Point it at a **scratch**
//! PostgreSQL 16 database — **never the dev database**: these tests create
//! tenants / users / audit rows and do not always clean up, so writing them into
//! the shared dev DB pollutes it. That is exactly why this variable is
//! `TEST_DATABASE_URL` and there is deliberately **no** `DATABASE_URL` fallback.
//!
//! ```bash
//! TEST_DATABASE_URL=postgres://postgres:postgres@localhost:5432/platform_test \
//!   cargo test -p platform-storage
//! ```

use platform_core::{
    AuditConfig, DataSourceStatus, DatabaseType, Grant, GrantKind, GrantStore, Permission,
    PlatformError, Role, TenantContext, ToolPolicy,
};
use platform_storage::{
    count_expired, count_expired_for_tenant, migrator, purge_once, purge_tenant_once, ApiKeyRepo,
    AuditQuery, AuditRepo, AuditSort, ColumnMask, ColumnMaskRepo, DataSourceFilter,
    DataSourceRecord, DataSourceRepo, DataSourceSort, DeletePolicyOutcome, ExternalTargetRepo,
    ExternalTransport, MaskPolicyRepo, MaskStrategy, NewApiKey, NewAuditLog, NewExternalTarget,
    NewTenant, NewToolPolicy, NewUser, RoleGrantRepo, SettingsRepo, SortDirection, SortSpec,
    TagDeleteOutcome, TagRenameOutcome, TagRepo, TenantCascadeCounts, TenantRepo, TenantSort,
    ToolPolicyRepo, UserRepo, UserSort, CSV_HEADER,
};
use sqlx::PgPool;

async fn setup() -> Option<PgPool> {
    // `TEST_DATABASE_URL` only — a `DATABASE_URL` fallback would let a plain
    // `cargo test` write into the dev database (see the module docs).
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    migrator().run(&pool).await.ok()?;
    Some(pool)
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Row count of `table` for one tenant — only used by the cascade test, which
/// has to scan all nine tenant-scoped tables.
async fn count_in(pool: &PgPool, table: &str, tenant: &str) -> i64 {
    let sql = format!("SELECT COUNT(*)::BIGINT FROM {table} WHERE tenant_id = $1");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(tenant)
        .fetch_one(pool)
        .await
        .expect("count rows")
}

/// One row in every tenant-scoped table, for the cascade test.
async fn seed_tenant_rows(pool: &PgPool, tenant: &str) {
    let ds_id = uid();
    let tag = uid();
    sqlx::query(
        "INSERT INTO users (id, tenant_id, username, password_hash, role) \
         VALUES ($1, $2, $3, 'hash', 'admin')",
    )
    .bind(uid())
    .bind(tenant)
    .bind(format!("u-{tag}"))
    .execute(pool)
    .await
    .expect("seed user");
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) \
         VALUES ($1, $2, 'ds', 'postgres', '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(&ds_id)
    .bind(tenant)
    .execute(pool)
    .await
    .expect("seed datasource");
    sqlx::query(
        "INSERT INTO audit_logs (tenant_id, tool_name, status) \
         VALUES ($1, 'execute_query', 'ok')",
    )
    .bind(tenant)
    .execute(pool)
    .await
    .expect("seed audit");
    sqlx::query("INSERT INTO settings (tenant_id, key, value) VALUES ($1, 'x', '90'::jsonb)")
        .bind(tenant)
        .execute(pool)
        .await
        .expect("seed settings");
    sqlx::query(
        "INSERT INTO tool_policies (tenant_id, datasource_id, tool_name) \
         VALUES ($1, $2, 'execute_query')",
    )
    .bind(tenant)
    .bind(&ds_id)
    .execute(pool)
    .await
    .expect("seed tool policy");
    sqlx::query(
        "INSERT INTO role_grants (tenant_id, role, kind, target, allow) \
         VALUES ($1, 'viewer', 'tool', 'execute_query', true)",
    )
    .bind(tenant)
    .execute(pool)
    .await
    .expect("seed role grant");
    sqlx::query(
        "INSERT INTO tool_usage_daily (tenant_id, datasource_id, tool_name, day, count) \
         VALUES ($1, $2, 'execute_query', CURRENT_DATE, 1)",
    )
    .bind(tenant)
    .bind(&ds_id)
    .execute(pool)
    .await
    .expect("seed usage");
    sqlx::query(
        "INSERT INTO column_masks (tenant_id, datasource_id, column_name, strategy) \
         VALUES ($1, $2, 'email', 'full')",
    )
    .bind(tenant)
    .bind(&ds_id)
    .execute(pool)
    .await
    .expect("seed column mask");
    sqlx::query("INSERT INTO tenant_tags (tenant_id, name) VALUES ($1, $2)")
        .bind(tenant)
        .bind(format!("tag-{tag}"))
        .execute(pool)
        .await
        .expect("seed tenant tag");
    sqlx::query("INSERT INTO mask_policies (id, tenant_id, name) VALUES ($1, $2, $3)")
        .bind(uid())
        .bind(tenant)
        .bind(format!("policy-{tag}"))
        .execute(pool)
        .await
        .expect("seed mask policy");
    sqlx::query(
        "INSERT INTO admin_changes (tenant_id, actor_role, action) \
         VALUES ($1, 'admin', 'datasource.update')",
    )
    .bind(tenant)
    .execute(pool)
    .await
    .expect("seed admin change");
    sqlx::query("INSERT INTO api_keys (id, tenant_id, name, key_hash) VALUES ($1, $2, 'k', $3)")
        .bind(uid())
        .bind(tenant)
        .bind(format!("hash-{tag}"))
        .execute(pool)
        .await
        .expect("seed api key");
    // `name` is globally unique since migration 009 (§18.3), so it cannot be a
    // constant even in a seed: every tenant in these tests would collide on it.
    sqlx::query(
        "INSERT INTO external_mcp_targets (id, tenant_id, name, url, transport) \
         VALUES ($1, $2, $3, 'http://example.test', 'http')",
    )
    .bind(uid())
    .bind(tenant)
    .bind(format!("t-{tag}"))
    .execute(pool)
    .await
    .expect("seed external target");
}

/// The tenant-scoped tables the cascade must clear, in delete order.
const TENANT_TABLES: [&str; 13] = [
    "column_masks",
    "admin_changes",
    "tool_usage_daily",
    "role_grants",
    "tool_policies",
    "settings",
    "audit_logs",
    "api_keys",
    "external_mcp_targets",
    "datasources",
    "mask_policies",
    "tenant_tags",
    "users",
];

#[tokio::test]
async fn tenant_and_user_lifecycle() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let users = UserRepo::new(pool);

    let tenant = tenants
        .create(NewTenant::new(uid(), "acme"))
        .await
        .expect("create tenant");
    assert!(tenants.get(&tenant.id).await.unwrap().is_some());

    let user = users
        .create(NewUser::new(
            uid(),
            &tenant.id,
            "alice",
            "argon2-hash",
            Role::Admin,
        ))
        .await
        .expect("create user");
    assert_eq!(user.role, Role::Admin);

    let found = users
        .get_by_username(&tenant.id, "alice")
        .await
        .unwrap()
        .expect("user exists");
    assert_eq!(found.id, user.id);
    assert_eq!(users.list_by_tenant(&tenant.id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn username_unique_per_tenant_not_globally() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let users = UserRepo::new(pool);

    let t1 = tenants.create(NewTenant::new(uid(), "t1")).await.unwrap();
    let t2 = tenants.create(NewTenant::new(uid(), "t2")).await.unwrap();

    // Same username in two tenants is allowed.
    users
        .create(NewUser::new(uid(), &t1.id, "bob", "h", Role::Viewer))
        .await
        .unwrap();
    users
        .create(NewUser::new(uid(), &t2.id, "bob", "h", Role::Viewer))
        .await
        .unwrap();

    // Duplicate within one tenant is rejected.
    let dup = users
        .create(NewUser::new(uid(), &t1.id, "bob", "h", Role::Viewer))
        .await;
    assert!(matches!(dup, Err(PlatformError::DatabaseError(_))));
}

#[tokio::test]
async fn datasource_crud_filter_and_status() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "ds-tenant"))
        .await
        .unwrap();
    let repo = DataSourceRepo::new(pool);
    let id = uid();

    let ds = DataSourceRecord {
        id: id.clone(),
        tenant_id: tenant.id.clone(),
        name: "analytics".into(),
        db_type: DatabaseType::Postgres,
        host: Some("pg.internal".into()),
        port: Some(5432),
        database: Some("analytics".into()),
        username: Some("readonly".into()),
        credential_ref: serde_json::json!({ "type": "env", "var": "PG_PASSWORD" }),
        credential_enc: None,
        key_version: None,
        pool_config: serde_json::json!({ "max_connections": 10 }),
        readonly: true,
        write_enabled: false,
        ssh_tunnel: None,
        ssh_secret_enc: None,
        ssh_key_version: None,
        allowed_schemas: vec!["public".into()],
        status: DataSourceStatus::Enabled,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        tags: Vec::new(),
    };
    repo.save(&ds).await.unwrap();

    let fetched = repo.get(&id).await.unwrap().expect("exists");
    assert_eq!(fetched.db_type, DatabaseType::Postgres);
    assert_eq!(fetched.allowed_schemas, vec!["public".to_string()]);

    let keyword = DataSourceFilter {
        keyword: Some("analyt".into()),
        ..Default::default()
    };
    assert_eq!(
        repo.list_by_tenant(&tenant.id, &keyword)
            .await
            .unwrap()
            .len(),
        1
    );

    assert!(repo
        .set_status(&id, DataSourceStatus::Disabled)
        .await
        .unwrap());
    assert_eq!(
        repo.get(&id).await.unwrap().unwrap().status,
        DataSourceStatus::Disabled
    );

    assert!(repo.delete(&id).await.unwrap());
    assert!(repo.get(&id).await.unwrap().is_none());
}

#[tokio::test]
async fn list_all_enabled_spans_tenants_and_skips_disabled() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let repo = DataSourceRepo::new(pool);

    let t1 = tenants
        .create(NewTenant::new(uid(), "all-enabled-1"))
        .await
        .unwrap();
    let t2 = tenants
        .create(NewTenant::new(uid(), "all-enabled-2"))
        .await
        .unwrap();

    fn record(tenant_id: &str, id: &str, status: DataSourceStatus) -> DataSourceRecord {
        DataSourceRecord {
            id: id.into(),
            tenant_id: tenant_id.into(),
            name: "reconcile".into(),
            db_type: DatabaseType::Postgres,
            host: Some("pg.internal".into()),
            port: Some(5432),
            database: Some("app".into()),
            username: Some("reader".into()),
            credential_ref: serde_json::json!({ "type": "env", "var": "PG_PASSWORD" }),
            credential_enc: None,
            key_version: None,
            pool_config: serde_json::json!({ "max_connections": 5 }),
            readonly: true,
            write_enabled: false,
            ssh_tunnel: None,
            ssh_secret_enc: None,
            ssh_key_version: None,
            allowed_schemas: vec!["public".into()],
            status,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            tags: Vec::new(),
        }
    }

    let enabled_t1 = uid();
    let enabled_t2 = uid();
    let disabled_t1 = uid();
    repo.save(&record(&t1.id, &enabled_t1, DataSourceStatus::Enabled))
        .await
        .unwrap();
    repo.save(&record(&t2.id, &enabled_t2, DataSourceStatus::Enabled))
        .await
        .unwrap();
    repo.save(&record(&t1.id, &disabled_t1, DataSourceStatus::Disabled))
        .await
        .unwrap();

    let ids: Vec<String> = repo
        .list_all_enabled()
        .await
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert!(ids.contains(&enabled_t1), "non-default tenant is listed");
    assert!(ids.contains(&enabled_t2), "second tenant is listed");
    assert!(!ids.contains(&disabled_t1), "disabled sources are excluded");
}

#[tokio::test]
async fn audit_record_and_paginated_query() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "audit-tenant"))
        .await
        .unwrap();
    let repo = AuditRepo::new(pool);

    for i in 0..3 {
        repo.record(
            &NewAuditLog::new(&tenant.id, "list_tables", "ok")
                .with_datasource("ds-a")
                .with_result(i, 5),
        )
        .await
        .unwrap();
    }

    let mut q = AuditQuery::for_tenant(&tenant.id);
    q.limit = 2;
    let page = repo.query(&q).await.unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(page.items.len(), 2);

    let mut filtered = AuditQuery::for_tenant(&tenant.id);
    filtered.tool_name = Some("nope".into());
    let none = repo.query(&filtered).await.unwrap();
    assert_eq!(none.total, 0);
}

#[tokio::test]
async fn failed_call_records_reason() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "audit-reason-tenant"))
        .await
        .unwrap();
    let repo = AuditRepo::new(pool);

    // 600 multi-byte chars: the stored value must be exactly 512 chars and
    // must not split a character (interfaces §19.4 #2).
    let long = "错".repeat(600);
    repo.record(
        &NewAuditLog::new(&tenant.id, "execute_query", "error")
            .with_datasource("ds-a")
            .with_error_reason(&long),
    )
    .await
    .expect("record a failed call");
    repo.record(
        &NewAuditLog::new(&tenant.id, "execute_query", "ok")
            .with_datasource("ds-a")
            .with_error_reason("must be dropped for ok rows"),
    )
    .await
    .expect("record a successful call");
    repo.record(
        &NewAuditLog::new(&tenant.id, "execute_query", "rejected")
            .with_datasource("ds-b")
            .with_error_reason("read-only guard rejected the statement"),
    )
    .await
    .expect("record a rejected call");

    let page = repo
        .query(&AuditQuery::for_tenant(&tenant.id))
        .await
        .unwrap();
    let failed = page
        .items
        .iter()
        .find(|row| row.status == "error")
        .expect("failed row");
    let reason = failed.error_reason.as_deref().expect("reason persisted");
    assert_eq!(reason.chars().count(), 512, "truncated to 512 chars");
    assert!(reason.chars().all(|c| c == '错'), "cut on a char boundary");

    let ok = page
        .items
        .iter()
        .find(|row| row.status == "ok")
        .expect("ok row");
    assert!(ok.error_reason.is_none(), "ok rows never carry a reason");

    let rejected = page
        .items
        .iter()
        .find(|row| row.status == "rejected")
        .expect("rejected row");
    assert_eq!(
        rejected.error_reason.as_deref(),
        Some("read-only guard rejected the statement")
    );

    // §19.4 #4: exact datasource filter, same shape as the other filters.
    let mut filtered = AuditQuery::for_tenant(&tenant.id);
    filtered.datasource_id = Some("ds-b".into());
    let only_b = repo.query(&filtered).await.unwrap();
    assert_eq!(only_b.total, 1);
    assert_eq!(only_b.items[0].datasource_id.as_deref(), Some("ds-b"));
}

#[tokio::test]
async fn audit_rows_expose_username() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "audit-username-tenant"))
        .await
        .unwrap();
    let user = UserRepo::new(pool.clone())
        .create(NewUser::new(
            uid(),
            &tenant.id,
            "auditor",
            "argon2-hash",
            Role::Viewer,
        ))
        .await
        .unwrap();
    let repo = AuditRepo::new(pool);

    repo.record(&NewAuditLog::new(&tenant.id, "list_tables", "ok").with_user(&user.id))
        .await
        .unwrap();
    // A free-form (non-UUID) user id must not break the batched lookup.
    repo.record(&NewAuditLog::new(&tenant.id, "list_tables", "ok").with_user("not-a-uuid"))
        .await
        .unwrap();

    let page = repo
        .query(&AuditQuery::for_tenant(&tenant.id))
        .await
        .unwrap();
    let known = page
        .items
        .iter()
        .find(|row| row.user_id.as_deref() == Some(user.id.as_str()))
        .expect("row with a real user");
    assert_eq!(known.username.as_deref(), Some("auditor"));

    let unknown = page
        .items
        .iter()
        .find(|row| row.user_id.as_deref() == Some("not-a-uuid"))
        .expect("row with a bogus user id");
    assert!(unknown.username.is_none(), "unresolvable ids stay NULL");
}

#[tokio::test]
async fn api_key_create_verify_revoke() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "key-tenant"))
        .await
        .unwrap();
    let repo = ApiKeyRepo::new(pool);

    let created = repo
        .create(NewApiKey {
            tenant_id: tenant.id.clone(),
            name: "ci".into(),
            role: Role::Operator,
            datasource_ids: vec!["ds-a".into()],
            expires_at: None,
        })
        .await
        .unwrap();

    let verified = repo
        .verify(&created.raw_key)
        .await
        .unwrap()
        .expect("valid key");
    assert_eq!(verified.id, created.key.id);
    assert_eq!(verified.role, Role::Operator);

    assert!(repo.verify("pk_not_a_real_key").await.unwrap().is_none());
    assert!(repo.revoke(&created.key.id).await.unwrap());
    assert!(repo.verify(&created.raw_key).await.unwrap().is_none());
}

#[tokio::test]
async fn settings_whitelist_enforced() {
    let Some(pool) = setup().await else { return };
    let repo = SettingsRepo::new(pool);
    let tenant_id = uid();

    repo.set(&tenant_id, "rate_limit.global_qps", &serde_json::json!(200))
        .await
        .unwrap();
    assert_eq!(
        repo.get(&tenant_id, "rate_limit.global_qps").await.unwrap(),
        Some(serde_json::json!(200))
    );

    let rejected = repo
        .set(&tenant_id, "not.a.key", &serde_json::json!(1))
        .await;
    assert!(matches!(rejected, Err(PlatformError::Config(_))));

    let all = repo.get_all(&tenant_id).await.unwrap();
    assert!(all.contains_key("rate_limit.global_qps"));
}

#[tokio::test]
async fn external_target_crud() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "fed-tenant"))
        .await
        .unwrap();
    let repo = ExternalTargetRepo::new(pool);
    let id = uid();

    repo.save(&NewExternalTarget {
        id: id.clone(),
        tenant_id: tenant.id.clone(),
        name: "remote".into(),
        url: "https://remote.example/mcp".into(),
        transport: ExternalTransport::Http,
        auth_ref: None,
        enabled: true,
    })
    .await
    .unwrap();

    assert_eq!(repo.list_by_tenant(&tenant.id).await.unwrap().len(), 1);
    assert!(repo
        .list_enabled()
        .await
        .unwrap()
        .iter()
        .any(|t| t.id == id));
    assert!(repo.delete(&id).await.unwrap());
    assert!(repo.get(&id).await.unwrap().is_none());
}

#[tokio::test]
async fn datasource_encrypted_credential_roundtrip() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "enc-tenant"))
        .await
        .unwrap();
    let repo = DataSourceRepo::new(pool);
    let id = uid();

    let mut ds = DataSourceRecord {
        id: id.clone(),
        tenant_id: tenant.id.clone(),
        name: "encrypted".into(),
        db_type: DatabaseType::Postgres,
        host: Some("pg.internal".into()),
        port: Some(5432),
        database: Some("analytics".into()),
        username: Some("mcp".into()),
        credential_ref: serde_json::json!({
            "type": "encrypted",
            "ciphertext": "AAAA",
            "nonce": "BBBB",
            "key_version": 1
        }),
        credential_enc: Some("AAAA".into()),
        key_version: Some(1),
        pool_config: serde_json::json!({}),
        readonly: true,
        write_enabled: false,
        ssh_tunnel: None,
        ssh_secret_enc: None,
        ssh_key_version: None,
        allowed_schemas: vec![],
        status: DataSourceStatus::Enabled,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        tags: Vec::new(),
    };
    assert!(ds.has_password());
    repo.save(&ds).await.unwrap();

    let fetched = repo.get(&id).await.unwrap().expect("exists");
    assert_eq!(fetched.credential_enc.as_deref(), Some("AAAA"));
    assert_eq!(fetched.key_version, Some(1));
    assert!(fetched.has_password());

    // An update that keeps the credential still round-trips it.
    ds.host = Some("pg2.internal".into());
    assert!(repo.update(&ds).await.unwrap());
    let after = repo.get(&id).await.unwrap().unwrap();
    assert_eq!(after.host.as_deref(), Some("pg2.internal"));
    assert_eq!(after.credential_enc.as_deref(), Some("AAAA"));

    // env/vault/k8s sources leave both columns NULL → has_password() == false.
    let mut plain = ds.clone();
    plain.id = uid();
    plain.credential_ref = serde_json::json!({ "type": "env", "var": "PG_PASSWORD" });
    plain.credential_enc = None;
    plain.key_version = None;
    repo.save(&plain).await.unwrap();
    assert!(!repo.get(&plain.id).await.unwrap().unwrap().has_password());
}

#[tokio::test]
async fn tool_policy_upsert_scope_and_load_table() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "policy-tenant"))
        .await
        .unwrap();
    let repo = ToolPolicyRepo::new(pool);

    // Nothing configured for this (fresh) tenant + data source yet.
    assert!(repo
        .list_by_datasource(&tenant.id, "prod-pg")
        .await
        .unwrap()
        .is_empty());
    assert!(repo
        .get(&tenant.id, "prod-pg", "execute_query")
        .await
        .unwrap()
        .is_none());

    // A strict policy for one tool.
    repo.upsert(&NewToolPolicy::new(
        &tenant.id,
        "prod-pg",
        "execute_query",
        ToolPolicy {
            enabled: false,
            max_rows: Some(50),
            max_bytes: Some(1024),
            timeout_secs: Some(3),
            confirm_required: true,
            qps: Some(2),
            daily_quota: Some(1000),
        },
    ))
    .await
    .unwrap();

    let stored = repo
        .get(&tenant.id, "prod-pg", "execute_query")
        .await
        .unwrap()
        .expect("policy should be stored");
    let policy = stored.policy();
    assert!(!policy.enabled);
    assert_eq!(policy.max_rows, Some(50));
    assert_eq!(policy.max_bytes, Some(1024));
    assert_eq!(policy.timeout_secs, Some(3));
    assert!(policy.confirm_required);
    assert_eq!(policy.qps, Some(2));
    assert_eq!(policy.daily_quota, Some(1000));

    // Upsert overwrites instead of appending.
    repo.upsert(&NewToolPolicy::new(
        &tenant.id,
        "prod-pg",
        "execute_query",
        ToolPolicy::default(),
    ))
    .await
    .unwrap();
    let rows = repo
        .list_by_datasource(&tenant.id, "prod-pg")
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].policy().enabled);

    // Scoped by data source.
    assert!(repo
        .list_by_datasource(&tenant.id, "other-ds")
        .await
        .unwrap()
        .is_empty());

    // `load_table` produces something a PolicyStore can serve.
    let store = platform_core::PolicyStore::new();
    store.replace(repo.load_table().await.unwrap());
    // The one row present is the permissive default → enabled.
    assert!(store.is_enabled(&tenant.id, "prod-pg", "execute_query"));
    // Unconfigured tools stay enabled too.
    assert!(store.is_enabled(&tenant.id, "prod-pg", "list_tables"));
}

#[tokio::test]
async fn role_grants_replace_load_and_enforce() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "grant-tenant"))
        .await
        .unwrap();
    let repo = RoleGrantRepo::new(pool);

    // Nothing configured for this fresh tenant + role.
    assert!(repo
        .list_for_role(&tenant.id, Role::Viewer)
        .await
        .unwrap()
        .is_empty());

    repo.replace_for_role(
        &tenant.id,
        Role::Viewer,
        &[
            Grant::new(GrantKind::Operation, "settings:manage", true),
            Grant::new(GrantKind::Tool, "execute_query", false),
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        repo.list_for_role(&tenant.id, Role::Viewer)
            .await
            .unwrap()
            .len(),
        2
    );

    // `PUT` is a wholesale replacement, not a merge.
    repo.replace_for_role(
        &tenant.id,
        Role::Viewer,
        &[Grant::new(GrantKind::Datasource, "prod-pg", false)],
    )
    .await
    .unwrap();
    let rows = repo.list_for_role(&tenant.id, Role::Viewer).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "datasource");
    assert_eq!(rows[0].target, "prod-pg");
    assert!(!rows[0].allow);

    // Writing one role leaves the others alone.
    assert!(repo
        .list_for_role(&tenant.id, Role::Operator)
        .await
        .unwrap()
        .is_empty());

    // The persisted rows drive the shared authorization rule.
    let store = GrantStore::new();
    store.replace(repo.load_table().await.unwrap());
    let viewer = TenantContext::new(&tenant.id, Role::Viewer);
    assert!(!store.authorize(&viewer, GrantKind::Datasource, "prod-pg"));
    // An unconfigured cell still follows the matrix.
    assert!(store.authorize_operation(&viewer, Permission::ToolCall));
    assert!(!store.authorize_operation(&viewer, Permission::SettingsManage));

    // Clearing the grants restores pure matrix behaviour.
    repo.replace_for_role(&tenant.id, Role::Viewer, &[])
        .await
        .unwrap();
    assert!(repo
        .list_for_role(&tenant.id, Role::Viewer)
        .await
        .unwrap()
        .is_empty());
    let store = GrantStore::new();
    store.replace(repo.load_table().await.unwrap());
    assert!(store.authorize(&viewer, GrantKind::Datasource, "prod-pg"));
}

/// A minimal enabled Postgres source; only `id`/`tenant_id`/`name` vary.
fn sample_source(id: &str, tenant: &str, name: &str) -> DataSourceRecord {
    DataSourceRecord {
        id: id.into(),
        tenant_id: tenant.into(),
        name: name.into(),
        db_type: DatabaseType::Postgres,
        host: Some("pg.internal".into()),
        port: Some(5432),
        database: Some("app".into()),
        username: Some("readonly".into()),
        credential_ref: serde_json::json!({ "type": "env", "var": "PG_PASSWORD" }),
        credential_enc: None,
        key_version: None,
        pool_config: serde_json::json!({}),
        readonly: true,
        write_enabled: false,
        ssh_tunnel: None,
        ssh_secret_enc: None,
        ssh_key_version: None,
        allowed_schemas: vec!["public".into()],
        status: DataSourceStatus::Enabled,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        tags: Vec::new(),
    }
}

/// §16.1: deleting a source removes its tool policies and its `datasource`-kind
/// role grants in one transaction, while `tool` / `operation` grants and other
/// sources' rows are left alone.
#[tokio::test]
async fn delete_datasource_cascades_policies_and_datasource_grants() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "cascade-tenant"))
        .await
        .unwrap();
    let sources = DataSourceRepo::new(pool.clone());
    let policies = ToolPolicyRepo::new(pool.clone());
    let grants = RoleGrantRepo::new(pool.clone());
    let masks = ColumnMaskRepo::new(pool.clone());

    // Two sources; only the first is deleted.
    let doomed = uid();
    let kept = uid();
    sources
        .save(&sample_source(&doomed, &tenant.id, "doomed"))
        .await
        .unwrap();
    sources
        .save(&sample_source(&kept, &tenant.id, "kept"))
        .await
        .unwrap();

    for id in [&doomed, &kept] {
        sqlx::query(
            "INSERT INTO column_masks (tenant_id, datasource_id, column_name, strategy) \
             VALUES ($1, $2, 'email', 'full')",
        )
        .bind(&tenant.id)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    }

    policies
        .upsert(&NewToolPolicy::new(
            &tenant.id,
            &doomed,
            "execute_query",
            ToolPolicy::default(),
        ))
        .await
        .unwrap();
    policies
        .upsert(&NewToolPolicy::new(
            &tenant.id,
            &kept,
            "execute_query",
            ToolPolicy::default(),
        ))
        .await
        .unwrap();

    grants
        .replace_for_role(
            &tenant.id,
            Role::Viewer,
            &[
                Grant::new(GrantKind::Datasource, doomed.clone(), true),
                Grant::new(GrantKind::Datasource, "prod-pg", true),
                Grant::new(GrantKind::Tool, "execute_query", true),
                Grant::new(GrantKind::Operation, "audit:read", true),
            ],
        )
        .await
        .unwrap();

    assert!(sources.delete_cascade(&tenant.id, &doomed).await.unwrap());

    // §16.1: the source's column masks go with it; the sibling keeps its own.
    let doomed_masks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM column_masks WHERE tenant_id = $1 AND datasource_id = $2",
    )
    .bind(&tenant.id)
    .bind(&doomed)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(doomed_masks, 0, "deleted source masks must be cleaned");
    let kept_masks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::BIGINT FROM column_masks WHERE tenant_id = $1 AND datasource_id = $2",
    )
    .bind(&tenant.id)
    .bind(&kept)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept_masks, 1, "sibling source masks must survive");

    // The source row and its policy are gone; the sibling source is untouched.
    assert!(sources.get(&doomed).await.unwrap().is_none());
    assert!(policies
        .list_by_datasource(&tenant.id, &doomed)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        policies
            .list_by_datasource(&tenant.id, &kept)
            .await
            .unwrap()
            .len(),
        1
    );

    // Exactly the datasource grant for the deleted source was removed.
    let rows = grants
        .list_for_role(&tenant.id, Role::Viewer)
        .await
        .unwrap();
    let keys: Vec<(String, String)> = rows
        .iter()
        .map(|r| (r.kind.clone(), r.target.clone()))
        .collect();
    assert!(keys.contains(&("datasource".into(), "prod-pg".into())));
    assert!(keys.contains(&("tool".into(), "execute_query".into())));
    assert!(keys.contains(&("operation".into(), "audit:read".into())));
    assert!(!keys.iter().any(|(_, target)| target == &doomed));

    // Re-creating the same id must not inherit the old mask set.
    sources
        .save(&sample_source(&doomed, &tenant.id, "doomed-again"))
        .await
        .unwrap();
    assert!(
        masks
            .effective_list(&tenant.id, &doomed)
            .await
            .unwrap()
            .is_empty(),
        "re-created source must start without masks"
    );

    // A delete for a source that does not exist is a no-op reporting `false`.
    assert!(!sources.delete_cascade(&tenant.id, &uid()).await.unwrap());
    // … and it must not have touched the surviving source or grants.
    assert!(sources.get(&kept).await.unwrap().is_some());
    assert_eq!(
        grants
            .list_for_role(&tenant.id, Role::Viewer)
            .await
            .unwrap()
            .len(),
        3
    );
}

/// §40.1: the create path uses `insert_new`, which must never upsert over a
/// row that appeared between the handler's pre-check and the write.
#[tokio::test]
async fn datasource_insert_new_does_not_overwrite_another_tenant() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let sources = DataSourceRepo::new(pool.clone());
    let owner = tenants
        .create(NewTenant::new(uid(), "owner"))
        .await
        .unwrap();
    let other = tenants
        .create(NewTenant::new(uid(), "other"))
        .await
        .unwrap();
    let id = uid();

    sources
        .save(&sample_source(&id, &owner.id, "owned"))
        .await
        .unwrap();
    assert!(
        !sources
            .insert_new(&sample_source(&id, &other.id, "intruder"))
            .await
            .unwrap(),
        "existing id must not be inserted again"
    );

    let row = sources.get(&id).await.unwrap().expect("row still exists");
    assert_eq!(row.tenant_id, owner.id);
    assert_eq!(row.name, "owned");

    sources.delete_cascade(&owner.id, &id).await.unwrap();
    tenants.delete_cascade(&other.id).await.unwrap();
    tenants.delete_cascade(&owner.id).await.unwrap();
}

/// Serialises the audit tests that share the **global** `audit_logs` table.
///
/// `purge_once` and `fetch_older_than` are not tenant-scoped — a live retention
/// purge deletes rows for *every* tenant older than the cutoff. Run in parallel
/// (the default), a purge in one test steals rows from another test's
/// assertions. The tenant-scoped tests take the lock too: they never delete
/// other tenants' rows themselves, but a parallel *global* purge can still
/// steal the rows they assert on. These tests take this lock so they never
/// overlap.
static AUDIT_TABLE_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();

async fn lock_audit_table() -> tokio::sync::MutexGuard<'static, ()> {
    AUDIT_TABLE_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

/// Insert an audit row with an explicit `created_at` (the repo always stamps
/// `NOW()`), so the retention cutoff can be exercised deterministically.
async fn insert_audit_at(pool: &PgPool, tenant: &str, tool: &str, created_at: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO audit_logs (tenant_id, tool_name, status, created_at) \
         VALUES ($1, $2, 'ok', $3::timestamptz) RETURNING id",
    )
    .bind(tenant)
    .bind(tool)
    .bind(created_at)
    .fetch_one(pool)
    .await
    .expect("insert audit row")
}

#[tokio::test]
async fn audit_repo_fetches_oldest_first_and_deletes_by_id() {
    let Some(pool) = setup().await else { return };
    let _guard = lock_audit_table().await;
    let repo = AuditRepo::new(pool.clone());
    let tenant = uid();

    let old1 = insert_audit_at(&pool, &tenant, "old-1", "2000-01-01T00:00:00Z").await;
    let old2 = insert_audit_at(&pool, &tenant, "old-2", "2000-01-02T00:00:00Z").await;
    let recent = insert_audit_at(&pool, &tenant, "recent", "2999-01-01T00:00:00Z").await;
    let cutoff = "2001-01-01T00:00:00Z"
        .parse::<chrono::DateTime<chrono::Utc>>()
        .unwrap();

    // Scope every read to **this** tenant: the test database is shared, and other
    // retention tests deliberately leave expired rows behind for their own
    // tenants (e.g. `retention_global_pass_excludes_overridden_tenants`). A global
    // `fetch_older_than` would therefore race with them and could pick up a
    // foreign "oldest" row — the per-tenant variant is exactly the contract this
    // test is about (oldest-first + limit + delete by id).
    //
    // `limit` caps the batch and rows come back oldest-first.
    let batch = repo
        .fetch_older_than_for_tenant(cutoff, 1, &tenant)
        .await
        .expect("fetch one");
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].id, old1, "oldest row first");

    // Only rows strictly before the cutoff, never the recent one.
    let all = repo
        .fetch_older_than_for_tenant(cutoff, 100, &tenant)
        .await
        .expect("fetch all");
    let ids: Vec<i64> = all.iter().map(|row| row.id).collect();
    assert_eq!(ids, vec![old1, old2]);
    assert!(!ids.contains(&recent));

    // Deletion is by id, transactional, and reports the affected count.
    assert_eq!(repo.delete_ids(&[]).await.expect("empty delete"), 0);
    assert_eq!(repo.delete_ids(&[old1, old2]).await.expect("delete"), 2);
    assert_eq!(repo.delete_ids(&[old1]).await.expect("re-delete"), 0);
    assert!(repo
        .fetch_older_than_for_tenant(cutoff, 100, &tenant)
        .await
        .expect("fetch after delete")
        .is_empty());
}

#[tokio::test]
async fn retention_purges_expired_rows_and_archives_them_first() {
    let Some(pool) = setup().await else { return };
    let _guard = lock_audit_table().await;
    let repo = AuditRepo::new(pool.clone());
    let tenant = uid();

    // A 2000-dated row is expired by a 20-year window; a far-future row is not.
    let old = insert_audit_at(&pool, &tenant, "expired", "2000-01-01T00:00:00Z").await;
    let recent = insert_audit_at(&pool, &tenant, "kept", "2999-01-01T00:00:00Z").await;

    let dir = std::env::temp_dir().join(format!("dsrc-retention-{}", uid()));
    let audit = AuditConfig {
        enabled: true,
        retention_days: 7_300, // cutoff ≈ 2006 → only the 2000 row expires
        cleanup_interval_secs: 3_600,
        archive_dir: dir.to_string_lossy().into_owned(),
    };

    let report = purge_once(&repo, &audit, &[]).await.expect("purge");
    assert!(report.deleted >= 1, "expired row should be purged");
    assert_eq!(
        report.archived_rows, report.deleted,
        "archive precedes delete"
    );

    // The expired row is gone; the recent one survives.
    let page = repo
        .query(&AuditQuery::for_tenant(&tenant))
        .await
        .expect("query tenant");
    let ids: Vec<i64> = page.items.iter().map(|row| row.id).collect();
    assert!(!ids.contains(&old), "expired row must be deleted");
    assert!(ids.contains(&recent), "recent row must survive");

    // Exactly one archive file, with the frozen header and the purged row.
    let files: Vec<_> = std::fs::read_dir(&dir)
        .expect("archive dir")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(files.len(), 1, "one archive file per run");
    let content = std::fs::read_to_string(files[0].path()).expect("read archive");
    assert!(content.starts_with(&CSV_HEADER.join(",")), "frozen header");
    assert!(content.contains("expired"), "purged row archived");

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn count_expired_previews_without_deleting() {
    let Some(pool) = setup().await else { return };
    let _guard = lock_audit_table().await;
    let repo = AuditRepo::new(pool.clone());
    let tenant = uid();

    insert_audit_at(&pool, &tenant, "expired-a", "2000-01-01T00:00:00Z").await;
    insert_audit_at(&pool, &tenant, "expired-b", "2001-01-01T00:00:00Z").await;
    insert_audit_at(&pool, &tenant, "kept", "2999-01-01T00:00:00Z").await;

    let audit = AuditConfig {
        enabled: true,
        retention_days: 7_300, // cutoff ≈ 2006 → both 2000/2001 rows expire
        cleanup_interval_secs: 3_600,
        archive_dir: String::new(),
    };

    // The preview counts what a purge would delete and mutates nothing.
    let counted = count_expired(&repo, &audit).await.expect("count expired");
    assert!(counted >= 2, "both expired rows counted, got {counted}");

    let report = purge_once(&repo, &audit, &[]).await.expect("purge");
    assert!(
        report.deleted >= counted,
        "dry-run undercounted: preview {counted} vs deleted {}",
        report.deleted
    );
    assert_eq!(report.archived_rows, 0, "no archive dir ⇒ no archival");
}

#[tokio::test]
async fn retention_purge_tenant_once_touches_only_that_tenant() {
    let Some(pool) = setup().await else { return };
    let _guard = lock_audit_table().await;
    let repo = AuditRepo::new(pool.clone());
    let scoped = uid();
    let bystander = uid();

    let scoped_old = insert_audit_at(&pool, &scoped, "expired", "2000-01-01T00:00:00Z").await;
    let scoped_recent = insert_audit_at(&pool, &scoped, "kept", "2999-01-01T00:00:00Z").await;
    let bystander_old = insert_audit_at(&pool, &bystander, "expired", "2000-01-01T00:00:00Z").await;

    let audit = AuditConfig {
        enabled: true,
        retention_days: 7_300, // cutoff ≈ 2006
        cleanup_interval_secs: 3_600,
        archive_dir: String::new(),
    };

    let report = purge_tenant_once(&repo, &audit, &scoped)
        .await
        .expect("purge tenant");
    assert_eq!(report.deleted, 1, "only the scoped tenant's expired row");

    // The scoped tenant lost exactly its expired row.
    let page = repo
        .query(&AuditQuery::for_tenant(&scoped))
        .await
        .expect("query scoped tenant");
    let ids: Vec<i64> = page.items.iter().map(|row| row.id).collect();
    assert!(!ids.contains(&scoped_old), "expired row must be deleted");
    assert!(ids.contains(&scoped_recent), "recent row must survive");

    // The bystander tenant is untouched — per-tenant passes never overlap.
    let other = repo
        .query(&AuditQuery::for_tenant(&bystander))
        .await
        .expect("query bystander tenant");
    let other_ids: Vec<i64> = other.items.iter().map(|row| row.id).collect();
    assert!(
        other_ids.contains(&bystander_old),
        "another tenant's expired row must survive a per-tenant purge"
    );
}

#[tokio::test]
async fn retention_global_pass_excludes_overridden_tenants() {
    let Some(pool) = setup().await else { return };
    let _guard = lock_audit_table().await;
    let repo = AuditRepo::new(pool.clone());
    let plain = uid();
    let overridden = uid();

    let plain_old = insert_audit_at(&pool, &plain, "expired", "2000-01-01T00:00:00Z").await;
    let overridden_old =
        insert_audit_at(&pool, &overridden, "expired", "2000-01-01T00:00:00Z").await;

    let audit = AuditConfig {
        enabled: true,
        retention_days: 7_300, // cutoff ≈ 2006
        cleanup_interval_secs: 3_600,
        archive_dir: String::new(),
    };

    // The global pass skips the tenant that carries its own (longer) override.
    let excluded = vec![overridden.clone()];
    let report = purge_once(&repo, &audit, &excluded)
        .await
        .expect("purge global");
    // Other parallel suites may also have expired rows; the assertion that
    // matters is below (plain purged, overridden survives), not the global count.
    assert!(report.deleted >= 1, "at least the plain tenant's row");

    let plain_ids: Vec<i64> = repo
        .query(&AuditQuery::for_tenant(&plain))
        .await
        .expect("query plain tenant")
        .items
        .iter()
        .map(|row| row.id)
        .collect();
    assert!(!plain_ids.contains(&plain_old), "plain tenant purged");

    let overridden_ids: Vec<i64> = repo
        .query(&AuditQuery::for_tenant(&overridden))
        .await
        .expect("query overridden tenant")
        .items
        .iter()
        .map(|row| row.id)
        .collect();
    assert!(
        overridden_ids.contains(&overridden_old),
        "excluded tenant's rows must survive the global pass"
    );
}

#[tokio::test]
async fn count_expired_for_tenant_previews_one_tenant() {
    let Some(pool) = setup().await else { return };
    let _guard = lock_audit_table().await;
    let repo = AuditRepo::new(pool.clone());
    let scoped = uid();
    let bystander = uid();

    insert_audit_at(&pool, &scoped, "expired-a", "2000-01-01T00:00:00Z").await;
    insert_audit_at(&pool, &scoped, "expired-b", "2001-01-01T00:00:00Z").await;
    insert_audit_at(&pool, &bystander, "expired", "2000-01-01T00:00:00Z").await;

    let audit = AuditConfig {
        enabled: true,
        retention_days: 7_300, // cutoff ≈ 2006
        cleanup_interval_secs: 3_600,
        archive_dir: String::new(),
    };

    // Exact counts: the rows belong to fresh tenants and the table is locked,
    // so nothing else can purge between the count and the assertion.
    assert_eq!(
        count_expired_for_tenant(&repo, &audit, &scoped)
            .await
            .expect("count scoped tenant"),
        2,
        "both of the scoped tenant's expired rows"
    );
    assert_eq!(
        count_expired_for_tenant(&repo, &audit, &bystander)
            .await
            .expect("count bystander tenant"),
        1,
        "only the bystander's own row"
    );
    assert!(
        count_expired(&repo, &audit).await.expect("count global") >= 3,
        "the global preview still sees every tenant (plus any parallel rows)"
    );
}

#[tokio::test]
async fn tenants_with_retention_override_lists_and_validates() {
    let Some(pool) = setup().await else { return };
    let repo = SettingsRepo::new(pool.clone());
    let tenant = uid();
    let key = format!("audit.retention_days.{tenant}");

    // Canonical flow: a tenant writes its own override.
    repo.set(&tenant, &key, &serde_json::json!(90))
        .await
        .expect("set override");
    assert_eq!(
        repo.get(&tenant, &key).await.unwrap(),
        Some(serde_json::json!(90)),
        "override round-trips"
    );

    // A malformed override key is written directly — bypassing the whitelist,
    // as a legacy row or a bad writer could — and must be skipped by the
    // listing rather than poisoning it.
    sqlx::query(
        "INSERT INTO settings (tenant_id, key, value) VALUES ($1, $2, $3) \
         ON CONFLICT (tenant_id, key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(&tenant)
    .bind("audit.retention_days.bad/id")
    .bind(serde_json::json!(1))
    .execute(&pool)
    .await
    .expect("insert malformed override");

    let tenants = repo
        .tenants_with_retention_override()
        .await
        .expect("list overrides");
    assert!(
        tenants.contains(&tenant),
        "the well-formed override is listed"
    );
    assert!(
        !tenants.iter().any(|t| t.contains('/')),
        "malformed keys are skipped, not parsed"
    );
}

/// BE4 (§5.4.1): the cascade clears every tenant-scoped table in one
/// transaction, leaves other tenants alone, and reports per-table counts.
/// `delete_if_empty` keeps its original "empty only" semantics.
#[tokio::test]
async fn tenant_cascade_delete_clears_children_and_spares_others() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let doomed = tenants
        .create(NewTenant::new(uid(), "doomed"))
        .await
        .unwrap();
    let other = tenants
        .create(NewTenant::new(uid(), "bystander"))
        .await
        .unwrap();

    seed_tenant_rows(&pool, &doomed.id).await;
    seed_tenant_rows(&pool, &other.id).await;

    let counts = tenants
        .delete_cascade(&doomed.id)
        .await
        .expect("cascade should run")
        .expect("tenant exists");
    assert_eq!(
        counts,
        TenantCascadeCounts {
            tool_usage_daily: 1,
            role_grants: 1,
            tool_policies: 1,
            settings: 1,
            audit_logs: 1,
            api_keys: 1,
            external_mcp_targets: 1,
            datasources: 1,
            column_masks: 1,
            admin_changes: 1,
            mask_policies: 1,
            tenant_tags: 1,
            users: 1,
            tenants: 1,
        }
    );

    for table in TENANT_TABLES {
        assert_eq!(
            count_in(&pool, table, &doomed.id).await,
            0,
            "{table} of the deleted tenant must be empty"
        );
        assert_eq!(
            count_in(&pool, table, &other.id).await,
            1,
            "{table} of another tenant must survive"
        );
    }
    assert!(tenants.get(&doomed.id).await.unwrap().is_none());
    assert!(tenants.get(&other.id).await.unwrap().is_some());

    // Unknown id: nothing deleted, `None` so the handler can answer 404.
    assert!(tenants
        .delete_cascade(&uid())
        .await
        .expect("unknown tenant should not error")
        .is_none());

    // The non-cascade channel still refuses a tenant that owns rows.
    let err = tenants
        .delete_if_empty(&other.id)
        .await
        .expect_err("occupied tenant must conflict");
    assert!(matches!(err, PlatformError::Conflict(_)), "got {err:?}");

    // Clean up the bystander through the cascade channel.
    tenants
        .delete_cascade(&other.id)
        .await
        .expect("cleanup cascade")
        .expect("bystander exists");
}

/// §5.4.2: derived rows do not block the empty-delete channel but are still
/// cleared; mask policies and admin change history block it until cascade=true.
#[tokio::test]
async fn tenant_delete_empty_channel_cleans_derived_rows_but_blocks_on_owned_data() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());

    // Derived-only tenant: column_masks (no FK) + tenant_tags (FK cascade).
    let derived = tenants
        .create(NewTenant::new(uid(), "derived-only"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO column_masks (tenant_id, datasource_id, column_name, strategy) \
         VALUES ($1, $2, 'email', 'full')",
    )
    .bind(&derived.id)
    .bind(uid())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO tenant_tags (tenant_id, name) VALUES ($1, 'legacy')")
        .bind(&derived.id)
        .execute(&pool)
        .await
        .unwrap();

    assert!(tenants.delete_if_empty(&derived.id).await.unwrap());
    assert_eq!(count_in(&pool, "column_masks", &derived.id).await, 0);
    assert_eq!(count_in(&pool, "tenant_tags", &derived.id).await, 0);
    assert!(tenants.get(&derived.id).await.unwrap().is_none());

    // Mask policy: blocks the empty channel, cleared by the cascade.
    let policy_tenant = tenants
        .create(NewTenant::new(uid(), "policy-only"))
        .await
        .unwrap();
    sqlx::query("INSERT INTO mask_policies (id, tenant_id, name) VALUES ($1, $2, 'p')")
        .bind(uid())
        .bind(&policy_tenant.id)
        .execute(&pool)
        .await
        .unwrap();
    let err = tenants
        .delete_if_empty(&policy_tenant.id)
        .await
        .expect_err("mask policy must block the empty channel");
    assert!(matches!(err, PlatformError::Conflict(_)), "got {err:?}");
    let counts = tenants
        .delete_cascade(&policy_tenant.id)
        .await
        .unwrap()
        .expect("policy tenant exists");
    assert_eq!(counts.mask_policies, 1);
    assert_eq!(count_in(&pool, "mask_policies", &policy_tenant.id).await, 0);

    // Admin change history: same rule.
    let changes_tenant = tenants
        .create(NewTenant::new(uid(), "changes-only"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO admin_changes (tenant_id, actor_role, action) \
         VALUES ($1, 'admin', 'tenant.test')",
    )
    .bind(&changes_tenant.id)
    .execute(&pool)
    .await
    .unwrap();
    let err = tenants
        .delete_if_empty(&changes_tenant.id)
        .await
        .expect_err("admin change history must block the empty channel");
    assert!(matches!(err, PlatformError::Conflict(_)), "got {err:?}");
    let counts = tenants
        .delete_cascade(&changes_tenant.id)
        .await
        .unwrap()
        .expect("changes tenant exists");
    assert_eq!(counts.admin_changes, 1);
    assert_eq!(
        count_in(&pool, "admin_changes", &changes_tenant.id).await,
        0
    );
}

/// FE1 (§2.1): users and tenants honour the whitelisted sort, and equal keys
/// fall back to id in the same direction so paging stays stable.
#[tokio::test]
async fn user_and_tenant_list_page_apply_whitelisted_sort() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let users = UserRepo::new(pool);

    let tag = uid();
    let tag = &tag[..8];
    // Two equal names prove the id tie-breaker; the third is a distinct name.
    let low = tenants
        .create(NewTenant::new(format!("{tag}-a"), format!("{tag}-same")))
        .await
        .unwrap();
    let high = tenants
        .create(NewTenant::new(format!("{tag}-b"), format!("{tag}-same")))
        .await
        .unwrap();
    let zzz = tenants
        .create(NewTenant::new(format!("{tag}-c"), format!("{tag}-zzz")))
        .await
        .unwrap();

    let ascending = tenants
        .list_page(
            Some(SortSpec::new(TenantSort::Name, SortDirection::Asc)),
            100,
            0,
        )
        .await
        .unwrap();
    let ids: Vec<&str> = ascending
        .iter()
        .map(|tenant| tenant.id.as_str())
        .filter(|id| id.starts_with(tag))
        .collect();
    assert_eq!(
        ids,
        vec![low.id.as_str(), high.id.as_str(), zzz.id.as_str()],
        "name ASC, id ASC"
    );

    let descending = tenants
        .list_page(
            Some(SortSpec::new(TenantSort::Name, SortDirection::Desc)),
            100,
            0,
        )
        .await
        .unwrap();
    let ids: Vec<&str> = descending
        .iter()
        .map(|tenant| tenant.id.as_str())
        .filter(|id| id.starts_with(tag))
        .collect();
    assert_eq!(
        ids,
        vec![zzz.id.as_str(), high.id.as_str(), low.id.as_str()],
        "name DESC, id DESC"
    );

    for (username, role) in [
        (format!("{tag}-u-b"), Role::Viewer),
        (format!("{tag}-u-a"), Role::Admin),
        (format!("{tag}-u-c"), Role::Operator),
    ] {
        users
            .create(NewUser::new(uid(), &low.id, username, "hash", role))
            .await
            .unwrap();
    }

    let sorted = users
        .list_page(
            &low.id,
            Some(SortSpec::new(UserSort::Username, SortDirection::Asc)),
            100,
            0,
        )
        .await
        .unwrap();
    let usernames: Vec<String> = sorted.into_iter().map(|user| user.username).collect();
    assert_eq!(
        usernames,
        vec![
            format!("{tag}-u-a"),
            format!("{tag}-u-b"),
            format!("{tag}-u-c")
        ],
        "username ASC"
    );

    // No sort keeps the original created-at order (and still pages).
    let default_page = users.list_page(&low.id, None, 2, 1).await.unwrap();
    assert_eq!(default_page.len(), 2, "default order still paginates");
}

/// FE1 (§2.1): datasources and audit logs honour the whitelisted sort too.
#[tokio::test]
async fn datasource_and_audit_list_apply_whitelisted_sort() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let tenant = tenants
        .create(NewTenant::new(uid(), "sort-tenant"))
        .await
        .unwrap();

    let repo = DataSourceRepo::new(pool.clone());
    let tag = uid();
    let tag = &tag[..8];
    for (suffix, status) in [
        ("b", DataSourceStatus::Enabled),
        ("a", DataSourceStatus::Disabled),
        ("c", DataSourceStatus::Enabled),
    ] {
        repo.save(&DataSourceRecord {
            id: uid(),
            tenant_id: tenant.id.clone(),
            name: format!("{tag}-{suffix}"),
            db_type: DatabaseType::Postgres,
            host: Some("pg.internal".into()),
            port: Some(5432),
            database: Some("app".into()),
            username: Some("reader".into()),
            credential_ref: serde_json::json!({ "type": "env", "var": "PG_PASSWORD" }),
            credential_enc: None,
            key_version: None,
            pool_config: serde_json::json!({}),
            readonly: true,
            write_enabled: false,
            ssh_tunnel: None,
            ssh_secret_enc: None,
            ssh_key_version: None,
            allowed_schemas: vec![],
            status,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            tags: Vec::new(),
        })
        .await
        .unwrap();
    }

    let by_name = DataSourceFilter {
        sort: Some(SortSpec::new(DataSourceSort::Name, SortDirection::Asc)),
        ..Default::default()
    };
    let names: Vec<String> = repo
        .list_by_tenant(&tenant.id, &by_name)
        .await
        .unwrap()
        .into_iter()
        .map(|record| record.name)
        .collect();
    assert_eq!(
        names,
        vec![format!("{tag}-a"), format!("{tag}-b"), format!("{tag}-c")],
        "name ASC"
    );

    let by_status = DataSourceFilter {
        sort: Some(SortSpec::new(DataSourceSort::Status, SortDirection::Asc)),
        ..Default::default()
    };
    let statuses: Vec<DataSourceStatus> = repo
        .list_by_tenant(&tenant.id, &by_status)
        .await
        .unwrap()
        .into_iter()
        .map(|record| record.status)
        .collect();
    assert_eq!(
        statuses.first(),
        Some(&DataSourceStatus::Disabled),
        "status ASC puts disabled before enabled"
    );

    let audit = AuditRepo::new(pool);
    for suffix in ["b", "a", "c"] {
        audit
            .record(&NewAuditLog::new(
                &tenant.id,
                format!("{tag}-{suffix}"),
                "ok",
            ))
            .await
            .unwrap();
    }
    let mut query = AuditQuery::for_tenant(&tenant.id);
    query.sort = Some(SortSpec::new(AuditSort::ToolName, SortDirection::Asc));
    let tools: Vec<String> = audit
        .query(&query)
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|log| log.tool_name)
        .collect();
    assert_eq!(
        tools,
        vec![format!("{tag}-a"), format!("{tag}-b"), format!("{tag}-c")],
        "tool_name ASC"
    );
}

/// Contract behind `platform-cli db migrate` + `PLATFORM_SKIP_MIGRATE`: after
/// `setup()` nothing is pending, and tenant seeding is idempotent (the Job and
/// the server may both run it).
#[tokio::test]
async fn migrations_and_tenant_seeding_are_idempotent() {
    let Some(pool) = setup().await else { return };
    let storage = platform_storage::Storage::new(pool);
    assert!(
        storage.pending_migrations().await.unwrap().is_empty(),
        "setup() ran the embedded migrations, so none may be pending"
    );

    let tenant = format!("seed-{}", uid());
    let created = platform_storage::bootstrap::ensure_tenant(&storage, &tenant, &tenant)
        .await
        .unwrap();
    assert!(created, "first call creates the tenant");

    let created_again = platform_storage::bootstrap::ensure_tenant(&storage, &tenant, &tenant)
        .await
        .unwrap();
    assert!(!created_again, "second call is a no-op");
}

/// `NULLS LAST`（docs/interfaces.md §2.1）：`audit_logs.result_rows` 是唯一可空的可排序列，
/// 排序时「未知」必须沉底 —— 无论 asc 还是 desc。PostgreSQL 的默认行为是方向相关的
/// （ASC ⇒ NULLS LAST / DESC ⇒ NULLS FIRST），所以这里必须显式钉住，否则 `result_rows DESC`
/// 会把「没有行数」的记录顶到最前面。
#[tokio::test]
async fn audit_nulls_sort_last_in_both_directions() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let tenant = tenants
        .create(NewTenant::new(uid(), "nulls-last"))
        .await
        .unwrap();

    let audit = AuditRepo::new(pool.clone());
    let tag = uid();
    let tag = &tag[..8];
    for (suffix, rows) in [
        ("none", None),
        ("small", Some(5_i32)),
        ("big", Some(50_i32)),
    ] {
        let mut entry = NewAuditLog::new(&tenant.id, format!("{tag}-{suffix}"), "ok");
        entry.result_rows = rows;
        audit.record(&entry).await.unwrap();
    }

    let ordered = |direction: SortDirection| {
        let mut query = AuditQuery::for_tenant(&tenant.id);
        query.sort = Some(SortSpec::new(AuditSort::ResultRows, direction));
        let audit = audit.clone();
        async move {
            audit
                .query(&query)
                .await
                .unwrap()
                .items
                .into_iter()
                .map(|log| log.tool_name)
                .collect::<Vec<_>>()
        }
    };

    let asc = ordered(SortDirection::Asc).await;
    assert_eq!(
        asc,
        vec![
            format!("{tag}-small"),
            format!("{tag}-big"),
            format!("{tag}-none")
        ],
        "result_rows ASC：5 → 50 → NULL（NULL 必须沉底，而不是 PostgreSQL 默认的沉底碰巧一致）"
    );

    let desc = ordered(SortDirection::Desc).await;
    assert_eq!(
        desc,
        vec![
            format!("{tag}-big"),
            format!("{tag}-small"),
            format!("{tag}-none")
        ],
        "result_rows DESC：50 → 5 → NULL（关键用例：默认行为会把 NULL 顶到最前）"
    );
}

/// M10 §18.1 — the storage layer is the last line of the tenant boundary: a
/// tenant's reads must never return another tenant's rows. Counts are asserted
/// **exactly** (not "non-empty"), so an over-broad query fails instead of
/// passing on a table that happens to be populated.
///
/// Reverse verification: dropping the tenant predicate (WHERE tenant_id = $1)
/// from DataSourceRepo::list_by_tenant, ToolPolicyRepo::list_by_datasource or
/// RoleGrantRepo::list_for_role makes each of B's reads also return A's rows, so
/// the exact-count assertions below fail; restoring it turns them green again.
#[tokio::test]
async fn tenant_isolation_hides_other_tenants_sources_policies_and_grants() {
    let Some(pool) = setup().await else { return };
    let tenants = TenantRepo::new(pool.clone());
    let tenant_a = tenants
        .create(NewTenant::new(uid(), "isolation-a"))
        .await
        .unwrap();
    let tenant_b = tenants
        .create(NewTenant::new(uid(), "isolation-b"))
        .await
        .unwrap();
    seed_tenant_rows(&pool, &tenant_a.id).await;
    seed_tenant_rows(&pool, &tenant_b.id).await;

    // A-only extra rows, so isolation is proven by content as well as by count.
    let sources = DataSourceRepo::new(pool.clone());
    let a_extra = format!("iso-a-extra-{}", uid());
    sources
        .save(&sample_source(&a_extra, &tenant_a.id, "a-extra"))
        .await
        .unwrap();

    let filter = DataSourceFilter::default();
    let a_sources = sources.list_by_tenant(&tenant_a.id, &filter).await.unwrap();
    let b_sources = sources.list_by_tenant(&tenant_b.id, &filter).await.unwrap();
    assert_eq!(a_sources.len(), 2, "tenant A owns its own two sources");
    assert_eq!(b_sources.len(), 1, "tenant B owns only its own source");
    assert!(a_sources.iter().all(|s| s.tenant_id == tenant_a.id));
    assert!(b_sources.iter().all(|s| s.tenant_id == tenant_b.id));
    let a_ids: Vec<&str> = a_sources.iter().map(|s| s.id.as_str()).collect();
    assert!(
        b_sources.iter().all(|s| !a_ids.contains(&s.id.as_str())),
        "tenant B must not see any of tenant A's sources"
    );

    // Tool policies: B has no rows on A's source, and the loaded table is keyed
    // by tenant as well, so a cross-tenant lookup returns nothing.
    let policies = ToolPolicyRepo::new(pool.clone());
    policies
        .upsert(&NewToolPolicy::new(
            &tenant_a.id,
            &a_extra,
            "list_tables",
            ToolPolicy::default(),
        ))
        .await
        .unwrap();
    let a_policies = policies
        .list_by_datasource(&tenant_a.id, &a_extra)
        .await
        .unwrap();
    let b_policies = policies
        .list_by_datasource(&tenant_b.id, &a_extra)
        .await
        .unwrap();
    assert_eq!(a_policies.len(), 1);
    assert!(
        b_policies.is_empty(),
        "tenant B reads no policy of A's source"
    );

    let table = policies.load_table().await.unwrap();
    assert!(table.get(&tenant_a.id, &a_extra, "list_tables").is_some());
    assert!(
        table.get(&tenant_b.id, &a_extra, "list_tables").is_none(),
        "the loaded policy table is scoped by tenant"
    );

    // Role grants: A's extra audit:read allow must not show up for B, neither in
    // the list nor through the shared authorization rule.
    let grant_repo = RoleGrantRepo::new(pool.clone());
    grant_repo
        .replace_for_role(
            &tenant_a.id,
            Role::Viewer,
            &[
                Grant::new(GrantKind::Operation, "audit:read", true),
                Grant::new(GrantKind::Tool, "execute_query", true),
            ],
        )
        .await
        .unwrap();
    let a_grants = grant_repo
        .list_for_role(&tenant_a.id, Role::Viewer)
        .await
        .unwrap();
    let b_grants = grant_repo
        .list_for_role(&tenant_b.id, Role::Viewer)
        .await
        .unwrap();
    assert_eq!(a_grants.len(), 2);
    assert_eq!(b_grants.len(), 1);
    assert!(a_grants.iter().all(|g| g.tenant_id == tenant_a.id));
    assert!(b_grants
        .iter()
        .all(|g| g.tenant_id == tenant_b.id && g.target != "audit:read"));

    let store = GrantStore::new();
    store.replace(grant_repo.load_table().await.unwrap());
    let viewer_a = TenantContext::new(&tenant_a.id, Role::Viewer);
    let viewer_b = TenantContext::new(&tenant_b.id, Role::Viewer);
    assert!(store.authorize_operation(&viewer_a, Permission::AuditRead));
    assert!(
        !store.authorize_operation(&viewer_b, Permission::AuditRead),
        "tenant A's explicit allow must not leak into tenant B"
    );
}

/// §36: tags are per-tenant, AND-filtered, and rename/delete fan out through the
/// registry in one transaction.
#[tokio::test]
async fn datasource_tags_filter_and_registry_rename_delete() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "tag-tenant"))
        .await
        .unwrap();
    let other = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "tag-other"))
        .await
        .unwrap();
    let repo = DataSourceRepo::new(pool.clone());
    let tags = TagRepo::new(pool.clone());

    let mut a = sample_source(&uid(), &tenant.id, "tag-a");
    a.tags = vec!["prod".into(), "core".into()];
    repo.save(&a).await.unwrap();
    let mut b = sample_source(&uid(), &tenant.id, "tag-b");
    b.tags = vec!["prod".into()];
    repo.save(&b).await.unwrap();
    let mut foreign = sample_source(&uid(), &other.id, "tag-c");
    foreign.tags = vec!["prod".into()];
    repo.save(&foreign).await.unwrap();

    // Registry is filled by the write path and counted per tenant.
    let listed = tags.list(&tenant.id).await.unwrap();
    let prod = listed.iter().find(|tag| tag.name == "prod").expect("prod");
    assert_eq!(prod.datasource_count, 2);
    assert!(tags
        .list(&other.id)
        .await
        .unwrap()
        .iter()
        .all(|tag| tag.name != "core"));

    // AND semantics: only the source carrying both tags matches.
    let both = repo
        .list_by_tenant(
            &tenant.id,
            &DataSourceFilter {
                tags: vec!["prod".into(), "core".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(both.len(), 1);
    assert_eq!(both[0].id, a.id);

    let prod_only = repo
        .list_by_tenant(
            &tenant.id,
            &DataSourceFilter {
                tags: vec!["prod".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(prod_only.len(), 2, "other tenant's source must not leak");

    // Rename fans out to every bound source.
    assert_eq!(
        tags.rename(&tenant.id, "prod", "production").await.unwrap(),
        TagRenameOutcome::Renamed
    );
    let renamed = repo.get(&a.id).await.unwrap().unwrap();
    assert!(renamed.tags.contains(&"production".to_string()));

    // A referenced tag cannot be deleted without force.
    assert_eq!(
        tags.delete(&tenant.id, "production", false).await.unwrap(),
        TagDeleteOutcome::InUse(2)
    );
    assert_eq!(
        tags.delete(&tenant.id, "production", true).await.unwrap(),
        TagDeleteOutcome::Deleted(2)
    );
    let unbound = repo.get(&b.id).await.unwrap().unwrap();
    assert!(unbound.tags.is_empty(), "force delete unbinds every source");
}

/// §38: expiry blocks verification, rotation invalidates the old secret, and a
/// metadata patch leaves the live secret working.
#[tokio::test]
async fn api_key_expiry_rotation_and_metadata_patch() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "key-tenant"))
        .await
        .unwrap();
    let repo = ApiKeyRepo::new(pool.clone());

    let expired = repo
        .create(NewApiKey {
            tenant_id: tenant.id.clone(),
            name: "expired".into(),
            role: Role::Viewer,
            datasource_ids: Vec::new(),
            expires_at: Some(chrono::Utc::now() - chrono::Duration::days(1)),
        })
        .await
        .unwrap();
    assert!(
        repo.verify(&expired.raw_key).await.unwrap().is_none(),
        "expired keys must not verify"
    );

    let live = repo
        .create(NewApiKey {
            tenant_id: tenant.id.clone(),
            name: "live".into(),
            role: Role::Viewer,
            datasource_ids: Vec::new(),
            expires_at: None,
        })
        .await
        .unwrap();
    assert!(repo.verify(&live.raw_key).await.unwrap().is_some());

    let rotated = repo
        .rotate_in_tenant(&tenant.id, &live.key.id)
        .await
        .unwrap()
        .expect("live key rotates");
    assert!(
        repo.verify(&live.raw_key).await.unwrap().is_none(),
        "old secret must die on rotation"
    );
    assert_eq!(
        repo.verify(&rotated.raw_key).await.unwrap().unwrap().id,
        live.key.id
    );

    let updated = repo
        .update_in_tenant(
            &tenant.id,
            &live.key.id,
            "renamed",
            Role::Operator,
            &[],
            Some(chrono::Utc::now() + chrono::Duration::days(1)),
        )
        .await
        .unwrap()
        .expect("live key updates");
    assert_eq!(updated.name, "renamed");
    assert_eq!(updated.role, Role::Operator);
    assert!(
        repo.verify(&rotated.raw_key).await.unwrap().is_some(),
        "metadata patch must not rotate the secret"
    );
}

/// §37: policy rules merge with local masks (local wins), binding is a live
/// reference, and a bound policy cannot be deleted.
#[tokio::test]
async fn mask_policy_binding_merge_and_delete_guard() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "mask-tenant"))
        .await
        .unwrap();
    let other = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "mask-other"))
        .await
        .unwrap();
    let sources = DataSourceRepo::new(pool.clone());
    let masks = ColumnMaskRepo::new(pool.clone());
    let policies = MaskPolicyRepo::new(pool.clone());

    let bound = sample_source(&uid(), &tenant.id, "mask-bound");
    sources.save(&bound).await.unwrap();
    let free = sample_source(&uid(), &tenant.id, "mask-free");
    sources.save(&free).await.unwrap();

    let policy = policies
        .create(
            &tenant.id,
            "pii",
            &[
                ColumnMask {
                    column: "email".into(),
                    strategy: MaskStrategy::Full,
                    updated_at: None,
                },
                ColumnMask {
                    column: "phone".into(),
                    strategy: MaskStrategy::Partial,
                    updated_at: None,
                },
            ],
        )
        .await
        .unwrap();

    assert!(policies
        .bind(&tenant.id, &bound.id, Some(&policy.id))
        .await
        .unwrap());
    assert_eq!(
        policies.binding(&tenant.id, &bound.id).await.unwrap(),
        Some(policy.id.clone())
    );

    let effective = masks.effective_list(&tenant.id, &bound.id).await.unwrap();
    assert_eq!(effective.len(), 2, "policy rules apply to a bound source");
    assert!(masks
        .effective_list(&tenant.id, &free.id)
        .await
        .unwrap()
        .is_empty());

    // Local override wins on the same column (§37.3).
    masks
        .replace(
            &tenant.id,
            &bound.id,
            &[ColumnMask {
                column: "email".into(),
                strategy: MaskStrategy::Null,
                updated_at: None,
            }],
        )
        .await
        .unwrap();
    let effective = masks.effective_list(&tenant.id, &bound.id).await.unwrap();
    let email = effective
        .iter()
        .find(|mask| mask.column == "email")
        .unwrap();
    assert_eq!(email.strategy, MaskStrategy::Null);
    let phone = effective
        .iter()
        .find(|mask| mask.column == "phone")
        .unwrap();
    assert_eq!(phone.strategy, MaskStrategy::Partial);

    // Bound policy cannot be deleted.
    assert_eq!(
        policies.delete(&tenant.id, &policy.id).await.unwrap(),
        DeletePolicyOutcome::Bound(1)
    );

    // Unbinding drops the inherited rules but keeps the local override.
    assert!(policies.bind(&tenant.id, &bound.id, None).await.unwrap());
    let local_only = masks.effective_list(&tenant.id, &bound.id).await.unwrap();
    assert_eq!(local_only.len(), 1);
    assert_eq!(local_only[0].column, "email");

    // Cross-tenant binding is refused.
    let foreign = policies.create(&other.id, "foreign", &[]).await.unwrap();
    assert!(!policies
        .bind(&tenant.id, &bound.id, Some(&foreign.id))
        .await
        .unwrap());

    assert_eq!(
        policies.delete(&tenant.id, &policy.id).await.unwrap(),
        DeletePolicyOutcome::Deleted
    );
}

/// §46.3: the three SSH columns must round-trip through insert / get / update,
/// and the DB CHECK must reject a secret without a tunnel.
#[tokio::test]
async fn ssh_tunnel_columns_round_trip_and_enforce_check() {
    let Some(pool) = setup().await else { return };
    let tenant = TenantRepo::new(pool.clone())
        .create(NewTenant::new(uid(), "ssh-tenant"))
        .await
        .unwrap();
    let repo = DataSourceRepo::new(pool);
    let id = uid();
    let tunnel = serde_json::json!({
        "host": "bastion.example.com",
        "port": 22,
        "user": "gateway",
        "auth": "password",
        "host_key_sha256": "SHA256:6H1L1Fb9qBp2KoCiEsW3NAAM1um3XcvCu9ibYLPG5ho",
        "connect_timeout_secs": 10,
        "keepalive_secs": 30
    });
    let secret_v1 = r#"{"type":"encrypted","ciphertext":"AAA","nonce":"BBB","key_version":1}"#;
    let secret_v2 = r#"{"type":"encrypted","ciphertext":"CCC","nonce":"DDD","key_version":2}"#;

    let mut ds = DataSourceRecord {
        id: id.clone(),
        tenant_id: tenant.id.clone(),
        name: "tunneled".into(),
        db_type: DatabaseType::Postgres,
        host: Some("pg.internal".into()),
        port: Some(5432),
        database: Some("analytics".into()),
        username: Some("readonly".into()),
        credential_ref: serde_json::json!({ "type": "env", "var": "PG_PASSWORD" }),
        credential_enc: None,
        key_version: None,
        pool_config: serde_json::json!({ "max_connections": 10 }),
        readonly: true,
        write_enabled: false,
        ssh_tunnel: Some(tunnel.clone()),
        ssh_secret_enc: Some(secret_v1.into()),
        ssh_key_version: Some(1),
        allowed_schemas: vec!["public".into()],
        status: DataSourceStatus::Enabled,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        tags: Vec::new(),
    };
    assert!(repo.insert_new(&ds).await.unwrap());

    let got = repo.get(&id).await.unwrap().expect("exists");
    assert_eq!(got.ssh_tunnel.as_ref(), Some(&tunnel));
    assert_eq!(got.ssh_secret_enc.as_deref(), Some(secret_v1));
    assert_eq!(got.ssh_key_version, Some(1));

    // update() 写新列 —— platform-cli credential reencrypt 依赖这条路径。
    ds.ssh_secret_enc = Some(secret_v2.into());
    ds.ssh_key_version = Some(2);
    assert!(repo.update(&ds).await.unwrap());
    let got = repo.get(&id).await.unwrap().unwrap();
    assert_eq!(got.ssh_secret_enc.as_deref(), Some(secret_v2));
    assert_eq!(got.ssh_key_version, Some(2));

    // 反向：只有密钥没有隧道 —— 必须被库里的 CHECK 拒掉，而不是悄悄存成半配置。
    ds.ssh_tunnel = None;
    ds.ssh_secret_enc = Some(secret_v2.into());
    assert!(matches!(
        repo.save(&ds).await,
        Err(PlatformError::DatabaseError(_))
    ));

    // 清空三列 = 回到直连，允许。
    ds.ssh_secret_enc = None;
    ds.ssh_key_version = None;
    repo.save(&ds).await.unwrap();
    let got = repo.get(&id).await.unwrap().unwrap();
    assert!(got.ssh_tunnel.is_none());
    assert!(got.ssh_secret_enc.is_none());
    assert!(got.ssh_key_version.is_none());
}
