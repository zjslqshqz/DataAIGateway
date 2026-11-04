//! External MCP federation (BE-16, interfaces.md section 18.3).
//!
//! A [ToolBackend] that merges tools from registered external MCP servers
//! (the external_mcp_targets table, BE-16 storage) into the gateway. Remote
//! tools are advertised as <target_name>_<tool>; calls are forwarded to the
//! target over Streamable HTTP.
//!
//! The advertised list is served from an immutable snapshot so
//! [ToolBackend::list_tools] stays synchronous and never touches the network.
//! [FederationBackend::refresh] rebuilds the snapshot off to the side and then
//! swaps it in **atomically** — there is no window in which the cache is empty
//! (section 18.3: a clear-then-insert refresh would make tools/list periodically
//! lose every federated tool).
//!
//! Failure policy (section 18.3): a target that is unreachable, times out, has
//! an unusable auth_ref, is stdio, or whose name collides with a data source id
//! is dropped from the snapshot with a warning; other targets and every local
//! data-source tool are unaffected. Nothing is retried.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use secrecy::ExposeSecret;
use serde_json::Value;

use rmcp::model::{CallToolRequestParams, CallToolResponse, ProtocolVersion};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{serve_client_with_lifecycle, ClientLifecycleMode, RoleClient};

use platform_core::{PlatformError, TenantContext};
use platform_datasource::{parse_credential_ref, CredentialRef, CredentialResolver};
use platform_storage::{ExternalTarget, ExternalTargetRepo, ExternalTransport};

use crate::error::GatewayError;
use crate::router::{qualify_tool_name, resolve_tool_name, ToolBackend, ToolDescriptor};

/// Versions offered on connect: probe the stateless 2026 lifecycle first,
/// then fall back to the newest stateful version the gateway must keep
/// working with (interfaces §6.1). rmcp picks whichever the target accepts.
const PREFERRED_PROTOCOL: ProtocolVersion = ProtocolVersion::V_2026_07_28;
const LEGACY_PROTOCOL: ProtocolVersion = ProtocolVersion::V_2025_06_18;

/// Connect budget (including the TLS handshake), fixed by contract: not read
/// from configuration (interfaces.md section 18.3).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Default per-request budget when [FederationBackend::with_limits] is not
/// called; mirrors mcp.query_timeout_secs' default.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Default result cap when [FederationBackend::with_limits] is not called;
/// mirrors mcp.max_result_bytes' default (5 MiB).
pub const DEFAULT_MAX_RESULT_BYTES: usize = 5 * 1024 * 1024;

/// Fixed reconcile interval (section 18.3: same cadence as the data-source
/// pool reconcile, section 14.1 #16 forbids backoff).
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Metric emitted per target per refresh; outcome labels are frozen.
pub const REFRESH_METRIC: &str = "platform_federation_refresh_total";

/// Whether name is a legal external target name (section 18.3):
/// ^[a-z0-9][a-z0-9_-]{0,63}$ — 1..=64 chars, lowercase alnum first, then
/// lowercase alnum, underscore or hyphen.
///
/// The same predicate guards the admin API (POST 400) and the refresh path
/// (target dropped as invalid), so the two can never disagree.
pub fn valid_target_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Frozen refresh outcomes (section 18.3, snake_case) used as the metric label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshOutcome {
    Ok,
    Unreachable,
    Timeout,
    AuthFailed,
    Invalid,
    Removed,
}

impl RefreshOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            RefreshOutcome::Ok => "ok",
            RefreshOutcome::Unreachable => "unreachable",
            RefreshOutcome::Timeout => "timeout",
            RefreshOutcome::AuthFailed => "auth_failed",
            RefreshOutcome::Invalid => "invalid",
            RefreshOutcome::Removed => "removed",
        }
    }
}

/// Per-target failure while (re)loading one target, classified so the refresh
/// can report a frozen outcome instead of string-matching error messages.
#[derive(Debug)]
enum TargetError {
    Timeout(String),
    Auth(String),
    Invalid(String),
    Unreachable(String),
}

