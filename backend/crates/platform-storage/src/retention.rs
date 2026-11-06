//! Scheduled audit retention (B3) with per-tenant overrides (BE3,
//! `interfaces.md` §17, 2026-10-17 冻结).
//!
//! Deletes `audit_logs` rows older than the retention window, optionally
//! archiving them to CSV first. `platform-server` wires this once at startup
//! (`tokio::spawn(run_retention_loop(cfg, repo, settings))`); the loop
//! re-reads the hot-reloaded config each iteration, so a reload takes effect
//! without a restart.
//!
//! Best-effort by design: errors are logged and retried on the next tick, never
//! propagated — a retention failure must not take the platform down.
//!
//! BE3 adds a per-tenant layer on top of the global window:
//! * a settings key `audit.retention_days.<tenant_id>` overrides that
//!   tenant's window (read priority: override → global → `0` = keep forever);
//! * each tick first purges every overridden tenant with its own window
//!   ([`purge_tenant_once`]), then runs one global pass that **excludes**
//!   exactly those tenants ([`purge_once`]) — so a shorter global window can
//!   never delete rows a longer per-tenant override still protects;
//! * the order is fixed (per-tenant first, global second), the two passes are
//!   complementary, and either one failing only logs a `warn!`.
//!
//! `platform-cli audit purge` reuses [`purge_once`] / [`purge_tenant_once`]
//! (and [`count_expired`] / [`count_expired_for_tenant`] for its
//! `--dry-run` preview) so a manual purge archives-before-delete exactly like
//! the scheduled loop.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use platform_core::{AuditConfig, HotReloadConfig, Leadership, PlatformError};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::archive::ArchiveWriter;
use crate::audit::AuditRepo;
use crate::settings::{SettingsRepo, RETENTION_OVERRIDE_PREFIX};

/// Rows archived and deleted per batch.
pub const DEFAULT_BATCH_LIMIT: i64 = 1000;

/// Upper bound on the configured window, so an absurd `retention_days` cannot
/// overflow the date arithmetic (100 years is already "keep forever").
const MAX_RETENTION_DAYS: u64 = 36_500;

/// Poll interval while retention is disabled, so enabling it is picked up
/// promptly without busy-looping.
const IDLE_POLL_SECS: u64 = 5;

/// Metric `tenant` label for the platform-wide pass, mirroring the rate
/// limiter's `__global__` bucket (`interfaces.md` §17.5, BE3). Per-tenant
/// passes label the counter with the tenant id itself.
pub const GLOBAL_TENANT_LABEL: &str = "__global__";

/// `<now> - retention_days`, in UTC. The window is clamped to
/// [`MAX_RETENTION_DAYS`] and can never panic.
pub fn retention_cutoff(now: DateTime<Utc>, retention_days: u64) -> DateTime<Utc> {
    let days = retention_days.min(MAX_RETENTION_DAYS) as i64;
    if days == 0 {
        // 0 = keep forever; callers never purge, but keep the identity explicit.
        return now;
    }
    // §39.2: N local days before today's local midnight, not a rolling instant.
    let tz = platform_core::time::timezone();
    platform_core::time::start_of_day(tz, platform_core::time::local_date(tz, now))
        - ChronoDuration::days(days)
}

/// Outcome of one retention pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PurgeReport {
    pub batches: usize,
    pub deleted: u64,
    pub archived_rows: u64,
}

/// The global audit config with one field overridden: the retention window
/// (BE3, `interfaces.md` §17.1). `enabled`, `cleanup_interval_secs` and
/// `archive_dir` always stay global — only the window is per-tenant.
pub fn with_retention_days(global: &AuditConfig, retention_days: u64) -> AuditConfig {
    AuditConfig {
        retention_days,
        ..global.clone()
    }
}

/// Parse a settings value as a retention window (whole days). Only a
/// non-negative JSON integer qualifies; strings, floats, negatives, `null`
/// and objects are `None` so the caller can `warn!` and skip that tenant
/// instead of guessing.
pub fn parse_retention_days(value: &Value) -> Option<u64> {
    value.as_u64()
}

/// Which rows one purge pass targets (BE3).
enum PurgeScope<'a> {
    /// The global pass: every tenant except the ones with their own override.
    Global { excluded: &'a [String] },
    /// A single tenant's own window.
    Tenant(&'a str),
}

impl PurgeScope<'_> {
    /// Metric label for this pass (`interfaces.md` §17.5): the tenant id, or
    /// [`GLOBAL_TENANT_LABEL`] for the platform-wide batch.
    fn metric_tenant(&self) -> &str {
        match self {
            PurgeScope::Global { .. } => GLOBAL_TENANT_LABEL,
            PurgeScope::Tenant(tenant) => tenant,
        }
    }
}

