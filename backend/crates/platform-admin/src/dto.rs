//! Request / response shapes for the admin REST API (BE-10).
//!
//! Response payloads reuse the `platform-storage` row types where they already
//! serialise cleanly (`AuditLog`, `ExternalTarget`, `Tenant`, `User`); DTOs are
//! defined here only where the wire shape needs enrichment or a request body.

use chrono::{DateTime, Utc};
use platform_core::{DataSourceStatus, DatabaseType, HealthReport};
use platform_storage::DataSourceRecord;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::response::ApiError;

/// Default page size and hard cap for list endpoints (`docs/interfaces.md` §2).
pub const DEFAULT_PAGE_SIZE: u32 = 20;
pub const MAX_PAGE_SIZE: u32 = 100;

fn default_page() -> u32 {
    1
}

fn default_page_size() -> u32 {
    DEFAULT_PAGE_SIZE
}

fn default_true() -> bool {
    true
}

/// Clamp `(page, page_size)` into valid bounds and derive the SQL offset.
pub fn normalize_paging(page: Option<u32>, page_size: Option<u32>) -> (u32, u32, i64) {
    let page = page.unwrap_or_else(default_page).max(1);
    let page_size = page_size
        .unwrap_or_else(default_page_size)
        .clamp(1, MAX_PAGE_SIZE);
    let offset = i64::from(page - 1) * i64::from(page_size);
    (page, page_size, offset)
}

// ---------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct LoginResponse {
    pub token: String,
    pub role: String,
    pub tenant_id: String,
    /// Unix seconds (`docs/interfaces.md` §4).
    pub expires_at: i64,
}

/// `GET /api/v1/auth/userinfo` payload (`docs/interfaces.md` §5.2), rebuilt from
/// the caller's [`platform_core::TenantContext`].
#[derive(Debug, Serialize)]
pub struct UserInfoResponse {
    pub username: String,
    pub role: String,
    pub tenant_id: String,
    pub datasource_ids: Vec<String>,
}

// ---------------------------------------------------------------------------
// Data sources
// ---------------------------------------------------------------------------

/// List filter: `GET /api/v1/datasources?type=&status=&keyword=`.
#[derive(Debug, Deserialize)]
pub struct DataSourceListQuery {
    #[serde(rename = "type", default)]
    pub db_type: Option<DatabaseType>,
    #[serde(default)]
    pub status: Option<DataSourceStatus>,
    #[serde(default)]
    pub keyword: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
}

/// Create / update body. `credential_ref` and `pool_config` stay opaque JSON so
/// the admin API never has to know their full shape — `platform-datasource`
/// validates them at registration time. A plaintext `inline` credential value
/// is rejected here (spec: inline is local-test only).
#[derive(Debug, Deserialize)]
pub struct DataSourceUpsertRequest {
    pub id: String,
    pub name: String,
    pub db_type: DatabaseType,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<i32>,
    #[serde(default)]
    pub database: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    pub credential_ref: Value,
    #[serde(default)]
    pub pool_config: Option<Value>,
    #[serde(default = "default_true")]
    pub readonly: bool,
    #[serde(default)]
    pub allowed_schemas: Vec<String>,
}

impl DataSourceUpsertRequest {
    /// Reject a plaintext credential reference before it can be persisted.
    /// A malformed body is a client error, so it maps to HTTP 400.
    pub fn validate_credential(&self) -> Result<(), ApiError> {
        let kind = self
            .credential_ref
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "env" | "vault" | "k8s" => Ok(()),
            "inline" => Err(ApiError::bad_request(
                "inline credentials are only allowed in local tests",
            )),
            other => Err(ApiError::bad_request(format!(
                "unknown credential reference type: `{other}`"
            ))),
        }
    }
}

/// Enable / disable body for `PATCH /api/v1/datasources/:id`.
#[derive(Debug, Deserialize)]
pub struct StatusPatchRequest {
    pub status: DataSourceStatus,
}

/// A data source with its live health probe (enriched at read time).
#[derive(Debug, Serialize)]
pub struct DataSourceDto {
    #[serde(flatten)]
    pub record: DataSourceRecord,
    pub health: Option<HealthReport>,
}

impl DataSourceDto {
    pub fn from_record(record: DataSourceRecord, health: Option<HealthReport>) -> Self {
        Self { record, health }
    }
}

// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ToolDescriptorDto {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Deserialize)]
pub struct ToolCallRequest {
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Deserialize)]
pub struct ExternalTargetRequest {
    pub name: String,
    pub url: String,
    pub transport: platform_storage::ExternalTransport,
    #[serde(default)]
    pub auth_ref: Option<Value>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

/// `GET /api/v1/audit/logs?page=&page_size=&from=&to=&tool=&status=`.
#[derive(Debug, Deserialize)]
pub struct AuditQueryParams {
    #[serde(default)]
    pub from: Option<DateTime<Utc>>,
    #[serde(default)]
    pub to: Option<DateTime<Utc>>,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// `PUT /api/v1/settings` body: a flat map of managed keys to JSON values.
#[derive(Debug, Deserialize)]
pub struct SettingsUpdateRequest {
    pub settings: std::collections::BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_is_clamped() {
        assert_eq!(normalize_paging(None, None), (1, 20, 0));
        assert_eq!(normalize_paging(Some(0), Some(0)), (1, 1, 0));
        assert_eq!(normalize_paging(Some(3), Some(1000)), (3, 100, 200));
    }

    #[test]
    fn inline_credential_is_rejected() {
        let req = DataSourceUpsertRequest {
            id: "ds".into(),
            name: "ds".into(),
            db_type: DatabaseType::Postgres,
            host: None,
            port: None,
            database: None,
            username: None,
            credential_ref: serde_json::json!({"type": "inline", "value": "hunter2"}),
            pool_config: None,
            readonly: true,
            allowed_schemas: vec![],
        };
        assert!(req.validate_credential().is_err());
    }

    #[test]
    fn env_credential_is_accepted() {
        let req = DataSourceUpsertRequest {
            id: "ds".into(),
            name: "ds".into(),
            db_type: DatabaseType::Postgres,
            host: None,
            port: None,
            database: None,
            username: None,
            credential_ref: serde_json::json!({"type": "env", "var": "PG_PASSWORD"}),
            pool_config: None,
            readonly: true,
            allowed_schemas: vec![],
        };
        assert!(req.validate_credential().is_ok());
    }
}
