//! Runtime state versions (dev-plan-v5 §4.1).
//!
//! Some snapshots are read by several processes (tool policies, role grants):
//! each writer bumps a row here **inside the same transaction** as the write, and
//! readers compare the version to decide whether to reload. Without this a second
//! replica keeps serving whatever it loaded at startup — see
//! `docs/dev-plan-v5-single-writer.md` §1.
//!
//! The table is intentionally tiny: one row per snapshot kind.

use std::collections::BTreeMap;

use platform_core::PlatformError;
use sqlx::{PgPool, Postgres, Transaction};

/// Snapshot key: tool policies (`tool_policies` table).
pub const KEY_TOOL_POLICIES: &str = "tool_policies";

/// Snapshot key: role grants (`role_grants` table).
pub const KEY_ROLE_GRANTS: &str = "role_grants";

/// Reader/writer of the version rows.
#[derive(Clone)]
pub struct StateVersionRepo {
    pool: PgPool,
}

impl StateVersionRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Bump `key` inside a caller's transaction and return the new version.
    ///
    /// Callers pass the very transaction that carries the data change, so a
    /// committed change always comes with a bumped version (there is no window
    /// where the row is new but readers still think the snapshot is current).
    pub async fn bump_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        key: &str,
    ) -> Result<i64, PlatformError> {
        let version: i64 = sqlx::query_scalar(
            "INSERT INTO platform_state_version (key, version) VALUES ($1, 1) \
             ON CONFLICT (key) DO UPDATE SET \
               version = platform_state_version.version + 1, \
               updated_at = NOW() \
             RETURNING version",
        )
        .bind(key)
        .fetch_one(&mut **tx)
        .await?;
        Ok(version)
    }

    /// Bump on the pool (single statement, own implicit transaction).
    ///
    /// For writers that do not already own a transaction; prefer
    /// `StateVersionRepo::bump_in_tx` when the data change is transactional.
    pub async fn bump(&self, key: &str) -> Result<i64, PlatformError> {
        let version: i64 = sqlx::query_scalar(
            "INSERT INTO platform_state_version (key, version) VALUES ($1, 1) \
             ON CONFLICT (key) DO UPDATE SET \
               version = platform_state_version.version + 1, \
               updated_at = NOW() \
             RETURNING version",
        )
        .bind(key)
        .fetch_one(&self.pool)
        .await?;
        Ok(version)
    }

    /// Every known key with its current version. A missing row is absent here;
    /// readers treat that as version 0.
    pub async fn versions(&self) -> Result<BTreeMap<String, i64>, PlatformError> {
        let rows: Vec<(String, i64)> =
            sqlx::query_as("SELECT key, version FROM platform_state_version")
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().collect())
    }
}
