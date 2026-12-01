//! platform-server — the single binary entry point that assembles every crate (BE-17).
//!
//! Lifecycle: parse CLI → load + validate config (with `DATABASE_URL` override)
//! → init logging + metrics → connect the platform DB and migrate → open
//! data-source pools → build the admin API router and MCP router → serve the
//! admin API (3000), Prometheus metrics (`stats.addr`) and the MCP Streamable
//! HTTP endpoint (`mcp.http_addr`, 3001) concurrently with graceful shutdown.
//!
//! Failure domains: the MCP listener runs under `run_rmcp_always` (role `all`)
//! or `run_rmcp_gated` (role `data`, follows the data-plane lock) and is **not**
//! part of the top-level `select!`. A failed bind is retried after a fixed 5s
//! delay; `role=data` closes the listener as soon as leadership is lost.

mod cli;
mod config;
mod health;
mod leader;
mod logging;
mod metrics;
mod reconcile;
mod state_sync;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::routing::get;
use axum::{Json, Router};
use clap::Parser;
use platform_admin::{build_router, AdminState, ApiResponse, StorageAuditSink};
use platform_auth::{hash_password, AuthService};
use platform_core::{GrantStore, HotReloadConfig, Leadership, PolicyStore, Role};
use platform_datasource::{
    CompositeResolver, CredentialCipher, CredentialResolver, DataSourceRegistry, EncryptedResolver,
    EnvResolver,
};
use platform_gateway::rmcp_http::{
    build_router as build_rmcp_router, PartsIdentity, TenantResolver,
};
use platform_gateway::rmcp_server::RmcpServer;
use platform_gateway::{
    CompositeMcpAuth, DatasourceToolBackend, DbIdentity, DbMaskProvider, FederationBackend,
    GatewayError, GatewayStatusProvider, JwtMcpAuth, McpRouter, StorageApiKeyVerifier, ToolBackend,
    ToolGovernor,
};
use platform_mcp_server::{DatabaseTools, Limits, McpCatalog, TransactionConfig};
use platform_storage::{run_retention_loop, NewUser, Storage};
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::{error, info, warn};

/// §8.5: expose `DatabaseTools::status` to the gateway's global tool.
#[derive(Clone)]
struct ToolsStatusProvider(DatabaseTools);

#[async_trait::async_trait]
impl GatewayStatusProvider for ToolsStatusProvider {
    async fn status(
        &self,
        ctx: &platform_core::TenantContext,
    ) -> Result<serde_json::Value, GatewayError> {
        Ok(self.0.status(ctx).await?)
    }
}

