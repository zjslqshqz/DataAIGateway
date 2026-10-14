//! External MCP federation (BE-16).
//!
//! A [`ToolBackend`] that merges tools from registered *external* MCP servers
//! (`external_mcp_targets`, BE-16 storage) into the gateway. Remote tools are
//! advertised with a `<target_name>_` prefix; calls are forwarded to the target
//! over Streamable HTTP.
//!
//! The advertised list is served from an in-memory cache so [`ToolBackend::list_tools`]
//! stays synchronous. Call [`FederationBackend::refresh`] at startup and whenever
//! external targets change; unreachable targets are dropped from the cache (and
//! warned about) rather than failing the whole refresh.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use dashmap::DashMap;
use serde_json::Value;

use rust_mcp_sdk::mcp_client::{client_runtime, ClientHandler};
use rust_mcp_sdk::schema::{
    CallToolRequestParams, ClientCapabilities, Implementation, RequestMetaObject,
};
use rust_mcp_sdk::{ClientDetails, McpClient, RequestOptions, StreamableTransportOptions};

use platform_core::{PlatformError, Role, TenantContext};
use platform_storage::{ExternalTarget, ExternalTargetRepo, ExternalTransport};

use crate::error::GatewayError;
use crate::router::{qualify_tool_name, resolve_tool_name, ToolBackend, ToolDescriptor};

/// Protocol version stamped on outgoing requests.
const PROTOCOL_VERSION: &str = "2026-07-28";

/// A no-op MCP client handler (the gateway does not serve client-side requests).
#[derive(Default)]
struct GatewayClientHandler;

#[async_trait]
impl ClientHandler for GatewayClientHandler {}

/// A cached external target and the tools it exposes (already prefix-qualified).
struct CachedTarget {
    url: String,
    tenant_id: String,
    tools: Vec<ToolDescriptor>,
}

impl std::fmt::Debug for CachedTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedTarget")
            .field("url", &self.url)
            .field("tenant_id", &self.tenant_id)
            .field("tool_count", &self.tools.len())
            .finish()
    }
}

/// Federation backend over registered external MCP targets.
#[derive(Clone)]
pub struct FederationBackend {
    repo: ExternalTargetRepo,
    client_details: ClientDetails,
    cache: Arc<DashMap<String, CachedTarget>>,
}

impl FederationBackend {
    pub fn new(repo: ExternalTargetRepo) -> Self {
        Self {
            repo,
            client_details: ClientDetails {
                client_info: Implementation {
                    name: "dataaigateway-gateway".into(),
                    version: env!("CARGO_PKG_VERSION").into(),
                    title: Some("DataAIGateway MCP Gateway".into()),
                    description: None,
                    icons: Vec::new(),
                    website_url: None,
                },
                capabilities: ClientCapabilities::default(),
            },
            cache: Arc::new(DashMap::new()),
        }
    }

    /// Connect to an external MCP target over Streamable HTTP.
    async fn connect(
        &self,
        url: &str,
    ) -> Result<Arc<rust_mcp_sdk::mcp_client::ClientRuntime>, PlatformError> {
        let transport_options = StreamableTransportOptions {
            mcp_url: url.to_string(),
            request_options: RequestOptions::default(),
        };
        let client = client_runtime::with_transport_options(
            self.client_details.clone(),
            transport_options,
            GatewayClientHandler,
            None,
        );
        client.clone().start().await.map_err(|e| {
            PlatformError::Internal(format!("failed to start MCP client for `{url}`: {e}"))
        })?;
        Ok(client)
    }

    /// Fetch and prefix the tools of one target.
    async fn fetch_tools(
        &self,
        name: &str,
        url: &str,
    ) -> Result<Vec<ToolDescriptor>, PlatformError> {
        let client = self.connect(url).await?;
        let listed = client
            .request_tool_list(None)
            .await
            .map_err(|e| PlatformError::Internal(format!("tools/list failed for `{name}`: {e}")))?;
        let _ = client.shut_down().await;
        Ok(listed
            .tools
            .into_iter()
            .map(|tool| ToolDescriptor {
                name: qualify_tool_name(name, &tool.name),
                description: tool.description.unwrap_or_default(),
                input_schema: serde_json::to_value(&tool.input_schema)
                    .unwrap_or(Value::Object(Default::default())),
                // External tools' result shape is unknown here.
                output_schema: None,
            })
            .collect())
    }

    /// Reload the tool cache from storage. Unreachable targets are skipped.
    ///
    /// Call at startup (after DB init) and whenever external targets change.
    pub async fn refresh(&self) -> Result<(), PlatformError> {
        let targets = self.repo.list_enabled().await?;
        self.refresh_from(targets).await
    }

