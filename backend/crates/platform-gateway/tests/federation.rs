//! End-to-end federation tests (BE-16 / P0-3, interfaces.md section 18.3).
//!
//! Boots a mock upstream MCP server (an rmcp server over the same router),
//! registers it as an external target, then proves the gateway merges its tools
//! with a <target>_ prefix and forwards a call to it — plus the isolation,
//! removal, budget and no-retry rules frozen in section 18.3.

use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{json, Value};

use platform_core::{Role, TenantContext};
use platform_datasource::EnvResolver;
use platform_gateway::rmcp_server::{IdentitySource, RmcpServer};
use platform_gateway::{FederationBackend, McpRouter, ToolBackend, ToolDescriptor};
use platform_storage::{ExternalTarget, ExternalTargetRepo, ExternalTransport};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};

/// Upstream mock exposing <ds-a>_echo, counting the tool calls it received so a
/// retry would be observable (section 18.3: exactly one remote request).
struct EchoBackend {
    calls: Arc<AtomicUsize>,
}

impl EchoBackend {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

#[async_trait]
impl ToolBackend for EchoBackend {
    fn targets(&self) -> Vec<String> {
        vec!["ds-a".into()]
    }
    fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
        vec![ToolDescriptor::new(
            "ds-a_echo",
            "echo",
            json!({"type": "object"}),
        )]
    }
    async fn call(
        &self,
        _ctx: &TenantContext,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, platform_gateway::GatewayError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"echoed": tool_name, "args": args}))
    }
}

/// Upstream that takes far longer than the configured request budget.
struct SlowBackend {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ToolBackend for SlowBackend {
    fn targets(&self) -> Vec<String> {
        vec!["ds-slow".into()]
    }
    fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
        vec![ToolDescriptor::new(
            "ds-slow_wait",
            "wait",
            json!({"type": "object"}),
        )]
    }
    async fn call(
        &self,
        _ctx: &TenantContext,
        _tool_name: &str,
        _args: Value,
    ) -> Result<Value, platform_gateway::GatewayError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(3)).await;
        Ok(json!({"slept": 3}))
    }
}

/// Upstream whose single tool returns a payload larger than the byte budget.
struct BigBackend;

#[async_trait]
impl ToolBackend for BigBackend {
    fn targets(&self) -> Vec<String> {
        vec!["ds-big".into()]
    }
    fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
        vec![ToolDescriptor::new(
            "ds-big_blob",
            "blob",
            json!({"type": "object"}),
        )]
    }
    async fn call(
        &self,
        _ctx: &TenantContext,
        _tool_name: &str,
        _args: Value,
    ) -> Result<Value, platform_gateway::GatewayError> {
        Ok(json!({ "blob": "x".repeat(4096) }))
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port()
}

/// The mock upstream has no authentication: every request resolves to the same
/// tenant, whichever protocol version the client negotiates.
struct FixedIdentity;

impl IdentitySource for FixedIdentity {
    fn tenant(&self, _extensions: &rmcp::model::Extensions) -> Option<TenantContext> {
        Some(TenantContext::new("upstream", Role::Admin))
    }
}

/// Start a mock upstream MCP server; returns its /mcp URL.
async fn start_upstream_with(backend: Arc<dyn ToolBackend>, target: &str) -> String {
    let port = free_port();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let router = Arc::new(McpRouter::with_backend(vec![target.to_string()], backend));
    let server = RmcpServer::new(router, Arc::new(FixedIdentity));
    let service: StreamableHttpService<RmcpServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(server.clone()),
            LocalSessionManager::default().into(),
            StreamableHttpServerConfig::default(),
        );
    let app = axum::Router::new().nest_service("/mcp", service);
    tokio::spawn(async move {
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .expect("bind upstream");
        let _ = axum::serve(listener, app).await;
    });
    // Give the listener a moment to bind.
    tokio::time::sleep(Duration::from_millis(200)).await;
    format!("http://127.0.0.1:{port}/mcp")
}

/// Start an echo upstream; also returns its call counter.
async fn start_echo() -> (String, Arc<AtomicUsize>) {
    let backend = EchoBackend::new();
    let calls = backend.calls.clone();
    let url = start_upstream_with(Arc::new(backend), "ds-a").await;
    (url, calls)
}