impl TargetError {
    fn outcome(&self) -> RefreshOutcome {
        match self {
            TargetError::Timeout(_) => RefreshOutcome::Timeout,
            TargetError::Auth(_) => RefreshOutcome::AuthFailed,
            TargetError::Invalid(_) => RefreshOutcome::Invalid,
            TargetError::Unreachable(_) => RefreshOutcome::Unreachable,
        }
    }

    fn message(&self) -> &str {
        match self {
            TargetError::Timeout(m)
            | TargetError::Auth(m)
            | TargetError::Invalid(m)
            | TargetError::Unreachable(m) => m,
        }
    }
}

impl std::fmt::Display for TargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.outcome().as_str(), self.message())
    }
}

fn not_found(tool_name: &str) -> GatewayError {
    // section 18.3: cross-tenant / unknown / degraded all look identical to the
    // caller (404, never 403) so the response cannot be used as a probe.
    GatewayError::Platform(PlatformError::ToolNotFound(tool_name.to_string()))
}

/// A live rmcp client session to one external target (the gateway does not
/// serve client-side requests, so the handler is the unit type).
type Client = Arc<RunningService<RoleClient, ()>>;

/// A cached external target and the tools it exposes (already prefix-qualified).
#[derive(Clone)]
struct CachedTarget {
    id: String,
    url: String,
    tenant_id: String,
    auth_ref: Option<Value>,
    tools: Vec<ToolDescriptor>,
}

impl std::fmt::Debug for CachedTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedTarget")
            .field("id", &self.id)
            .field("url", &self.url)
            .field("tenant_id", &self.tenant_id)
            .field("has_auth_ref", &self.auth_ref.is_some())
            .field("tool_count", &self.tools.len())
            .finish()
    }
}

type Snapshot = HashMap<String, CachedTarget>;

/// Federation backend over registered external MCP targets.
#[derive(Clone)]
pub struct FederationBackend {
    repo: ExternalTargetRepo,
    /// Immutable-per-refresh snapshot; replaced wholesale, never mutated.
    snapshot: Arc<RwLock<Arc<Snapshot>>>,
    /// Live client per target (section 18.3: connections are reused; a failed
    /// call drops its client so the next call reconnects).
    connections: Arc<tokio::sync::Mutex<HashMap<String, Client>>>,
    resolver: Option<Arc<dyn CredentialResolver>>,
    request_timeout: Duration,
    max_result_bytes: usize,
    metrics_enabled: bool,
}

impl FederationBackend {
    /// Signature frozen by section 18.3 — the federation tests and the server
    /// both build the backend this way, then add behaviour with the builders.
    pub fn new(repo: ExternalTargetRepo) -> Self {
        Self {
            repo,
            snapshot: Arc::new(RwLock::new(Arc::new(Snapshot::default()))),
            connections: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            resolver: None,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            max_result_bytes: DEFAULT_MAX_RESULT_BYTES,
            metrics_enabled: true,
        }
    }

    /// Resolve auth_ref values before each connect (section 18.3). Without a
    /// resolver, a target that declares auth_ref degrades as auth_failed rather
    /// than being called unauthenticated.
    pub fn with_resolver(mut self, resolver: Arc<dyn CredentialResolver>) -> Self {
        self.resolver = Some(resolver);
        self
    }

    /// Adopt the platform budgets: mcp.query_timeout_secs for tools/list and
    /// tools/call, mcp.max_result_bytes for the serialized result cap.
    pub fn with_limits(mut self, request_timeout: Duration, max_result_bytes: usize) -> Self {
        self.request_timeout = request_timeout;
        self.max_result_bytes = max_result_bytes;
        self
    }

