//! M12 P2b: platform-issued session transactions (docs/interfaces.md §20.5).
//!
//! Everything here runs against a real SQLite file with the real read-only and
//! write pools the registry builds, so "the read pool cannot see an open
//! transaction" is a property of the actual wiring, not of a mock.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use platform_core::{
    DatabaseType, GrantStore, PlatformError, PolicyStore, PolicyTable, Role, TenantContext,
    ToolPolicy,
};
use platform_datasource::{CredentialRef, DataSourceRegistry, DataSourceSpec, EnvResolver};
use platform_mcp_server::{DatabaseTools, Limits, TransactionConfig, WRITE_TOOL};
use serde_json::{json, Value};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_db_path() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut path = std::env::temp_dir();
    path.push(format!("mcp_tx_test_{}_{}.db", std::process::id(), n));
    let _ = std::fs::remove_file(&path);
    path
}

fn tx_cfg(enabled: bool) -> TransactionConfig {
    TransactionConfig {
        enabled,
        idle_timeout_secs: 60,
        max_lifetime_secs: 600,
        max_open_per_datasource: 4,
    }
}

async fn register(registry: &DataSourceRegistry, id: &str, tenant: &str, path: &Path) {
    let mut spec = DataSourceSpec::new(
        id,
        tenant,
        DatabaseType::Sqlite,
        CredentialRef::Env {
            var: "MCP_TEST_UNUSED".into(),
        },
    );
    spec.database = Some(path.to_string_lossy().to_string());
    spec.readonly = false;
    spec.write_enabled = true;
    spec.pool.max_connections = 2;
    registry
        .register_from_spec(&spec, &EnvResolver)
        .await
        .expect("sqlite registry should register");
}

fn policy_store() -> PolicyStore {
    let mut table = PolicyTable::new();
    table.insert(
        "t1",
        "local",
        WRITE_TOOL,
        ToolPolicy {
            enabled: true,
            ..ToolPolicy::default()
        },
    );
    // The second tenant needs its own enabled policy so the portability test
    // reaches the handle check instead of stopping at "tool hidden".
    table.insert(
        "t2",
        "other",
        WRITE_TOOL,
        ToolPolicy {
            enabled: true,
            ..ToolPolicy::default()
        },
    );
    let store = PolicyStore::new();
    store.replace(table);
    store
}

/// One tenant ("t1") owning `local`, plus optionally a second tenant ("t2")
/// owning `other`, which is what makes the handle-portability case real.
async fn build(cfg: TransactionConfig, with_second_tenant: bool) -> (DatabaseTools, TenantContext) {
    let registry = Arc::new(DataSourceRegistry::new());
    let path = temp_db_path();
    register(&registry, "local", "t1", &path).await;
    if with_second_tenant {
        register(&registry, "other", "t2", &temp_db_path()).await;
    }
    let tools = DatabaseTools::new(
        registry,
        Limits {
            max_rows: 100,
            max_bytes: 5 * 1024 * 1024,
            timeout_secs: 15,
            privileged_write_enabled: true,
        },
    )
    .with_policies(policy_store())
    .with_grants(GrantStore::new())
    .with_transactions(cfg);
    (tools, TenantContext::new("t1", Role::Admin))
}

async fn write(
    tools: &DatabaseTools,
    ctx: &TenantContext,
    datasource: &str,
    args: Value,
) -> Result<Value, PlatformError> {
    tools
        .call(ctx, &format!("{datasource}_{WRITE_TOOL}"), &args)
        .await
}

async fn read(tools: &DatabaseTools, ctx: &TenantContext, sql: &str) -> Value {
    tools
        .call(ctx, "local_execute_query", &json!({ "sql": sql }))
        .await
        .expect("read should succeed")
}

async fn begin(tools: &DatabaseTools, ctx: &TenantContext) -> String {
    let out = write(tools, ctx, "local", json!({ "sql": "BEGIN" }))
        .await
        .expect("BEGIN should open a transaction");
    assert_eq!(out["committed"], "pending");
    assert_eq!(out["transaction"]["state"], "open");
    out["transaction"]["id"]
        .as_str()
        .expect("transaction id")
        .to_string()
}