/// Start a slow upstream; also returns its call counter.
async fn start_slow() -> (String, Arc<AtomicUsize>) {
    let backend = SlowBackend {
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let calls = backend.calls.clone();
    let url = start_upstream_with(Arc::new(backend), "ds-slow").await;
    (url, calls)
}

fn target(name: &str, url: &str) -> ExternalTarget {
    target_for(name, url, "t1")
}

fn target_for(name: &str, url: &str, tenant: &str) -> ExternalTarget {
    ExternalTarget {
        id: format!("id-{name}"),
        tenant_id: tenant.into(),
        name: name.into(),
        url: url.into(),
        transport: ExternalTransport::Http,
        auth_ref: None,
        enabled: true,
        created_at: chrono::Utc::now(),
    }
}

fn backend() -> FederationBackend {
    FederationBackend::new(ExternalTargetRepo::new(lazy_pool()))
}

fn lazy_pool() -> sqlx::PgPool {
    sqlx::PgPool::connect_lazy("postgres://u:p@localhost/db").unwrap()
}

fn ctx(tenant: &str, role: Role) -> TenantContext {
    TenantContext::new(tenant, role)
}

#[tokio::test]
async fn refreshes_merges_and_forwards_to_external_target() {
    let (url, calls) = start_echo().await;

    let fed = backend();
    fed.refresh_from(vec![target("ext", &url)])
        .await
        .expect("refresh");

    // tools/list merges the remote tool with a prefix.
    let tenant = ctx("t1", Role::Viewer);
    let names: Vec<String> = fed
        .list_tools(&tenant)
        .into_iter()
        .map(|d| d.name)
        .collect();
    assert_eq!(names, vec!["ext_ds-a_echo"], "tools not merged/prefixed");
    assert_eq!(fed.targets(), vec!["ext"]);

    // Calling the prefixed tool forwards to the upstream and returns its result.
    let result = fed
        .call(&tenant, "ext_ds-a_echo", json!({"x": "hi"}))
        .await
        .expect("forwarded call");
    assert_eq!(result["echoed"], "ds-a_echo");
    assert_eq!(result["args"]["x"], "hi");
    // section 18.3: exactly one remote request per call — a retry would show up
    // as a second one.
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the gateway must not retry a federated call"
    );
}

#[tokio::test]
async fn unreachable_target_is_dropped_not_fatal() {
    let fed = backend();
    // Point at a closed port: refresh must succeed but cache nothing.
    fed.refresh_from(vec![target("dead", "http://127.0.0.1:1/mcp")])
        .await
        .expect("refresh tolerates unreachable targets");
    assert_eq!(fed.cached_target_count(), 0);
    let admin = ctx("t1", Role::Admin);
    assert!(fed.list_tools(&admin).is_empty());
}

/// section 18.3 data-plane isolation: tenant B never sees tenant A's federated
/// tools, not even when B's caller is an admin.
#[tokio::test]
async fn tenants_do_not_see_each_others_federated_tools() {
    let (url_a, _) = start_echo().await;
    let (url_b, _) = start_echo().await;

    let fed = backend();
    fed.refresh_from(vec![
        target_for("exta", &url_a, "t1"),
        target_for("extb", &url_b, "t2"),
    ])
    .await
    .expect("refresh");

    let a_tools: Vec<String> = fed
        .list_tools(&ctx("t1", Role::Viewer))
        .into_iter()
        .map(|d| d.name)
        .collect();
    let b_tools: Vec<String> = fed
        .list_tools(&ctx("t2", Role::Viewer))
        .into_iter()
        .map(|d| d.name)
        .collect();
    assert_eq!(a_tools, vec!["exta_ds-a_echo"]);
    assert_eq!(b_tools, vec!["extb_ds-a_echo"]);

    // Admin is not an exception (section 18.3 + 18.1).
    let a_admin: Vec<String> = fed
        .list_tools(&ctx("t1", Role::Admin))
        .into_iter()
        .map(|d| d.name)
        .collect();
    assert_eq!(a_admin, vec!["exta_ds-a_echo"]);
}

/// section 18.3: a cross-tenant call is a 404 (never 403) and is decided before
/// any outbound request. The target here points at a live upstream, so a 403,
/// a 5xx or a slow answer would show the check happens too late.
#[tokio::test]
async fn cross_tenant_call_is_not_found_not_forbidden() {
    let (url, calls) = start_echo().await;
    let fed = backend();
    fed.refresh_from(vec![target_for("exta", &url, "t1")])
        .await
        .expect("refresh");

    let started = Instant::now();
    let err = fed
        .call(
            &ctx("t2", Role::Admin),
            "exta_ds-a_echo",
            json!({"secret": "probe"}),
        )
        .await
        .expect_err("foreign tenant must not reach the target");

    assert_eq!(
        err.http_status(),
        404,
        "cross-tenant calls are 404, not 403"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the gateway must not contact the upstream for a foreign tenant"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the rejection must not wait on a network hop"
    );
}

