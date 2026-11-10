//! `datasources` table CRUD (BE-09).
//!
//! `credential_ref` and `pool_config` are opaque JSONB to this crate: their
//! shapes are owned by `platform-datasource` (`CredentialRef`,
//! `PoolConfig`). Storage round-trips them verbatim so the wire contract with
//! the admin API stays stable even as those types evolve.

use chrono::{DateTime, Utc};
use platform_core::{DataSourceStatus, DatabaseType, PlatformError};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::sort::{order_clause, SortDirection, SortSpec};

/// A row of `datasources`, with enums decoded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataSourceRecord {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub db_type: DatabaseType,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub database: Option<String>,
    pub username: Option<String>,
    /// Opaque `CredentialRef` JSON — never a plaintext secret.
    pub credential_ref: serde_json::Value,
    /// AES-256-GCM ciphertext (base64) for `type=encrypted` credentials
    /// (v2 §9.4). `None` for `env` / `vault` / `k8s` data sources.
    #[serde(default)]
    pub credential_enc: Option<String>,
    /// Master-key version that produced `credential_enc` (v2 §9.4).
    #[serde(default)]
    pub key_version: Option<i32>,
    /// Opaque pool configuration JSON.
    pub pool_config: serde_json::Value,
    pub readonly: bool,
    /// Whether the privileged write tool may target this source (§20.2).
    /// Always `false` while the global switch is off, whatever the row says.
    #[serde(default)]
    pub write_enabled: bool,
    /// Non-secret jump-host config (`interfaces.md §46.3`). `None` = direct
    /// connection. Shape is validated by the admin layer, stored opaquely here.
    #[serde(default)]
    pub ssh_tunnel: Option<serde_json::Value>,
    /// AES-256-GCM ciphertext (base64) for the SSH secret, AAD scope
    /// `ssh-secret` (§46.4). `None` when the source has no tunnel.
    #[serde(default)]
    pub ssh_secret_enc: Option<String>,
    /// Master-key version that produced `ssh_secret_enc` (§46.4).
    #[serde(default)]
    pub ssh_key_version: Option<i32>,
    pub allowed_schemas: Vec<String>,
    /// Free-text tags, normalised to lowercase (§36).
    pub tags: Vec<String>,
    pub status: DataSourceStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl DataSourceRecord {
    /// Whether an encrypted credential is stored (the wire `has_password`,
    /// v2 §9.3). `env` / `vault` / `k8s` sources report `false`.
    pub fn has_password(&self) -> bool {
        self.credential_enc.is_some()
    }
}

