//! Tenant tag registry (`tenant_tags`, interfaces.md §36).
//!
//! `datasources.tags` remains the source of truth for membership; this table
//! exists so a tag can be renamed or deleted once per tenant instead of per
//! data source.

use platform_core::PlatformError;
use sqlx::PgPool;

/// One registry row plus how many data sources currently carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagCount {
    pub name: String,
    pub datasource_count: i64,
}

/// Result of renaming a tag across a tenant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameOutcome {
    Renamed,
    NotFound,
    /// A tag with the new name already exists in this tenant.
    TargetExists,
}

/// Result of deleting a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// Deleted; carries how many data sources were unbound.
    Deleted(i64),
    NotFound,
    /// Still referenced and `force` was not set.
    InUse(i64),
}

#[derive(Clone)]
pub struct TagRepo {
    pool: PgPool,
}

impl TagRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// All registered tags of a tenant with their reference counts.
    pub async fn list(&self, tenant_id: &str) -> Result<Vec<TagCount>, PlatformError> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT t.name, COUNT(d.id)::BIGINT \
             FROM tenant_tags t \
             LEFT JOIN datasources d \
               ON d.tenant_id = t.tenant_id AND t.name = ANY(d.tags) \
             WHERE t.tenant_id = $1 \
             GROUP BY t.name ORDER BY t.name",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(name, datasource_count)| TagCount {
                name,
                datasource_count,
            })
            .collect())
    }

    /// Rename `from` to `to` across the registry **and** every data source, in
    /// one transaction.
    pub async fn rename(
        &self,
        tenant_id: &str,
        from: &str,
        to: &str,
    ) -> Result<RenameOutcome, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let exists: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM tenant_tags WHERE tenant_id = $1 AND name = $2")
                .bind(tenant_id)
                .bind(from)
                .fetch_optional(&mut *tx)
                .await?;
        if exists.is_none() {
            tx.rollback().await?;
            return Ok(RenameOutcome::NotFound);
        }
        let target: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM tenant_tags WHERE tenant_id = $1 AND name = $2")
                .bind(tenant_id)
                .bind(to)
                .fetch_optional(&mut *tx)
                .await?;
        if target.is_some() {
            tx.rollback().await?;
            return Ok(RenameOutcome::TargetExists);
        }

        sqlx::query(
            "UPDATE datasources SET tags = array_replace(tags, $2, $3), updated_at = NOW() \
             WHERE tenant_id = $1 AND $2 = ANY(tags)",
        )
        .bind(tenant_id)
        .bind(from)
        .bind(to)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE tenant_tags SET name = $3 WHERE tenant_id = $1 AND name = $2")
            .bind(tenant_id)
            .bind(from)
            .bind(to)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(RenameOutcome::Renamed)
    }

    /// Delete a tag from the registry; without `force` a still-referenced tag is
    /// refused and left untouched. With `force` every data source is unbound in
    /// the same transaction.
    pub async fn delete(
        &self,
        tenant_id: &str,
        name: &str,
        force: bool,
    ) -> Result<DeleteOutcome, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let (count,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*)::BIGINT FROM datasources WHERE tenant_id = $1 AND $2 = ANY(tags)",
        )
        .bind(tenant_id)
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;
        let removed = sqlx::query("DELETE FROM tenant_tags WHERE tenant_id = $1 AND name = $2")
            .bind(tenant_id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
        if removed.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(DeleteOutcome::NotFound);
        }
        if count > 0 && !force {
            tx.rollback().await?;
            return Ok(DeleteOutcome::InUse(count));
        }
        if count > 0 {
            sqlx::query(
                "UPDATE datasources SET tags = array_remove(tags, $2), updated_at = NOW() \
                 WHERE tenant_id = $1 AND $2 = ANY(tags)",
            )
            .bind(tenant_id)
            .bind(name)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(DeleteOutcome::Deleted(count))
    }
}
