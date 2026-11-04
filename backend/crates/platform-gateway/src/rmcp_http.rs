//! rmcp Streamable HTTP 装配（迁移第 1 期，2026-11-04）。
//!
//! 两个与现网兼容相关的中间件：
//! 1. **认证**：Bearer → `TenantContext`，写进 request extensions（rmcp 经 HTTP Parts 暴露给 handler）；
//! 2. **补头**：rmcp 要求 `2026-07-28` 同时带 `MCP-Protocol-Version` 头与 `_meta.protocolVersion`，
//!    现网客户端只带后者——这里按 `_meta` 自动补头，保证零改动。
//!
//! 本模块只负责「组装一个可跑的 rmcp HTTP 服务」；**尚未接入 `platform-server` 的 3001/3002**。

use std::sync::Arc;

use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::header::HeaderName,
    middleware::Next,
    response::{IntoResponse, Response},
    Router,
};
use platform_core::TenantContext;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use serde_json::Value;

use crate::rmcp_server::{IdentitySource, RmcpServer};

/// `Bearer` 令牌 → 调用者身份；生产实现应复用 `CompositeSdkAuthProvider` 的校验结果。
#[async_trait::async_trait]
pub trait TenantResolver: Send + Sync {
    async fn resolve(&self, token: &str) -> Option<TenantContext>;
}

/// 中间件注入的调用者身份（handler 侧通过 `Parts.extensions` 读取）。
#[derive(Clone, Debug)]
pub struct TenantIdentity(pub TenantContext);

/// 从 HTTP `Parts` 里取中间件注入的身份（rmcp 把请求 Parts 放进 `RequestContext.extensions`）。
#[derive(Clone, Copy, Default)]
pub struct PartsIdentity;

impl IdentitySource for PartsIdentity {
    fn tenant(&self, ext: &rmcp::model::Extensions) -> Option<TenantContext> {
        ext.get::<http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<TenantIdentity>())
            .map(|identity| identity.0.clone())
    }
}

/// 认证中间件：`Authorization: Bearer <token>` → `TenantIdentity`。
pub async fn auth_layer(
    resolver: Arc<dyn TenantResolver>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let resolved = match token {
        Some(token) => resolver.resolve(token).await,
        None => None,
    };
    match resolved {
        Some(ctx) => {
            req.extensions_mut().insert(TenantIdentity(ctx));
            next.run(req).await
        }
        None => axum::http::StatusCode::UNAUTHORIZED.into_response(),
    }
}

/// 补头中间件：缺 `MCP-Protocol-Version` 时从 `_meta.protocolVersion` 复制。
///
/// 只读取 JSON body 的 `_meta`，请求体上限 2 MiB；解析失败或没有该字段时原样放行。
pub async fn protocol_version_shim(req: Request, next: Next) -> Response {
    const HDR: HeaderName = HeaderName::from_static("mcp-protocol-version");
    if req.headers().contains_key(&HDR) {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match to_bytes(body, 2 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return axum::http::StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let version = serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| {
        v.get("params")
            .and_then(|p| p.get("_meta"))
            .and_then(|m| m.get("io.modelcontextprotocol/protocolVersion"))
            .and_then(|x| x.as_str())
            .map(str::to_owned)
    });
    let mut req = Request::from_parts(parts, Body::from(bytes));
    if let Some(version) = version {
        if let Ok(v) = axum::http::HeaderValue::from_str(&version) {
            req.headers_mut().insert(HDR, v);
        }
    }
    next.run(req).await
}

/// 组装 rmcp Streamable HTTP 路由（`/mcp`）。
pub fn build_router(server: RmcpServer, resolver: Arc<dyn TenantResolver>) -> Router {
    let service: StreamableHttpService<RmcpServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(server.clone()),
            LocalSessionManager::default().into(),
            StreamableHttpServerConfig::default(),
        );
    Router::new()
        .nest_service("/mcp", service)
        // 由内到外：补头 → 认证（认证在最外层，未授权请求不读 body）。
        .layer(axum::middleware::from_fn(protocol_version_shim))
        .layer(axum::middleware::from_fn(move |req, next| {
            auth_layer(resolver.clone(), req, next)
        }))
}