/// Shared batch loop behind [`purge_once`] / [`purge_tenant_once`]:
/// oldest-first, archiving each batch *before* deleting it, until a batch
/// comes back short or empty. A failed archive write leaves that batch
/// untouched and returns the error.
async fn purge_pass(
    repo: &AuditRepo,
    audit: &AuditConfig,
    scope: PurgeScope<'_>,
) -> Result<PurgeReport, PlatformError> {
    let cutoff = retention_cutoff(Utc::now(), audit.retention_days);
    let archive_dir = audit.archive_dir.trim();

    let mut report = PurgeReport::default();
    let mut archive: Option<ArchiveWriter> = None;

    loop {
        let rows = match scope {
            PurgeScope::Global { excluded } => {
                repo.fetch_older_than_excluding(cutoff, DEFAULT_BATCH_LIMIT, excluded)
                    .await?
            }
            PurgeScope::Tenant(tenant) => {
                repo.fetch_older_than_for_tenant(cutoff, DEFAULT_BATCH_LIMIT, tenant)
                    .await?
            }
        };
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
        // Emit per batch so a later failure still accounts for what was
        // purged. The label value must be owned (metrics labels are
        // `Cow<'static, str>`), hence the `to_owned`.
        if deleted > 0 {
            metrics::counter!("platform_audit_purged_total", "tenant" => scope.metric_tenant().to_owned())
                .increment(deleted);
        }

        if rows.len() < DEFAULT_BATCH_LIMIT as usize {
            break;
        }
    }

    Ok(report)
}

/// Run one **global** pass (BE3): oldest-first, archiving each batch *before*
/// deleting it. Tenants listed in `excluded_tenants` are skipped so their
/// rows survive for their own per-tenant window; an **empty** list purges
/// every tenant (identical to the pre-BE3 behaviour).
///
/// Signature note: the frozen `interfaces.md` §17.3 sketch shows this as
/// `purge_once(repo, audit)`. The exclusion set is a mechanical refinement —
/// the global batch must know which tenants carry their own override — and is
/// passed as a third parameter instead of hiding a settings lookup inside the
/// storage query.
pub async fn purge_once(
    repo: &AuditRepo,
    audit: &AuditConfig,
    excluded_tenants: &[String],
) -> Result<PurgeReport, PlatformError> {
    purge_pass(
        repo,
        audit,
        PurgeScope::Global {
            excluded: excluded_tenants,
        },
    )
    .await
}

/// Run one pass for a **single tenant** (BE3, `interfaces.md` §17.3): same
/// batch/archive/delete semantics as [`purge_once`], restricted to
/// `tenant_id`.
///
/// `audit` must carry that tenant's *effective* window (see
/// [`with_retention_days`]) and it must be `> 0` — a `0` window would make
/// the cutoff "now" and purge the tenant's entire history.
pub async fn purge_tenant_once(
    repo: &AuditRepo,
    audit: &AuditConfig,
    tenant_id: &str,
) -> Result<PurgeReport, PlatformError> {
    purge_pass(repo, audit, PurgeScope::Tenant(tenant_id)).await
}

/// Rows a purge would delete right now, without deleting or archiving anything.
/// Backs `platform-cli audit purge --dry-run`.
pub async fn count_expired(repo: &AuditRepo, audit: &AuditConfig) -> Result<u64, PlatformError> {
    let cutoff = retention_cutoff(Utc::now(), audit.retention_days);
    repo.count_older_than(cutoff).await
}

/// Rows one tenant's purge would delete right now, without deleting or
/// archiving anything. Backs `platform-cli audit purge --tenant --dry-run`
/// (BE3).
pub async fn count_expired_for_tenant(
    repo: &AuditRepo,
    audit: &AuditConfig,
    tenant_id: &str,
) -> Result<u64, PlatformError> {
    let cutoff = retention_cutoff(Utc::now(), audit.retention_days);
    repo.count_older_than_for_tenant(cutoff, tenant_id).await
}

/// Purge every tenant that carries an `audit.retention_days.<tenant>`
/// override, each with its own window (BE3, `interfaces.md` §17.3).
///
/// Returns the tenants that were overridden (the exclusion set for the global
/// pass). Every step is best-effort: a failed listing yields an empty set, and
/// a failed or nonsensical override for one tenant is skipped with a `warn!`
/// without affecting the others.
async fn purge_overridden_tenants(
    settings: &SettingsRepo,
    repo: &AuditRepo,
    audit: &AuditConfig,
) -> Vec<String> {
    let overrides = match settings.tenants_with_retention_override().await {
        Ok(tenants) => tenants,
        Err(e) => {
            warn!(
                error = %e,
                "could not list audit retention overrides; running the global pass only"
            );
            return Vec::new();
        }
    };

    for tenant in &overrides {
        let key = format!("{RETENTION_OVERRIDE_PREFIX}{tenant}");
        let days = match settings.get(tenant, &key).await {
            Ok(Some(value)) => match parse_retention_days(&value) {
                Some(days) => days,
                None => {
                    warn!(
                        tenant = %tenant,
                        key,
                        value = ?value,
                        "audit retention override is not a whole number of days; skipping tenant"
                    );
                    continue;
                }
            },
            Ok(None) => {
                // Raced with a settings delete between listing and reading.
                debug!(tenant = %tenant, key, "audit retention override disappeared; skipping tenant");
                continue;
            }
            Err(e) => {
                warn!(tenant = %tenant, error = %e, "could not read audit retention override; skipping tenant");
                continue;
            }
        };

        if days == 0 {
            // 0 = keep forever for this tenant, same as the global default.
            debug!(tenant = %tenant, "audit retention override is 0 (keep forever); skipping tenant");
            continue;
        }

        let scoped = with_retention_days(audit, days);
        match purge_tenant_once(repo, &scoped, tenant).await {
            Ok(report) if report.deleted > 0 => info!(
                tenant = %tenant,
                batches = report.batches,
                deleted = report.deleted,
                archived_rows = report.archived_rows,
                retention_days = days,
                "audit retention purged expired rows for tenant"
            ),
            Ok(_) => {}
            Err(e) => warn!(
                tenant = %tenant,
                error = %e,
                "audit retention pass for tenant failed; will retry"
            ),
        }
    }

    overrides
}