#[tokio::test]
async fn tcl_rejected_when_transactions_disabled() {
    let (tools, admin) = build(tx_cfg(false), false).await;
    let err = write(&tools, &admin, "local", json!({ "sql": "BEGIN" }))
        .await
        .expect_err("P1 behaviour must survive the switch being off");
    assert!(
        err.to_string().contains("TransactionControlUnsupported"),
        "{err}"
    );
    assert_eq!(err.http_status(), 400);
}

#[tokio::test]
async fn begin_commit_persists_and_the_handle_is_burned() {
    let (tools, admin) = build(tx_cfg(true), false).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "CREATE TABLE w (id INTEGER PRIMARY KEY, note TEXT)" }),
    )
    .await
    .expect("create table");

    let id = begin(&tools, &admin).await;
    assert!(id.starts_with("tx_") && id.len() == 29, "{id}");

    let inserted = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "INSERT INTO w (id, note) VALUES (1, 'open')", "transaction_id": id }),
    )
    .await
    .expect("statement inside the transaction");
    assert_eq!(inserted["committed"], "pending");
    assert_eq!(inserted["transaction"]["id"], id);

    // The read pool is a different connection: it must not see the open write.
    let during = read(&tools, &admin, "SELECT id FROM w").await;
    assert_eq!(during["row_count"], 0, "read pool saw an uncommitted row");

    let committed = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect("commit");
    assert_eq!(committed["committed"], "all");
    assert_eq!(committed["transaction"]["state"], "committed");
    assert!(
        committed["transaction"]
            .get("idle_expires_in_secs")
            .is_none(),
        "expiry fields only exist while open"
    );

    let after = read(&tools, &admin, "SELECT id FROM w").await;
    assert_eq!(after["row_count"], 1);

    // Section 20.5.3 #3: the handle dies at COMMIT.
    let err = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "INSERT INTO w (id) VALUES (2)", "transaction_id": id }),
    )
    .await
    .expect_err("a committed handle must be gone");
    assert!(
        matches!(err, PlatformError::TransactionNotFound(_)),
        "{err}"
    );
    assert_eq!(err.http_status(), 404);
}

#[tokio::test]
async fn rollback_discards_every_statement() {
    let (tools, admin) = build(tx_cfg(true), false).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "CREATE TABLE r (id INTEGER)" }),
    )
    .await
    .expect("create table");
    let id = begin(&tools, &admin).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "INSERT INTO r VALUES (7)", "transaction_id": id }),
    )
    .await
    .expect("insert");
    let out = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "ROLLBACK", "transaction_id": id }),
    )
    .await
    .expect("rollback");
    assert_eq!(out["committed"], "none");
    assert_eq!(out["transaction"]["state"], "rolled_back");
    assert_eq!(
        read(&tools, &admin, "SELECT id FROM r").await["row_count"],
        0
    );
}

#[tokio::test]
async fn failed_statement_aborts_the_transaction() {
    let (tools, admin) = build(tx_cfg(true), false).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "CREATE TABLE a (id INTEGER)" }),
    )
    .await
    .expect("create table");
    let id = begin(&tools, &admin).await;
    let failed = write(
        &tools,
        &admin,
        "local",
        json!({
            "sql": "INSERT INTO a VALUES (1); INSERT INTO missing_table VALUES (2);",
            "transaction_id": id
        }),
    )
    .await
    .expect("statement failures are reported in the result, not as an HTTP error");
    assert_eq!(failed["committed"], "none");
    assert_eq!(failed["transaction"]["state"], "aborted");
    assert!(failed["statements"][1]["error"].is_object());

    // The handle is gone and the first INSERT was rolled back.
    let err = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect_err("aborted handle must be gone");
    assert!(matches!(err, PlatformError::TransactionNotFound(_)));
    assert_eq!(
        read(&tools, &admin, "SELECT id FROM a").await["row_count"],
        0
    );
}