/// Tenant the login endpoint resolves usernames against (`docs/interfaces.md` §4).
const DEFAULT_TENANT: &str = "default";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = cli::Cli::parse();

    let cfg = config::load(&args.config)?;
    // §39: install the one process-wide timezone before any handler or
    // background loop reads "today".
    let tz = platform_core::time::parse_timezone(&cfg.platform.timezone)
        .map_err(|e| anyhow::anyhow!("platform.timezone: {e}"))?;
    platform_core::time::set_timezone(tz).map_err(|_| anyhow::anyhow!("timezone already set"))?;
    logging::init(&cfg.logging.level, &cfg.logging.format);
    info!(config = %args.config.display(), "starting platform-server");

    // --- master key (v2 §9.1) -------------------------------------------
    // Required. Read from `PLATFORM_MASTER_KEY` (non-empty) or, failing that,
    // the file named by `PLATFORM_MASTER_KEY_FILE`; never from YAML. A missing
    // or malformed key is a hard failure — we never fall back to plaintext.
    let cipher = Arc::new(CredentialCipher::from_env().map_err(|e| anyhow::anyhow!("{e}"))?);
    info!("credential cipher ready (master key loaded)");

    // Hot-reloadable config; the watcher must outlive startup or watching stops.
    let hot = HotReloadConfig::new(cfg.clone());
    let _watcher = match hot.spawn_watcher(&args.config) {
        Ok(watcher) => Some(watcher),
        Err(e) => {
            warn!(error = %e, "config hot-reload disabled");
            None
        }
    };

    let metrics_handle = metrics::install();

    // --- 后台任务的作用域（dev-plan-v5 §4.2 / interfaces §34.2）-----------
    // worker 锁只保护**全局副作用**（审计保留清理）。连接池 reconcile、事务 reaper、
    // 联邦刷新维护的是**本进程**内存状态，每副本都要跑——挂锁会让 standby / follower
    // 永久陈旧（2026-11-01 修订，见 §34.2）。
    // 必须放在 metrics::install() 之后：gauge 在 recorder 安装前发出会被丢弃，
    // 而这条 gauge 只在状态**变化**时更新（稳定持锁期间不会重发）。
    let leader: Arc<dyn Leadership> = if cfg.runtime.leadership_enabled {
        leader::PgLeader::spawn(cfg.database.url.clone(), leader::WORKER_LOCK_KEY)
    } else {
        warn!("runtime.leadership_enabled=false: every replica runs background work");
        platform_core::always_leader()
    };

    // 数据面写者锁（interfaces §35.2）：只有 role=data 才需要。
    // all/control 不拿这把锁——all 是单进程语义（行为与旧版一致），control 根本不监听 3001。
    let data_leader: Option<Arc<leader::PgLeader>> = if cfg.runtime.role.gates_mcp_on_lock() {
        Some(leader::PgLeader::spawn_with_tick(
            cfg.database.url.clone(),
            leader::DATA_LOCK_KEY,
            leader::DATA_PLANE_TICK,
        ))
    } else {
        None
    };

    // --- data layer -----------------------------------------------------
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(cfg.database.max_connections)
        .acquire_timeout(Duration::from_secs(cfg.database.acquire_timeout_secs))
        .connect(&cfg.database.url)
        .await
        .context("failed to connect to the platform database")?;
    let storage = Storage::new(pool);
    // A database **ahead** of this build means a rollback deployment: the
    // binary would run against tables/columns it does not know about and only
    // fail on the first write. Refuse to start instead (interfaces §19.2).
    // Both startup branches go through this check: skipping the migration Job
    // says nothing about the schema being *older* than this build.
    let unexpected = storage
        .unexpected_applied()
        .await
        .context("could not read the applied migration history")?;
    if !unexpected.is_empty() {
        let message = format!(
            "database schema is ahead of this build: {} migration(s) not in this binary: {:?}; \
             deploy a newer build or restore a backup",
            unexpected.len(),
            unexpected
        );
        if allow_schema_ahead() {
            warn!("{message} (PLATFORM_ALLOW_SCHEMA_AHEAD is set → continuing)");
        } else {
            anyhow::bail!("{message}");
        }
    }
    // PLATFORM_SKIP_MIGRATE=1 → the schema is prepared out-of-band by the
    // migration Job (`platform-cli db migrate`), which is what lets several
    // replicas start concurrently (docs/interfaces.md §7, deploy/helm).
    // If the schema still lags we refuse to start: silently serving a stale
    // schema is worse than a CrashLoopBackOff with an explicit message.
    if skip_migrate() {
        let pending = storage
            .pending_migrations()
            .await
            .context("could not check for pending migrations")?;
        if !pending.is_empty() {
            anyhow::bail!(
                "PLATFORM_SKIP_MIGRATE is set but {} migration(s) are still pending: {:?}; \
                 run `platform-cli db migrate` before starting the server",
                pending.len(),
                pending
            );
        }
        info!("PLATFORM_SKIP_MIGRATE is set → migrations and seeding are skipped");
    } else {
        storage
            .migrate()
            .await
            .context("failed to run migrations")?;
        platform_storage::bootstrap::ensure_tenant(&storage, DEFAULT_TENANT, DEFAULT_TENANT)
            .await
            .context("failed to ensure the default tenant")?;
    }
    // The bootstrap admin stays here rather than in the Job: it needs
    // `platform-auth`'s hashing, and it is idempotent (one SELECT when the env
    // var is unset), so running it on every replica is harmless.
    ensure_bootstrap_admin(&storage).await;

    // §54: a generation owned by a process that died can never finish. Sweep it
    // once at startup; the 30-minute threshold leaves live requests alone.
    match storage
        .datasource_docs()
        .fail_stale_generating(platform_admin::handlers::datasource_docs::STALE_GENERATION_SECS)
        .await
    {
        Ok(0) => {}
        Ok(failed) => warn!(failed, "swept stale data-source documentation generations"),
        Err(error) => warn!(%error, "could not sweep stale data-source documentation generations"),
    }

    // 启动自检摘要（interfaces §19.2 / §31）：容器日志里一眼看到版本、schema 状态、
    // 时区与角色，便于定位「迁移有没有跑 / 为什么起不来」。正常应为 0/0。
    let pending = storage.pending_migrations().await.unwrap_or_default();
    let unexpected = storage.unexpected_applied().await.unwrap_or_default();
    info!(
        version = platform_core::BUILD_VERSION,
        schema_pending = pending.len(),
        schema_unexpected = unexpected.len(),
        timezone = %cfg.platform.timezone,
        role = cfg.runtime.role.as_str(),
        "startup preflight"
    );

    let auth = AuthService::from_config(&cfg)?;

    // --- data-source pools (BE-02 / M8-BE5) ------------------------------
    // Pools are opened once and then reconciled every 30s (interfaces §9.5.1):
    // newly enabled sources, credential/key-version changes and config edits
    // rebuild the pool without a restart; deleted or disabled sources are
    // dropped. The startup pass covers **all tenants**, not just `default`.
    let registry = Arc::new(DataSourceRegistry::new());
    let resolver: Arc<dyn CredentialResolver> = Arc::new(
        CompositeResolver::new(EnvResolver, None, None, cfg.mcp.allow_inline_credentials)
            .with_encrypted(EncryptedResolver::new((*cipher).clone())),
    );
    let startup_report = reconcile::reconcile_datasources(
        &storage,
        &registry,
        resolver.as_ref(),
        cfg.mcp.query_timeout_secs,
        reconcile::POOL_OPEN_TIMEOUT,
    )
    .await;
    info!(?startup_report, "data source pools reconciled at startup");
    tokio::spawn(reconcile::run_reconcile_loop(
        storage.clone(),
        registry.clone(),
        resolver.clone(),
        cfg.mcp.query_timeout_secs,
    ));

    // Publish `platform_datasource_health` for every registered data source.
    tokio::spawn(metrics::run_datasource_health_reporter(registry.clone()));

    // Audit retention/archival loop (B3 + BE3, `interfaces.md` §17). Self-gates
    // on the hot-reloaded `audit.*` config: the global pass purges only when
    // `enabled` and `retention_days > 0`, and the loop re-reads the config
    // every tick, so changes take effect without a restart. Idles otherwise.
    // BE3: each tick it also purges every tenant carrying an
    // `audit.retention_days.<tenant>` settings override with that tenant's own
    // window, then runs the global pass excluding those tenants — hence the
    // `SettingsRepo` handle.
    tokio::spawn(run_retention_loop(
        hot.clone(),
        storage.audit(),
        storage.settings(),
        leader.clone(),
    ));

    // --- MCP routing (BE-07) --------------------------------------------
    // Targets are the live data sources; `DatasourceToolBackend` executes them
    // through `DatabaseTools`.
    // --- tool policies (interfaces v2 §10) -------------------------------
    // Loaded once into memory; the request path never queries the table, and a
    // `PUT /api/v1/mcp/tools/{name}/policy` refreshes the snapshot in place.
    let policies = PolicyStore::new();
    match storage.tool_policies().load_table().await {
        Ok(table) => {
            policies.replace(table);
            info!(count = policies.configured(), "tool policies loaded");
        }
        Err(e) => warn!(error = %e, "could not load tool policies; tools keep their defaults"),
    }

    // --- role grants (interfaces v2 §11) ---------------------------------
    // One shared store: the admin API and the gateway read the very same rule.
    let grants = GrantStore::new();
    match storage.role_grants().load_table().await {
        Ok(table) => {
            grants.replace(table);
            info!(count = grants.configured(), "role grants loaded");
        }
        Err(e) => warn!(error = %e, "could not load role grants; the role matrix applies"),
    }

    // --- runtime state versions (dev-plan-v5 §4.1) ------------------------
    // 写请求所在副本仍然立即刷新自己（handler 的 refresh_*），这里补的是**跨副本**
    // 收敛：其它副本改完策略/授权后，本副本最迟 30s 跟上。没有它，多副本下快照会
    // 无限期陈旧。版本读取失败不阻塞启动——空表会在第一个 tick 触发一次全量重载。
    let initial_versions = match storage.state_version().versions().await {
        Ok(versions) => versions,
        Err(e) => {
            warn!(error = %e, "could not read runtime state versions; reloading on first tick");
            Default::default()
        }
    };
    tokio::spawn(state_sync::run_state_sync_loop(Arc::new(
        state_sync::StateSync::new(
            storage.clone(),
            policies.clone(),
            grants.clone(),
            initial_versions,
        ),
    )));

    // Session transactions (interfaces §20.5): read once at startup, unlike
    // the hot-reloadable rate limits. The reaper ticks every 30s against the
    // very same table the tools use.
    let tools = DatabaseTools::new(
        registry.clone(),
        Limits {
            max_rows: cfg.mcp.max_result_rows,
            max_bytes: cfg.mcp.max_result_bytes,
            timeout_secs: cfg.mcp.query_timeout_secs,
            privileged_write_enabled: cfg.mcp.privileged_write_enabled,
        },
    )
    .with_policies(policies.clone())
    .with_grants(grants.clone())
    .with_transactions(TransactionConfig {
        enabled: cfg.mcp.session_transactions_enabled,
        idle_timeout_secs: cfg.mcp.transaction_idle_timeout_secs,
        max_lifetime_secs: cfg.mcp.transaction_max_lifetime_secs,
        max_open_per_datasource: cfg.mcp.max_open_transactions_per_datasource,
    });
    tokio::spawn(tools.transactions().run_reaper());
    let status_tools = tools.clone();
    let backend: Arc<dyn ToolBackend> = Arc::new(DatasourceToolBackend::new(tools));
    // Rate limiting + auditing apply to every dispatched call on both surfaces
    // (admin API and MCP transports). The governor reads `rate_limit.*` and
    // `audit.enabled` live from the hot config, so `PUT /api/v1/settings` takes
    // effect without a restart.
    let governor = Arc::new(
        ToolGovernor::new(
            hot.clone(),
            Arc::new(StorageAuditSink::new(storage.audit())),
            policies.clone(),
        )
        // Daily per-tool quota enforcement (B2, §10.2). Without this the
        // governor skips quota checks and only rate limiting applies.
        .with_quota(Arc::new(storage.quota())),
    );
    // --- external MCP federation (BE-16 / interfaces §18.3) ---------------
    // The second ToolBackend: registered external targets are merged into the
    // same router, so the governor and grant store attached above apply to
    // federated tools on exactly the same path — never wrap federation in a
    // second governor (that would double-count QPS / quota / audit).
    let federation = Arc::new(
        FederationBackend::new(storage.external_targets())
            .with_resolver(resolver.clone())
            .with_limits(
                Duration::from_secs(cfg.mcp.query_timeout_secs),
                cfg.mcp.max_result_bytes,
            ),
    );
    // One refresh at startup, after the DB and the data-source registry are
    // ready. Best-effort: an unreachable target (or a DB hiccup) is logged and
    // retried by the reconcile loop, it never blocks or aborts startup.
    if let Err(e) = federation.refresh().await {
        warn!(error = %e, "initial federated target refresh failed; the 30s loop retries");
    }
    // Fixed 30s reconcile, same cadence as the data-source pool loop (§14.1 #16).
    tokio::spawn(federation.clone().run_refresh_loop());

    let mut mcp = McpRouter::with_backend(registry.ids(), backend)
        .with_governor(governor)
        .with_grants(grants.clone())
        .with_masks(Arc::new(DbMaskProvider::new(storage.column_masks())))
        .with_status_provider(Arc::new(ToolsStatusProvider(status_tools)));
    mcp.add_backend(federation.clone());
    let mcp = Arc::new(mcp);

    // --- resources / prompts (interfaces v2 §12 / §12.1) -----------------
    // One catalog serves both the MCP protocol side (the gateway's
    // `resources/*` / `prompts/*` handlers) and the REST mirror below. It reads
    // the same `grants` rule the tools do, so visibility never disagrees.
    let catalog = McpCatalog::new(registry.clone(), grants.clone())
        .with_docs(Arc::new(storage.datasource_docs()));

    // --- admin API ------------------------------------------------------
    // §23: one DB-backed identity resolver shared by the REST API and the MCP
    // port, so both surfaces see role changes / revocations on the next request.
    let identity: Arc<dyn platform_auth::IdentityGuard> =
        Arc::new(DbIdentity::new(storage.users()));

    let state = AdminState::new(
        storage.datasources(),
        storage.audit(),
        storage.settings(),
        storage.external_targets(),
        storage.users(),
        storage.tenants(),
        storage.api_keys(),
        auth.clone(),
        mcp.clone(),
        catalog.clone(),
        registry.clone(),
        resolver,
        cipher.clone(),
        hot.clone(),
        storage.tool_policies(),
        policies,
        storage.role_grants(),
        storage.admin_changes(),
        storage.quota(),
        storage.column_masks(),
        grants,
        DEFAULT_TENANT,
        cfg.mcp.allow_inline_credentials,
        identity.clone(),
    )
    // §30: time-boxed read-only cross-tenant support windows.
    .with_support_sessions(storage.support_sessions())
    // §57: AI session workspace (disabled by default; routes answer 404).
    .with_ai_sessions(
        storage.ai_sessions(),
        cfg.ai.session_enabled,
        cfg.ai.allow_data_tools,
    )
    // §57.5.1: deployment gate for the write tool (also needs per-message approval).
    .with_ai_write_tools(cfg.ai.allow_write_tools)
    // §57: model client; `None` ⇒ message endpoint answers 409 ai_not_configured.
    .with_ai_backend(
        platform_admin::ai::AiClient::from_env()
            .map(|client| Arc::new(client) as Arc<dyn platform_admin::ai::AiChatBackend>),
    )
    // Lets POST/DELETE /api/v1/mcp/external refresh the federated tool list
    // before responding (§18.3).
    .with_federation(federation.clone());

    let check_state = health::CheckState {
        storage: storage.clone(),
        role: cfg.runtime.role,
        data_leader: data_leader.clone().map(|l| l as Arc<dyn Leadership>),
        leadership_enabled: cfg.runtime.leadership_enabled,
        cipher: cipher.clone(),
        registry: registry.clone(),
        archive_dir: {
            let dir = cfg.audit.archive_dir.trim();
            if dir.is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(dir))
            }
        },
    };

    // 探针面：`/health`（liveness）与 `/system/check`（readiness，§31）。
    // 三个角色都必须能回答它——k8s 的 readiness 打的就是 3000，而 `role=data`
    // 的 standby 要靠 `leader` 项被摘流（§35.2/§35.3）。
    let probe_app = Router::new().route("/api/v1/health", get(health)).route(
        "/api/v1/system/check",
        get(health::system_check).with_state(check_state),
    );
    // §35.1：`role=data` 只多一个**探针面**的 3000，业务路由仍只在 control/all。
    // 这解决了「表格说 data 不监听 3000 / 契约又要求它答 503」的冲突（契约待补）。
    let admin_app = if cfg.runtime.role.serves_api() {
        probe_app
            .merge(build_router(state))
            .layer(CorsLayer::permissive())
            .layer(TraceLayer::new_for_http())
    } else {
        probe_app
    };

    let metrics_app = Router::new().route(
        "/metrics",
        get(move || std::future::ready(metrics_handle.render())),
    );

    // --- listeners ------------------------------------------------------
    let api_addr = parse_addr(&cfg.server.addr, "server.addr")?;
    let metrics_addr = parse_addr(&cfg.stats.addr, "stats.addr")?;
    let mcp_addr = parse_addr(&cfg.mcp.http_addr, "mcp.http_addr")?;

    // 每个角色都监听 3000：control/all 是完整管理 API，data 只有探针面。
    let api_listener = tokio::net::TcpListener::bind(api_addr)
        .await
        .with_context(|| format!("failed to bind admin API on {api_addr}"))?;
    let stats_listener = tokio::net::TcpListener::bind(metrics_addr)
        .await
        .with_context(|| format!("failed to bind metrics on {metrics_addr}"))?;

    // --- MCP Streamable HTTP (BE-05) on its own port ---------------------
    // Bearer-token auth on the MCP port: platform JWTs **and** agent API keys
    // (`Authorization: Bearer pk_...`, interfaces §18.2). The composite provider
    // routes by prefix; the key is re-verified against the database on every
    // request so revocation is immediate.
    let mcp_auth = Arc::new(CompositeMcpAuth::new(
        JwtMcpAuth::new(auth).with_identity(identity),
        Arc::new(StorageApiKeyVerifier::new(storage.api_keys())),
    ));

    // --- MCP 默认实现：rmcp（interfaces §6.1，2026-11-05）-----------------
    let rmcp_server =
        RmcpServer::new(mcp.clone(), Arc::new(PartsIdentity)).with_catalog(catalog.clone());
    let resolver: Arc<dyn TenantResolver> = mcp_auth.clone();
    let rmcp_app = build_rmcp_router(rmcp_server, resolver, cfg.mcp.allowed_hosts.clone());
    match (cfg.runtime.role.serves_mcp(), data_leader.clone()) {
        (false, _) => info!(
            role = cfg.runtime.role.as_str(),
            "MCP listener disabled for this role"
        ),
        // data：持锁才监听，丢锁立即关闭（与旧实现同一门禁）。
        (true, Some(plane)) => {
            info!(%mcp_addr, "rmcp MCP listener follows data-plane leadership");
            tokio::spawn(run_rmcp_gated(rmcp_app, mcp_addr.to_string(), plane));
        }
        // all：单进程语义，直接监听。
        (true, None) => {
            tokio::spawn(run_rmcp_always(rmcp_app, mcp_addr));
        }
    }

    info!(
        %api_addr,
        %metrics_addr,
        %mcp_addr,
        "listeners ready"
    );

    // Connect-info is what lets the login handler key its rate limiter on the
    // client IP (`docs/interfaces.md` §4.1); the metrics listener has no such
    // need and keeps the plain make-service.
    let api = axum::serve(
        api_listener,
        admin_app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal());
    let stats = axum::serve(stats_listener, metrics_app).with_graceful_shutdown(shutdown_signal());

    // MCP 监听由 rmcp 自己的常驻/门禁循环维护，不在这个 select! 里。
    tokio::select! {
        res = api => res.context("admin API server error")?,
        res = stats => res.context("metrics server error")?,
    }

    info!("platform-server stopped cleanly");
    Ok(())
}

