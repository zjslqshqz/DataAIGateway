//! Uniform `{ code, data, message }` envelope for the admin REST API (BE-10).
//!
//! Every `/api/v1/*` handler returns [`ApiResponse`]; failures are surfaced as
//! [`ApiError`]. Converting a [`PlatformError`] derives the HTTP status from
//! `PlatformError::http_status()`; handlers may also raise an explicit-status
//! error (e.g. a `400` for a request-validation failure that platform-core can
//! only express as `Config`, which maps to `500`).

use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use platform_core::{ErrorCode, PlatformError};
use serde::Serialize;

/// Success/error envelope shared by every `/api/v1/*` endpoint.
#[derive(Debug, Serialize)]
pub struct ApiResponse<T> {
    pub code: i64,
    pub data: Option<T>,
    pub message: String,
}

impl<T> ApiResponse<T> {
    /// A successful response (`code == 0`).
    pub fn ok(data: T) -> Self {
        Self {
            code: 0,
            data: Some(data),
            message: "ok".to_string(),
        }
    }
}

impl ApiResponse<()> {
    /// An error response carrying no payload.
    pub fn error(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            data: None,
            message: message.into(),
        }
    }
}

/// Paginated payload carried inside `ApiResponse::data` on list endpoints.
#[derive(Debug, Serialize)]
pub struct PageResult<T> {
    pub items: Vec<T>,
    pub total: u64,
    pub page: u32,
    pub page_size: u32,
}

impl<T> PageResult<T> {
    pub fn new(items: Vec<T>, total: u64, page: u32, page_size: u32) -> Self {
        Self {
            items,
            total,
            page,
            page_size,
        }
    }
}

/// An error rendered as the JSON envelope with an explicit HTTP status.
#[derive(Debug, Default)]
pub struct ApiError {
    pub status: u16,
    pub code: i64,
    pub message: String,
    /// §45: stable business code and frozen details. `None` falls back from
    /// the HTTP status in [`Self::into_response`].
    pub error_code: Option<ErrorCode>,
    pub error_details: Option<Box<serde_json::Value>>,
    /// §10.3: 429-only fields. Non-429 errors leave them `None`.
    pub retry_after_secs: Option<u64>,
    pub quota_remaining: Option<u64>,
    pub reset_at: Option<String>,
}

impl ApiError {
    /// A request-validation failure that should be reported as `400`.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: 400,
            code: 400,
            message: message.into(),
            error_code: Some(ErrorCode::InvalidArgument),
            ..Self::default()
        }
    }

    /// A missing resource that should be reported as `404` (§36.2 tags).
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: 404,
            code: 404,
            message: message.into(),
            error_code: Some(ErrorCode::NotFound),
            ..Self::default()
        }
    }
}

impl From<PlatformError> for ApiError {
    fn from(err: PlatformError) -> Self {
        let error_code = err.error_code();
        let error_details = err.error_details();
        Self {
            status: err.http_status(),
            code: err.api_code(),
            message: err.to_string(),
            error_code: Some(error_code),
            error_details: Some(Box::new(error_details)),
            ..Self::default()
        }
    }
}

impl From<platform_gateway::GatewayError> for ApiError {
    fn from(err: platform_gateway::GatewayError) -> Self {
        let error_code = err.error_code();
        let error_details = err.error_details();
        let mut api = Self {
            status: err.http_status(),
            code: err.api_code(),
            message: err.to_string(),
            error_code: Some(error_code),
            error_details: Some(Box::new(error_details)),
            ..Self::default()
        };
        match &err {
            platform_gateway::GatewayError::RateLimited {
                retry_after_secs, ..
            } => api.retry_after_secs = Some(*retry_after_secs),
            platform_gateway::GatewayError::QuotaExceeded {
                quota_remaining,
                reset_at,
                ..
            } => {
                api.quota_remaining = Some(*quota_remaining);
                api.reset_at = Some(reset_at.clone());
            }
            _ => {}
        }
        api
    }
}

fn fallback_error_code(status: u16) -> ErrorCode {
    match status {
        400 => ErrorCode::InvalidArgument,
        401 => ErrorCode::Unauthorized,
        403 => ErrorCode::Forbidden,
        404 => ErrorCode::NotFound,
        409 => ErrorCode::Conflict,
        429 => ErrorCode::RateLimited,
        _ => ErrorCode::InternalError,
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let code = self
            .error_code
            .unwrap_or_else(|| fallback_error_code(self.status));
        let details = self
            .error_details
            .as_deref()
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let mut data = serde_json::json!({
            "error": {
                "code": code.as_str(),
                "message": self.message.clone(),
                "retryable": code.retryable(),
                "details": details
            }
        });
        if self.retry_after_secs.is_some()
            || self.quota_remaining.is_some()
            || self.reset_at.is_some()
        {
            if let Some(map) = data.as_object_mut() {
                map.insert(
                    "retry_after_secs".into(),
                    serde_json::json!(self.retry_after_secs),
                );
                map.insert(
                    "quota_remaining".into(),
                    serde_json::json!(self.quota_remaining),
                );
                map.insert("reset_at".into(), serde_json::json!(self.reset_at));
            }
        }
        let body = ApiResponse::<serde_json::Value> {
            code: self.code,
            data: Some(data),
            message: self.message,
        };
        let mut response = (status, Json(body)).into_response();
        if let Some(secs) = self.retry_after_secs {
            if let Ok(value) = HeaderValue::from_str(&secs.to_string()) {
                response.headers_mut().insert(RETRY_AFTER, value);
            }
        }
        response
    }
}

