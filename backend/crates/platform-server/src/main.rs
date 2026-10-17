//! platform-server — the single binary entry point that assembles every crate (BE-17).
//!
//! Lifecycle: parse CLI → load + validate config (with `DATABASE_URL` override)
//! → init logging + metrics → connect the platform DB and migrate → open
//! data-source pools → build the admin API router and MCP router → serve the
//! admin API (3000), Prometheus metrics (`stats.addr`) and the MCP Streamable
//! HTTP endpoint (`mcp.http_addr`, 3001) concurrently with graceful shutdown.

mod cli;
mod config;
mod logging;
mod metrics;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::routing::get;
use axum::{Json, Router};
use clap::Parser;
use platform_admin::{build_router, AdminState, ApiResponse, StorageAuditSink};
use platform_auth::{hash_password, AuthService};
use platform_core::{DataSourceStatus, GrantStore, HotReloadConfig, PolicyStore, Role};
use platform_datasource::{
    CompositeResolver, CredentialCipher, CredentialResolver, DataSourceRegistry, EncryptedResolver,
    EnvResolver,
};
use platform_gateway::{
    serve_http, server_details, DatasourceToolBackend, GatewayServerHandler, HttpServeOptions,
    JwtSdkAuthProvider, McpRouter, ToolBackend, ToolGovernor,
};
use platform_mcp_server::{DatabaseTools, Limits, McpCatalog};
use platform_storage::{run_retention_loop, DataSourceFilter, NewTenant, NewUser, Storage};
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::{info, warn};

/// Tenant the login endpoint resolves usernames against (`docs/interfaces.md` §4).
const DEFAULT_TENANT: &str = "default";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = cli::Cli::parse();

    let cfg = config::load(&args.config)?;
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

    // --- data layer -----------------------------------------------------
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(cfg.database.max_connections)
        .acquire_timeout(Duration::from_secs(cfg.database.acquire_timeout_secs))
        .connect(&cfg.database.url)
        .await
        .context("failed to connect to the platform database")?;
    let storage = Storage::new(pool);
    storage
        .migrate()
        .await
        .context("failed to run migrations")?;
    ensure_default_tenant(&storage).await;
    ensure_bootstrap_admin(&storage).await;

    let auth = AuthService::from_config(&cfg)?;

    // --- data-source pools (BE-02) --------------------------------------
    // Pools are opened once at startup, never per request. Credentials resolve
    // from the environment by default; Vault / K8s resolvers are attached here
    // once configured.
    let registry = Arc::new(DataSourceRegistry::new());
    let resolver: Arc<dyn CredentialResolver> = Arc::new(
        CompositeResolver::new(EnvResolver, None, None, cfg.mcp.allow_inline_credentials)
            .with_encrypted(EncryptedResolver::new((*cipher).clone())),
    );
    register_stored_datasources(
        &storage,
        &registry,
        resolver.as_ref(),
        cfg.mcp.query_timeout_secs,
    )
    .await;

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

    let backend: Arc<dyn ToolBackend> = Arc::new(DatasourceToolBackend::new(
        DatabaseTools::new(
            registry.clone(),
            Limits {
                max_rows: cfg.mcp.max_result_rows,
                max_bytes: cfg.mcp.max_result_bytes,
                timeout_secs: cfg.mcp.query_timeout_secs,
            },
        )
        .with_policies(policies.clone())
        .with_grants(grants.clone()),
    ));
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
    let mcp = Arc::new(
        McpRouter::with_backend(registry.ids(), backend)
            .with_governor(governor)
            .with_grants(grants.clone()),
    );

    // --- resources / prompts (interfaces v2 §12 / §12.1) -----------------
    // One catalog serves both the MCP protocol side (the gateway's
    // `resources/*` / `prompts/*` handlers) and the REST mirror below. It reads
    // the same `grants` rule the tools do, so visibility never disagrees.
    let catalog = McpCatalog::new(registry.clone(), grants.clone());

    // --- admin API ------------------------------------------------------
    let state = AdminState::new(
        storage.datasources(),
        storage.audit(),
        storage.settings(),
        storage.external_targets(),
        storage.users(),
        storage.tenants(),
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
        grants,
        DEFAULT_TENANT,
        cfg.mcp.allow_inline_credentials,
    );

    let admin_app = Router::new()
        .route("/api/v1/health", get(health))
        .merge(build_router(state))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http());

    let metrics_app = Router::new().route(
        "/metrics",
        get(move || std::future::ready(metrics_handle.render())),
    );

    // --- listeners ------------------------------------------------------
    let api_addr = parse_addr(&cfg.server.addr, "server.addr")?;
    let metrics_addr = parse_addr(&cfg.stats.addr, "stats.addr")?;
    let mcp_addr = parse_addr(&cfg.mcp.http_addr, "mcp.http_addr")?;

    let api_listener = tokio::net::TcpListener::bind(api_addr)
        .await
        .with_context(|| format!("failed to bind admin API on {api_addr}"))?;
    let stats_listener = tokio::net::TcpListener::bind(metrics_addr)
        .await
        .with_context(|| format!("failed to bind metrics on {metrics_addr}"))?;

    // --- MCP Streamable HTTP (BE-05) on its own port ---------------------
    // Bearer-token (platform JWT) auth, per `docs/interfaces.md` §6.
    let mcp_auth = Arc::new(JwtSdkAuthProvider::new(auth));
    let mcp_server = tokio::spawn({
        let handler = GatewayServerHandler::new(mcp).with_catalog(catalog);
        let details = server_details("dataaigateway-mcp", env!("CARGO_PKG_VERSION"));
        let options = HttpServeOptions::new(mcp_addr).with_auth(mcp_auth);
        async move {
            if let Err(e) = serve_http(handler, details, options).await {
                warn!(error = %e, "MCP HTTP server stopped with an error");
            }
        }
    });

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

    tokio::select! {
        res = api => res.context("admin API server error")?,
        res = stats => res.context("metrics server error")?,
        res = mcp_server => res.context("MCP server task failed")?,
    }

    info!("platform-server stopped cleanly");
    Ok(())
}

