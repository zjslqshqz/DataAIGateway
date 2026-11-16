//! Tool-name resolution and routing (BE-07), plus the federation seam (BE-16).
//!
//! In a multi-target deployment every advertised tool is prefixed with its
//! target name: `<target>_<tool>` (e.g. `prod-postgres_list_tables`). Tool
//! names themselves contain underscores, so resolution matches against the set
//! of *known* target names rather than naively splitting on `_`.
//!
//! [`McpRouter`] merges one or more [`ToolBackend`]s (data sources, external MCP
//! federation, …) and exposes the two entry points the admin API (BE-10) and the
//! MCP handler call:
//! * [`McpRouter::list_tools`] — the merged tool list visible to a caller.
//! * [`McpRouter::dispatch`] — resolve, authorize and invoke one tool.
//!
//! The visible target set is derived **live** from the backends, so data sources
//! registered after startup are routed without rebuilding the router.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use platform_core::{GrantKind, GrantStore, PlatformError, TenantContext};
use platform_mcp_server::GATEWAY_STATUS;

use crate::error::GatewayError;
use crate::middleware::governance::ToolGovernor;

/// One MCP tool as advertised to clients. The admin DTO (`ToolDescriptorDto`)
/// mirrors these fields 1:1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDescriptor {
    /// Tool name — bare (`list_tables`) for a single target, qualified
    /// (`prod-pg_list_tables`) when the platform exposes several targets.
    pub name: String,
    pub description: String,
    /// JSON Schema for the tool arguments.
    pub input_schema: Value,
    /// JSON Schema for the tool result (`structured_content`), §16.2.
    pub output_schema: Option<Value>,
}

impl ToolDescriptor {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            output_schema: None,
        }
    }

    /// Attach the declared result schema (interfaces v2 §16.2).
    pub fn with_output_schema(mut self, output_schema: Value) -> Self {
        self.output_schema = Some(output_schema);
        self
    }
}

/// §8.5: descriptor for the global diagnostics tool. It is injected after the
/// per-target filter because it has no data source to authorize against.
fn gateway_status_descriptor() -> ToolDescriptor {
    ToolDescriptor::new(
        GATEWAY_STATUS,
        "Diagnose why this credential sees no (or few) tools: data sources, grants, policies and features.",
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
    )
    .with_output_schema(json!({
        "type": "object",
        "properties": {
            "tenant_id": { "type": "string" },
            "build_version": { "type": "string" },
            "features": { "type": "array", "items": { "type": "string" } },
            "scope": { "type": "string", "enum": ["key", "tenant"] },
            "datasource_total": { "type": "integer" },
            "datasource_visible": { "type": "integer" },
            "tool_total": { "type": "integer" },
            "tool_disabled": { "type": "integer" },
            "tool_denied": { "type": "integer" },
            "reason": { "type": "string" }
        }
    }))
}

/// A tool name split into its optional target prefix and the bare tool name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedTool {
    /// Target prefix (data source id or external MCP target name). `None` means
    /// a bare tool name, which is only valid in single-target mode.
    pub target: Option<String>,
    /// The bare MCP tool name, e.g. `list_tables`.
    pub tool: String,
}

impl QualifiedTool {
    /// Re-render the qualified name.
    pub fn as_string(&self) -> String {
        match &self.target {
            Some(t) => qualify_tool_name(t, &self.tool),
            None => self.tool.clone(),
        }
    }
}

/// Format a prefixed tool name: `<target>_<tool>`.
pub fn qualify_tool_name(target: &str, tool: &str) -> String {
    format!("{target}_{tool}")
}