#[tokio::test]
async fn batch_with_tcl_is_rejected_without_opening_anything() {
    let (tools, admin) = build(tx_cfg(true), false).await;
    let err = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "BEGIN; INSERT INTO x VALUES (1); COMMIT" }),
    )
    .await
    .expect_err("TCL in a multi-statement call is forbidden");
    assert!(
        matches!(err, PlatformError::TransactionRejected(_)),
        "{err}"
    );
    assert_eq!(err.http_status(), 400);
}

#[tokio::test]
async fn nested_begin_is_rejected_and_the_transaction_survives() {
    let (tools, admin) = build(tx_cfg(true), false).await;
    let id = begin(&tools, &admin).await;
    let err = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "BEGIN", "transaction_id": id }),
    )
    .await
    .expect_err("nested BEGIN is rejected before it reaches the database");
    assert!(
        matches!(err, PlatformError::TransactionRejected(_)),
        "{err}"
    );

    // A rejection executes nothing, so the handle is still usable (§20.5.4 #7).
    let out = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect("the transaction must still be open");
    assert_eq!(out["committed"], "all");
}

#[tokio::test]
async fn rollback_to_savepoint_keeps_the_transaction_open() {
    let (tools, admin) = build(tx_cfg(true), false).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "CREATE TABLE w (id INTEGER PRIMARY KEY)" }),
    )
    .await
    .expect("create table");

    let id = begin(&tools, &admin).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "INSERT INTO w (id) VALUES (1)", "transaction_id": id }),
    )
    .await
    .expect("insert before savepoint");
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "SAVEPOINT s1", "transaction_id": id }),
    )
    .await
    .expect("savepoint");
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "INSERT INTO w (id) VALUES (2)", "transaction_id": id }),
    )
    .await
    .expect("insert after savepoint");

    // §20.5.4 #4: a partial rollback must not end (or burn) the transaction.
    let rolled = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "ROLLBACK TO SAVEPOINT s1", "transaction_id": id }),
    )
    .await
    .expect("rollback to savepoint");
    assert_eq!(rolled["committed"], "pending");
    assert_eq!(rolled["transaction"]["id"], id);
    assert_eq!(rolled["transaction"]["state"], "open");

    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "INSERT INTO w (id) VALUES (3)", "transaction_id": id }),
    )
    .await
    .expect("insert after partial rollback");

    // RELEASE SAVEPOINT is TCL too and must keep the transaction open.
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "SAVEPOINT s2", "transaction_id": id }),
    )
    .await
    .expect("second savepoint");
    let released = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "RELEASE SAVEPOINT s2", "transaction_id": id }),
    )
    .await
    .expect("release savepoint");
    assert_eq!(released["committed"], "pending");
    assert_eq!(released["transaction"]["state"], "open");
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "INSERT INTO w (id) VALUES (4)", "transaction_id": id }),
    )
    .await
    .expect("insert after release savepoint");

    // Still isolated from the read pool until COMMIT.
    let during = read(&tools, &admin, "SELECT id FROM w").await;
    assert_eq!(during["row_count"], 0, "read pool saw uncommitted rows");

    let committed = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect("commit after savepoint rollback");
    assert_eq!(committed["committed"], "all");

    let after = read(&tools, &admin, "SELECT id FROM w ORDER BY id").await;
    assert_eq!(after["row_count"], 3);
    assert_eq!(after["rows"], json!([[1], [3], [4]]));
}

#[tokio::test]
async fn savepoint_without_a_handle_is_rejected() {
    let (tools, admin) = build(tx_cfg(true), false).await;
    let err = write(&tools, &admin, "local", json!({ "sql": "SAVEPOINT s1" }))
        .await
        .expect_err("SAVEPOINT needs an open transaction");
    assert!(
        matches!(err, PlatformError::TransactionRejected(_)),
        "{err}"
    );
}

