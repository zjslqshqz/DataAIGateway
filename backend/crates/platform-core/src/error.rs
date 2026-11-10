//! Unified error type shared by every crate in the platform.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable business error code for the structured `data.error.code` field
/// (interfaces §45). The string values are frozen: never reuse or rename.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthorized,
    Forbidden,
    DatasourceNotFound,
    CredentialNotFound,
    ToolNotFound,
    TransactionNotFound,
    NotFound,
    SqlRejected,
    SqlParseError,
    InvalidArgument,
    ConfirmationRequired,
    Conflict,
    TransactionRejected,
    TransactionLimitReached,
    QuotaExceeded,
    RateLimited,
    ConfigError,
    DatabaseError,
    /// SSH jump-host / tunnel layer failure (§46.6). Distinct from
    /// `DatabaseError` so callers can tell "jump host unreachable" apart
    /// from "database unreachable".
    SshTunnelUnreachable,
    InternalError,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::DatasourceNotFound => "datasource_not_found",
            Self::CredentialNotFound => "credential_not_found",
            Self::ToolNotFound => "tool_not_found",
            Self::TransactionNotFound => "transaction_not_found",
            Self::NotFound => "not_found",
            Self::SqlRejected => "sql_rejected",
            Self::SqlParseError => "sql_parse_error",
            Self::InvalidArgument => "invalid_argument",
            Self::ConfirmationRequired => "confirmation_required",
            Self::Conflict => "conflict",
            Self::TransactionRejected => "transaction_rejected",
            Self::TransactionLimitReached => "transaction_limit_reached",
            Self::QuotaExceeded => "quota_exceeded",
            Self::RateLimited => "rate_limited",
            Self::ConfigError => "config_error",
            Self::DatabaseError => "database_error",
            Self::SshTunnelUnreachable => "ssh_tunnel_unreachable",
            Self::InternalError => "internal_error",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::TransactionLimitReached
                | Self::QuotaExceeded
                | Self::RateLimited
                | Self::SshTunnelUnreachable
        )
    }

    pub fn http_status(self) -> u16 {
        match self {
            Self::Unauthorized => 401,
            Self::Forbidden => 403,
            Self::DatasourceNotFound
            | Self::CredentialNotFound
            | Self::ToolNotFound
            | Self::TransactionNotFound
            | Self::NotFound => 404,
            Self::SqlRejected
            | Self::SqlParseError
            | Self::InvalidArgument
            | Self::TransactionRejected => 400,
            Self::ConfirmationRequired | Self::Conflict | Self::TransactionLimitReached => 409,
            Self::QuotaExceeded | Self::RateLimited => 429,
            Self::ConfigError | Self::DatabaseError | Self::InternalError => 500,
            Self::SshTunnelUnreachable => 502,
        }
    }
}

