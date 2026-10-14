//! `users` table CRUD (BE-09).
//!
//! `password_hash` is produced by `platform-auth` (Argon2id); storage only
//! persists and returns it. `username` is unique **per tenant** (v1.1).

use chrono::{DateTime, Utc};
use platform_core::{PlatformError, Role};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// A user row. `role` is decoded into the shared [`Role`] enum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub tenant_id: String,
    pub username: String,
    /// Argon2id hash — never log this.
    pub password_hash: String,
    pub role: Role,
    pub created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    tenant_id: String,
    username: String,
    password_hash: String,
    role: String,
    created_at: DateTime<Utc>,
}

impl UserRow {
    fn into_user(self) -> Result<User, PlatformError> {
        Ok(User {
            id: self.id,
            tenant_id: self.tenant_id,
            username: self.username,
            password_hash: self.password_hash,
            role: self.role.parse()?,
            created_at: self.created_at,
        })
    }
}

/// Payload for [`UserRepo::create`].
#[derive(Debug, Clone)]
pub struct NewUser {
    pub id: String,
    pub tenant_id: String,
    pub username: String,
    pub password_hash: String,
    pub role: Role,
}

impl NewUser {
    pub fn new(
        id: impl Into<String>,
        tenant_id: impl Into<String>,
        username: impl Into<String>,
        password_hash: impl Into<String>,
        role: Role,
    ) -> Self {
        Self {
            id: id.into(),
            tenant_id: tenant_id.into(),
            username: username.into(),
            password_hash: password_hash.into(),
            role,
        }
    }
}

#[derive(Clone)]
pub struct UserRepo {
    pool: PgPool,
}

impl UserRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, new: NewUser) -> Result<User, PlatformError> {
        let row = sqlx::query_as::<_, UserRow>(
            "INSERT INTO users (id, tenant_id, username, password_hash, role) \
             VALUES ($1, $2, $3, $4, $5) \
             RETURNING id, tenant_id, username, password_hash, role, created_at",
        )
        .bind(new.id)
        .bind(new.tenant_id)
        .bind(new.username)
        .bind(new.password_hash)
        .bind(new.role.as_str())
        .fetch_one(&self.pool)
        .await?;
        row.into_user()
    }

    pub async fn get(&self, id: &str) -> Result<Option<User>, PlatformError> {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, tenant_id, username, password_hash, role, created_at \
             FROM users WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(UserRow::into_user).transpose()
    }

    /// Look up by the `(tenant_id, username)` unique key — the login path.
    pub async fn get_by_username(
        &self,
        tenant_id: &str,
        username: &str,
    ) -> Result<Option<User>, PlatformError> {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, tenant_id, username, password_hash, role, created_at \
             FROM users WHERE tenant_id = $1 AND username = $2",
        )
        .bind(tenant_id)
        .bind(username)
        .fetch_optional(&self.pool)
        .await?;
        row.map(UserRow::into_user).transpose()
    }

    pub async fn list_by_tenant(&self, tenant_id: &str) -> Result<Vec<User>, PlatformError> {
        let rows = sqlx::query_as::<_, UserRow>(
            "SELECT id, tenant_id, username, password_hash, role, created_at \
             FROM users WHERE tenant_id = $1 ORDER BY created_at ASC",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(UserRow::into_user).collect()
    }
}
