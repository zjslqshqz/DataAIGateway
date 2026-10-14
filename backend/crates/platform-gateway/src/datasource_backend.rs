//! Data-source [`ToolBackend`] over `platform_mcp_server::DatabaseTools` (BE-04/07).
//!
//! Thin adapter: `DatabaseTools` already qualifies tool names as
//! `<datasource_id>_<base>`, scopes them to the caller and enforces the SQL
//! guard, so the gateway only maps its types to [`ToolDescriptor`] and forwards
//! the call.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use platform_core::TenantContext;
use platform_mcp_server::{DatabaseTools, ToolSpec};

use crate::error::GatewayError;
use crate::router::{ToolBackend, ToolDescriptor};

/// Exposes the platform's data sources as MCP tools.
#[derive(Clone)]
pub struct DatasourceToolBackend {
    tools: DatabaseTools,
}

impl DatasourceToolBackend {
    pub fn new(tools: DatabaseTools) -> Self {
        Self { tools }
    }

    /// The wrapped [`DatabaseTools`] (e.g. to share a registry elsewhere).
    pub fn inner(&self) -> &DatabaseTools {
        &self.tools
    }

    /// Convenience constructor from a shared registry and limits.
    pub fn from_registry(
        registry: Arc<platform_datasource::DataSourceRegistry>,
        limits: platform_mcp_server::Limits,
    ) -> Self {
        Self::new(DatabaseTools::new(registry, limits))
    }
}

/// Map the MCP-server tool spec onto the gateway descriptor (identical fields).
fn to_descriptor(spec: ToolSpec) -> ToolDescriptor {
    ToolDescriptor {
        name: spec.name,
        description: spec.description,
        input_schema: spec.input_schema,
        output_schema: spec.output_schema,
    }
}

#[async_trait]
impl ToolBackend for DatasourceToolBackend {
    fn targets(&self) -> Vec<String> {
        self.tools.registry().ids()
    }

    fn list_tools(&self, ctx: &TenantContext) -> Vec<ToolDescriptor> {
        self.tools
            .list(ctx)
            .into_iter()
            .map(to_descriptor)
            .collect()
    }

    async fn call(
        &self,
        ctx: &TenantContext,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, GatewayError> {
        Ok(self.tools.call(ctx, tool_name, &args).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;
    use platform_datasource::DataSourceRegistry;
    use platform_mcp_server::Limits;

    fn backend() -> DatasourceToolBackend {
        DatasourceToolBackend::from_registry(Arc::new(DataSourceRegistry::new()), Limits::default())
    }

    #[test]
    fn to_descriptor_maps_fields() {
        let spec = ToolSpec {
            name: "prod-pg_list_tables".into(),
            description: "list tables".into(),
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: Some(serde_json::json!({"type": "array"})),
        };
        let d = to_descriptor(spec);
        assert_eq!(d.name, "prod-pg_list_tables");
        assert_eq!(d.description, "list tables");
        assert_eq!(d.input_schema, serde_json::json!({"type": "object"}));
        assert_eq!(d.output_schema, Some(serde_json::json!({"type": "array"})));
    }

    #[test]
    fn empty_registry_lists_no_tools() {
        let ctx = TenantContext::new("t1", Role::Viewer);
        assert!(backend().list_tools(&ctx).is_empty());
        assert!(backend().targets().is_empty());
    }

    #[tokio::test]
    async fn call_unknown_datasource_is_not_found() {
        let ctx = TenantContext::new("t1", Role::Viewer);
        let err = backend()
            .call(&ctx, "ghost_list_tables", serde_json::json!({}))
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 404);
    }
}
