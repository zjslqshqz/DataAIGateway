//! Gateway error type.
//!
//! Wraps [`PlatformError`] and adds the gateway-specific failure modes
//! (rate limiting, missing/invalid credentials) that have no analogue in the
//! shared enum.

use platform_core::PlatformError;

/// Errors surfaced by the gateway middleware chain and router.
#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    /// Caller exceeded the global (or per-data-source) rate limit → HTTP 429.
    /// The payload names the exhausted bucket: a data source id, or `__global__`.
    #[error("rate limit exceeded for `{0}`")]
    RateLimited(String),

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
            GatewayError::RateLimited(_) => 429,
            GatewayError::Unauthorized => 401,
            GatewayError::Forbidden => 403,
            GatewayError::Platform(e) => e.http_status(),
        }
    }

    /// Machine-readable API code, aligned with the `{ code, data, message }`
    /// envelope used by the admin API.
    pub fn api_code(&self) -> i64 {
        self.http_status() as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_mapping() {
        assert_eq!(GatewayError::RateLimited("ds".into()).http_status(), 429);
        assert_eq!(GatewayError::Unauthorized.http_status(), 401);
        assert_eq!(GatewayError::Forbidden.http_status(), 403);
        assert_eq!(
            GatewayError::Platform(PlatformError::ToolNotFound("x".into())).http_status(),
            404
        );
    }
}