#[derive(sqlx::FromRow)]
struct DataSourceRow {
    id: String,
    tenant_id: String,
    name: String,
    db_type: String,
    host: Option<String>,
    port: Option<i32>,
    database: Option<String>,
    username: Option<String>,
    credential_ref: serde_json::Value,
    credential_enc: Option<String>,
    key_version: Option<i32>,
    pool_config: serde_json::Value,
    readonly: bool,
    write_enabled: bool,
    ssh_tunnel: Option<serde_json::Value>,
    ssh_secret_enc: Option<String>,
    ssh_key_version: Option<i32>,
    allowed_schemas: Json<Vec<String>>,
    tags: Vec<String>,
    status: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl DataSourceRow {
    fn into_record(self) -> Result<DataSourceRecord, PlatformError> {
        Ok(DataSourceRecord {
            id: self.id,
            tenant_id: self.tenant_id,
            name: self.name,
            db_type: self.db_type.parse()?,
            host: self.host,
            port: self.port,
            database: self.database,
            username: self.username,
            credential_ref: self.credential_ref,
            credential_enc: self.credential_enc,
            key_version: self.key_version,
            pool_config: self.pool_config,
            readonly: self.readonly,
            write_enabled: self.write_enabled,
            ssh_tunnel: self.ssh_tunnel,
            ssh_secret_enc: self.ssh_secret_enc,
            ssh_key_version: self.ssh_key_version,
            allowed_schemas: self.allowed_schemas.0,
            tags: self.tags,
            status: self.status.parse()?,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

const COLUMNS: &str = "id, tenant_id, name, db_type, host, port, database, username, \
     credential_ref, credential_enc, key_version, pool_config, readonly, write_enabled, \
     ssh_tunnel, ssh_secret_enc, ssh_key_version, \
     allowed_schemas, tags, status, created_at, updated_at";

/// Whitelisted sort columns for `GET /api/v1/datasources`
/// (`docs/interfaces.md` §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataSourceSort {
    Name,
    DbType,
    Status,
    CreatedAt,
}

impl DataSourceSort {
    /// `sort_by` whitelist exposed to the admin layer; anything else is a 400.
    pub const WHITELIST: &'static [(&'static str, DataSourceSort)] = &[
        ("name", DataSourceSort::Name),
        ("db_type", DataSourceSort::DbType),
        ("status", DataSourceSort::Status),
        ("created_at", DataSourceSort::CreatedAt),
    ];

    fn column(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::DbType => "db_type",
            Self::Status => "status",
            Self::CreatedAt => "created_at",
        }
    }
}

/// Filter for [`DataSourceRepo::list_by_tenant`]. All fields optional.
#[derive(Debug, Clone, Default)]
pub struct DataSourceFilter {
    pub db_type: Option<DatabaseType>,
    pub status: Option<DataSourceStatus>,
    /// Case-insensitive match against `name`, `host` or `database`.
    pub keyword: Option<String>,
    /// All of these tags must be present (AND, §36.2).
    pub tags: Vec<String>,
    /// Validated server-side sort (§2.1); `None` keeps `created_at DESC`.
    pub sort: Option<SortSpec<DataSourceSort>>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Clone)]
pub struct DataSourceRepo {
    pool: PgPool,
}

