//! `platform-cli audit purge` — one-off audit-retention purge (B3, §17.5).
//!
//! Reuses the same storage-layer primitives the server's scheduled loop runs
//! (`platform_storage::purge_once`), so a manual purge deletes oldest-first and
//! archives each batch *before* deleting it, identical to the cron path. The
//! `--dry-run` preview counts candidates via `count_expired` and touches
//! nothing.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::Args;
use platform_core::AuditConfig;
use platform_storage::{count_expired, purge_once, Storage};

/// Arguments for `audit purge`.
#[derive(Args)]
pub struct PurgeArgs {
    /// Purge audit rows created more than this many days ago (UTC). Must be > 0.
    #[arg(long)]
    pub older_than_days: u64,
    /// Export the purged rows to a CSV in this directory before deleting them.
    /// Omitted = delete without archiving.
    #[arg(long)]
    pub archive_dir: Option<PathBuf>,
    /// Report how many rows would be purged, changing nothing.
    #[arg(long)]
    pub dry_run: bool,
}

/// Purge expired audit rows once, or preview with `--dry-run`.
pub async fn purge(storage: &Storage, args: PurgeArgs) -> anyhow::Result<ExitCode> {
    if args.older_than_days == 0 {
        anyhow::bail!("--older-than-days must be greater than 0 (0 would purge every row)");
    }
    let audit = build_audit_config(&args);

    if args.dry_run {
        let would_delete = count_expired(&storage.audit(), &audit)
            .await
            .context("failed to count expired audit rows")?;
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "dry_run": true,
                "older_than_days": args.older_than_days,
                "would_delete": would_delete,
            }))?
        );
        return Ok(ExitCode::SUCCESS);
    }

    let report = purge_once(&storage.audit(), &audit)
        .await
        .context("audit purge failed")?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "batches": report.batches,
            "deleted": report.deleted,
            "archived_rows": report.archived_rows,
        }))?
    );
    Ok(ExitCode::SUCCESS)
}

/// Translate the CLI flags into the [`AuditConfig`] the storage layer consumes.
fn build_audit_config(args: &PurgeArgs) -> AuditConfig {
    AuditConfig {
        retention_days: args.older_than_days,
        archive_dir: args
            .archive_dir
            .as_ref()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default(),
        ..AuditConfig::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_flags_to_audit_config() {
        let args = PurgeArgs {
            older_than_days: 30,
            archive_dir: Some(PathBuf::from("/var/lib/platform/audit-archive")),
            dry_run: true,
        };
        let cfg = build_audit_config(&args);
        assert_eq!(cfg.retention_days, 30);
        assert_eq!(cfg.archive_dir, "/var/lib/platform/audit-archive");
        assert!(
            cfg.enabled,
            "a manual purge must be active regardless of config"
        );
    }

    #[test]
    fn absent_archive_dir_purges_without_archiving() {
        let args = PurgeArgs {
            older_than_days: 7,
            archive_dir: None,
            dry_run: false,
        };
        assert_eq!(build_audit_config(&args).archive_dir, "");
    }
}