#[tokio::test]
async fn transaction_limit_is_409_and_a_commit_frees_the_slot() {
    let cfg = TransactionConfig {
        max_open_per_datasource: 1,
        ..tx_cfg(true)
    };
    let (tools, admin) = build(cfg, false).await;
    let first = begin(&tools, &admin).await;
    let err = write(&tools, &admin, "local", json!({ "sql": "BEGIN" }))
        .await
        .expect_err("second transaction must be refused, not queued");
    assert!(
        matches!(err, PlatformError::TransactionLimitReached { .. }),
        "{err}"
    );
    assert_eq!(err.http_status(), 409);

    // Commit releases the pinned connection, so the next BEGIN succeeds.
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": first }),
    )
    .await
    .expect("commit");
    let second = begin(&tools, &admin).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": second }),
    )
    .await
    .expect("commit");
}

#[tokio::test]
async fn transaction_handle_is_not_portable_across_tenants() {
    let (tools, admin) = build(tx_cfg(true), true).await;
    let id = begin(&tools, &admin).await;

    // t2 owns `other`, so the datasource resolves; the handle still belongs to
    // t1/`local` and must look exactly like a missing one (§20.5.4 #2).
    let other = TenantContext::new("t2", Role::Admin);
    let err = write(
        &tools,
        &other,
        "other",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect_err("a handle is bound to the tenant and data source that opened it");
    assert!(
        matches!(err, PlatformError::TransactionNotFound(_)),
        "{err}"
    );

    // The failed attempt must not have killed t1's transaction.
    let out = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect("t1's transaction is untouched");
    assert_eq!(out["committed"], "all");
}

#[tokio::test]
async fn transaction_handle_is_bound_to_its_user() {
    let (tools, admin) = build(tx_cfg(true), false).await;
    let id = begin(&tools, &admin).await;

    let mut other_user = TenantContext::new("t1", Role::Admin);
    other_user.user_id = Some("someone-else".into());
    let err = write(
        &tools,
        &other_user,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect_err("another user cannot end my transaction");
    assert!(matches!(err, PlatformError::TransactionNotFound(_)));

    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect("the owner can still commit");
}

#[tokio::test]
async fn idle_transaction_is_rolled_back() {
    let cfg = TransactionConfig {
        idle_timeout_secs: 1,
        max_lifetime_secs: 60,
        ..tx_cfg(true)
    };
    let (tools, admin) = build(cfg, false).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "CREATE TABLE i (id INTEGER)" }),
    )
    .await
    .expect("create table");
    let id = begin(&tools, &admin).await;
    write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "INSERT INTO i VALUES (1)", "transaction_id": id }),
    )
    .await
    .expect("insert");

    // Past the idle window: the lazy check recycles it on the next call.
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let err = write(
        &tools,
        &admin,
        "local",
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect_err("an idle handle must be recycled");
    assert!(
        matches!(err, PlatformError::TransactionNotFound(_)),
        "{err}"
    );

    // Auto-rollback happened, so the row never landed.
    assert_eq!(
        read(&tools, &admin, "SELECT id FROM i").await["row_count"],
        0
    );
}

// ---------------------------------------------------------------------------
// Real PostgreSQL 16 (section 20.9). Ignored unless opted in.
// ---------------------------------------------------------------------------