/// `GET /api/v1/health` — owned by the server, not BE-10 (`docs/interfaces.md` §5).
async fn health() -> Json<ApiResponse<serde_json::Value>> {
    Json(ApiResponse::ok(serde_json::json!({ "status": "ok" })))
}

/// 常驻 rmcp 监听（`role=all`）：失败后 5s 重试，不让瞬时错误打死进程。
async fn run_rmcp_always(app: axum::Router, addr: std::net::SocketAddr) {
    loop {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                info!(%addr, "rmcp MCP listener ready");
                if let Err(e) = axum::serve(listener, app.clone()).await {
                    error!(error = %e, "rmcp MCP listener stopped; restarting");
                }
            }
            Err(e) => error!(error = %e, %addr, "failed to bind rmcp MCP listener; retrying"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// `role=data` 的 rmcp 监听：持锁才监听，丢锁立即关闭（与 3001 的门禁一致）。
async fn run_rmcp_gated(app: axum::Router, addr: String, leader: Arc<leader::PgLeader>) {
    let mut loss = leader.subscribe();
    loop {
        if !leader.is_leader() {
            // standby：不监听。等 watch 而不是 sleep，持锁瞬间就绑定。
            if loss.changed().await.is_err() {
                return;
            }
            continue;
        }
        let listener = match tokio::net::TcpListener::bind(&addr).await {
            Ok(listener) => listener,
            Err(e) => {
                error!(error = %e, addr, "failed to bind rmcp MCP listener; retrying");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        info!(addr, "rmcp MCP listener ready (data leader)");
        tokio::select! {
            _ = axum::serve(listener, app.clone()) => {}
            _ = loss.changed() => {
                loss.borrow_and_update();
                info!("data-plane leadership lost; closing the rmcp listener");
            }
        }
    }
}

fn parse_addr(value: &str, field: &str) -> anyhow::Result<SocketAddr> {
    value
        .parse()
        .with_context(|| format!("{field} `{value}` is not a valid socket address"))
}

/// Resolve on `SIGINT` (Ctrl-C) or `SIGTERM` so in-flight requests drain.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.ok();
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
    info!("shutdown signal received");
}

/// Make sure the default tenant exists so the admin login path has a home.
/// `PLATFORM_SKIP_MIGRATE` — truthy values are `1` and `true` (matching
/// `PLATFORM_ALLOW_INLINE_CREDENTIALS`); anything else keeps the default.
fn skip_migrate() -> bool {
    matches!(
        std::env::var("PLATFORM_SKIP_MIGRATE").as_deref(),
        Ok("1") | Ok("true")
    )
}

/// `PLATFORM_ALLOW_SCHEMA_AHEAD` — truthy values are `1` and `true`, matching
/// `skip_migrate`; any other value counts as unset (interfaces §19.2 #3).
fn allow_schema_ahead() -> bool {
    matches!(
        std::env::var("PLATFORM_ALLOW_SCHEMA_AHEAD").as_deref(),
        Ok("1") | Ok("true")
    )
}

/// 首次启动时按环境变量创建一个管理员，便于容器开箱即有账号可登录。
///
/// 仅当设置了非空的 `PLATFORM_BOOTSTRAP_ADMIN_PASSWORD`、且该用户名在默认租户下
/// 尚不存在时才创建；用户名可用 `PLATFORM_BOOTSTRAP_ADMIN_USERNAME` 覆盖（默认 admin）。
/// 生产环境创建完成后建议移除该环境变量。
async fn ensure_bootstrap_admin(storage: &Storage) {
    let password = match std::env::var("PLATFORM_BOOTSTRAP_ADMIN_PASSWORD") {
        Ok(p) if !p.trim().is_empty() => p,
        _ => return,
    };
    let username = std::env::var("PLATFORM_BOOTSTRAP_ADMIN_USERNAME")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| "admin".to_string());

    let users = storage.users();
    match users.get_by_username(DEFAULT_TENANT, &username).await {
        Ok(Some(_)) => return,
        Ok(None) => {}
        Err(e) => {
            warn!(error = %e, "could not check bootstrap admin");
            return;
        }
    }

    let password_hash = match hash_password(&password) {
        Ok(hash) => hash,
        Err(e) => {
            warn!(error = %e, "could not hash bootstrap admin password");
            return;
        }
    };

    let new_user = NewUser::new(
        uuid::Uuid::new_v4().to_string(),
        DEFAULT_TENANT,
        username.as_str(),
        password_hash,
        Role::Admin,
    );
    match users.create(new_user).await {
        Ok(user) => info!(
            username = %user.username,
            tenant = DEFAULT_TENANT,
            "created bootstrap admin user"
        ),
        Err(e) => warn!(error = %e, "could not create bootstrap admin user"),
    }
}
