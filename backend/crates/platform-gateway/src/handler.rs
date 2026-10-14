//! MCP `ServerHandler` for the gateway (BE-05).
//!
//! Delegates `tools/list` and `tools/call` to the [`McpRouter`] (which in turn
//! fans out to the data-source backend). The caller's tenant identity is taken
//! from the SDK's per-session `AuthInfo` (populated by
//! [`crate::middleware::sdk_auth::JwtSdkAuthProvider`]); on transports without
//! auth (stdio) a configured fallback context is used instead.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use rust_mcp_sdk::mcp_server::ServerHandler;
use rust_mcp_sdk::schema::{
    CallToolError, CallToolRequestParams, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResult, ListPromptsResult, ListPromptsResultCacheScope, ListResourceTemplatesResult,
    ListResourceTemplatesResultCacheScope, ListResourcesResult, ListResourcesResultCacheScope,
    ListToolsResult, ListToolsResultCacheScope, PaginatedRequestParams, Prompt,
    PromptArgument as McpPromptArgument, PromptMessage, ReadResourceContent,
    ReadResourceRequestParams, ReadResourceResult, ReadResourceResultCacheScope, Resource,
    ResourceTemplate, Role as McpRole, RpcError, ServerResult, TextContent, TextResourceContents,
    Tool, ToolInputSchema, ToolOutputSchema,
};
use rust_mcp_sdk::{McpServer, RequestContext};
use serde_json::Value;

use platform_core::{PlatformError, TenantContext};
use platform_mcp_server::{McpCatalog, PromptSpec, ResourceSpec};

use crate::error::GatewayError;
use crate::middleware::sdk_auth::JwtSdkAuthProvider;
use crate::router::{McpRouter, ToolDescriptor};

/// The MCP result-type marker for a final (non-streamed) result.
const RESULT_TYPE_COMPLETE: &str = "complete";

/// Serves the platform's tools over MCP.
pub struct GatewayServerHandler {
    router: Arc<McpRouter>,
    /// Used when the transport carries no auth (stdio). `None` means an
    /// unauthenticated request is rejected.
    fallback_tenant: Option<TenantContext>,
    /// Content builder for `resources/*` and `prompts/*` (interfaces v2 §12).
    /// Without one those methods report method-not-found, exactly as the SDK
    /// default does.
    catalog: Option<McpCatalog>,
}

impl GatewayServerHandler {
    /// Build a handler with no fallback (every request must be authenticated).
    pub fn new(router: Arc<McpRouter>) -> Self {
        Self {
            router,
            fallback_tenant: None,
            catalog: None,
        }
    }

    /// Build a handler for a trusted transport (stdio) with a fixed tenant.
    pub fn with_fallback(router: Arc<McpRouter>, tenant: TenantContext) -> Self {
        Self {
            router,
            fallback_tenant: Some(tenant),
            catalog: None,
        }
    }

    /// Attach the resource/prompt catalog (interfaces v2 §12.1). Additive: a
    /// handler without one keeps its previous behaviour.
    pub fn with_catalog(mut self, catalog: McpCatalog) -> Self {
        self.catalog = Some(catalog);
        self
    }

    /// Resolve the caller's tenant from the session `AuthInfo`, else the fallback.
    async fn tenant(&self, runtime: &Arc<dyn McpServer>) -> Result<TenantContext, GatewayError> {
        if let Some(info) = runtime.auth_info_cloned().await {
            if let Some(parts) = JwtSdkAuthProvider::tenant_from_auth_info(&info) {
                return Ok(parts.into());
            }
        }
        self.fallback_tenant
            .clone()
            .ok_or(GatewayError::Unauthorized)
    }
}

