//! Data-source documentation revisions (interfaces.md §54).
//!
//! P1 stores deterministic docs only. The state machine and the unique indexes
//! are the source of truth: one `published` and one `generating` revision per
//! source, enforced by PostgreSQL rather than by callers.

use chrono::{DateTime, Utc};
use platform_core::PlatformError;
use sqlx::PgPool;

/// Revision lifecycle (§54.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocStatus {
    Generating,
    Draft,
    Published,
    Archived,
    Failed,
}

impl DocStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DocStatus::Generating => "generating",
            DocStatus::Draft => "draft",
            DocStatus::Published => "published",
            DocStatus::Archived => "archived",
            DocStatus::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "generating" => Some(DocStatus::Generating),
            "draft" => Some(DocStatus::Draft),
            "published" => Some(DocStatus::Published),
            "archived" => Some(DocStatus::Archived),
            "failed" => Some(DocStatus::Failed),
            _ => None,
        }
    }
}

/// One revision header.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DocRevision {
    pub id: String,
    pub tenant_id: String,
    pub datasource_id: String,
    pub status: String,
    pub source_fingerprint: String,
    pub overview_md: String,
    pub table_count: i32,
    pub truncated: bool,
    pub generator: String,
    pub model: Option<String>,
    pub prompt_version: Option<String>,
    pub error: Option<String>,
    pub created_by: Option<String>,
    pub created_at: DateTime<Utc>,
    pub published_at: Option<DateTime<Utc>>,
    pub published_by: Option<String>,
}

impl DocRevision {
    pub fn status_enum(&self) -> Option<DocStatus> {
        DocStatus::parse(&self.status)
    }
}

/// Input for a new `generating` revision.
#[derive(Debug, Clone)]
pub struct NewDocRevision {
    pub id: String,
    pub tenant_id: String,
    pub datasource_id: String,
    pub source_fingerprint: String,
    pub created_by: Option<String>,
}

/// One generated or edited table document.
#[derive(Debug, Clone)]
pub struct NewDocTable {
    pub schema_name: String,
    pub table_name: String,
    pub table_type: Option<String>,
    pub summary: String,
    pub content_md: String,
}

/// A table summary, without the (potentially large) Markdown body.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DocTableSummary {
    pub schema_name: String,
    pub table_name: String,
    pub table_type: Option<String>,
    pub summary: String,
}

