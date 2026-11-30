//! Read-only data-source documentation exposed through MCP resources (§54.7).
//!
//! The content is produced by `platform-storage` and consumed by
//! `platform-mcp-server`; keeping the trait here avoids a storage dependency in
//! the MCP crate.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::PlatformError;

/// One table summary in the published documentation index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedDocTable {
    pub schema: String,
    pub table: String,
    pub table_type: Option<String>,
    pub summary: String,
}

/// The published documentation index for one data source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedDocs {
    pub revision_id: String,
    pub generated_at: DateTime<Utc>,
    /// Persisted comparison against the latest revision; not a live probe.
    pub stale: bool,
    pub overview_md: String,
    pub tables: Vec<PublishedDocTable>,
}

/// One published table document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedTableDoc {
    pub schema: String,
    pub table: String,
    pub content_md: String,
}

/// Read-only access to published documentation, scoped by tenant and source.
#[async_trait]
pub trait DocsCatalog: Send + Sync {
    async fn published_docs(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Option<PublishedDocs>, PlatformError>;

    async fn published_table_doc(
        &self,
        tenant_id: &str,
        datasource_id: &str,
        schema: &str,
        table: &str,
    ) -> Result<Option<PublishedTableDoc>, PlatformError>;
}
