//! `users` table CRUD (BE-09).
//!
//! `password_hash` is produced by `platform-auth` (Argon2id); storage only
//! persists and returns it. `username` is unique **per tenant** (v1.1).

use chrono::{DateTime, Utc};
use platform_core::{PlatformError, Role};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::sort::{order_clause, SortDirection, SortSpec};

/// A user row. `role` is decoded into the shared [`Role`] enum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub tenant_id: String,
    pub username: String,
    /// Argon2id hash — never log this.
    pub password_hash: String,
    pub role: Role,
    /// Token generation (§23): a JWT is only accepted while its `ver` matches.
    pub token_version: u32,
    /// §51: whether TOTP two-step login is active for this user. The secret
    /// itself never leaves storage/`platform-admin`.
    pub totp_enabled: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    tenant_id: String,
    username: String,
    password_hash: String,
    role: String,
    token_version: i32,
    totp_enabled: bool,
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
            token_version: self.token_version.max(0) as u32,
            totp_enabled: self.totp_enabled,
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

/// Whitelisted sort columns for `GET /api/v1/users` (`docs/interfaces.md` §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSort {
    Username,
    Role,
    CreatedAt,
}

impl UserSort {
    /// `sort_by` whitelist exposed to the admin layer; anything else is a 400.
    pub const WHITELIST: &'static [(&'static str, UserSort)] = &[
        ("username", UserSort::Username),
        ("role", UserSort::Role),
        ("created_at", UserSort::CreatedAt),
    ];

    fn column(self) -> &'static str {
        match self {
            Self::Username => "username",
            Self::Role => "role",
            Self::CreatedAt => "created_at",
        }
    }
}

#[derive(Clone)]
pub struct UserRepo {
    pool: PgPool,
}

/// Outcome of a tenant-scoped role change or deletion (`docs/interfaces.md` §5.3).
///
/// Storage performs the "last admin" check and the write **inside one
/// transaction**, so the caller only maps the outcome to an HTTP status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserMutation {
    /// The write was applied.
    Applied,
    /// No such user in the tenant → 404.
    NotFound,
    /// Refused: the tenant would be left with no admin → 409.
    LastAdmin,
}

/// Tenant-scoped state of the row a mutation targets.
enum TargetState {
    Missing,
    /// Present and currently an `admin`; `admins` is the tenant's admin count.
    Admin {
        admins: usize,
    },
    NonAdmin,
}

/// §51: whether TOTP is enabled and whether a fresh pending secret exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TotpStatus {
    pub enabled: bool,
    pub pending: bool,
}

/// §51: the stored (encrypted) secret envelope plus its enabled flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotpSecret {
    pub secret_enc: String,
    pub enabled: bool,
}

/// §51: one user whose TOTP secret needs re-wrapping during key rotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotpRotationRow {
    pub id: String,
    pub secret_enc: String,
}

impl UserRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, new: NewUser) -> Result<User, PlatformError> {
        let row = sqlx::query_as::<_, UserRow>(
            "INSERT INTO users (id, tenant_id, username, password_hash, role) \
             VALUES ($1, $2, $3, $4, $5) \
             RETURNING id, tenant_id, username, password_hash, role, token_version, totp_enabled, created_at",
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
            "SELECT id, tenant_id, username, password_hash, role, token_version, totp_enabled, created_at \
             FROM users WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(UserRow::into_user).transpose()
    }

    /// Bump the user's token generation (§23). Returns the new version, or
    /// `None` when the id is unknown / belongs to another tenant.
    pub async fn bump_token_version(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<Option<u32>, PlatformError> {
        let row = sqlx::query_scalar::<_, i32>(
            "UPDATE users SET token_version = token_version + 1 \
             WHERE tenant_id = $1 AND id = $2 RETURNING token_version",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|value| value.max(0) as u32))
    }

    /// Look up by the `(tenant_id, username)` unique key — the login path.
    pub async fn get_by_username(
        &self,
        tenant_id: &str,
        username: &str,
    ) -> Result<Option<User>, PlatformError> {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, tenant_id, username, password_hash, role, token_version, totp_enabled, created_at \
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
            "SELECT id, tenant_id, username, password_hash, role, token_version, totp_enabled, created_at \
             FROM users WHERE tenant_id = $1 ORDER BY created_at ASC",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(UserRow::into_user).collect()
    }