/// A table document with its body.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DocTable {
    pub schema_name: String,
    pub table_name: String,
    pub table_type: Option<String>,
    pub summary: String,
    pub content_md: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateRevisionOutcome {
    Created,
    AlreadyGenerating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcome {
    Published,
    NotFound,
    NotDraft,
    NoTables,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveOutcome {
    Archived,
    NotFound,
    Published,
    NotArchiveable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateTableOutcome {
    Updated,
    NotFound,
    NotDraft,
}

const REVISION_COLUMNS: &str = "id, tenant_id, datasource_id, status, source_fingerprint, \
     overview_md, table_count, truncated, generator, model, prompt_version, error, created_by, \
     created_at, published_at, published_by";

/// Repository over `datasource_doc_revisions` / `datasource_doc_tables`.
#[derive(Clone)]
pub struct DatasourceDocRepo {
    pool: PgPool,
}

impl DatasourceDocRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Insert a `generating` revision. A concurrent generation for the same
    /// source is reported as `AlreadyGenerating` (unique partial index).
    pub async fn create_generating(
        &self,
        revision: &NewDocRevision,
    ) -> Result<CreateRevisionOutcome, PlatformError> {
        let result = sqlx::query(
            "INSERT INTO datasource_doc_revisions \
             (id, tenant_id, datasource_id, status, source_fingerprint, generator, created_by) \
             VALUES ($1, $2, $3, 'generating', $4, 'deterministic', $5)",
        )
        .bind(&revision.id)
        .bind(&revision.tenant_id)
        .bind(&revision.datasource_id)
        .bind(&revision.source_fingerprint)
        .bind(&revision.created_by)
        .execute(&self.pool)
        .await;

        match result {
            Ok(_) => Ok(CreateRevisionOutcome::Created),
            Err(sqlx::Error::Database(db)) if db.code().as_deref() == Some("23505") => {
                Ok(CreateRevisionOutcome::AlreadyGenerating)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Finish a generation: `generating → draft`, replacing the table set.
    /// `false` means the revision is no longer `generating`.
    #[allow(clippy::too_many_arguments)]
    pub async fn complete_generation(
        &self,
        revision_id: &str,
        overview_md: &str,
        tables: &[NewDocTable],
        truncated: bool,
        source_fingerprint: &str,
        generator: &str,
        model: Option<&str>,
        prompt_version: Option<&str>,
        error: Option<&str>,
    ) -> Result<bool, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE datasource_doc_revisions \
             SET status = 'draft', overview_md = $2, table_count = $3, truncated = $4, \
                 source_fingerprint = $5, generator = $6, model = $7, prompt_version = $8, error = $9 \
             WHERE id = $1 AND status = 'generating'",
        )
        .bind(revision_id)
        .bind(overview_md)
        .bind(tables.len() as i32)
        .bind(truncated)
        .bind(source_fingerprint)
        .bind(generator)
        .bind(model)
        .bind(prompt_version)
        .bind(error)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }

        sqlx::query("DELETE FROM datasource_doc_tables WHERE revision_id = $1")
            .bind(revision_id)
            .execute(&mut *tx)
            .await?;
        for table in tables {
            sqlx::query(
                "INSERT INTO datasource_doc_tables \
                 (revision_id, schema_name, table_name, table_type, summary, content_md) \
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(revision_id)
            .bind(&table.schema_name)
            .bind(&table.table_name)
            .bind(&table.table_type)
            .bind(&table.summary)
            .bind(&table.content_md)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Mark a generation as failed. `false` means it was already finished.
    pub async fn fail_generation(
        &self,
        revision_id: &str,
        error: &str,
    ) -> Result<bool, PlatformError> {
        let result = sqlx::query(
            "UPDATE datasource_doc_revisions SET status = 'failed', error = $2 \
             WHERE id = $1 AND status = 'generating'",
        )
        .bind(revision_id)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// One revision scoped to its tenant and source.
    pub async fn get(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        revision_id: &str,
    ) -> Result<Option<DocRevision>, PlatformError> {
        let sql = format!(
            "SELECT {REVISION_COLUMNS} FROM datasource_doc_revisions \
             WHERE tenant_id = $1 AND datasource_id = $2 AND id = $3"
        );
        let row = sqlx::query_as::<_, DocRevision>(sqlx::AssertSqlSafe(sql))
            .bind(tenant_id)
            .bind(datasource_id)
            .bind(revision_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// Newest revision regardless of status.
    pub async fn latest(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Option<DocRevision>, PlatformError> {
        let sql = format!(
            "SELECT {REVISION_COLUMNS} FROM datasource_doc_revisions \
             WHERE tenant_id = $1 AND datasource_id = $2 \
             ORDER BY created_at DESC, id DESC LIMIT 1"
        );
        let row = sqlx::query_as::<_, DocRevision>(sqlx::AssertSqlSafe(sql))
            .bind(tenant_id)
            .bind(datasource_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// The current published revision.
    pub async fn published(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Option<DocRevision>, PlatformError> {
        let sql = format!(
            "SELECT {REVISION_COLUMNS} FROM datasource_doc_revisions \
             WHERE tenant_id = $1 AND datasource_id = $2 AND status = 'published' \
             LIMIT 1"
        );
        let row = sqlx::query_as::<_, DocRevision>(sqlx::AssertSqlSafe(sql))
            .bind(tenant_id)
            .bind(datasource_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// All table summaries of one revision, ordered by `(schema, table)`.
    pub async fn list_tables(
        &self,
        revision_id: &str,
    ) -> Result<Vec<DocTableSummary>, PlatformError> {
        let rows = sqlx::query_as::<_, DocTableSummary>(
            "SELECT schema_name, table_name, table_type, summary \
             FROM datasource_doc_tables WHERE revision_id = $1 \
             ORDER BY schema_name, table_name",
        )
        .bind(revision_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// One table document, scoped through its revision's tenant + source.
    pub async fn get_table(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        revision_id: &str,
        schema_name: &str,
        table_name: &str,
    ) -> Result<Option<DocTable>, PlatformError> {
        let row = sqlx::query_as::<_, DocTable>(
            "SELECT t.schema_name, t.table_name, t.table_type, t.summary, t.content_md \
             FROM datasource_doc_tables t \
             JOIN datasource_doc_revisions r ON r.id = t.revision_id \
             WHERE r.tenant_id = $1 AND r.datasource_id = $2 AND r.id = $3 \
               AND t.schema_name = $4 AND t.table_name = $5",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(revision_id)
        .bind(schema_name)
        .bind(table_name)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Edit one table body. Only a `draft` revision accepts writes.
    pub async fn update_table(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        revision_id: &str,
        schema_name: &str,
        table_name: &str,
        content_md: &str,
    ) -> Result<UpdateTableOutcome, PlatformError> {
        let updated = sqlx::query(
            "UPDATE datasource_doc_tables t SET content_md = $6 \
             FROM datasource_doc_revisions r \
             WHERE t.revision_id = r.id AND r.id = $3 AND r.tenant_id = $1 \
               AND r.datasource_id = $2 AND r.status = 'draft' \
               AND t.schema_name = $4 AND t.table_name = $5",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(revision_id)
        .bind(schema_name)
        .bind(table_name)
        .bind(content_md)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 1 {
            return Ok(UpdateTableOutcome::Updated);
        }

        let revision = self.get(tenant_id, datasource_id, revision_id).await?;
        let Some(revision) = revision else {
            return Ok(UpdateTableOutcome::NotFound);
        };
        if revision.status_enum() != Some(DocStatus::Draft) {
            return Ok(UpdateTableOutcome::NotDraft);
        }
        let table = self
            .get_table(
                tenant_id,
                datasource_id,
                revision_id,
                schema_name,
                table_name,
            )
            .await?;
        if table.is_none() {
            Ok(UpdateTableOutcome::NotFound)
        } else {
            // A row existed and the revision was draft; the update raced another
            // state transition. Report a conflict rather than a silent success.
            Ok(UpdateTableOutcome::NotDraft)
        }
    }

    /// Publish a draft, archiving the previous published revision atomically.
    pub async fn publish(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        revision_id: &str,
        published_by: Option<&str>,
    ) -> Result<PublishOutcome, PlatformError> {
        let mut tx = self.pool.begin().await?;
        let status: Option<(String,)> = sqlx::query_as(
            "SELECT status FROM datasource_doc_revisions \
             WHERE tenant_id = $1 AND datasource_id = $2 AND id = $3 FOR UPDATE",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(revision_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((status,)) = status else {
            tx.rollback().await?;
            return Ok(PublishOutcome::NotFound);
        };
        if status != DocStatus::Draft.as_str() {
            tx.rollback().await?;
            return Ok(PublishOutcome::NotDraft);
        }

        let table_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM datasource_doc_tables WHERE revision_id = $1")
                .bind(revision_id)
                .fetch_one(&mut *tx)
                .await?;
        if table_count == 0 {
            tx.rollback().await?;
            return Ok(PublishOutcome::NoTables);
        }

        sqlx::query(
            "UPDATE datasource_doc_revisions SET status = 'archived' \
             WHERE tenant_id = $1 AND datasource_id = $2 AND status = 'published'",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE datasource_doc_revisions \
             SET status = 'published', published_at = NOW(), published_by = $4 \
             WHERE id = $1 AND tenant_id = $2 AND datasource_id = $3",
        )
        .bind(revision_id)
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(published_by)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(PublishOutcome::Published)
    }

    /// Archive a draft/failed revision. A published revision must be replaced
    /// by publishing a newer draft, not archived directly.
    pub async fn archive(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        revision_id: &str,
    ) -> Result<ArchiveOutcome, PlatformError> {
        let updated = sqlx::query(
            "UPDATE datasource_doc_revisions SET status = 'archived' \
             WHERE tenant_id = $1 AND datasource_id = $2 AND id = $3 \
               AND status IN ('draft','failed')",
        )
        .bind(tenant_id)
        .bind(datasource_id)
        .bind(revision_id)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 1 {
            return Ok(ArchiveOutcome::Archived);
        }

        let revision = self.get(tenant_id, datasource_id, revision_id).await?;
        let Some(revision) = revision else {
            return Ok(ArchiveOutcome::NotFound);
        };
        if revision.status_enum() == Some(DocStatus::Published) {
            Ok(ArchiveOutcome::Published)
        } else {
            Ok(ArchiveOutcome::NotArchiveable)
        }
    }

    /// Startup sweep: a generation whose process died can never complete.
    pub async fn fail_stale_generating(&self, older_than_secs: i64) -> Result<u64, PlatformError> {
        let result = sqlx::query(
            "UPDATE datasource_doc_revisions \
             SET status = 'failed', error = 'generation interrupted' \
             WHERE status = 'generating' \
               AND created_at < NOW() - make_interval(secs => $1)",
        )
        .bind(older_than_secs)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

#[async_trait::async_trait]
impl platform_core::DocsCatalog for DatasourceDocRepo {
    async fn published_docs(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Option<platform_core::PublishedDocs>, PlatformError> {
        let Some(published) = self.published(tenant_id, datasource_id).await? else {
            return Ok(None);
        };
        let latest = self.latest(tenant_id, datasource_id).await?;
        let stale = latest.is_some_and(|latest| {
            latest.id != published.id && latest.source_fingerprint != published.source_fingerprint
        });
        let tables = self
            .list_tables(&published.id)
            .await?
            .into_iter()
            .map(|table| platform_core::PublishedDocTable {
                schema: table.schema_name,
                table: table.table_name,
                table_type: table.table_type,
                summary: table.summary,
            })
            .collect();
        Ok(Some(platform_core::PublishedDocs {
            revision_id: published.id,
            generated_at: published.created_at,
            stale,
            overview_md: published.overview_md,
            tables,
        }))
    }

    async fn published_table_doc(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        schema: &str,
        table: &str,
    ) -> Result<Option<platform_core::PublishedTableDoc>, PlatformError> {
        let Some(published) = self.published(tenant_id, datasource_id).await? else {
            return Ok(None);
        };
        let Some(doc) = self
            .get_table(tenant_id, datasource_id, &published.id, schema, table)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(platform_core::PublishedTableDoc {
            schema: doc.schema_name,
            table: doc.table_name,
            content_md: doc.content_md,
        }))
    }
}
