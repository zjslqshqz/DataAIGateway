//! External MCP targets table (BE-16) — federated external MCP endpoints.
//!
//! auth_ref reuses the CredentialRef JSON shape owned by platform-datasource
//! and is opaque to storage.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use platform_core::PlatformError;
use serde::{Deserialize, Serialize};
use sqlx::error::DatabaseError;
use sqlx::PgPool;

/// Transport of an external MCP target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExternalTransport {
    Http,
    Stdio,
}

impl ExternalTransport {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExternalTransport::Http => "http",
            ExternalTransport::Stdio => "stdio",
        }
    }
}

impl fmt::Display for ExternalTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ExternalTransport {
    type Err = PlatformError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "http" => Ok(ExternalTransport::Http),
            "stdio" => Ok(ExternalTransport::Stdio),
            other => Err(PlatformError::Config(format!(
                "unknown external MCP transport: {other}"
            ))),
        }
    }
}

/// An external MCP target. name is used as the tool-name prefix.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalTarget {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub url: String,
    pub transport: ExternalTransport,
    pub auth_ref: Option<serde_json::Value>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct ExternalTargetRow {
    id: String,
    tenant_id: String,
    name: String,
    url: String,
    transport: String,
    auth_ref: Option<serde_json::Value>,
    enabled: bool,
    created_at: DateTime<Utc>,
}

impl ExternalTargetRow {
    fn into_target(self) -> Result<ExternalTarget, PlatformError> {
        Ok(ExternalTarget {
            id: self.id,
            tenant_id: self.tenant_id,
            name: self.name,
            url: self.url,
            transport: self.transport.parse()?,
            auth_ref: self.auth_ref,
            enabled: self.enabled,
            created_at: self.created_at,
        })
    }
}

const COLUMNS: &str = "id, tenant_id, name, url, transport, auth_ref, enabled, created_at";

/// Payload for [ExternalTargetRepo::save].
#[derive(Debug, Clone)]
pub struct NewExternalTarget {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub url: String,
    pub transport: ExternalTransport,
    pub auth_ref: Option<serde_json::Value>,
    pub enabled: bool,
}

/// Result of [ExternalTargetRepo::name_taken]: which side of the shared
/// tool-name namespace already owns the name (interfaces.md section 18.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NameTaken {
    /// An external_mcp_targets row (any tenant) already uses the name.
    pub external_target: bool,
    /// A datasources.id (any tenant) equals the name.
    pub data_source: bool,
}

impl NameTaken {
    /// True when the name cannot be registered.
    pub fn is_taken(&self) -> bool {
        self.external_target || self.data_source
    }
}

#[derive(Clone)]
pub struct ExternalTargetRepo {
    pool: PgPool,
}

impl ExternalTargetRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Upsert by id.
    ///
    /// name is globally unique (009_external_target_name_unique.sql). A
    /// concurrent insert that loses the race surfaces as
    /// [PlatformError::Conflict] (HTTP 409), exactly like the admin-layer
    /// pre-check (section 18.3).
    pub async fn save(&self, target: &NewExternalTarget) -> Result<(), PlatformError> {
        sqlx::query(
            "INSERT INTO external_mcp_targets \
             (id, tenant_id, name, url, transport, auth_ref, enabled) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (id) DO UPDATE SET \
              tenant_id = EXCLUDED.tenant_id, name = EXCLUDED.name, url = EXCLUDED.url, \
              transport = EXCLUDED.transport, auth_ref = EXCLUDED.auth_ref, \
              enabled = EXCLUDED.enabled",
        )
        .bind(&target.id)
        .bind(&target.tenant_id)
        .bind(&target.name)
        .bind(&target.url)
        .bind(target.transport.as_str())
        .bind(&target.auth_ref)
        .bind(target.enabled)
        .execute(&self.pool)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(db) if db.is_unique_violation() => PlatformError::Conflict(
                format!("external target name is already taken: {}", target.name),
            ),
            _ => e.into(),
        })?;
        Ok(())
    }

    /// Whether name is already used by an external target or by a data source
    /// id, across all tenants.
    ///
    /// Both live in one tool-name namespace (section 18.3): the router resolves
    /// a target string to the first backend that reports it, so a collision
    /// either way makes routing ambiguous. This check only produces a friendly
    /// 409 — the unique index is what guarantees uniqueness under concurrency.
    pub async fn name_taken(&self, name: &str) -> Result<NameTaken, PlatformError> {
        let (external_target, data_source): (bool, bool) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM external_mcp_targets WHERE name = $1), \
                    EXISTS (SELECT 1 FROM datasources WHERE id = $1)",
        )
        .bind(name)
        .fetch_one(&self.pool)
        .await?;
        Ok(NameTaken {
            external_target,
            data_source,
        })
    }

    /// Whether a datasource in any tenant already uses this id, i.e. whether the
    /// target name would collide in the shared tool-name namespace.
    ///
    /// Used by the refresh path (section 18.3): a data source created *after*
    /// the target was registered makes the target invalid, and it is skipped
    /// until the collision is resolved — creating the data source is not
    /// blocked.
    pub async fn data_source_id_taken(&self, name: &str) -> Result<bool, PlatformError> {
        let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM datasources WHERE id = $1)")
            .bind(name)
            .fetch_one(&self.pool)
            .await?;
        Ok(taken)
    }

    pub async fn get(&self, id: &str) -> Result<Option<ExternalTarget>, PlatformError> {
        let row = sqlx::query_as::<_, ExternalTargetRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM external_mcp_targets WHERE id = $1"
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(ExternalTargetRow::into_target).transpose()
    }

    pub async fn list_by_tenant(
        &self,
        tenant_id: &str,
    ) -> Result<Vec<ExternalTarget>, PlatformError> {
        let rows = sqlx::query_as::<_, ExternalTargetRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM external_mcp_targets WHERE tenant_id = $1 ORDER BY created_at ASC"
        )))
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(ExternalTargetRow::into_target)
            .collect()
    }

    /// Every enabled target across all tenants — used by the federation backend
    /// to build the federated tool list at startup / hot refresh.
    ///
    /// Deliberately **not** tenant-filtered: the caller's tenant is unknown at
    /// assembly time; per-request scoping happens in list_tools / call
    /// (section 18.3).
    pub async fn list_enabled(&self) -> Result<Vec<ExternalTarget>, PlatformError> {
        let rows = sqlx::query_as::<_, ExternalTargetRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM external_mcp_targets WHERE enabled ORDER BY created_at ASC"
        )))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(ExternalTargetRow::into_target)
            .collect()
    }

    pub async fn delete(&self, id: &str) -> Result<bool, PlatformError> {
        let res = sqlx::query("DELETE FROM external_mcp_targets WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }
}