/// Resolve `name` against a set of known target names.
///
/// The longest matching target prefix wins (so `prod-pg` beats `prod`). If no
/// target prefix matches, the whole string is treated as a bare tool name and
/// `target` is `None`.
pub fn resolve_tool_name(name: &str, targets: &[String]) -> QualifiedTool {
    let mut best: Option<&String> = None;
    for t in targets {
        let is_prefix = name.len() > t.len()
            && name.starts_with(t.as_str())
            && name.as_bytes()[t.len()] == b'_';
        if is_prefix && best.is_none_or(|b| t.len() > b.len()) {
            best = Some(t);
        }
    }
    match best {
        Some(t) => QualifiedTool {
            target: Some(t.clone()),
            tool: name[t.len() + 1..].to_string(),
        },
        None => QualifiedTool {
            target: None,
            tool: name.to_string(),
        },
    }
}

/// The executor behind [`McpRouter`]: lists tools and invokes them for a caller.
///
/// Implemented by [`crate::datasource_backend::DatasourceToolBackend`] (data
/// sources, BE-04) and [`crate::federation::FederationBackend`] (external MCP,
/// BE-16). Kept as a trait so the router stays free of the concrete registries.
#[async_trait]
pub trait ToolBackend: Send + Sync {
    /// Target names this backend currently exposes (data source ids / external
    /// target names). Read live so newly registered targets route without a
    /// rebuild. Defaults to none.
    fn targets(&self) -> Vec<String> {
        Vec::new()
    }

    /// Tool descriptors visible to `ctx`. Names are already qualified for their
    /// target and the list is scoped to what the caller may access.
    fn list_tools(&self, ctx: &TenantContext) -> Vec<ToolDescriptor>;

    /// Invoke `tool_name` — the *advertised* (qualified) name from
    /// [`ToolBackend::list_tools`] — with `args` for `ctx`.
    async fn call(
        &self,
        ctx: &TenantContext,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, GatewayError>;
}

/// Optional provider for the global `gateway_status` tool (interfaces §8.5).
///
/// Implemented by `platform-server` on top of `DatabaseTools::status`; kept as
/// a trait so the router does not depend on the registry / policy stores.
#[async_trait]
pub trait GatewayStatusProvider: Send + Sync {
    async fn status(&self, ctx: &TenantContext) -> Result<Value, GatewayError>;
}

/// Routes tool listings and calls across one or more [`ToolBackend`]s, enforcing
/// tenant authorization.
///
/// Holds explicitly declared target names (rarely needed) plus the backends. The
/// effective target set and tool list are the union across backends. Cheap to
/// clone so it can live in shared application state.
///
/// An optional [`ToolGovernor`] adds rate limiting and auditing to every
/// dispatched call; both entry points (admin API and MCP transports) funnel
/// through [`McpRouter::dispatch`], so this is the one place those apply.
///
/// [`GrantStore`] is the **single** authorization rule (§11) shared with the
/// admin API. Without grants configured it falls back to the legacy role matrix,
/// so an unattended deployment behaves exactly as before.
#[derive(Clone, Default)]
pub struct McpRouter {
    declared_targets: Vec<String>,
    backends: Vec<Arc<dyn ToolBackend>>,
    governor: Option<Arc<ToolGovernor>>,
    grants: GrantStore,
    /// §25: masks applied to every result set on the way out.
    masks: Option<Arc<dyn crate::masking::MaskProvider>>,
    /// §8.5: global `gateway_status` provider. `None` keeps the old router
    /// behaviour (no global tool) for tests and embedded use.
    status_provider: Option<Arc<dyn GatewayStatusProvider>>,
}

impl std::fmt::Debug for McpRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpRouter")
            .field("declared_targets", &self.declared_targets)
            .field("backends", &self.backends.len())
            .finish()
    }
}

impl McpRouter {
    /// Build a router with no backends yet. Duplicates are dropped.
    pub fn new(declared_targets: Vec<String>) -> Self {
        Self {
            declared_targets: normalize(declared_targets),
            backends: Vec::new(),
            governor: None,
            grants: GrantStore::new(),
            masks: None,
            status_provider: None,
        }
    }

    /// Build a router with a single backend attached. `declared_targets` are
    /// extra targets known up front; backend targets are unioned in live.
    pub fn with_backend(declared_targets: Vec<String>, backend: Arc<dyn ToolBackend>) -> Self {
        Self {
            declared_targets: normalize(declared_targets),
            backends: vec![backend],
            governor: None,
            grants: GrantStore::new(),
            masks: None,
            status_provider: None,
        }
    }