impl DataSourceRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Shared pool accessor, used to build sibling repositories (e.g. tags)
    /// without threading another handle through `AdminState`.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Insert, or replace the row with the same `id` (upsert).
    ///
    /// Registers not-yet-known tags in `tenant_tags` in the same transaction
    /// (§36.1), so a data source can never reference an unregistered tag.
    pub async fn save(&self, ds: &DataSourceRecord) -> Result<(), PlatformError> {
        self.write(ds, true).await.map(|_| ())
    }

    /// Insert only when `id` is free; never overwrite another row.
    ///
    /// §40: `POST /datasources` uses this for a brand-new id so a concurrent
    /// create cannot take over another tenant's row through the upsert branch.
    /// Returns `false` (nothing written, tags untouched) when the id exists.
    pub async fn insert_new(&self, ds: &DataSourceRecord) -> Result<bool, PlatformError> {
        self.write(ds, false).await
    }

    async fn write(&self, ds: &DataSourceRecord, overwrite: bool) -> Result<bool, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let conflict = if overwrite {
            "ON CONFLICT (id) DO UPDATE SET \
              tenant_id = EXCLUDED.tenant_id, name = EXCLUDED.name, db_type = EXCLUDED.db_type, \
              host = EXCLUDED.host, port = EXCLUDED.port, database = EXCLUDED.database, \
              username = EXCLUDED.username, credential_ref = EXCLUDED.credential_ref, \
              credential_enc = EXCLUDED.credential_enc, key_version = EXCLUDED.key_version, \
              pool_config = EXCLUDED.pool_config, readonly = EXCLUDED.readonly, \
              write_enabled = EXCLUDED.write_enabled, \
              ssh_tunnel = EXCLUDED.ssh_tunnel, \
              ssh_secret_enc = EXCLUDED.ssh_secret_enc, \
              ssh_key_version = EXCLUDED.ssh_key_version, \
              allowed_schemas = EXCLUDED.allowed_schemas, status = EXCLUDED.status, \
              tags = EXCLUDED.tags, updated_at = NOW()"
        } else {
            "ON CONFLICT (id) DO NOTHING"
        };
        let sql = format!(
            "INSERT INTO datasources \
             (id, tenant_id, name, db_type, host, port, database, username, credential_ref, \
              credential_enc, key_version, pool_config, readonly, write_enabled, \
              ssh_tunnel, ssh_secret_enc, ssh_key_version, allowed_schemas, \
              status, tags) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, \
                     $18, $19, $20) \
             {conflict}"
        );
        let affected = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&ds.id)
            .bind(&ds.tenant_id)
            .bind(&ds.name)
            .bind(ds.db_type.as_str())
            .bind(&ds.host)
            .bind(ds.port)
            .bind(&ds.database)
            .bind(&ds.username)
            .bind(&ds.credential_ref)
            .bind(&ds.credential_enc)
            .bind(ds.key_version)
            .bind(&ds.pool_config)
            .bind(ds.readonly)
            .bind(ds.write_enabled)
            .bind(&ds.ssh_tunnel)
            .bind(&ds.ssh_secret_enc)
            .bind(ds.ssh_key_version)
            .bind(Json(&ds.allowed_schemas))
            .bind(ds.status.as_str())
            .bind(&ds.tags)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if affected > 0 {
            register_tenant_tags(&mut tx, &ds.tenant_id, &ds.tags).await?;
        }
        tx.commit().await?;
        Ok(affected > 0)
    }

    pub async fn get(&self, id: &str) -> Result<Option<DataSourceRecord>, PlatformError> {
        let sql = format!("SELECT {COLUMNS} FROM datasources WHERE id = $1");
        let row = sqlx::query_as::<_, DataSourceRow>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        row.map(DataSourceRow::into_record).transpose()
    }

    pub async fn list_by_tenant(
        &self,
        tenant_id: &str,
        filter: &DataSourceFilter,
    ) -> Result<Vec<DataSourceRecord>, PlatformError> {
        let mut qb = QueryBuilder::<Postgres>::new(format!(
            "SELECT {COLUMNS} FROM datasources WHERE tenant_id = "
        ));
        qb.push_bind(tenant_id);

        if let Some(db_type) = filter.db_type {
            qb.push(" AND db_type = ").push_bind(db_type.as_str());
        }
        if let Some(status) = filter.status {
            qb.push(" AND status = ").push_bind(status.as_str());
        }
        if let Some(keyword) = &filter.keyword {
            let like = format!("%{keyword}%");
            qb.push(" AND (name ILIKE ")
                .push_bind(like.clone())
                .push(" OR host ILIKE ")
                .push_bind(like.clone())
                .push(" OR database ILIKE ")
                .push_bind(like)
                .push(")");
        }
        if !filter.tags.is_empty() {
            qb.push(" AND tags @> ").push_bind(filter.tags.clone());
        }
        let order = match filter.sort {
            Some(spec) => order_clause(spec.field.column(), spec.direction),
            None => order_clause("created_at", SortDirection::Desc),
        };
        qb.push(" ORDER BY ").push(order);
        if let Some(limit) = filter.limit {
            qb.push(" LIMIT ").push_bind(limit);
        }
        if let Some(offset) = filter.offset {
            qb.push(" OFFSET ").push_bind(offset);
        }

        let rows = qb
            .build_query_as::<DataSourceRow>()
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(DataSourceRow::into_record).collect()
    }

    /// Every **enabled** data source across all tenants (M8 / `interfaces.md`
    /// §9.5.1). The connection-pool reconcile loop uses this instead of a
    /// per-tenant query so non-default tenants are covered at startup too.
    pub async fn list_all_enabled(&self) -> Result<Vec<DataSourceRecord>, PlatformError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM datasources WHERE status = $1 ORDER BY tenant_id, created_at DESC"
        );
        let rows = sqlx::query_as::<_, DataSourceRow>(sqlx::AssertSqlSafe(sql))
            .bind(DataSourceStatus::Enabled.as_str())
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(DataSourceRow::into_record).collect()
    }

    /// Full update by `id`. Returns `false` when no row matched.
    pub async fn update(&self, ds: &DataSourceRecord) -> Result<bool, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let res = sqlx::query(
            "UPDATE datasources SET name = $2, db_type = $3, host = $4, port = $5, \
             database = $6, username = $7, credential_ref = $8, credential_enc = $9, \
             key_version = $10, pool_config = $11, readonly = $12, write_enabled = $13, \
             ssh_tunnel = $14, ssh_secret_enc = $15, ssh_key_version = $16, \
             allowed_schemas = $17, status = $18, tags = $19, updated_at = NOW() \
             WHERE id = $1",
        )
        .bind(&ds.id)
        .bind(&ds.name)
        .bind(ds.db_type.as_str())
        .bind(&ds.host)
        .bind(ds.port)
        .bind(&ds.database)
        .bind(&ds.username)
        .bind(&ds.credential_ref)
        .bind(&ds.credential_enc)
        .bind(ds.key_version)
        .bind(&ds.pool_config)
        .bind(ds.readonly)
        .bind(ds.write_enabled)
        .bind(&ds.ssh_tunnel)
        .bind(&ds.ssh_secret_enc)
        .bind(ds.ssh_key_version)
        .bind(Json(&ds.allowed_schemas))
        .bind(ds.status.as_str())
        .bind(&ds.tags)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() > 0 {
            register_tenant_tags(&mut tx, &ds.tenant_id, &ds.tags).await?;
        }
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    /// Enable / disable a data source (PATCH endpoint).
    pub async fn set_status(
        &self,
        id: &str,
        status: DataSourceStatus,
    ) -> Result<bool, PlatformError> {
        let res =
            sqlx::query("UPDATE datasources SET status = $2, updated_at = NOW() WHERE id = $1")
                .bind(id)
                .bind(status.as_str())
                .execute(&self.pool)
                .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete(&self, id: &str) -> Result<bool, PlatformError> {
        let res = sqlx::query("DELETE FROM datasources WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Delete a data source **and its dependent rows in one transaction**
    /// (`docs/interfaces.md` §16.1).
    ///
    /// Removes the source's per-tool policies (`tool_policies` keyed by
    /// `(tenant_id, datasource_id)`), its `kind = 'datasource'` role grants
    /// (keyed by `(tenant_id, target)`), and its column masks (`column_masks`,
    /// no foreign key since migration 014). `kind = 'tool'` and `'operation'`
    /// grants are cross-cutting and left untouched. The tables carry no foreign
    /// keys (§10/§11), so this explicit cleanup is what makes the delete atomic:
    /// if any statement fails the transaction rolls back and nothing is deleted.
    ///
    /// Returns `false` (having deleted nothing) when no such source exists, so
    /// the caller can surface a `404`.
    pub async fn delete_cascade(&self, tenant_id: &str, id: &str) -> Result<bool, PlatformError> {
        let mut tx = self.pool.begin().await?;

        // Tenant predicate is part of the delete, not only the caller's
        // pre-check: a wrong tenant can never remove another tenant's source.
        let deleted = sqlx::query("DELETE FROM datasources WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(tenant_id)
            .execute(&mut *tx)
            .await?;
        if deleted.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }

        sqlx::query("DELETE FROM tool_policies WHERE tenant_id = $1 AND datasource_id = $2")
            .bind(tenant_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            "DELETE FROM role_grants \
             WHERE tenant_id = $1 AND kind = 'datasource' AND target = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM column_masks WHERE tenant_id = $1 AND datasource_id = $2")
            .bind(tenant_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(true)
    }
}

/// Record every tag of `tags` in the tenant registry (§36.1). Unknown names
/// are added; existing rows are left untouched.
pub async fn register_tenant_tags(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    tenant_id: &str,
    tags: &[String],
) -> Result<(), PlatformError> {
    if tags.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO tenant_tags (tenant_id, name) \
         SELECT $1, unnest($2::text[]) ON CONFLICT DO NOTHING",
    )
    .bind(tenant_id)
    .bind(tags)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
