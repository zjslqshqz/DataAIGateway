//! Uniform `{ code, data, message }` envelope for the admin REST API (BE-10).
//!
//! Every `/api/v1/*` handler returns [`ApiResponse`]; failures are surfaced as
//! [`ApiError`]. Converting a [`PlatformError`] derives the HTTP status from
//! `PlatformError::http_status()`; handlers may also raise an explicit-status
//! error (e.g. a `400` for a request-validation failure that platform-core can
//! only express as `Config`, which maps to `500`).

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use platform_core::PlatformError;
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
#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: i64,
    pub message: String,
}

impl ApiError {
    /// A request-validation failure that should be reported as `400`.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: 400,
            code: 400,
            message: message.into(),
        }
    }
}

impl From<PlatformError> for ApiError {
    fn from(err: PlatformError) -> Self {
        Self {
            status: err.http_status(),
            code: err.api_code(),
            message: err.to_string(),
        }
    }
}

impl From<platform_gateway::GatewayError> for ApiError {
    fn from(err: platform_gateway::GatewayError) -> Self {
        Self {
            status: err.http_status(),
            code: err.api_code(),
            message: err.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = ApiResponse::<()>::error(self.code, self.message);
        (status, Json(body)).into_response()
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
        let err = ApiError::from(platform_gateway::GatewayError::RateLimited("ds-a".into()));
        assert_eq!(err.status, 429);
        assert_eq!(err.code, 429);
        assert_eq!(
            ApiError::from(platform_gateway::GatewayError::Forbidden).status,
            403
        );
    }
}