    /// One page of a tenant's users (§2 pagination), oldest first by default.
    ///
    /// `sort` is produced by the handler from the §2.1 whitelist; `None` keeps
    /// the original order and only appends `id` as a stable tie-breaker.
    pub async fn list_page(
        &self,
        tenant_id: &str,
        sort: Option<SortSpec<UserSort>>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<User>, PlatformError> {
        let order = match sort {
            Some(spec) => order_clause(spec.field.column(), spec.direction),
            None => order_clause("created_at", SortDirection::Asc),
        };
        let mut qb = QueryBuilder::<Postgres>::new(
            "SELECT id, tenant_id, username, password_hash, role, token_version, totp_enabled, created_at \
             FROM users WHERE tenant_id = ",
        );
        qb.push_bind(tenant_id);
        qb.push(" ORDER BY ").push(order);
        qb.push(" LIMIT ").push_bind(limit);
        qb.push(" OFFSET ").push_bind(offset);

        let rows = qb.build_query_as::<UserRow>().fetch_all(&self.pool).await?;
        rows.into_iter().map(UserRow::into_user).collect()
    }

    /// Total number of users in a tenant — the `total` of a page (§2).
    pub async fn count_by_tenant(&self, tenant_id: &str) -> Result<i64, PlatformError> {
        let total = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(total)
    }

    /// Fetch a user **within a tenant**. A cross-tenant id yields `None`, so the
    /// handler can answer `404` without leaking existence (§5.3, §15.1).
    pub async fn get_scoped(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<Option<User>, PlatformError> {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, tenant_id, username, password_hash, role, token_version, totp_enabled, created_at \
             FROM users WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(UserRow::into_user).transpose()
    }

    /// Change a user's role, refusing to demote the tenant's last admin (§5.3).
    ///
    /// The last-admin check and the update share one transaction; the tenant's
    /// admin rows are locked first so two concurrent demotions cannot both see
    /// "two admins" and both succeed.
    pub async fn update_role(
        &self,
        tenant_id: &str,
        id: &str,
        role: Role,
    ) -> Result<UserMutation, PlatformError> {
        let mut tx = self.pool.begin().await?;
        match self.inspect_target(&mut tx, tenant_id, id).await? {
            TargetState::Missing => {
                tx.rollback().await?;
                Ok(UserMutation::NotFound)
            }
            TargetState::Admin { admins } if admins <= 1 && role != Role::Admin => {
                tx.rollback().await?;
                Ok(UserMutation::LastAdmin)
            }
            _ => {
                sqlx::query("UPDATE users SET role = $3 WHERE tenant_id = $1 AND id = $2")
                    .bind(tenant_id)
                    .bind(id)
                    .bind(role.as_str())
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                Ok(UserMutation::Applied)
            }
        }
    }

    /// Delete a user, refusing to remove the tenant's last admin (§5.3).
    pub async fn delete(&self, tenant_id: &str, id: &str) -> Result<UserMutation, PlatformError> {
        let mut tx = self.pool.begin().await?;
        match self.inspect_target(&mut tx, tenant_id, id).await? {
            TargetState::Missing => {
                tx.rollback().await?;
                Ok(UserMutation::NotFound)
            }
            TargetState::Admin { admins } if admins <= 1 => {
                tx.rollback().await?;
                Ok(UserMutation::LastAdmin)
            }
            _ => {
                sqlx::query("DELETE FROM users WHERE tenant_id = $1 AND id = $2")
                    .bind(tenant_id)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                Ok(UserMutation::Applied)
            }
        }
    }

    /// §51: TOTP state for a tenant-scoped user (`None` = unknown/cross-tenant).
    /// `pending` is true only while a setup secret is still inside its 10-minute
    /// activation window.
    pub async fn totp_status(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<Option<TotpStatus>, PlatformError> {
        let row = sqlx::query_as::<_, (bool, bool)>(
            "SELECT totp_enabled, \
                    (totp_pending_at IS NOT NULL \
                     AND totp_pending_at > NOW() - INTERVAL '10 minutes') \
             FROM users WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(enabled, pending)| TotpStatus { enabled, pending }))
    }

    /// §51: the stored secret envelope (enabled or pending), if any.
    pub async fn get_totp_secret(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<Option<TotpSecret>, PlatformError> {
        let row = sqlx::query_as::<_, (String, bool)>(
            "SELECT totp_secret_enc, totp_enabled FROM users \
             WHERE tenant_id = $1 AND id = $2 AND totp_secret_enc IS NOT NULL",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(secret_enc, enabled)| TotpSecret {
            secret_enc,
            enabled,
        }))
    }

    /// §51: store a new pending secret. Refused when TOTP is already enabled;
    /// the pending window starts now and any previous last-step is cleared.
    pub async fn set_totp_pending(
        &self,
        tenant_id: &str,
        id: &str,
        secret_enc: &str,
    ) -> Result<bool, PlatformError> {
        let done = sqlx::query(
            "UPDATE users SET totp_secret_enc = $3, totp_pending_at = NOW(), \
                    totp_enabled = FALSE, totp_last_step = NULL \
             WHERE tenant_id = $1 AND id = $2 AND totp_enabled = FALSE",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(secret_enc)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// §51: activate a pending secret. Deliberately does **not** touch
    /// `totp_last_step`, so the code that proved possession can still be used
    /// for the first login.
    pub async fn activate_totp(&self, tenant_id: &str, id: &str) -> Result<bool, PlatformError> {
        let done = sqlx::query(
            "UPDATE users SET totp_enabled = TRUE, totp_pending_at = NULL \
             WHERE tenant_id = $1 AND id = $2 AND totp_enabled = FALSE \
               AND totp_secret_enc IS NOT NULL \
               AND totp_pending_at > NOW() - INTERVAL '10 minutes'",
        )
        .bind(tenant_id)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// §51: atomically consume one TOTP step. Returns `false` when the step is
    /// not newer than the last consumed one (replay / concurrent duplicate).
    pub async fn consume_totp_step(
        &self,
        tenant_id: &str,
        id: &str,
        step: u64,
    ) -> Result<bool, PlatformError> {
        let step = i64::try_from(step).unwrap_or(i64::MAX);
        let done = sqlx::query(
            "UPDATE users SET totp_last_step = $3 \
             WHERE tenant_id = $1 AND id = $2 AND totp_enabled = TRUE \
               AND (totp_last_step IS NULL OR totp_last_step < $3)",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(step)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// §51: clear the TOTP binding. `bump_version` also revokes existing
    /// sessions (admin reset); a user-initiated disable keeps them.
    pub async fn clear_totp(
        &self,
        tenant_id: &str,
        id: &str,
        bump_version: bool,
    ) -> Result<bool, PlatformError> {
        let sql = if bump_version {
            "UPDATE users SET totp_secret_enc = NULL, totp_pending_at = NULL, \
                    totp_enabled = FALSE, totp_last_step = NULL, \
                    token_version = token_version + 1 \
             WHERE tenant_id = $1 AND id = $2"
        } else {
            "UPDATE users SET totp_secret_enc = NULL, totp_pending_at = NULL, \
                    totp_enabled = FALSE, totp_last_step = NULL \
             WHERE tenant_id = $1 AND id = $2"
        };
        let done = sqlx::query(sql)
            .bind(tenant_id)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// §51 / §9.5: users whose TOTP secret is encrypted under a rotatable key.
    pub async fn list_totp_for_rotation(
        &self,
        tenant_id: &str,
    ) -> Result<Vec<TotpRotationRow>, PlatformError> {
        let rows = sqlx::query_as::<_, (String, String)>(
            "SELECT id, totp_secret_enc FROM users \
             WHERE tenant_id = $1 AND totp_secret_enc IS NOT NULL",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, secret_enc)| TotpRotationRow { id, secret_enc })
            .collect())
    }

    /// §51 / §9.5: write back a re-wrapped secret (scope and binding unchanged).
    pub async fn set_totp_rewrapped(
        &self,
        tenant_id: &str,
        id: &str,
        secret_enc: &str,
    ) -> Result<bool, PlatformError> {
        let done = sqlx::query(
            "UPDATE users SET totp_secret_enc = $3 \
             WHERE tenant_id = $1 AND id = $2 AND totp_secret_enc IS NOT NULL",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(secret_enc)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Lock the tenant's admin rows, then report the target's state. Locking the
    /// admin set (not the target row) keeps both mutations on one lock order, so
    /// concurrent calls serialise instead of deadlocking.
    async fn inspect_target(
        &self,
        tx: &mut sqlx::Transaction<'_, Postgres>,
        tenant_id: &str,
        id: &str,
    ) -> Result<TargetState, PlatformError> {
        let admins: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM users WHERE tenant_id = $1 AND role = 'admin' FOR UPDATE",
        )
        .bind(tenant_id)
        .fetch_all(&mut **tx)
        .await?;

        let role = sqlx::query_scalar::<_, String>(
            "SELECT role FROM users WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;

        Ok(match role {
            None => TargetState::Missing,
            Some(r) if r == Role::Admin.as_str() => TargetState::Admin {
                admins: admins.len(),
            },
            Some(_) => TargetState::NonAdmin,
        })
    }
}
