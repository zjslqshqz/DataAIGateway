//! Gateway error type.
//!
//! Wraps [`PlatformError`] and adds the gateway-specific failure modes
//! (rate limiting, missing/invalid credentials) that have no analogue in the
//! shared enum.

use platform_core::{ErrorCode, PlatformError};

/// Errors surfaced by the gateway middleware chain and router.
#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    /// Caller exceeded the global (or per-data-source) rate limit → HTTP 429.
    /// `target` names the exhausted bucket; `retry_after_secs` is a positive
    /// number so REST and MCP can tell the client when to retry (§10.3).
    #[error("rate limit exceeded for `{target}`; retry after {retry_after_secs}s")]
    RateLimited {
        target: String,
        retry_after_secs: u64,
    },

    /// A per-tool daily quota is exhausted → HTTP 429. Unlike a token bucket,
    /// the budget resets at UTC midnight, so the payload carries both the
    /// remaining count (0) and the reset timestamp (§10.3).
    #[error("{message}")]
    QuotaExceeded {
        message: String,
        quota_remaining: u64,
        reset_at: String,
    },

    /// Missing, malformed or invalid credentials → HTTP 401.
    #[error("missing or invalid credentials")]
    Unauthorized,

    /// Authenticated but not permitted to touch the requested resource → 403.
    #[error("forbidden")]
    Forbidden,

    /// Any error bubbling up from the shared platform layer.
    #[error(transparent)]
    Platform(#[from] PlatformError),
}

impl GatewayError {
    /// HTTP status code for the admin / MCP HTTP surfaces.
    pub fn http_status(&self) -> u16 {
        match self {
            GatewayError::RateLimited { .. } | GatewayError::QuotaExceeded { .. } => 429,
            GatewayError::Unauthorized => 401,
            GatewayError::Forbidden => 403,
            GatewayError::Platform(e) => e.http_status(),
        }
    }

    /// §10.3: the structured payload carried by both REST 429 responses and
    /// MCP JSON-RPC errors. Non-429 errors return `None`.
    pub fn rate_limit_data(&self) -> Option<serde_json::Value> {
        match self {
            GatewayError::RateLimited {
                retry_after_secs, ..
            } => Some(serde_json::json!({
                "code": "rate_limited",
                "retry_after_secs": retry_after_secs,
                "quota_remaining": serde_json::Value::Null,
                "reset_at": serde_json::Value::Null,
            })),
            GatewayError::QuotaExceeded {
                quota_remaining,
                reset_at,
                ..
            } => Some(serde_json::json!({
                "code": "quota_exceeded",
                "retry_after_secs": serde_json::Value::Null,
                "quota_remaining": quota_remaining,
                "reset_at": reset_at,
            })),
            _ => None,
        }
    }

    /// Machine-readable API code, aligned with the `{ code, data, message }`
    /// envelope used by the admin API.
    pub fn api_code(&self) -> i64 {
        self.http_status() as i64
    }

    /// Stable business code (interfaces §45).
    pub fn error_code(&self) -> ErrorCode {
        match self {
            GatewayError::RateLimited { .. } => ErrorCode::RateLimited,
            GatewayError::QuotaExceeded { .. } => ErrorCode::QuotaExceeded,
            GatewayError::Unauthorized => ErrorCode::Unauthorized,
            GatewayError::Forbidden => ErrorCode::Forbidden,
            GatewayError::Platform(error) => error.error_code(),
        }
    }

    pub fn error_details(&self) -> serde_json::Value {
        match self {
            GatewayError::RateLimited {
                retry_after_secs, ..
            } => serde_json::json!({
                "retry_after_secs": retry_after_secs,
                "quota_remaining": null,
                "reset_at": null
            }),
            GatewayError::QuotaExceeded {
                quota_remaining,
                reset_at,
                ..
            } => serde_json::json!({
                "quota_remaining": quota_remaining,
                "reset_at": reset_at,
                "retry_after_secs": null
            }),
            GatewayError::Platform(error) => error.error_details(),
            _ => serde_json::json!({}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_mapping() {
        assert_eq!(
            GatewayError::RateLimited {
                target: "ds".into(),
                retry_after_secs: 1,
            }
            .http_status(),
            429
        );
        assert_eq!(GatewayError::Unauthorized.http_status(), 401);
        assert_eq!(GatewayError::Forbidden.http_status(), 403);
        assert_eq!(
            GatewayError::Platform(PlatformError::ToolNotFound("x".into())).http_status(),
            404
        );
    }
}
