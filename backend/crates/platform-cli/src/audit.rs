//! `platform-cli audit purge` — one-off audit-retention purge (B3, §17.5;
//! BE3 per-tenant scope, `interfaces.md` §17 2026-10-17 冻结).
//!
//! Reuses the same storage-layer primitives the server's scheduled loop runs
//! (`platform_storage::purge_once` / `purge_tenant_once`), so a manual purge
//! deletes oldest-first and archives each batch *before* deleting it, identical
//! to the cron path. The `--dry-run` preview counts candidates via
//! `count_expired` / `count_expired_for_tenant` and touches nothing.
//!
//! BE3: `--tenant <id>` scopes the run to one tenant; omitting it keeps the
//! global behaviour. The CLI deliberately does **not** read the settings
//! override table — a manual run means exactly "delete every tenant's rows
//! older than `--older-than-days`", as before BE3, so the global pass runs
//! with an empty exclusion set.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::Args;
use platform_core::AuditConfig;
use platform_storage::{
    count_expired, count_expired_for_tenant, purge_once, purge_tenant_once, Storage,
};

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
    /// Restrict the purge to one tenant. Omitted = every tenant (global batch).
    #[arg(long)]
    pub tenant: Option<String>,
    /// Report how many rows would be purged, changing nothing.
    #[arg(long)]
    pub dry_run: bool,
}

/// Purge expired audit rows once — globally, or for a single tenant with
/// `--tenant` — or preview with `--dry-run`.
pub async fn purge(storage: &Storage, args: PurgeArgs) -> anyhow::Result<ExitCode> {
    if args.older_than_days == 0 {
        anyhow::bail!("--older-than-days must be greater than 0 (0 would purge every row)");
    }
    let audit = build_audit_config(&args);
    let tenant = target_tenant(&args);

    if args.dry_run {
        let would_delete = match tenant {
            Some(tenant) => count_expired_for_tenant(&storage.audit(), &audit, tenant)
                .await
                .context("failed to count expired audit rows")?,
            None => count_expired(&storage.audit(), &audit)
                .await
                .context("failed to count expired audit rows")?,
        };
        let mut out = serde_json::json!({
            "dry_run": true,
            "older_than_days": args.older_than_days,
            "would_delete": would_delete,
        });
        if let Some(tenant) = tenant {
            // The §17.5 base shape is unchanged for global runs; the tenant
            // scope is only reported when it was asked for.
            out["tenant"] = serde_json::json!(tenant);
        }
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(ExitCode::SUCCESS);
    }

    let report = match tenant {
        Some(tenant) => purge_tenant_once(&storage.audit(), &audit, tenant)
            .await
            .context("audit purge failed")?,
        None => purge_once(&storage.audit(), &audit, &[])
            .await
            .context("audit purge failed")?,
    };
    let mut out = serde_json::json!({
        "batches": report.batches,
        "deleted": report.deleted,
        "archived_rows": report.archived_rows,
    });
    if let Some(tenant) = tenant {
        out["tenant"] = serde_json::json!(tenant);
    }
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(ExitCode::SUCCESS)
}

/// Translate the CLI flags into the [`AuditConfig`] the storage layer consumes.
/// `--tenant` does not reach the config — it selects the storage entry point
/// ([`target_tenant`]), not the window or the archive directory.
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

/// The tenant a purge targets, if any (BE3). `None` = the global batch.
/// Pure flag → behaviour mapping, kept separate so it is unit-testable
/// without a database.
fn target_tenant(args: &PurgeArgs) -> Option<&str> {
    args.tenant.as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_flags_to_audit_config() {
        let args = PurgeArgs {
            older_than_days: 30,
            archive_dir: Some(PathBuf::from("/var/lib/platform/audit-archive")),
            tenant: None,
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
            tenant: None,
            dry_run: false,
        };
        assert_eq!(build_audit_config(&args).archive_dir, "");
    }

    #[test]
    fn tenant_flag_selects_the_scoped_target() {
        let global = PurgeArgs {
            older_than_days: 7,
            archive_dir: None,
            tenant: None,
            dry_run: false,
        };
        let scoped = PurgeArgs {
            older_than_days: 7,
            archive_dir: None,
            tenant: Some("acme".into()),
            dry_run: false,
        };
        assert_eq!(target_tenant(&global), None);
        assert_eq!(target_tenant(&scoped), Some("acme"));
        // The window comes from the flags in both modes; `--tenant` only
        // selects which storage entry point runs.
        assert_eq!(
            build_audit_config(&global).retention_days,
            build_audit_config(&scoped).retention_days
        );
    }
}