/// Errors surfaced across the platform.
///
/// `Display` output always carries enough context to be logged verbatim
/// (resource identifiers, offending SQL, etc.).
#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("data source not found: {0}")]
    DataSourceNotFound(String),

    #[error("credential not found: {0}")]
    CredentialNotFound(String),

    #[error("SQL rejected by read-only guard: {0}")]
    SqlRejected(String),

    #[error("SQL parse error: {0}")]
    SqlParseError(String),

    /// A well-formed request whose arguments are semantically invalid (e.g. a
    /// missing required prompt argument) → HTTP 400.
    #[error("bad request: {0}")]
    BadRequest(String),

    #[error("tool not found: {0}")]
    ToolNotFound(String),

    /// A destructive-ish tool whose policy demands explicit confirmation
    /// (`{"confirm": true}`) was called without it → HTTP 409.
    #[error("tool `{0}` requires confirmation: retry with {{\"confirm\": true}}")]
    ConfirmationRequired(String),

    /// The request conflicts with current state — a duplicate username, deleting
    /// yourself, or demoting/removing the last admin — → HTTP 409 (interfaces v2
    /// §5.3). The message names the specific conflict.
    #[error("{0}")]
    Conflict(String),

    /// The `transaction_id` is unknown, already finished, expired, or belongs
    /// to another tenant / user → HTTP 404. All four cases share this one code
    /// and message so the handle cannot be probed (interfaces section 20.5.4 #2).
    #[error("transaction not found: {0}")]
    TransactionNotFound(String),

    /// Transaction control in a shape the contract forbids: TCL inside a
    /// multi-statement call, nested `BEGIN`, `COMMIT` / `ROLLBACK` /
    /// `SAVEPOINT` without a handle → HTTP 400 (section 20.5.4).
    #[error("transaction rejected: {0}")]
    TransactionRejected(String),

    /// The data source already holds its maximum number of open transactions.
    /// Never queued: a queue would surface as one unexplained timeout later
    /// (section 20.5.3 #8) → HTTP 409.
    #[error("transaction limit reached for `{datasource_id}` (limit {limit})")]
    TransactionLimitReached { datasource_id: String, limit: usize },

    /// The caller exhausted a per-tool daily quota → HTTP 429. Kept distinct
    /// from the gateway's QPS `RateLimited` so the message can name the budget
    /// and the day (`daily quota exceeded for <ds>/<tool>: <used>/<limit> on
    /// <day>`, interfaces v2 §10.2).
    #[error("{0}")]
    QuotaExceeded(String),

    #[error("unauthorized")]
    Unauthorized,

    #[error("forbidden")]
    Forbidden,

    #[error("invalid configuration: {0}")]
    Config(String),

    #[error("database error: {0}")]
    DatabaseError(#[from] sqlx::Error),

    /// Jump-host / SSH tunnel failure (§46.6). HTTP 502, retryable: a jump host
    /// can recover without any change on our side. The message carries a
    /// human-readable cause; `details.datasource_id` carries the stable id.
    #[error("ssh tunnel unreachable: {0}")]
    SshTunnelUnreachable(String),

    #[error("{0}")]
    Internal(String),
}

impl PlatformError {
    /// HTTP status code that best represents this error for the admin API.
    pub fn http_status(&self) -> u16 {
        match self {
            PlatformError::Unauthorized => 401,
            PlatformError::Forbidden => 403,
            PlatformError::ConfirmationRequired(_)
            | PlatformError::Conflict(_)
            | PlatformError::TransactionLimitReached { .. } => 409,
            PlatformError::QuotaExceeded(_) => 429,
            PlatformError::DataSourceNotFound(_)
            | PlatformError::CredentialNotFound(_)
            | PlatformError::ToolNotFound(_)
            | PlatformError::TransactionNotFound(_) => 404,
            PlatformError::SqlRejected(_)
            | PlatformError::SqlParseError(_)
            | PlatformError::BadRequest(_)
            | PlatformError::TransactionRejected(_) => 400,
            PlatformError::Config(_) => 500,
            PlatformError::DatabaseError(_) | PlatformError::Internal(_) => 500,
            // §45 / §46.6: a bad gateway — the jump host, not the database.
            PlatformError::SshTunnelUnreachable(_) => 502,
        }
    }

    /// Machine-readable error code used by the `{ code, data, message }` API envelope.
    /// `0` is reserved for success, so every error uses a non-zero code.
    pub fn api_code(&self) -> i64 {
        self.http_status() as i64
    }

    /// Stable business code for `data.error.code` (interfaces §45).
    pub fn error_code(&self) -> ErrorCode {
        match self {
            PlatformError::Unauthorized => ErrorCode::Unauthorized,
            PlatformError::Forbidden => ErrorCode::Forbidden,
            PlatformError::DataSourceNotFound(_) => ErrorCode::DatasourceNotFound,
            PlatformError::CredentialNotFound(_) => ErrorCode::CredentialNotFound,
            PlatformError::ToolNotFound(_) => ErrorCode::ToolNotFound,
            PlatformError::TransactionNotFound(_) => ErrorCode::TransactionNotFound,
            PlatformError::SqlRejected(_) => ErrorCode::SqlRejected,
            PlatformError::SqlParseError(_) => ErrorCode::SqlParseError,
            PlatformError::BadRequest(_) => ErrorCode::InvalidArgument,
            PlatformError::ConfirmationRequired(_) => ErrorCode::ConfirmationRequired,
            PlatformError::Conflict(_) => ErrorCode::Conflict,
            PlatformError::TransactionRejected(_) => ErrorCode::TransactionRejected,
            PlatformError::TransactionLimitReached { .. } => ErrorCode::TransactionLimitReached,
            PlatformError::QuotaExceeded(_) => ErrorCode::QuotaExceeded,
            PlatformError::Config(_) => ErrorCode::ConfigError,
            PlatformError::DatabaseError(_) => ErrorCode::DatabaseError,
            PlatformError::SshTunnelUnreachable(_) => ErrorCode::SshTunnelUnreachable,
            PlatformError::Internal(_) => ErrorCode::InternalError,
        }
    }