fn to_input_schema(schema: Value) -> ToolInputSchema {
    // `ToolInputSchema` fixes `type: "object"`; the rest of the JSON schema
    // (properties/required/…) rides along as the flattened `extra` object.
    let mut extra = match schema {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    extra.remove("type");
    let extra = if extra.is_empty() { None } else { Some(extra) };
    ToolInputSchema::new(None, extra)
}

/// `ToolOutputSchema` models `$schema` explicitly; everything else (including
/// `type` and `properties`) rides in the flattened `extra` object.
fn to_output_schema(schema: Value) -> ToolOutputSchema {
    let mut extra = match schema {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let schema_uri = extra
        .remove("$schema")
        .and_then(|value| value.as_str().map(str::to_string));
    let extra = if extra.is_empty() { None } else { Some(extra) };
    ToolOutputSchema {
        schema: schema_uri,
        extra,
    }
}

fn to_tool(descriptor: ToolDescriptor) -> Tool {
    Tool {
        annotations: None,
        description: Some(descriptor.description),
        icons: Vec::new(),
        input_schema: to_input_schema(descriptor.input_schema),
        meta: None,
        name: descriptor.name,
        output_schema: descriptor.output_schema.map(to_output_schema),
        title: None,
    }
}

fn tool_result(value: Value) -> CallToolResult {
    CallToolResult {
        content: vec![ContentBlock::TextContent(TextContent::new(
            value.to_string(),
            None,
            None,
        ))],
        is_error: None,
        meta: None,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        structured_content: Some(value),
    }
}

fn tool_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult {
        content: vec![ContentBlock::TextContent(TextContent::new(
            message.into(),
            None,
            None,
        ))],
        is_error: Some(true),
        meta: None,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        structured_content: None,
    }
}

fn list_tools_result(tools: Vec<Tool>) -> ListToolsResult {
    ListToolsResult {
        cache_scope: ListToolsResultCacheScope::Private,
        meta: None,
        next_cursor: None,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        tools,
        ttl_ms: 0,
    }
}

// ---------------------------------------------------------------------------
// resources / prompts (interfaces v2 §12.1)
// ---------------------------------------------------------------------------

/// Map a catalog resource onto the SDK `Resource`.
fn to_resource(spec: ResourceSpec) -> Resource {
    Resource {
        annotations: None,
        description: Some(spec.description),
        icons: Vec::new(),
        meta: None,
        mime_type: Some(spec.mime_type),
        name: spec.name,
        size: None,
        title: None,
        uri: spec.uri,
    }
}

/// Map a catalog resource onto the SDK `ResourceTemplate` (`uri` is a template).
fn to_resource_template(spec: ResourceSpec) -> ResourceTemplate {
    ResourceTemplate {
        annotations: None,
        description: Some(spec.description),
        icons: Vec::new(),
        meta: None,
        mime_type: Some(spec.mime_type),
        name: spec.name,
        title: None,
        uri_template: spec.uri,
    }
}

/// Map a catalog prompt onto the SDK `Prompt`.
fn to_prompt(spec: PromptSpec) -> Prompt {
    Prompt {
        arguments: spec
            .arguments
            .into_iter()
            .map(|argument| McpPromptArgument {
                description: Some(argument.description),
                name: argument.name,
                required: Some(argument.required),
                title: None,
            })
            .collect(),
        description: Some(spec.description),
        icons: Vec::new(),
        meta: None,
        name: spec.name,
        title: None,
    }
}

fn list_resources_result(resources: Vec<Resource>) -> ListResourcesResult {
    ListResourcesResult {
        cache_scope: ListResourcesResultCacheScope::Private,
        meta: None,
        next_cursor: None,
        resources,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        ttl_ms: 0,
    }
}

fn list_resource_templates_result(templates: Vec<ResourceTemplate>) -> ListResourceTemplatesResult {
    ListResourceTemplatesResult {
        cache_scope: ListResourceTemplatesResultCacheScope::Private,
        meta: None,
        next_cursor: None,
        resource_templates: templates,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        ttl_ms: 0,
    }
}

fn list_prompts_result(prompts: Vec<Prompt>) -> ListPromptsResult {
    ListPromptsResult {
        cache_scope: ListPromptsResultCacheScope::Private,
        meta: None,
        next_cursor: None,
        prompts,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        ttl_ms: 0,
    }
}

fn read_resource_result(body: platform_mcp_server::ResourceBody) -> ReadResourceResult {
    ReadResourceResult {
        cache_scope: ReadResourceResultCacheScope::Private,
        contents: vec![ReadResourceContent::TextResourceContents(
            TextResourceContents {
                meta: None,
                mime_type: Some(body.mime_type),
                text: body.text,
                uri: body.uri,
            },
        )],
        meta: None,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
        ttl_ms: 0,
    }
}

fn get_prompt_result(body: platform_mcp_server::PromptBody) -> GetPromptResult {
    GetPromptResult {
        description: Some(body.description),
        messages: body
            .messages
            .into_iter()
            .map(|message| PromptMessage {
                content: ContentBlock::TextContent(TextContent::new(message.text, None, None)),
                role: if message.role == "assistant" {
                    McpRole::Assistant
                } else {
                    McpRole::User
                },
            })
            .collect(),
        meta: None,
        result_type: RESULT_TYPE_COMPLETE.to_string(),
    }
}

/// JSON-RPC has no HTTP status codes, so a catalog error is mapped onto the
/// closest standard code: an invalid URI/name/argument is `-32602`, anything
/// else (including an authorization denial) is `-32603`.
fn catalog_rpc_error(error: PlatformError) -> RpcError {
    match error.http_status() {
        400 | 404 => RpcError::invalid_params().with_message(error.to_string()),
        _ => RpcError::internal_error().with_message(error.to_string()),
    }
}

/// The handler always advertises the `resources`/`prompts` capabilities, so
/// reaching one of those methods without an attached catalog is a wiring error,
/// not an unknown method. Say so explicitly — a generic method-not-found here
/// hides the real cause (a missing `with_catalog`).
fn catalog_unavailable() -> RpcError {
    RpcError::internal_error().with_message("MCP resource/prompt catalog is not configured")
}

#[async_trait]
impl ServerHandler for GatewayServerHandler {
    async fn handle_list_tools_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ListToolsResult, RpcError> {
        let tenant = self
            .tenant(&runtime)
            .await
            .map_err(|e| RpcError::internal_error().with_message(e.to_string()))?;
        let tools = self
            .router
            .list_tools(&tenant)
            .into_iter()
            .map(to_tool)
            .collect();
        metrics::counter!(
            "platform_mcp_requests_total",
            "method" => "tools/list",
            "outcome" => "ok"
        )
        .increment(1);
        Ok(list_tools_result(tools))
    }

    async fn handle_call_tool_request(
        &self,
        params: CallToolRequestParams,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ServerResult, CallToolError> {
        let tenant = match self.tenant(&runtime).await {
            Ok(tenant) => tenant,
            Err(e) => {
                metrics::counter!(
                    "platform_mcp_requests_total",
                    "method" => "tools/call",
                    "outcome" => "unauthorized"
                )
                .increment(1);
                return Ok(ServerResult::CallToolResult(tool_error(e.to_string())));
            }
        };
        let args = Value::Object(params.arguments.unwrap_or_default());
        let started = Instant::now();
        let result = match self.router.dispatch(&params.name, args, &tenant).await {
            Ok(value) => {
                metrics::counter!(
                    "platform_mcp_requests_total",
                    "method" => "tools/call",
                    "tool" => params.name.clone(),
                    "outcome" => "ok"
                )
                .increment(1);
                tool_result(value)
            }
            Err(e) => {
                metrics::counter!(
                    "platform_mcp_requests_total",
                    "method" => "tools/call",
                    "tool" => params.name.clone(),
                    "outcome" => "error"
                )
                .increment(1);
                tool_error(e.to_string())
            }
        };
        metrics::histogram!(
            "platform_mcp_request_duration_seconds",
            "method" => "tools/call",
            "tool" => params.name.clone()
        )
        .record(started.elapsed().as_secs_f64());
        Ok(ServerResult::CallToolResult(result))
    }

    async fn handle_list_resources_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ListResourcesResult, RpcError> {
        let Some(catalog) = &self.catalog else {
            return Err(catalog_unavailable());
        };
        let tenant = self
            .tenant(&runtime)
            .await
            .map_err(|e| RpcError::internal_error().with_message(e.to_string()))?;
        let resources = catalog
            .list_resources(&tenant)
            .into_iter()
            .map(to_resource)
            .collect();
        metrics::counter!(
            "platform_mcp_requests_total",
            "method" => "resources/list",
            "outcome" => "ok"
        )
        .increment(1);
        Ok(list_resources_result(resources))
    }

    async fn handle_list_resource_templates_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ListResourceTemplatesResult, RpcError> {
        let Some(catalog) = &self.catalog else {
            return Err(catalog_unavailable());
        };
        let tenant = self
            .tenant(&runtime)
            .await
            .map_err(|e| RpcError::internal_error().with_message(e.to_string()))?;
        let templates = catalog
            .list_templates(&tenant)
            .into_iter()
            .map(to_resource_template)
            .collect();
        Ok(list_resource_templates_result(templates))
    }

    async fn handle_read_resource_request(
        &self,
        params: ReadResourceRequestParams,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ServerResult, RpcError> {
        let Some(catalog) = &self.catalog else {
            return Err(catalog_unavailable());
        };
        let tenant = self
            .tenant(&runtime)
            .await
            .map_err(|e| RpcError::internal_error().with_message(e.to_string()))?;
        let body = catalog
            .read(&tenant, &params.uri)
            .await
            .map_err(catalog_rpc_error)?;
        metrics::counter!(
            "platform_mcp_requests_total",
            "method" => "resources/read",
            "outcome" => "ok"
        )
        .increment(1);
        Ok(ServerResult::ReadResourceResult(read_resource_result(body)))
    }

    async fn handle_list_prompts_request(
        &self,
        _params: Option<PaginatedRequestParams>,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ListPromptsResult, RpcError> {
        // Prompts are global, but resolving the caller first keeps an
        // unauthenticated request from reaching the prompt list.
        self.tenant(&runtime)
            .await
            .map_err(|e| RpcError::internal_error().with_message(e.to_string()))?;
        let Some(catalog) = &self.catalog else {
            return Err(catalog_unavailable());
        };
        let prompts = catalog.list_prompts().into_iter().map(to_prompt).collect();
        Ok(list_prompts_result(prompts))
    }

    async fn handle_get_prompt_request(
        &self,
        params: GetPromptRequestParams,
        _context: &RequestContext,
        runtime: Arc<dyn McpServer>,
    ) -> Result<ServerResult, RpcError> {
        let Some(catalog) = &self.catalog else {
            return Err(catalog_unavailable());
        };
        let tenant = self
            .tenant(&runtime)
            .await
            .map_err(|e| RpcError::internal_error().with_message(e.to_string()))?;
        let arguments = params
            .arguments
            .map(|map| {
                Value::Object(
                    map.into_iter()
                        .map(|(key, value)| (key, Value::String(value)))
                        .collect(),
                )
            })
            .unwrap_or(Value::Object(serde_json::Map::new()));
        let body = catalog
            .render_prompt(&tenant, &params.name, &arguments)
            .await
            .map_err(catalog_rpc_error)?;
        metrics::counter!(
            "platform_mcp_requests_total",
            "method" => "prompts/get",
            "prompt" => params.name.clone(),
            "outcome" => "ok"
        )
        .increment(1);
        Ok(ServerResult::GetPromptResult(get_prompt_result(body)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::Role;

    #[test]
    fn to_input_schema_strips_type_and_keeps_object() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {"schema": {"type": "string"}},
            "required": ["schema"]
        });
        let out = to_input_schema(schema);
        assert_eq!(out.type_(), "object");
        let extra = out.extra.as_ref().expect("properties kept");
        assert!(extra.contains_key("properties"));
        assert!(extra.contains_key("required"));
        assert!(!extra.contains_key("type"));
    }

    #[test]
    fn to_input_schema_handles_empty_object() {
        let out = to_input_schema(serde_json::json!({"type": "object"}));
        assert!(out.extra.is_none());
    }

    #[test]
    fn to_tool_maps_fields() {
        let d = ToolDescriptor::new(
            "prod-pg_list_tables",
            "list tables",
            serde_json::json!({"type": "object"}),
        );
        let t = to_tool(d);
        assert_eq!(t.name, "prod-pg_list_tables");
        assert_eq!(t.description.as_deref(), Some("list tables"));
        assert_eq!(t.input_schema.type_(), "object");
    }

    #[test]
    fn to_tool_carries_the_output_schema() {
        let d = ToolDescriptor::new(
            "prod-pg_list_schemas",
            "list schemas",
            serde_json::json!({"type": "object"}),
        )
        .with_output_schema(serde_json::json!({
            "type": "array",
            "items": { "type": "string" }
        }));
        let t = to_tool(d);
        let out = t.output_schema.expect("output schema mapped through");
        let extra = out.extra.expect("type/items kept");
        assert_eq!(extra.get("type"), Some(&serde_json::json!("array")));
    }

    #[test]
    fn to_output_schema_lifts_the_dollar_schema_key() {
        let out = to_output_schema(serde_json::json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object"
        }));
        assert_eq!(
            out.schema.as_deref(),
            Some("https://json-schema.org/draft/2020-12/schema")
        );
        assert_eq!(
            out.extra.unwrap().get("type"),
            Some(&serde_json::json!("object"))
        );
    }

    #[test]
    fn tool_result_is_not_error_and_has_structured_content() {
        let r = tool_result(serde_json::json!({"rows": 1}));
        assert_eq!(r.is_error, None);
        assert!(r.structured_content.is_some());
        assert_eq!(r.content.len(), 1);
    }

    #[test]
    fn tool_error_sets_is_error() {
        let r = tool_error("boom");
        assert_eq!(r.is_error, Some(true));
        assert!(r.structured_content.is_none());
    }

    #[test]
    fn list_tools_result_uses_private_cache_scope() {
        let r = list_tools_result(Vec::new());
        assert_eq!(r.cache_scope, ListToolsResultCacheScope::Private);
        assert!(r.tools.is_empty());
    }

    #[test]
    fn fallback_tenant_is_used_when_configured() {
        let router = Arc::new(McpRouter::new(vec!["ds-a".into()]));
        let handler =
            GatewayServerHandler::with_fallback(router, TenantContext::new("t1", Role::Admin));
        assert!(handler.fallback_tenant.is_some());
    }

    #[test]
    fn catalog_is_optional_by_default() {
        let router = Arc::new(McpRouter::new(vec![]));
        assert!(GatewayServerHandler::new(router).catalog.is_none());
    }

    #[test]
    fn to_resource_maps_the_catalog_spec() {
        let spec = ResourceSpec {
            uri: "db://prod-pg/schemas".into(),
            name: "prod-pg/schemas".into(),
            description: "schemas".into(),
            mime_type: "application/json".into(),
        };
        let resource = to_resource(spec);
        assert_eq!(resource.uri, "db://prod-pg/schemas");
        assert_eq!(resource.name, "prod-pg/schemas");
        assert_eq!(resource.mime_type.as_deref(), Some("application/json"));
        assert_eq!(resource.description.as_deref(), Some("schemas"));
    }

    #[test]
    fn to_resource_template_uses_the_uri_template_field() {
        let spec = ResourceSpec {
            uri: "db://prod-pg/table/{schema}/{table}/ddl".into(),
            name: "prod-pg/table/ddl".into(),
            description: "ddl".into(),
            mime_type: "application/sql".into(),
        };
        let template = to_resource_template(spec);
        assert_eq!(
            template.uri_template,
            "db://prod-pg/table/{schema}/{table}/ddl"
        );
        assert_eq!(template.mime_type.as_deref(), Some("application/sql"));
    }

    #[test]
    fn to_prompt_maps_arguments_and_required_flags() {
        let spec = PromptSpec {
            name: "analyze_table".into(),
            description: "analyse".into(),
            arguments: vec![
                platform_mcp_server::PromptArgument {
                    name: "datasource_id".into(),
                    description: "ds".into(),
                    required: true,
                },
                platform_mcp_server::PromptArgument {
                    name: "schema".into(),
                    description: "schema".into(),
                    required: false,
                },
            ],
        };
        let prompt = to_prompt(spec);
        assert_eq!(prompt.name, "analyze_table");
        assert_eq!(prompt.arguments.len(), 2);
        assert_eq!(prompt.arguments[0].required, Some(true));
        assert_eq!(prompt.arguments[1].required, Some(false));
    }

    #[test]
    fn get_prompt_result_renders_a_user_text_message() {
        let body = platform_mcp_server::PromptBody {
            description: "d".into(),
            messages: vec![
                platform_mcp_server::PromptMessageBody {
                    role: "user".into(),
                    text: "hello".into(),
                },
                platform_mcp_server::PromptMessageBody {
                    role: "assistant".into(),
                    text: "hi".into(),
                },
            ],
        };
        let result = get_prompt_result(body);
        assert_eq!(result.messages.len(), 2);
        assert_eq!(result.messages[0].role, McpRole::User);
        assert_eq!(result.messages[1].role, McpRole::Assistant);
        assert!(matches!(
            &result.messages[0].content,
            ContentBlock::TextContent(text) if text.text == "hello"
        ));
    }

    #[test]
    fn list_results_use_private_cache_scope() {
        assert_eq!(
            list_resources_result(Vec::new()).cache_scope,
            ListResourcesResultCacheScope::Private
        );
        assert_eq!(
            list_resource_templates_result(Vec::new()).cache_scope,
            ListResourceTemplatesResultCacheScope::Private
        );
        assert_eq!(
            list_prompts_result(Vec::new()).cache_scope,
            ListPromptsResultCacheScope::Private
        );
    }

    #[test]
    fn catalog_errors_map_to_invalid_params_or_internal_error() {
        assert_eq!(
            catalog_rpc_error(PlatformError::BadRequest("missing".into())).code,
            RpcError::invalid_params().code
        );
        assert_eq!(
            catalog_rpc_error(PlatformError::ToolNotFound("db://x".into())).code,
            RpcError::invalid_params().code
        );
        assert_eq!(
            catalog_rpc_error(PlatformError::Forbidden).code,
            RpcError::internal_error().code
        );
    }

    #[test]
    fn a_missing_catalog_reports_a_wiring_error_not_method_not_found() {
        let err = catalog_unavailable();
        assert_eq!(err.code, RpcError::internal_error().code);
        assert_ne!(err.code, RpcError::method_not_found().code);
        assert!(err.message.contains("catalog"), "message: {}", err.message);
    }
}