    /// Toggle the platform_federation_refresh_total counter (tests that run in
    /// parallel can switch it off; production leaves it on).
    pub fn with_metrics(mut self, enabled: bool) -> Self {
        self.metrics_enabled = enabled;
        self
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        // A poisoned lock only means some thread panicked while holding it; the
        // snapshot itself is always a complete Arc, so recovering is safe.
        self.snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn cached(&self, name: &str) -> Option<Arc<CachedTarget>> {
        let snapshot = self.snapshot();
        let entry = snapshot.get(name)?;
        // Copy the entry out so the caller does not keep the snapshot alive
        // across the outbound call.
        Some(Arc::new(CachedTarget {
            id: entry.id.clone(),
            url: entry.url.clone(),
            tenant_id: entry.tenant_id.clone(),
            auth_ref: entry.auth_ref.clone(),
            tools: entry.tools.clone(),
        }))
    }

    /// Resolve the outbound Authorization token for one target.
    ///
    /// Returns None when auth_ref is absent (no header at all — explicitly
    /// allowed and distinct from a resolution failure).
    async fn auth_token(&self, entry: &CachedTarget) -> Result<Option<String>, TargetError> {
        let Some(value) = entry.auth_ref.as_ref() else {
            return Ok(None);
        };
        let reference = parse_credential_ref(value)
            .map_err(|e| TargetError::Auth(format!("invalid auth_ref: {e}")))?;
        if matches!(reference, CredentialRef::Encrypted { .. }) {
            // section 18.3: encrypted refs are bound to a data source id's AAD
            // and have no write path for external targets.
            return Err(TargetError::Auth(
                "encrypted credential references are not accepted for external targets".into(),
            ));
        }
        let Some(resolver) = self.resolver.as_ref() else {
            return Err(TargetError::Auth(
                "no credential resolver configured for external targets".into(),
            ));
        };
        let secret = resolver
            .resolve_for(&reference, &entry.id)
            .await
            .map_err(|e| TargetError::Auth(format!("credential resolution failed: {e}")))?;
        let token = secret.expose_secret();
        if token.is_empty() {
            // An empty secret means "no token configured": send no header at all
            // rather than an empty Bearer value.
            return Ok(None);
        }
        Ok(Some(token.to_string()))
    }

    /// Connect to an external MCP target over Streamable HTTP.
    async fn connect(&self, url: &str, auth_token: Option<&str>) -> Result<Client, TargetError> {
        let mut config = StreamableHttpClientTransportConfig::with_uri(url.to_string());
        // section 18.3: a remote tool may be non-idempotent, so one call is
        // exactly one remote request. The transport must not silently replay a
        // request after a session expires.
        config.reinit_on_expired_session = false;
        if let Some(token) = auth_token {
            // rmcp adds the "Bearer " prefix itself.
            config = config.auth_header(token);
        }
        let transport = StreamableHttpClientTransport::from_config(config);
        // Probe the stateless 2026 lifecycle first and fall back to the
        // newest stateful version the gateway must serve (interfaces 6.1).
        let lifecycle = ClientLifecycleMode::Auto {
            preferred_versions: vec![PREFERRED_PROTOCOL],
            legacy_version: Some(LEGACY_PROTOCOL),
        };
        match tokio::time::timeout(
            CONNECT_TIMEOUT,
            serve_client_with_lifecycle((), transport, lifecycle),
        )
        .await
        {
            Err(_) => Err(TargetError::Timeout(format!(
                "connect timed out after {}s",
                CONNECT_TIMEOUT.as_secs()
            ))),
            Ok(Err(e)) => Err(TargetError::Unreachable(format!(
                "failed to start MCP client: {e}"
            ))),
            Ok(Ok(client)) => Ok(Arc::new(client)),
        }
    }

    /// Return the live client for a target, connecting (and remembering) it on
    /// first use. Connections are reused until a call fails.
    async fn connection(
        &self,
        name: &str,
        url: &str,
        auth_token: Option<&str>,
    ) -> Result<Client, TargetError> {
        if let Some(client) = self.connections.lock().await.get(name).cloned() {
            return Ok(client);
        }
        let client = self.connect(url, auth_token).await?;
        self.connections
            .lock()
            .await
            .insert(name.to_string(), client.clone());
        Ok(client)
    }

    /// Forget a target's connection (section 18.3: one failure discards it, the
    /// next call reconnects).
    ///
    /// The client is dropped rather than shut down gracefully: this runs on the
    /// failure path, and waiting for a goodbye handshake with a peer that just
    /// timed out would spend the caller's latency budget a second time.
    async fn drop_connection(&self, name: &str) {
        let _ = self.connections.lock().await.remove(name);
    }

    /// Fetch and prefix the tools of one target.
    async fn load_target(&self, target: &ExternalTarget) -> Result<CachedTarget, TargetError> {
        if !matches!(target.transport, ExternalTransport::Http) {
            return Err(TargetError::Invalid(
                "stdio transport is not supported yet".into(),
            ));
        }
        if !valid_target_name(&target.name) {
            return Err(TargetError::Invalid(format!(
                "name {} does not match ^[a-z0-9][a-z0-9_-]{{0,63}}$",
                target.name
            )));
        }
        if !(target.url.starts_with("http://") || target.url.starts_with("https://")) {
            return Err(TargetError::Invalid("url must use http or https".into()));
        }

        let entry = CachedTarget {
            id: target.id.clone(),
            url: target.url.clone(),
            tenant_id: target.tenant_id.clone(),
            auth_ref: target.auth_ref.clone(),
            tools: Vec::new(),
        };
        let token = self.auth_token(&entry).await?;

        let client = self.connect(&target.url, token.as_deref()).await?;
        let listed = match tokio::time::timeout(self.request_timeout, client.list_tools(None)).await
        {
            Err(_) => {
                return Err(TargetError::Timeout(format!(
                    "tools/list timed out after {}s",
                    self.request_timeout.as_secs()
                )));
            }
            Ok(Err(e)) => {
                return Err(TargetError::Unreachable(format!("tools/list failed: {e}")));
            }
            Ok(Ok(listed)) => listed,
        };
        // Drop the listing session instead of closing it gracefully: the
        // snapshot is rebuilt on every refresh, so this connection is not kept.
        drop(client);

        let tools = listed
            .tools
            .into_iter()
            .map(|tool| ToolDescriptor {
                name: qualify_tool_name(&target.name, &tool.name),
                description: tool.description.map(|d| d.into_owned()).unwrap_or_default(),
                input_schema: serde_json::to_value(&tool.input_schema)
                    .unwrap_or(Value::Object(Default::default())),
                // External tools' result shape is unknown here.
                output_schema: None,
            })
            .collect();

        Ok(CachedTarget { tools, ..entry })
    }

    /// Reload the tool snapshot from storage. Unreachable targets are dropped.
    ///
    /// Call at startup (after DB init), after every successful write, and on
    /// the fixed 30s reconcile tick.
    pub async fn refresh(&self) -> Result<(), PlatformError> {
        let targets = self.repo.list_enabled().await?;
        self.rebuild(targets, true).await
    }

    /// Rebuild the snapshot from an explicit list of targets (no DB round-trip).
    ///
    /// Kept for tests and for callers that already hold the rows. Unreachable /
    /// unsupported targets are skipped with a warning.
    pub async fn refresh_from(&self, targets: Vec<ExternalTarget>) -> Result<(), PlatformError> {
        self.rebuild(targets, false).await
    }

    /// Build a complete new snapshot, then swap it in atomically.
    ///
    /// The old snapshot stays readable for the whole rebuild, so tools/list
    /// never observes an empty cache (section 18.3, atomic replacement
    /// invariant).
    async fn rebuild(
        &self,
        targets: Vec<ExternalTarget>,
        check_name_conflicts: bool,
    ) -> Result<(), PlatformError> {
        let mut fresh: Snapshot = HashMap::with_capacity(targets.len());
        let mut outcomes: Vec<(String, RefreshOutcome)> = Vec::with_capacity(targets.len());

        for target in targets {
            let name = target.name.clone();
            let loaded = if check_name_conflicts {
                match self.repo.data_source_id_taken(&name).await {
                    Ok(true) => Err(TargetError::Invalid(
                        "name collides with an existing datasource id".into(),
                    )),
                    Ok(false) => self.load_target(&target).await,
                    Err(e) => Err(TargetError::Invalid(format!(
                        "could not check datasource name collisions: {e}"
                    ))),
                }
            } else {
                self.load_target(&target).await
            };

            match loaded {
                Ok(entry) => {
                    outcomes.push((name.clone(), RefreshOutcome::Ok));
                    fresh.insert(name, entry);
                }
                Err(e) => {
                    outcomes.push((name.clone(), e.outcome()));
                    // section 18.3: warn with the target name and the error
                    // class only — never a secret.
                    tracing::warn!(
                        target = %name,
                        outcome = e.outcome().as_str(),
                        error = %e,
                        "external MCP target degraded; its tools are not advertised"
                    );
                }
            }
        }

        let previous = self.snapshot();
        let mut removed: Vec<String> = previous
            .keys()
            .filter(|name| !fresh.contains_key(*name))
            .cloned()
            .collect();
        removed.sort();

        // Atomic swap: readers see either the old or the new snapshot, never a
        // partially-filled map.
        *self.snapshot.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(fresh);

        for name in &removed {
            outcomes.push((name.clone(), RefreshOutcome::Removed));
            // Connections for vanished targets would otherwise leak.
            self.drop_connection(name).await;
        }
        // A target that changed URL must not keep its old connection.
        for (name, entry) in self.snapshot().iter() {
            if previous.get(name).is_some_and(|old| old.url != entry.url) {
                self.drop_connection(name).await;
            }
        }

        for (name, outcome) in outcomes {
            self.record(outcome, &name);
        }
        Ok(())
    }

    fn record(&self, outcome: RefreshOutcome, target: &str) {
        if !self.metrics_enabled {
            return;
        }
        metrics::counter!(
            REFRESH_METRIC,
            "target" => target.to_string(),
            "outcome" => outcome.as_str()
        )
        .increment(1);
    }

    /// Number of targets currently cached (for diagnostics/metrics).
    pub fn cached_target_count(&self) -> usize {
        self.snapshot().len()
    }

    /// Fixed-interval reconcile loop (section 18.3). Failures are logged and
    /// retried on the next tick; the interval never grows (section 14.1 #16).
    ///
    /// **Runs on every replica** (`interfaces.md §34.2`): the snapshot is
    /// process-local, so a follower that never refreshed served a stale
    /// `tools/list` until it restarted.
    pub async fn run_refresh_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(REFRESH_INTERVAL).await;
            if let Err(e) = self.refresh().await {
                tracing::warn!(error = %e, "federated target refresh failed");
            }
        }
    }
}

