//! Scheduled audit retention (B3).
//!
//! Deletes `audit_logs` rows older than `audit.retention_days`, optionally
//! archiving them to CSV first. `platform-server` wires this once at startup
//! (`tokio::spawn(run_retention_loop(cfg, repo))`); the loop re-reads the
//! hot-reloaded config each iteration, so a reload takes effect without a
//! restart.
//!
//! Best-effort by design: errors are logged and retried on the next tick, never
//! propagated — a retention failure must not take the platform down.
//!
//! `platform-cli audit purge` reuses [`purge_once`] (and [`count_expired`] for
//! its `--dry-run` preview) so a manual purge archives-before-delete exactly
//! like the scheduled loop.

use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use platform_core::{AuditConfig, HotReloadConfig, PlatformError};
use tracing::{info, warn};

use crate::archive::ArchiveWriter;
use crate::audit::AuditRepo;

/// Rows archived and deleted per batch.
pub const DEFAULT_BATCH_LIMIT: i64 = 1000;

/// Upper bound on the configured window, so an absurd `retention_days` cannot
/// overflow the date arithmetic (100 years is already "keep forever").
const MAX_RETENTION_DAYS: u64 = 36_500;

/// Poll interval while retention is disabled, so enabling it is picked up
/// promptly without busy-looping.
const IDLE_POLL_SECS: u64 = 5;

/// `<now> - retention_days`, in UTC. The window is clamped to
/// [`MAX_RETENTION_DAYS`] and can never panic.
pub fn retention_cutoff(now: DateTime<Utc>, retention_days: u64) -> DateTime<Utc> {
    let days = retention_days.min(MAX_RETENTION_DAYS) as i64;
    now - ChronoDuration::days(days)
}

/// Outcome of one retention pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PurgeReport {
    pub batches: usize,
    pub deleted: u64,
    pub archived_rows: u64,
}

/// Run one pass: oldest-first, archiving each batch *before* deleting it. A
/// failed archive write leaves that batch untouched and returns the error.
pub async fn purge_once(
    repo: &AuditRepo,
    audit: &AuditConfig,
) -> Result<PurgeReport, PlatformError> {
    let cutoff = retention_cutoff(Utc::now(), audit.retention_days);
    let archive_dir = audit.archive_dir.trim();

    let mut report = PurgeReport::default();
    let mut archive: Option<ArchiveWriter> = None;

    loop {
        let rows = repo.fetch_older_than(cutoff, DEFAULT_BATCH_LIMIT).await?;
        if rows.is_empty() {
            break;
        }

        if !archive_dir.is_empty() {
            if archive.is_none() {
                archive = Some(ArchiveWriter::create(archive_dir)?);
            }
            // Archive first: a crash between the two steps must not lose rows.
            archive
                .as_mut()
                .expect("archive writer was just initialised")
                .append(&rows)?;
            report.archived_rows += rows.len() as u64;
        }

        let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
        let deleted = repo.delete_ids(&ids).await?;
        report.deleted += deleted;
        report.batches += 1;
        // Emit per batch so a later failure still accounts for what was purged.
        if deleted > 0 {
            metrics::counter!("platform_audit_purged_total").increment(deleted);
        }

        if rows.len() < DEFAULT_BATCH_LIMIT as usize {
            break;
        }
    }

    Ok(report)
}

/// Rows a purge would delete right now, without deleting or archiving anything.
/// Backs `platform-cli audit purge --dry-run`.
pub async fn count_expired(repo: &AuditRepo, audit: &AuditConfig) -> Result<u64, PlatformError> {
    let cutoff = retention_cutoff(Utc::now(), audit.retention_days);
    repo.count_older_than(cutoff).await
}

/// The retention task. Reads the live config every iteration and never returns;
/// spawn it with `tokio::spawn` and let process shutdown drop it.
pub async fn run_retention_loop(cfg: HotReloadConfig, repo: AuditRepo) {
    loop {
        let audit = cfg.current().audit.clone();
        let active = audit.enabled && audit.retention_days > 0 && audit.cleanup_interval_secs > 0;

        if active {
            match purge_once(&repo, &audit).await {
                Ok(report) if report.deleted > 0 => info!(
                    batches = report.batches,
                    deleted = report.deleted,
                    archived_rows = report.archived_rows,
                    retention_days = audit.retention_days,
                    "audit retention purged expired rows"
                ),
                Ok(_) => {}
                Err(e) => warn!(error = %e, "audit retention pass failed; will retry"),
            }
        }

        let sleep_secs = if active {
            audit.cleanup_interval_secs
        } else {
            IDLE_POLL_SECS
        };
        tokio::time::sleep(Duration::from_secs(sleep_secs)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    #[test]
    fn cutoff_subtracts_whole_days() {
        let now = at(2026, 10, 15, 12);
        assert_eq!(retention_cutoff(now, 0), now);
        assert_eq!(retention_cutoff(now, 1), at(2026, 10, 14, 12));
        assert_eq!(retention_cutoff(now, 30), at(2026, 9, 15, 12));
    }

    #[test]
    fn absurd_retention_days_clamp_without_panicking() {
        let now = at(2026, 10, 15, 12);
        assert_eq!(
            retention_cutoff(now, u64::MAX),
            at(2026, 10, 15, 12) - ChronoDuration::days(36_500)
        );
    }
}