/// Handler return alias producing a successful envelope.
pub type ApiResult<T> = Result<Json<ApiResponse<T>>, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ok_envelope_is_code_zero() {
        let body = ApiResponse::ok(PageResult::new(vec![1, 2, 3], 3, 1, 20));
        assert_eq!(body.code, 0);
        assert_eq!(body.message, "ok");
        assert_eq!(body.data.unwrap().total, 3);
    }

    #[test]
    fn rate_limit_error_carries_retry_after() {
        let api = ApiError::from(platform_gateway::GatewayError::RateLimited {
            target: "ds-a".into(),
            retry_after_secs: 3,
        });
        assert_eq!(api.status, 429);
        assert_eq!(api.retry_after_secs, Some(3));
        assert_eq!(api.quota_remaining, None);
    }

    #[tokio::test]
    async fn rate_limit_response_sets_retry_after_and_data() {
        let api = ApiError::from(platform_gateway::GatewayError::RateLimited {
            target: "ds-a".into(),
            retry_after_secs: 3,
        });
        let response = api.into_response();
        assert_eq!(response.headers().get(RETRY_AFTER).unwrap(), "3");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["data"]["retry_after_secs"], 3);
        assert_eq!(body["data"]["quota_remaining"], serde_json::Value::Null);
        assert_eq!(body["data"]["error"]["code"], "rate_limited");
        assert_eq!(body["data"]["error"]["retryable"], true);
        assert_eq!(body["data"]["error"]["details"]["retry_after_secs"], 3);
    }

    #[tokio::test]
    async fn errors_carry_structured_code_and_details() {
        let response = ApiError::from(PlatformError::ToolNotFound("prod_execute_query".into()))
            .into_response();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], 404);
        assert_eq!(body["data"]["error"]["code"], "tool_not_found");
        assert_eq!(body["data"]["error"]["retryable"], false);
        assert_eq!(
            body["data"]["error"]["details"]["tool"],
            "prod_execute_query"
        );

        let response = ApiError::not_found("tag not found").into_response();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["data"]["error"]["code"], "not_found");
        assert_eq!(body["data"]["error"]["details"], serde_json::json!({}));
    }

    /// T-01: the same rate-limit event must produce identical numeric fields on
    /// both surfaces, so clients can use one backoff implementation.
    #[tokio::test]
    async fn rate_limit_payload_matches_between_rest_and_mcp() {
        let err = || platform_gateway::GatewayError::RateLimited {
            target: "ds-a".into(),
            retry_after_secs: 5,
        };
        let response = ApiError::from(err()).into_response();
        assert_eq!(response.headers().get(RETRY_AFTER).unwrap(), "5");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let mcp = err().rate_limit_data().expect("429 carries data");

        assert_eq!(body["data"]["retry_after_secs"], mcp["retry_after_secs"]);
        assert_eq!(body["data"]["quota_remaining"], mcp["quota_remaining"]);
        assert_eq!(body["data"]["reset_at"], mcp["reset_at"]);
    }

    /// T-01: quota exhaustion has no Retry-After (the reset instant carries the
    /// timing), but both surfaces must still agree on quota fields.
    #[tokio::test]
    async fn quota_payload_matches_between_rest_and_mcp() {
        let err = || platform_gateway::GatewayError::QuotaExceeded {
            message: "daily quota exceeded".into(),
            quota_remaining: 0,
            reset_at: "2026-11-07T00:00:00+00:00".into(),
        };
        let response = ApiError::from(err()).into_response();
        assert!(response.headers().get(RETRY_AFTER).is_none());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let mcp = err().rate_limit_data().expect("429 carries data");

        assert_eq!(body["data"]["quota_remaining"], mcp["quota_remaining"]);
        assert_eq!(body["data"]["reset_at"], mcp["reset_at"]);
        assert_eq!(body["data"]["retry_after_secs"], mcp["retry_after_secs"]);
    }

    #[test]
    fn platform_error_maps_to_status() {
        let err = ApiError::from(PlatformError::Unauthorized);
        assert_eq!(err.status, 401);
        assert_eq!(err.code, 401);
        assert_eq!(err.message, "unauthorized");
    }

    #[test]
    fn bad_request_is_400_even_though_config_is_500() {
        let explicit = ApiError::bad_request("unknown setting key: `x`");
        assert_eq!(explicit.status, 400);
        // The same class of failure via PlatformError::Config would be 500.
        assert_eq!(
            ApiError::from(PlatformError::Config("x".into())).status,
            500
        );
    }

    #[test]
    fn gateway_error_maps_to_status() {
        let err = ApiError::from(platform_gateway::GatewayError::RateLimited {
            target: "ds-a".into(),
            retry_after_secs: 1,
        });
        assert_eq!(err.status, 429);
        assert_eq!(err.code, 429);
        assert_eq!(
            ApiError::from(platform_gateway::GatewayError::Forbidden).status,
            403
        );
    }
}