    /// Rebuild the cache from an explicit list of targets (no DB round-trip).
    /// Unreachable / unsupported targets are skipped with a warning.
    pub async fn refresh_from(&self, targets: Vec<ExternalTarget>) -> Result<(), PlatformError> {
        let mut fresh: HashMap<String, CachedTarget> = HashMap::new();
        for target in targets {
            if !matches!(&target.transport, ExternalTransport::Http) {
                tracing::warn!(target = %target.name, "external target transport not supported yet; skipped");
                continue;
            }
            match self.fetch_tools(&target.name, &target.url).await {
                Ok(tools) => {
                    fresh.insert(
                        target.name.clone(),
                        CachedTarget {
                            url: target.url,
                            tenant_id: target.tenant_id,
                            tools,
                        },
                    );
                }
                Err(e) => tracing::warn!(
                    target = %target.name,
                    error = %e,
                    "external MCP target unreachable; its tools are dropped"
                ),
            }
        }
        self.cache.clear();
        for (name, entry) in fresh {
            self.cache.insert(name, entry);
        }
        Ok(())
    }

    /// Number of targets currently cached (for diagnostics/metrics).
    pub fn cached_target_count(&self) -> usize {
        self.cache.len()
    }
}

#[async_trait]
impl ToolBackend for FederationBackend {
    fn targets(&self) -> Vec<String> {
        self.cache.iter().map(|e| e.key().clone()).collect()
    }

    fn list_tools(&self, ctx: &TenantContext) -> Vec<ToolDescriptor> {
        let mut out = Vec::new();
        for entry in self.cache.iter() {
            let visible = entry.tenant_id == ctx.tenant_id || ctx.role == Role::Admin;
            if visible {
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
        let target_name = qualified
            .target
            .ok_or_else(|| GatewayError::Platform(PlatformError::ToolNotFound(tool_name.into())))?;

        let (url, allowed) = {
            let entry = self.cache.get(&target_name).ok_or_else(|| {
                GatewayError::Platform(PlatformError::ToolNotFound(tool_name.into()))
            })?;
            (
                entry.url.clone(),
                entry.tenant_id == ctx.tenant_id || ctx.role == Role::Admin,
            )
        };
        if !allowed {
            return Err(GatewayError::Forbidden);
        }

        let client = self.connect(&url).await?;
        let params = CallToolRequestParams {
            arguments: args.as_object().cloned(),
            input_responses: None,
            meta: RequestMetaObject::new(PROTOCOL_VERSION, ClientCapabilities::default()),
            name: qualified.tool,
            request_state: None,
        };
        let result = client.request_tool_call(params).await.map_err(|e| {
            GatewayError::Platform(PlatformError::Internal(format!("forward failed: {e}")))
        })?;
        let _ = client.shut_down().await;

        if let Some(structured) = result.structured_content {
            Ok(structured)
        } else {
            Ok(serde_json::to_value(&result.content).unwrap_or(Value::Null))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend() -> FederationBackend {
        // The repo needs a pool; tests that don't call refresh only exercise the cache.
        // Build a repo from a lazily-connected pool that is never used.
        let pool = sqlx::PgPool::connect_lazy("postgres://user:pass@localhost/db").unwrap();
        FederationBackend::new(ExternalTargetRepo::new(pool))
    }

    fn seed(backend: &FederationBackend, name: &str, tenant: &str, tools: &[&str]) {
        backend.cache.insert(
            name.to_string(),
            CachedTarget {
                url: "http://127.0.0.1:1/mcp".into(),
                tenant_id: tenant.into(),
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
    }

    #[tokio::test]
    async fn list_tools_scopes_external_targets_by_tenant() {
        let b = backend();
        seed(&b, "ext-a", "t1", &["echo"]);
        seed(&b, "ext-b", "t2", &["ping"]);

        let t1 = TenantContext::new("t1", Role::Viewer);
        let names: Vec<String> = b.list_tools(&t1).into_iter().map(|d| d.name).collect();
        assert_eq!(names, vec!["ext-a_echo"]);

        // Admin sees every tenant's federated tools.
        let admin = TenantContext::new("t1", Role::Admin);
        assert_eq!(b.list_tools(&admin).len(), 2);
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
        // Tenant check happens before the network hop, so this returns Forbidden
        // rather than a connection error.
        assert!(matches!(
            b.call(&other, "ext-a_echo", serde_json::json!({})).await,
            Err(GatewayError::Forbidden)
        ));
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
}