    /// Frozen `data.error.details` payload (interfaces §45.2).
    pub fn error_details(&self) -> serde_json::Value {
        match self {
            PlatformError::DataSourceNotFound(id)
            | PlatformError::CredentialNotFound(id)
            | PlatformError::SshTunnelUnreachable(id) => {
                serde_json::json!({ "datasource_id": id })
            }
            PlatformError::ToolNotFound(tool) | PlatformError::ConfirmationRequired(tool) => {
                serde_json::json!({ "tool": tool })
            }
            PlatformError::SqlRejected(message) => {
                serde_json::json!({ "reason": sql_reject_reason(message) })
            }
            PlatformError::SqlParseError(_) => serde_json::json!({ "position": null }),
            PlatformError::BadRequest(_) => serde_json::json!({ "field": null }),
            PlatformError::Conflict(_) => serde_json::json!({ "resource": null }),
            PlatformError::TransactionRejected(message) => {
                serde_json::json!({ "reason": message })
            }
            PlatformError::TransactionLimitReached {
                datasource_id,
                limit,
            } => serde_json::json!({ "datasource_id": datasource_id, "limit": limit }),
            PlatformError::QuotaExceeded(_) => serde_json::json!({
                "quota_remaining": null,
                "reset_at": null,
                "retry_after_secs": null
            }),
            PlatformError::DatabaseError(_) => serde_json::json!({ "db_type": null }),
            _ => serde_json::json!({}),
        }
    }
}