/// The retention task (BE3). Reads the live config every iteration and never
/// returns; spawn it with `tokio::spawn` and let process shutdown drop it.
///
/// Per tick: (1) purge every overridden tenant with its own window, then
/// (2) run the global pass excluding exactly those tenants. The task runs
/// whenever `audit.enabled` and `cleanup_interval_secs > 0`; the global pass
/// additionally needs `retention_days > 0` (per-tenant windows come from the
/// overrides themselves). Order is fixed and any single failure is only
/// logged — best-effort, never propagated.
pub async fn run_retention_loop(
    cfg: HotReloadConfig,
    repo: AuditRepo,
    settings: SettingsRepo,
    leader: Arc<dyn Leadership>,
) {
    loop {
        let audit = cfg.current().audit.clone();
        // 单一写者（dev-plan-v5 §4.2）：非 leader 与「未启用」等价——本轮不清理，
        // 只按空闲周期睡一觉。多副本下否则会并发 purge 同一批行。
        let task_alive = audit.enabled && audit.cleanup_interval_secs > 0 && leader.is_leader();

        if task_alive {
            let overrides = purge_overridden_tenants(&settings, &repo, &audit).await;

            if audit.retention_days > 0 {
                match purge_once(&repo, &audit, &overrides).await {
                    Ok(report) if report.deleted > 0 => info!(
                        batches = report.batches,
                        deleted = report.deleted,
                        archived_rows = report.archived_rows,
                        retention_days = audit.retention_days,
                        excluded_tenants = overrides.len(),
                        "audit retention purged expired rows"
                    ),
                    Ok(_) => {}
                    Err(e) => warn!(error = %e, "audit retention global pass failed; will retry"),
                }
            }
        }

        let sleep_secs = if task_alive {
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
        // §39.2: cutoff is local midnight, so the time-of-day is dropped.
        assert_eq!(retention_cutoff(now, 1), at(2026, 10, 14, 0));
        assert_eq!(retention_cutoff(now, 30), at(2026, 9, 15, 0));
    }

    #[test]
    fn absurd_retention_days_clamp_without_panicking() {
        let now = at(2026, 10, 15, 12);
        assert_eq!(
            retention_cutoff(now, u64::MAX),
            at(2026, 10, 15, 0) - ChronoDuration::days(36_500)
        );
    }

    #[test]
    fn with_retention_days_overrides_only_the_window() {
        let global = AuditConfig {
            enabled: false,
            retention_days: 30,
            cleanup_interval_secs: 7_200,
            archive_dir: "/var/archive".into(),
        };
        let scoped = with_retention_days(&global, 90);
        assert_eq!(scoped.retention_days, 90);
        // Everything else stays global — only the window is per-tenant.
        assert!(!scoped.enabled);
        assert_eq!(scoped.cleanup_interval_secs, 7_200);
        assert_eq!(scoped.archive_dir, "/var/archive");
        // The input config is untouched.
        assert_eq!(global.retention_days, 30);
    }

    #[test]
    fn parse_retention_days_accepts_only_non_negative_integers() {
        assert_eq!(parse_retention_days(&serde_json::json!(7)), Some(7));
        assert_eq!(parse_retention_days(&serde_json::json!(0)), Some(0));
        assert_eq!(
            parse_retention_days(&serde_json::json!(u64::MAX)),
            Some(u64::MAX)
        );
        assert_eq!(parse_retention_days(&serde_json::json!("7")), None);
        assert_eq!(parse_retention_days(&serde_json::json!(7.5)), None);
        assert_eq!(parse_retention_days(&serde_json::json!(-1)), None);
        assert_eq!(parse_retention_days(&serde_json::json!(null)), None);
        assert_eq!(parse_retention_days(&serde_json::json!({"days": 7})), None);
    }

    #[test]
    fn scope_metric_labels_distinguish_global_and_tenant_passes() {
        let empty: Vec<String> = Vec::new();
        assert_eq!(
            PurgeScope::Global { excluded: &empty }.metric_tenant(),
            "__global__"
        );
        assert_eq!(PurgeScope::Tenant("acme").metric_tenant(), "acme");
    }
}