/// `GET /api/v1/health` — owned by the server, not BE-10 (`docs/interfaces.md` §5).
async fn health() -> Json<ApiResponse<serde_json::Value>> {
    Json(ApiResponse::ok(serde_json::json!({ "status": "ok" })))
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

/// Open pools for every enabled data source so the registry (and the MCP
/// router's target list) is populated at startup. Failures are logged, not
/// fatal: an unreachable source still exists and simply reports unhealthy.
async fn register_stored_datasources(
    storage: &Storage,
    registry: &DataSourceRegistry,
    resolver: &dyn CredentialResolver,
    statement_timeout_secs: u64,
) {
    let filter = DataSourceFilter {
        status: Some(DataSourceStatus::Enabled),
        ..Default::default()
    };
    let records = match storage
        .datasources()
        .list_by_tenant(DEFAULT_TENANT, &filter)
        .await
    {
        Ok(records) => records,
        Err(e) => {
            warn!(error = %e, "could not load data sources at startup");
            return;
        }
    };

    for record in records {
        match platform_admin::spec::spec_from_record(&record, statement_timeout_secs) {
            Ok(spec) => {
                if let Err(e) = registry.register_from_spec(&spec, resolver).await {
                    warn!(id = %record.id, error = %e, "data source pool could not be opened at startup");
                }
            }
            Err(e) => {
                warn!(id = %record.id, error = %e, "invalid credential reference; skipping data source")
            }
        }
    }
}

/// Make sure the default tenant exists so the admin login path has a home.
async fn ensure_default_tenant(storage: &Storage) {
    let tenants = storage.tenants();
    match tenants.get(DEFAULT_TENANT).await {
        Ok(Some(_)) => {}
        Ok(None) => match tenants
            .create(NewTenant::new(DEFAULT_TENANT, DEFAULT_TENANT))
            .await
        {
            Ok(_) => info!(tenant = DEFAULT_TENANT, "created default tenant"),
            Err(e) => warn!(error = %e, "could not create default tenant"),
        },
        Err(e) => warn!(error = %e, "could not check default tenant"),
    }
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