#[async_trait]
impl ToolBackend for FederationBackend {
    fn targets(&self) -> Vec<String> {
        self.snapshot().keys().cloned().collect()
    }

    /// Tools visible to ctx: **only** this tenant's targets — an admin sees no
    /// more than anyone else (section 18.3 / 18.1).
    fn list_tools(&self, ctx: &TenantContext) -> Vec<ToolDescriptor> {
        let snapshot = self.snapshot();
        let mut out = Vec::new();
        for entry in snapshot.values() {
            if entry.tenant_id == ctx.tenant_id {
                out.extend(entry.tools.iter().cloned());
            }
        }
        out
    }

    async fn call(
        &self,
        ctx: &TenantContext,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, GatewayError> {
        let qualified = resolve_tool_name(tool_name, &self.targets());
        let target_name = match qualified.target {
            Some(target) => target,
            None => return Err(not_found(tool_name)),
        };

        // Tenant ownership is decided here, before any credential lookup or
        // outbound request: a foreign caller must not be able to tell a
        // reachable target from an unreachable one (404 either way, no wait).
        let entry = self
            .cached(&target_name)
            .ok_or_else(|| not_found(tool_name))?;
        if entry.tenant_id != ctx.tenant_id {
            return Err(not_found(tool_name));
        }

        let token = self.auth_token(&entry).await.map_err(|e| {
            GatewayError::Platform(PlatformError::Internal(format!(
                "external target authentication failed: {e}"
            )))
        })?;

        let client = match self
            .connection(&target_name, &entry.url, token.as_deref())
            .await
        {
            Ok(client) => client,
            Err(e) => {
                self.drop_connection(&target_name).await;
                return Err(GatewayError::Platform(PlatformError::Internal(format!(
                    "external target unavailable: {e}"
                ))));
            }
        };

        let mut params = CallToolRequestParams::new(qualified.tool);
        params.arguments = args.as_object().cloned();
        // Exactly one attempt: no retry (section 18.3). `call_tool_once` sends
        // one request only; an MRTR / task result is surfaced as an error
        // instead of driving follow-up rounds.
        let result = match tokio::time::timeout(self.request_timeout, client.call_tool_once(params))
            .await
        {
            Err(_) => {
                self.drop_connection(&target_name).await;
                return Err(GatewayError::Platform(PlatformError::Internal(format!(
                    "external tool call timed out after {}s",
                    self.request_timeout.as_secs()
                ))));
            }
            Ok(Err(e)) => {
                self.drop_connection(&target_name).await;
                return Err(GatewayError::Platform(PlatformError::Internal(format!(
                    "external tool call failed: {e}"
                ))));
            }
            Ok(Ok(CallToolResponse::Complete(result))) => result,
            Ok(Ok(_)) => {
                self.drop_connection(&target_name).await;
                return Err(GatewayError::Platform(PlatformError::Internal(
                    "external tool call requested additional client input or a task; federation does not support that"
                        .into(),
                )));
            }
        };

        let value = match result.structured_content {
            Some(structured) => structured,
            None => serde_json::to_value(&result.content).unwrap_or(Value::Null),
        };

        // section 18.3: over-budget results are an error, never a truncated
        // payload (silently truncating would lie about the remote result).
        let bytes = serde_json::to_string(&value).map(|s| s.len()).unwrap_or(0);
        if bytes > self.max_result_bytes {
            return Err(GatewayError::Platform(PlatformError::Internal(format!(
                "federated tool result is {bytes} bytes, over the {} byte limit",
                self.max_result_bytes
            ))));
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;

    fn backend() -> FederationBackend {
        // The repo needs a pool; tests that don't call refresh only exercise the
        // snapshot.
        let pool = sqlx::PgPool::connect_lazy("postgres://user:pass@localhost/db").unwrap();
        FederationBackend::new(ExternalTargetRepo::new(pool))
    }

    fn seed(backend: &FederationBackend, name: &str, tenant: &str, tools: &[&str]) {
        seed_at(backend, name, tenant, tools, "http://127.0.0.1:1/mcp");
    }

    fn seed_at(backend: &FederationBackend, name: &str, tenant: &str, tools: &[&str], url: &str) {
        let mut snapshot = (*backend.snapshot()).clone();
        snapshot.insert(
            name.to_string(),
            CachedTarget {
                id: format!("id-{name}"),
                url: url.into(),
                tenant_id: tenant.into(),
                auth_ref: None,
                tools: tools
                    .iter()
                    .map(|t| {
                        ToolDescriptor::new(
                            qualify_tool_name(name, t),
                            "remote",
                            serde_json::json!({"type": "object"}),
                        )
                    })
                    .collect(),
            },
        );
        *backend.snapshot.write().unwrap() = Arc::new(snapshot);
    }

    #[tokio::test]
    async fn list_tools_scopes_external_targets_by_tenant() {
        let b = backend();
        seed(&b, "ext-a", "t1", &["echo"]);
        seed(&b, "ext-b", "t2", &["ping"]);

        let t1 = TenantContext::new("t1", Role::Viewer);
        let names: Vec<String> = b.list_tools(&t1).into_iter().map(|d| d.name).collect();
        assert_eq!(names, vec!["ext-a_echo"]);

        // section 18.3: admin is NOT an exception — it sees only its own tenant.
        let admin = TenantContext::new("t1", Role::Admin);
        let admin_names: Vec<String> = b.list_tools(&admin).into_iter().map(|d| d.name).collect();
        assert_eq!(admin_names, vec!["ext-a_echo"]);
    }

    #[tokio::test]
    async fn targets_lists_cached_names() {
        let b = backend();
        seed(&b, "ext-a", "t1", &["echo"]);
        let mut got = b.targets();
        got.sort();
        assert_eq!(got, vec!["ext-a"]);
    }

    #[tokio::test]
    async fn call_rejects_foreign_tenant_without_connecting() {
        let b = backend();
        seed(&b, "ext-a", "t1", &["echo"]);
        let other = TenantContext::new("t2", Role::Viewer);
        // The tenant check happens before the network hop, so this is a 404
        // (not 403 and not a connection error) without any outbound request.
        let err = b
            .call(&other, "ext-a_echo", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            GatewayError::Platform(PlatformError::ToolNotFound(_))
        ));
        assert_eq!(err.http_status(), 404);
    }

    #[tokio::test]
    async fn admin_in_another_tenant_is_not_found_either() {
        let b = backend();
        seed(&b, "ext-a", "t1", &["echo"]);
        let foreign_admin = TenantContext::new("t2", Role::Admin);
        let err = b
            .call(&foreign_admin, "ext-a_echo", serde_json::json!({}))
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 404);
    }

    /// section 18.3: the cross-tenant decision is made before any outbound
    /// request. The seeded URL points at a listener that completes the TCP
    /// handshake but never answers, so a premature connect would stall this
    /// test for the whole 5s connect budget.
    #[tokio::test]
    async fn cross_tenant_rejection_does_not_dial_out() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let b = backend();
        seed_at(&b, "ext-a", "t1", &["echo"], &url);

        let started = std::time::Instant::now();
        let err = b
            .call(
                &TenantContext::new("t2", Role::Admin),
                "ext-a_echo",
                serde_json::json!({}),
            )
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 404);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a foreign-tenant call must not dial out (took {:?})",
            started.elapsed()
        );
        drop(listener);
    }

    #[tokio::test]
    async fn call_unknown_target_is_not_found() {
        let b = backend();
        let ctx = TenantContext::new("t1", Role::Admin);
        assert!(matches!(
            b.call(&ctx, "ghost_echo", serde_json::json!({})).await,
            Err(GatewayError::Platform(PlatformError::ToolNotFound(_)))
        ));
    }

    #[tokio::test]
    async fn refresh_removes_a_target_atomically() {
        let b = backend();
        seed(&b, "ext-a", "t1", &["echo"]);
        seed(&b, "ext-b", "t1", &["ping"]);
        // Refresh with an empty list: both targets are removed in one swap.
        b.refresh_from(Vec::new()).await.expect("refresh");
        assert_eq!(b.cached_target_count(), 0);
        let ctx = TenantContext::new("t1", Role::Admin);
        assert!(b.list_tools(&ctx).is_empty());
        // and the removed tool is no longer callable
        assert_eq!(
            b.call(&ctx, "ext-a_echo", serde_json::json!({}))
                .await
                .unwrap_err()
                .http_status(),
            404
        );
    }

    #[test]
    fn target_name_regex_is_enforced() {
        assert!(valid_target_name("ext"));
        assert!(valid_target_name("ext-01_a"));
        assert!(valid_target_name(&"a".repeat(64)));
        assert!(!valid_target_name(""));
        assert!(!valid_target_name(&"a".repeat(65)));
        assert!(!valid_target_name("Ext"));
        assert!(!valid_target_name("_ext"));
        assert!(!valid_target_name("-ext"));
        assert!(!valid_target_name("ext.a"));
        assert!(!valid_target_name("ext a"));
    }

    #[test]
    fn outcomes_are_the_frozen_wire_values() {
        let all = [
            RefreshOutcome::Ok,
            RefreshOutcome::Unreachable,
            RefreshOutcome::Timeout,
            RefreshOutcome::AuthFailed,
            RefreshOutcome::Invalid,
            RefreshOutcome::Removed,
        ];
        let wire: Vec<&str> = all.iter().map(|o| o.as_str()).collect();
        assert_eq!(
            wire,
            vec![
                "ok",
                "unreachable",
                "timeout",
                "auth_failed",
                "invalid",
                "removed"
            ]
        );
    }
}