/// section 18.3: once a target leaves the snapshot (deleted / degraded), its
/// tools disappear and calling them is a 404. This mirrors DELETE plus the
/// synchronous refresh the admin handler performs before responding.
#[tokio::test]
async fn removed_target_disappears_immediately() {
    let (url, _) = start_echo().await;
    let fed = backend();
    fed.refresh_from(vec![target("ext", &url)])
        .await
        .expect("refresh");
    let tenant = ctx("t1", Role::Viewer);
    assert_eq!(fed.targets(), vec!["ext"]);

    // DELETE semantics: the row is gone, refresh runs before the response.
    fed.refresh_from(Vec::new()).await.expect("refresh");

    assert!(fed.targets().is_empty());
    assert!(fed.list_tools(&tenant).is_empty());
    assert_eq!(fed.cached_target_count(), 0);
    let err = fed
        .call(&tenant, "ext_ds-a_echo", json!({}))
        .await
        .expect_err("a removed target is not callable");
    assert_eq!(err.http_status(), 404);
}

/// section 18.3 budget: an over-budget result is an error, never truncated.
#[tokio::test]
async fn oversized_result_is_an_error_not_truncation() {
    let url = start_upstream_with(Arc::new(BigBackend), "ds-big").await;
    let fed = backend().with_limits(Duration::from_secs(15), 256);
    fed.refresh_from(vec![target("big", &url)])
        .await
        .expect("refresh");

    let err = fed
        .call(&ctx("t1", Role::Viewer), "big_ds-big_blob", json!({}))
        .await
        .expect_err("a 4 KiB result must exceed a 256 byte budget");
    let message = err.to_string();
    assert!(
        message.contains("over the 256 byte limit"),
        "unexpected error: {message}"
    );
    // 5xx per section 18.3: no new 4xx variant is introduced for this.
    assert_eq!(err.http_status(), 500);
}

/// section 18.3 budget: tools/call uses mcp.query_timeout_secs, and a timed-out
/// call is not retried (one remote request only).
#[tokio::test]
async fn call_timeout_is_not_retried() {
    let (url, calls) = start_slow().await;
    let fed = backend().with_limits(Duration::from_millis(500), 5 * 1024 * 1024);
    fed.refresh_from(vec![target("slow", &url)])
        .await
        .expect("refresh");

    let err = fed
        .call(&ctx("t1", Role::Viewer), "slow_ds-slow_wait", json!({}))
        .await
        .expect_err("a slow tool must hit the request budget");
    assert!(err.to_string().contains("timed out"), "got: {err}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a timeout must not trigger a retry"
    );
}

/// section 18.3 credential handling: auth_ref is resolved before connecting; an
/// unresolvable reference degrades the target, it is never called
/// unauthenticated.
#[tokio::test]
async fn unresolvable_auth_ref_degrades_the_target() {
    let (url, _) = start_echo().await;
    let fed = backend().with_resolver(Arc::new(EnvResolver));

    let mut broken = target("ext", &url);
    // A variable that is deliberately not set in the test environment.
    broken.auth_ref = Some(json!({
        "type": "env",
        "var": "PLATFORM_TEST_FEDERATION_TOKEN_THAT_DOES_NOT_EXIST"
    }));

    fed.refresh_from(vec![broken]).await.expect("refresh");
    assert_eq!(
        fed.cached_target_count(),
        0,
        "an unresolvable auth_ref drops the target instead of calling it unauthenticated"
    );
    assert!(fed.list_tools(&ctx("t1", Role::Admin)).is_empty());
}

/// section 18.3: auth_ref null / absent means "no Authorization header", which
/// is a working target — distinct from a resolution failure.
#[tokio::test]
async fn absent_auth_ref_is_a_supported_target() {
    let (url, _) = start_echo().await;
    let fed = backend().with_resolver(Arc::new(EnvResolver));
    fed.refresh_from(vec![target("ext", &url)])
        .await
        .expect("refresh");
    assert_eq!(fed.cached_target_count(), 1);
    let result = fed
        .call(&ctx("t1", Role::Viewer), "ext_ds-a_echo", json!({"a": 1}))
        .await
        .expect("unauthenticated targets are allowed");
    assert_eq!(result["args"]["a"], 1);
}
