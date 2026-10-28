//! Unified error type shared by every crate in the platform.

use thiserror::Error;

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
    #[error("transaction limit reached for `{0}`")]
    TransactionLimitReached(String),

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
            | PlatformError::TransactionLimitReached(_) => 409,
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
        }
    }

    /// Machine-readable error code used by the `{ code, data, message }` API envelope.
    /// `0` is reserved for success, so every error uses a non-zero code.
    pub fn api_code(&self) -> i64 {
        self.http_status() as i64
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
