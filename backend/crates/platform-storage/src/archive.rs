//! CSV archive of audit rows purged by the retention task (B3).
//!
//! The column order is frozen by `docs/interfaces.md` §17.2 and is deliberately
//! **not** shared with `platform-admin`'s export: `platform-storage` must not
//! depend on `platform-admin`. The raw `params` JSON is appended last as a text
//! column.
//!
//! One file is written per retention run: `<dir>/audit-archive-<utc>.csv`.
//! Batches are appended as they are purged; the file exists only if at least
//! one batch was archived.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use chrono::Utc;
use platform_core::PlatformError;

use crate::audit::AuditLog;

/// Frozen header (see module docs). Do not reorder — downstream tooling reads
/// by position.
pub const CSV_HEADER: [&str; 10] = [
    "id",
    "tenant_id",
    "user_id",
    "tool_name",
    "datasource_id",
    "result_rows",
    "duration_ms",
    "status",
    "created_at",
    "params",
];

/// Appends purged rows to one run's CSV file.
pub struct ArchiveWriter {
    writer: csv::Writer<BufWriter<File>>,
    path: PathBuf,
}

impl ArchiveWriter {
    /// Create `<dir>/audit-archive-<utc timestamp>.csv`, writing the header.
    /// The directory is created if missing.
    pub fn create(dir: impl AsRef<Path>) -> Result<Self, PlatformError> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir).map_err(|e| {
            PlatformError::Internal(format!("create audit archive dir `{}`: {e}", dir.display()))
        })?;
        let path = dir.join(format!(
            "audit-archive-{}.csv",
            platform_core::time::stamp(platform_core::time::timezone(), Utc::now())
        ));
        let file = File::create(&path).map_err(|e| {
            PlatformError::Internal(format!("create audit archive `{}`: {e}", path.display()))
        })?;
        let mut writer = csv::Writer::from_writer(BufWriter::new(file));
        writer.write_record(CSV_HEADER).map_err(csv_error)?;
        Ok(Self { writer, path })
    }

    /// Append one batch, flushing so a crash cannot silently drop archived rows.
    pub fn append(&mut self, rows: &[AuditLog]) -> Result<(), PlatformError> {
        for row in rows {
            self.writer
                .write_record([
                    row.id.to_string(),
                    row.tenant_id.clone(),
                    row.user_id.clone().unwrap_or_default(),
                    row.tool_name.clone(),
                    row.datasource_id.clone().unwrap_or_default(),
                    opt_to_string(row.result_rows),
                    opt_to_string(row.duration_ms),
                    row.status.clone(),
                    row.created_at.to_rfc3339(),
                    row.params
                        .as_ref()
                        .map(serde_json::Value::to_string)
                        .unwrap_or_default(),
                ])
                .map_err(csv_error)?;
        }
        self.writer
            .flush()
            .map_err(|e| PlatformError::Internal(format!("flush audit archive CSV: {e}")))
    }

    /// Path of the file being written.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn opt_to_string<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

fn csv_error(e: csv::Error) -> PlatformError {
    PlatformError::Internal(format!("write audit archive CSV: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn scratch_dir() -> PathBuf {
        std::env::temp_dir().join(format!("dsrc-archive-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn writes_header_and_row_in_frozen_order() {
        let dir = scratch_dir();
        let row = AuditLog {
            id: 7,
            tenant_id: "t1".into(),
            user_id: Some("u1".into()),
            tool_name: "execute_query".into(),
            datasource_id: Some("ds-a".into()),
            params: Some(serde_json::json!({"sql": "SELECT 1"})),
            result_rows: Some(3),
            duration_ms: Some(12),
            status: "ok".into(),
            error_reason: None,
            username: None,
            created_at: Utc.with_ymd_and_hms(2026, 10, 15, 8, 0, 0).unwrap(),
        };

        let mut writer = ArchiveWriter::create(&dir).expect("create archive");
        writer.append(&[row]).expect("append row");
        let path = writer.path().to_path_buf();
        drop(writer);

        let text = std::fs::read_to_string(&path).expect("read archive");
        let mut lines = text.lines();
        assert_eq!(lines.next().unwrap(), CSV_HEADER.join(","));
        // params (JSON with a comma) must stay a single quoted CSV field.
        let row_line = lines.next().expect("row");
        assert!(
            row_line.starts_with("7,t1,u1,execute_query,ds-a,3,12,ok,2026-10-15T08:00:00+00:00,")
        );
        assert!(row_line.contains(r#""{""sql"":""SELECT 1""}""#));

        std::fs::remove_dir_all(&dir).ok();
    }
}