struct StaticSecret(&'static str);

#[async_trait::async_trait]
impl platform_datasource::CredentialResolver for StaticSecret {
    async fn resolve(
        &self,
        _reference: &CredentialRef,
    ) -> Result<secrecy::SecretString, PlatformError> {
        Ok(secrecy::SecretString::from(self.0.to_string()))
    }
}

async fn postgres_tools(cfg: TransactionConfig) -> Option<(DatabaseTools, TenantContext)> {
    if std::env::var("PLATFORM_TEST_PG").ok().as_deref() != Some("1") {
        eprintln!("skipped: set PLATFORM_TEST_PG=1 with PostgreSQL 16 on 127.0.0.1:5432");
        return None;
    }
    let registry = Arc::new(DataSourceRegistry::new());
    let mut spec = DataSourceSpec::new(
        "pg",
        "t1",
        DatabaseType::Postgres,
        CredentialRef::Env {
            var: "MCP_TEST_UNUSED".into(),
        },
    );
    spec.host = Some("127.0.0.1".into());
    spec.port = Some(5432);
    spec.database = Some("postgres".into());
    spec.username = Some("postgres".into());
    spec.readonly = false;
    spec.write_enabled = true;
    spec.pool.max_connections = 3;
    registry
        .register_from_spec(&spec, &StaticSecret("postgres"))
        .await
        .expect("register postgres");

    let mut table = PolicyTable::new();
    table.insert(
        "t1",
        "pg",
        WRITE_TOOL,
        ToolPolicy {
            enabled: true,
            ..ToolPolicy::default()
        },
    );
    let policies = PolicyStore::new();
    policies.replace(table);
    let tools = DatabaseTools::new(
        registry,
        Limits {
            max_rows: 100,
            max_bytes: 5 * 1024 * 1024,
            timeout_secs: 15,
            privileged_write_enabled: true,
        },
    )
    .with_policies(policies)
    .with_grants(GrantStore::new())
    .with_transactions(cfg);
    Some((tools, TenantContext::new("t1", Role::Admin)))
}

async fn pg_write(
    tools: &DatabaseTools,
    ctx: &TenantContext,
    args: Value,
) -> Result<Value, PlatformError> {
    tools.call(ctx, &format!("pg_{WRITE_TOOL}"), &args).await
}

#[tokio::test]
#[ignore = "requires PLATFORM_TEST_PG=1 and PostgreSQL 16 on 127.0.0.1:5432"]
async fn postgres_transactions_expire_commit_and_free_their_slot() {
    let cfg = TransactionConfig {
        idle_timeout_secs: 1,
        max_lifetime_secs: 60,
        max_open_per_datasource: 1,
        ..tx_cfg(true)
    };
    let Some((tools, admin)) = postgres_tools(cfg).await else {
        return;
    };

    let table = format!("p2b_{}", std::process::id());
    pg_write(
        &tools,
        &admin,
        json!({ "sql": format!("CREATE TABLE {table} (id INTEGER PRIMARY KEY)") }),
    )
    .await
    .expect("create table");

    // --- idle expiry: the INSERT must never land -------------------------
    let opened = pg_write(&tools, &admin, json!({ "sql": "BEGIN" }))
        .await
        .expect("begin");
    let id = opened["transaction"]["id"].as_str().unwrap().to_string();
    pg_write(
        &tools,
        &admin,
        json!({
            "sql": format!("INSERT INTO {table} VALUES (1)"),
            "transaction_id": id
        }),
    )
    .await
    .expect("insert inside the transaction");
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let expired = pg_write(
        &tools,
        &admin,
        json!({ "sql": "COMMIT", "transaction_id": id }),
    )
    .await
    .expect_err("idle handle must be recycled");
    assert!(
        matches!(expired, PlatformError::TransactionNotFound(_)),
        "{expired}"
    );

    let left = tools
        .call(
            &admin,
            "pg_execute_query",
            &json!({ "sql": format!("SELECT id FROM {table}") }),
        )
        .await
        .expect("read");
    assert_eq!(
        left["row_count"], 0,
        "the idle transaction was not rolled back"
    );

    // --- COMMIT persists and returns the connection to the pool ----------
    // The per-source cap is 1 and the pool holds 3, so three full cycles only
    // succeed if every COMMIT really frees its slot and its connection.
    for i in 2..5 {
        let opened = pg_write(&tools, &admin, json!({ "sql": "BEGIN" }))
            .await
            .expect("begin");
        let id = opened["transaction"]["id"].as_str().unwrap().to_string();
        pg_write(
            &tools,
            &admin,
            json!({
                "sql": format!("INSERT INTO {table} VALUES ({i})"),
                "transaction_id": id
            }),
        )
        .await
        .expect("insert");
        let committed = pg_write(
            &tools,
            &admin,
            json!({ "sql": "COMMIT", "transaction_id": id }),
        )
        .await
        .expect("commit");
        assert_eq!(committed["committed"], "all");
    }
    let rows = tools
        .call(
            &admin,
            "pg_execute_query",
            &json!({ "sql": format!("SELECT id FROM {table}") }),
        )
        .await
        .expect("read");
    assert_eq!(rows["row_count"], 3);
}