    /// Attach the column-mask provider (B4, §25). The same instance must be
    /// shared with the admin API so a `PUT` applies to the very next call.
    pub fn with_masks(mut self, masks: Arc<dyn crate::masking::MaskProvider>) -> Self {
        self.masks = Some(masks);
        self
    }

    /// Share the authorization rule with the admin API (§11). Attach the *same*
    /// store instance so a grant change applies to both surfaces at once.
    pub fn with_grants(mut self, grants: GrantStore) -> Self {
        self.grants = grants;
        self
    }

    /// Attach the global `gateway_status` provider (§8.5). Without one the
    /// router behaves exactly as before and does not advertise the tool.
    pub fn with_status_provider(mut self, provider: Arc<dyn GatewayStatusProvider>) -> Self {
        self.status_provider = Some(provider);
        self
    }

    /// Attach rate limiting + auditing. Without one, calls are neither limited
    /// nor audited (useful for tests and for embedded use).
    pub fn with_governor(mut self, governor: Arc<ToolGovernor>) -> Self {
        self.governor = Some(governor);
        self
    }

    /// Append a backend (e.g. add federation to the data-source backend).
    pub fn add_backend(&mut self, backend: Arc<dyn ToolBackend>) {
        self.backends.push(backend);
    }

    /// Replace all backends with a single one.
    pub fn set_backend(&mut self, backend: Arc<dyn ToolBackend>) {
        self.backends = vec![backend];
    }

    /// Number of attached backends.
    pub fn backend_count(&self) -> usize {
        self.backends.len()
    }

    /// Whether any backend is attached.
    pub fn has_backend(&self) -> bool {
        !self.backends.is_empty()
    }

    /// The effective target set: declared targets ∪ every backend's live targets.
    pub fn targets(&self) -> Vec<String> {
        let mut all = self.declared_targets.clone();
        for backend in &self.backends {
            all.extend(backend.targets());
        }
        normalize(all)
    }

    /// `true` when at most one target is currently exposed (bare tool names).
    pub fn is_single_target(&self) -> bool {
        self.targets().len() <= 1
    }

    /// Resolve a raw tool name to its target + bare tool.
    pub fn resolve(&self, tool_name: &str) -> QualifiedTool {
        resolve_tool_name(tool_name, &self.targets())
    }

    /// Resolve and authorize a tool call for `ctx`.
    ///
    /// Both grant layers apply (§11): the `datasource` layer scopes the target,
    /// the `tool` layer scopes the bare tool name. With no grants configured the
    /// store falls back to the legacy rules, so nothing changes for a deployment
    /// that has never written a grant.
    pub fn authorize(
        &self,
        tool_name: &str,
        ctx: &TenantContext,
    ) -> Result<QualifiedTool, GatewayError> {
        let qualified = self.resolve(tool_name);
        if !self.descriptor_allowed(&qualified, ctx) {
            return Err(GatewayError::Forbidden);
        }
        Ok(qualified)
    }

    /// Whether `qualified` passes both grant layers for `ctx`.
    fn descriptor_allowed(&self, qualified: &QualifiedTool, ctx: &TenantContext) -> bool {
        if let Some(target) = &qualified.target {
            if !self.grants.authorize(ctx, GrantKind::Datasource, target) {
                return false;
            }
        }
        self.grants.authorize(ctx, GrantKind::Tool, &qualified.tool)
    }

    /// Merged tools visible to `ctx` across every backend.
    ///
    /// Descriptors the caller may not reach — by data source or by tool — are
    /// filtered out here, so a denied tool never shows up in `tools/list`.
    pub fn list_tools(&self, ctx: &TenantContext) -> Vec<ToolDescriptor> {
        let targets = self.targets();
        let mut tools: Vec<ToolDescriptor> = self
            .backends
            .iter()
            .flat_map(|backend| backend.list_tools(ctx))
            .filter(|descriptor| {
                self.descriptor_allowed(&resolve_tool_name(&descriptor.name, &targets), ctx)
            })
            .collect();
        if self.status_provider.is_some() {
            tools.insert(0, gateway_status_descriptor());
        }
        tools
    }