fn sql_reject_reason(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("system schema") {
        "system_schema"
    } else if lower.contains("schema") && lower.contains("not allowed") {
        "schema_not_allowed"
    } else if lower.contains("write")
        || (lower.contains("not allowed") && !lower.contains("select"))
    {
        "write_statement"
    } else {
        "rejected"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_carries_context() {
        let e = PlatformError::DataSourceNotFound("prod-pg".into());
        assert!(e.to_string().contains("prod-pg"));
        let e = PlatformError::SqlRejected("INSERT is not allowed".into());
        assert!(e.to_string().contains("INSERT"));
    }

    #[test]
    fn error_code_mapping_is_stable() {
        let cases = [
            (PlatformError::Unauthorized, ErrorCode::Unauthorized),
            (PlatformError::Forbidden, ErrorCode::Forbidden),
            (
                PlatformError::DataSourceNotFound("prod".into()),
                ErrorCode::DatasourceNotFound,
            ),
            (
                PlatformError::CredentialNotFound("prod".into()),
                ErrorCode::CredentialNotFound,
            ),
            (
                PlatformError::ToolNotFound("prod_execute_query".into()),
                ErrorCode::ToolNotFound,
            ),
            (
                PlatformError::TransactionNotFound("tx".into()),
                ErrorCode::TransactionNotFound,
            ),
            (
                PlatformError::SqlRejected("write".into()),
                ErrorCode::SqlRejected,
            ),
            (
                PlatformError::SqlParseError("bad".into()),
                ErrorCode::SqlParseError,
            ),
            (
                PlatformError::BadRequest("field".into()),
                ErrorCode::InvalidArgument,
            ),
            (
                PlatformError::ConfirmationRequired("execute_statement".into()),
                ErrorCode::ConfirmationRequired,
            ),
            (
                PlatformError::Conflict("duplicate".into()),
                ErrorCode::Conflict,
            ),
            (
                PlatformError::TransactionRejected("nested BEGIN".into()),
                ErrorCode::TransactionRejected,
            ),
            (
                PlatformError::TransactionLimitReached {
                    datasource_id: "prod".into(),
                    limit: 4,
                },
                ErrorCode::TransactionLimitReached,
            ),
            (
                PlatformError::QuotaExceeded("quota".into()),
                ErrorCode::QuotaExceeded,
            ),
            (PlatformError::Config("bad".into()), ErrorCode::ConfigError),
            (
                PlatformError::Internal("boom".into()),
                ErrorCode::InternalError,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(error.error_code(), expected, "{error:?}");
            assert_eq!(error.error_code().as_str(), expected.as_str());
            assert_eq!(error.error_code().http_status(), error.http_status());
        }
    }

    #[test]
    fn error_details_are_frozen() {
        assert_eq!(
            PlatformError::DataSourceNotFound("prod".into()).error_details(),
            serde_json::json!({ "datasource_id": "prod" })
        );
        assert_eq!(
            PlatformError::ToolNotFound("prod_execute_query".into()).error_details(),
            serde_json::json!({ "tool": "prod_execute_query" })
        );
        assert_eq!(
            PlatformError::SqlRejected("system schema pg_catalog is not allowed".into())
                .error_details(),
            serde_json::json!({ "reason": "system_schema" })
        );
        assert_eq!(
            PlatformError::SqlRejected("schema secret is not allowed".into()).error_details(),
            serde_json::json!({ "reason": "schema_not_allowed" })
        );
        assert_eq!(
            PlatformError::SqlRejected("INSERT is not allowed".into()).error_details(),
            serde_json::json!({ "reason": "write_statement" })
        );
        assert_eq!(
            PlatformError::TransactionLimitReached {
                datasource_id: "prod".into(),
                limit: 4,
            }
            .error_details(),
            serde_json::json!({ "datasource_id": "prod", "limit": 4 })
        );
        assert_eq!(
            PlatformError::QuotaExceeded("quota".into()).error_details(),
            serde_json::json!({
                "quota_remaining": null,
                "reset_at": null,
                "retry_after_secs": null
            })
        );
        assert!(PlatformError::Internal("boom".into())
            .error_details()
            .as_object()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn retryable_codes_are_explicit() {
        for code in [
            ErrorCode::TransactionLimitReached,
            ErrorCode::QuotaExceeded,
            ErrorCode::RateLimited,
        ] {
            assert!(code.retryable(), "{code:?}");
        }
        for code in [
            ErrorCode::Unauthorized,
            ErrorCode::Forbidden,
            ErrorCode::SqlRejected,
            ErrorCode::InternalError,
        ] {
            assert!(!code.retryable(), "{code:?}");
        }
    }

    #[test]
    fn ssh_tunnel_failure_is_502_and_retryable() {
        let err = PlatformError::SshTunnelUnreachable("ds-a".into());
        assert_eq!(err.http_status(), 502);
        assert_eq!(err.api_code(), 502);
        assert_eq!(err.error_code(), ErrorCode::SshTunnelUnreachable);
        assert_eq!(err.error_code().as_str(), "ssh_tunnel_unreachable");
        assert!(err.error_code().retryable());
        assert_eq!(
            err.error_details(),
            serde_json::json!({ "datasource_id": "ds-a" })
        );
        // 与 database_error 必须可区分：同一条隧道故障不能被归到 DB 层。
        assert_ne!(err.error_code(), ErrorCode::DatabaseError);
    }

    #[test]
    fn http_status_mapping() {
        assert_eq!(PlatformError::Unauthorized.http_status(), 401);
        assert_eq!(PlatformError::Forbidden.http_status(), 403);
        assert_eq!(PlatformError::ToolNotFound("x".into()).http_status(), 404);
        assert_eq!(PlatformError::SqlParseError("x".into()).http_status(), 400);
        assert_eq!(
            PlatformError::BadRequest("missing `sql`".into()).http_status(),
            400
        );
        assert_eq!(
            PlatformError::ConfirmationRequired("execute_query".into()).http_status(),
            409
        );
        assert_eq!(
            PlatformError::Conflict("username already exists".into()).http_status(),
            409
        );
        let quota = PlatformError::QuotaExceeded(
            "daily quota exceeded for prod-pg/execute_query: 1000/1000 on 2026-10-15".into(),
        );
        assert_eq!(quota.http_status(), 429);
        assert_eq!(quota.api_code(), 429);
    }
}