    /// Resolve, authorize and invoke a tool call, routing to the backend that
    /// owns the target.
    ///
    /// A bare name is qualified against the sole target (single-target mode).
    /// When a [`ToolGovernor`] is attached the call is also rate limited and
    /// audited here.
    /// Errors: [`GatewayError::Forbidden`] when the caller cannot reach the
    /// target; [`GatewayError::RateLimited`] when a rate limit is exhausted; a
    /// `429 QuotaExceeded` (wrapped) when a per-tool daily quota is spent; a
    /// `404 ToolNotFound` (wrapped) when a bare name is used with several
    /// targets, no backend owns the target, or no backend is attached.
    pub async fn dispatch(
        &self,
        name: &str,
        args: Value,
        ctx: &TenantContext,
    ) -> Result<Value, GatewayError> {
        // §8.5: the global tool has no target prefix and must work even when
        // there are zero data sources. Recognise it before prefix routing.
        if name == GATEWAY_STATUS {
            let provider = self.status_provider.as_ref().ok_or_else(|| {
                GatewayError::Platform(PlatformError::ToolNotFound(name.to_string()))
            })?;
            return provider.status(ctx).await;
        }
        if self.backends.is_empty() {
            return Err(GatewayError::Platform(PlatformError::Internal(
                "mcp router has no backend".into(),
            )));
        }
        let qualified = self.authorize(name, ctx)?;

        // The backends address tools by their advertised (qualified) name, so a
        // bare name in single-target mode is rewritten before delegation.
        let target = match qualified.target {
            Some(target) => target,
            None => match self.targets().as_slice() {
                [only] => only.clone(),
                _ => {
                    return Err(GatewayError::Platform(PlatformError::ToolNotFound(
                        name.to_string(),
                    )))
                }
            },
        };
        let effective = qualify_tool_name(&target, &qualified.tool);

        let backend = self
            .backends
            .iter()
            .find(|backend| backend.targets().iter().any(|t| t == &target))
            .ok_or_else(|| GatewayError::Platform(PlatformError::ToolNotFound(name.to_string())))?;

        // Governance sits on the resolved call so the admin API and the MCP
        // transports share one enforcement path.
        let params = args.clone();
        let started = Instant::now();
        let outcome = match &self.governor {
            Some(governor) => {
                match governor.check(ctx, Some(target.as_str()), Some(qualified.tool.as_str())) {
                    Ok(()) => {
                        // The daily-quota counter is per (tenant, source, tool) and
                        // may touch the database, so it runs only after the
                        // in-memory rate-limit check has admitted the call.
                        match governor
                            .check_daily_quota(ctx, target.as_str(), qualified.tool.as_str())
                            .await
                        {
                            // §24.2: 所有通过治理准入的调用都计入用量（未配 daily_quota 也计数）。
                            Ok(()) => match governor
                                .record_usage(ctx, target.as_str(), qualified.tool.as_str())
                                .await
                            {
                                Ok(()) => backend.call(ctx, &effective, args).await,
                                Err(e) => Err(e),
                            },
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            None => backend.call(ctx, &effective, args).await,
        };
        if let Some(governor) = &self.governor {
            governor
                .record(
                    ctx,
                    name,
                    Some(target.as_str()),
                    &params,
                    started.elapsed(),
                    &outcome,
                )
                .await;
        }
        // §25: mask on the single exit path shared by MCP and the REST mirror.
        // A policy-lookup failure fails the call: unmasked rows never leak.
        match outcome {
            Ok(mut value) => {
                if let Some(masks) = &self.masks {
                    let list = masks
                        .masks_for(&ctx.tenant_id, &target)
                        .await
                        .map_err(GatewayError::Platform)?;
                    crate::masking::apply_masks(&mut value, &list);
                }
                Ok(value)
            }
            Err(e) => Err(e),
        }
    }
}

fn normalize(mut targets: Vec<String>) -> Vec<String> {
    targets.sort();
    targets.dedup();
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use platform_core::{QuotaSink, Role};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    fn targets() -> Vec<String> {
        vec![
            "prod-pg".into(),
            "prod-pg-analytics".into(),
            "mysql-main".into(),
        ]
    }

    struct MockStatus;

    #[async_trait]
    impl GatewayStatusProvider for MockStatus {
        async fn status(&self, _ctx: &TenantContext) -> Result<Value, GatewayError> {
            Ok(json!({ "reason": "no_datasource", "datasource_total": 0 }))
        }
    }

    #[test]
    fn gateway_status_is_listed_without_backends() {
        let router = McpRouter::new(vec![]).with_status_provider(Arc::new(MockStatus));
        let tools = router.list_tools(&TenantContext::new("t1", Role::Viewer));
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, GATEWAY_STATUS);
    }

    #[tokio::test]
    async fn gateway_status_dispatches_without_backends() {
        let router = McpRouter::new(vec![]).with_status_provider(Arc::new(MockStatus));
        let ctx = TenantContext::new("t1", Role::Viewer);
        let value = router
            .dispatch(GATEWAY_STATUS, json!({}), &ctx)
            .await
            .unwrap();
        assert_eq!(value["reason"], "no_datasource");
    }

    #[tokio::test]
    async fn gateway_status_is_absent_without_provider() {
        let router = McpRouter::new(vec![]);
        let ctx = TenantContext::new("t1", Role::Viewer);
        assert!(router.list_tools(&ctx).is_empty());
        assert!(matches!(
            router.dispatch(GATEWAY_STATUS, json!({}), &ctx).await,
            Err(GatewayError::Platform(PlatformError::ToolNotFound(_)))
        ));
    }

    /// Backend reporting tools for given targets and recording the last call.
    struct MockBackend {
        targets: Vec<String>,
        names: Vec<String>,
        last_call: Mutex<Option<String>>,
    }

    #[async_trait]
    impl ToolBackend for MockBackend {
        fn targets(&self) -> Vec<String> {
            self.targets.clone()
        }
        fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
            self.names
                .iter()
                .map(|n| ToolDescriptor::new(n.clone(), "d", serde_json::json!({"type": "object"})))
                .collect()
        }
        async fn call(
            &self,
            _ctx: &TenantContext,
            tool_name: &str,
            args: Value,
        ) -> Result<Value, GatewayError> {
            *self.last_call.lock().unwrap() = Some(tool_name.to_string());
            Ok(serde_json::json!({ "tool": tool_name, "args": args }))
        }
    }

    fn backend(targets: &[&str], names: &[&str]) -> Arc<MockBackend> {
        Arc::new(MockBackend {
            targets: targets.iter().map(|s| s.to_string()).collect(),
            names: names.iter().map(|s| s.to_string()).collect(),
            last_call: Mutex::new(None),
        })
    }

    #[derive(Default)]
    struct CountingUsage {
        bumps: AtomicU64,
    }

    #[async_trait]
    impl QuotaSink for CountingUsage {
        async fn used(
            &self,
            _tenant_id: &str,
            _datasource_id: &str,
            _tool_name: &str,
            _day: NaiveDate,
        ) -> Result<u64, platform_core::PlatformError> {
            Ok(0)
        }

        async fn bump(
            &self,
            _tenant_id: &str,
            _datasource_id: &str,
            _tool_name: &str,
            _day: NaiveDate,
        ) -> Result<u64, platform_core::PlatformError> {
            Ok(self.bumps.fetch_add(1, Ordering::SeqCst) + 1)
        }
    }

    #[test]
    fn qualify_formats_with_prefix() {
        assert_eq!(
            qualify_tool_name("prod-pg", "list_tables"),
            "prod-pg_list_tables"
        );
    }

    #[test]
    fn resolves_prefixed_name() {
        let q = resolve_tool_name("prod-pg_list_tables", &targets());
        assert_eq!(q.target.as_deref(), Some("prod-pg"));
        assert_eq!(q.tool, "list_tables");
    }

    #[test]
    fn longest_target_prefix_wins() {
        let q = resolve_tool_name("prod-pg-analytics_execute_query", &targets());
        assert_eq!(q.target.as_deref(), Some("prod-pg-analytics"));
        assert_eq!(q.tool, "execute_query");
    }

    #[test]
    fn bare_name_has_no_target() {
        let q = resolve_tool_name("list_tables", &targets());
        assert_eq!(q.target, None);
        assert_eq!(q.tool, "list_tables");
    }

    #[test]
    fn underscore_in_tool_name_is_preserved() {
        let q = resolve_tool_name("mysql-main_search_schema", &targets());
        assert_eq!(q.target.as_deref(), Some("mysql-main"));
        assert_eq!(q.tool, "search_schema");
    }

    #[test]
    fn unknown_prefix_is_treated_as_bare() {
        let q = resolve_tool_name("ghost_list_tables", &targets());
        assert_eq!(q.target, None);
        assert_eq!(q.tool, "ghost_list_tables");
    }

    #[test]
    fn authorize_rejects_unauthorized_datasource() {
        let router = McpRouter::new(targets());
        let mut ctx = TenantContext::new("t1", Role::Viewer);
        ctx.datasource_ids = vec!["mysql-main".into()];

        assert!(router.authorize("mysql-main_list_tables", &ctx).is_ok());
        assert!(matches!(
            router.authorize("prod-pg_list_tables", &ctx),
            Err(GatewayError::Forbidden)
        ));
    }

    #[test]
    fn authorize_allows_bare_and_admin() {
        let router = McpRouter::new(targets());
        let viewer = TenantContext::new("t1", Role::Viewer);
        assert!(router.authorize("prod-pg_list_tables", &viewer).is_ok());
        assert!(router.authorize("list_tables", &viewer).is_ok());
    }

    #[test]
    fn list_tools_merges_backends() {
        let mut router =
            McpRouter::with_backend(vec![], backend(&["prod-pg"], &["prod-pg_list_tables"]));
        router.add_backend(backend(&["ext"], &["ext_ds-a_echo"]));
        let ctx = TenantContext::new("t1", Role::Viewer);
        let mut names: Vec<String> = router
            .list_tools(&ctx)
            .into_iter()
            .map(|d| d.name)
            .collect();
        names.sort();
        assert_eq!(names, vec!["ext_ds-a_echo", "prod-pg_list_tables"]);
        assert_eq!(router.backend_count(), 2);
    }

    #[test]
    fn targets_union_all_backends() {
        let mut router =
            McpRouter::with_backend(vec!["declared".to_string()], backend(&["prod-pg"], &[]));
        router.add_backend(backend(&["ext"], &[]));
        assert_eq!(router.targets(), vec!["declared", "ext", "prod-pg"]);
    }

    #[test]
    fn list_tools_empty_without_backend() {
        let router = McpRouter::new(targets());
        assert!(router
            .list_tools(&TenantContext::new("t1", Role::Viewer))
            .is_empty());
    }

    #[tokio::test]
    async fn dispatch_routes_to_owning_backend() {
        let ds = backend(&["prod-pg"], &["prod-pg_list_tables"]);
        let ext = backend(&["ext"], &["ext_ds-a_echo"]);
        let mut router = McpRouter::new(vec![]);
        router.add_backend(ds.clone());
        router.add_backend(ext.clone());
        let ctx = TenantContext::new("t1", Role::Viewer);

        router
            .dispatch("prod-pg_list_tables", serde_json::json!({}), &ctx)
            .await
            .unwrap();
        router
            .dispatch("ext_ds-a_echo", serde_json::json!({}), &ctx)
            .await
            .unwrap();

        assert_eq!(
            ds.last_call.lock().unwrap().as_deref(),
            Some("prod-pg_list_tables")
        );
        assert_eq!(
            ext.last_call.lock().unwrap().as_deref(),
            Some("ext_ds-a_echo")
        );
    }

    #[tokio::test]
    async fn dispatch_qualifies_bare_name_for_sole_target() {
        let b = backend(&["only-pg"], &["only-pg_list_tables"]);
        let router = McpRouter::with_backend(vec![], b.clone());
        let ctx = TenantContext::new("t1", Role::Viewer);
        router
            .dispatch("list_tables", serde_json::json!({}), &ctx)
            .await
            .unwrap();
        assert_eq!(
            b.last_call.lock().unwrap().as_deref(),
            Some("only-pg_list_tables")
        );
    }

    #[tokio::test]
    async fn dispatch_bare_name_ambiguous_with_many_targets() {
        let router = McpRouter::with_backend(targets(), backend(&["a", "b"], &["list_tables"]));
        let ctx = TenantContext::new("t1", Role::Viewer);
        assert!(matches!(
            router
                .dispatch("list_tables", serde_json::json!({}), &ctx)
                .await,
            Err(GatewayError::Platform(PlatformError::ToolNotFound(_)))
        ));
    }

    #[tokio::test]
    async fn dispatch_forbidden_for_unauthorized_target() {
        let router = McpRouter::with_backend(
            vec![],
            backend(&["prod-pg", "mysql-main"], &["prod-pg_list_tables"]),
        );
        let mut ctx = TenantContext::new("t1", Role::Viewer);
        ctx.datasource_ids = vec!["mysql-main".into()];
        assert!(matches!(
            router
                .dispatch("prod-pg_list_tables", serde_json::json!({}), &ctx)
                .await,
            Err(GatewayError::Forbidden)
        ));
    }

    #[tokio::test]
    async fn dispatch_enforces_the_governor_rate_limit() {
        use crate::middleware::{NoopAuditSink, ToolGovernor};
        use platform_core::{AppConfig, HotReloadConfig, PolicyStore};

        let cfg = AppConfig::from_yaml(
            r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 5
  acquire_timeout_secs: 5
auth:
  jwt_secret: "unit-test-secret"
rate_limit:
  global_qps: 1000
  per_datasource_qps: 1
"#,
        )
        .unwrap();
        let governor = Arc::new(ToolGovernor::new(
            HotReloadConfig::new(cfg),
            Arc::new(NoopAuditSink),
            PolicyStore::new(),
        ));
        let router =
            McpRouter::with_backend(vec![], backend(&["prod-pg"], &["prod-pg_list_tables"]))
                .with_governor(governor);
        let ctx = TenantContext::new("t1", Role::Viewer);

        // First call spends the only token of the per-source bucket.
        assert!(router
            .dispatch("prod-pg_list_tables", serde_json::json!({}), &ctx)
            .await
            .is_ok());
        assert!(matches!(
            router
                .dispatch("prod-pg_list_tables", serde_json::json!({}), &ctx)
                .await,
            Err(GatewayError::RateLimited { .. })
        ));
    }

    /// §24.2：准入即计数，与是否配置 daily_quota 无关。
    /// 反向：去掉 `dispatch` 里的 `record_usage` 调用，本用例会停在 0。
    #[tokio::test]
    async fn dispatch_counts_usage_without_a_daily_quota() {
        use crate::middleware::{NoopAuditSink, ToolGovernor};
        use platform_core::{AppConfig, HotReloadConfig, PolicyStore};

        let cfg = AppConfig::from_yaml(
            r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 5
  acquire_timeout_secs: 5
auth:
  jwt_secret: "unit-test-secret"
rate_limit:
  global_qps: 1000
  per_datasource_qps: 0
"#,
        )
        .unwrap();
        let sink = Arc::new(CountingUsage::default());
        let governor = Arc::new(
            ToolGovernor::new(
                HotReloadConfig::new(cfg),
                Arc::new(NoopAuditSink),
                PolicyStore::new(),
            )
            .with_quota(sink.clone()),
        );
        let router =
            McpRouter::with_backend(vec![], backend(&["prod-pg"], &["prod-pg_list_tables"]))
                .with_governor(governor);
        let ctx = TenantContext::new("t1", Role::Viewer);

        router
            .dispatch("prod-pg_list_tables", serde_json::json!({}), &ctx)
            .await
            .unwrap();
        assert_eq!(sink.bumps.load(Ordering::SeqCst), 1, "准入一次即计数一次");

        router
            .dispatch("prod-pg_list_tables", serde_json::json!({}), &ctx)
            .await
            .unwrap();
        assert_eq!(sink.bumps.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn dispatch_without_governor_is_not_rate_limited() {
        let router =
            McpRouter::with_backend(vec![], backend(&["prod-pg"], &["prod-pg_list_tables"]));
        let ctx = TenantContext::new("t1", Role::Viewer);
        for _ in 0..5 {
            router
                .dispatch("prod-pg_list_tables", serde_json::json!({}), &ctx)
                .await
                .unwrap();
        }
    }

    /// A store denying `list_tables` (tool layer) for viewers in `t1`.
    fn tool_layer_grants() -> GrantStore {
        let mut table = platform_core::GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            platform_core::Grant::new(platform_core::GrantKind::Tool, "list_tables", false),
        );
        let store = GrantStore::new();
        store.replace(table);
        store
    }

    #[test]
    fn a_tool_grant_hides_the_tool_from_the_list() {
        let router = McpRouter::with_backend(
            vec![],
            backend(
                &["prod-pg"],
                &["prod-pg_list_tables", "prod-pg_describe_table"],
            ),
        )
        .with_grants(tool_layer_grants());
        let viewer = TenantContext::new("t1", Role::Viewer);

        let names: Vec<String> = router
            .list_tools(&viewer)
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, vec!["prod-pg_describe_table"]);

        // Denied at both entry points, through the one shared rule.
        assert!(matches!(
            router.authorize("prod-pg_list_tables", &viewer),
            Err(GatewayError::Forbidden)
        ));
        assert!(router.authorize("prod-pg_describe_table", &viewer).is_ok());
    }

    #[test]
    fn a_datasource_grant_hides_every_tool_of_that_source() {
        let mut table = platform_core::GrantTable::new();
        table.insert(
            "t1",
            Role::Viewer,
            platform_core::Grant::new(platform_core::GrantKind::Datasource, "mysql-main", false),
        );
        let store = GrantStore::new();
        store.replace(table);

        let router = McpRouter::with_backend(
            vec![],
            backend(
                &["prod-pg", "mysql-main"],
                &["prod-pg_list_tables", "mysql-main_list_tables"],
            ),
        )
        .with_grants(store);
        let viewer = TenantContext::new("t1", Role::Viewer);

        let names: Vec<String> = router
            .list_tools(&viewer)
            .into_iter()
            .map(|d| d.name)
            .collect();
        // `prod-pg` keeps its tools; `mysql-main` is denied wholesale.
        assert_eq!(names, vec!["prod-pg_list_tables"]);
        assert!(matches!(
            router.authorize("mysql-main_list_tables", &viewer),
            Err(GatewayError::Forbidden)
        ));
    }

    #[test]
    fn without_grants_both_layers_fall_back_to_the_role_matrix() {
        let router =
            McpRouter::with_backend(vec![], backend(&["prod-pg"], &["prod-pg_list_tables"]));
        let viewer = TenantContext::new("t1", Role::Viewer);
        assert_eq!(router.list_tools(&viewer).len(), 1);
        assert!(router.authorize("prod-pg_list_tables", &viewer).is_ok());
    }

    #[tokio::test]
    async fn dispatch_without_backend_is_internal_error() {
        let router = McpRouter::new(targets());
        let ctx = TenantContext::new("t1", Role::Admin);
        assert!(matches!(
            router
                .dispatch("prod-pg_list_tables", serde_json::json!({}), &ctx)
                .await,
            Err(GatewayError::Platform(PlatformError::Internal(_)))
        ));
    }
}
