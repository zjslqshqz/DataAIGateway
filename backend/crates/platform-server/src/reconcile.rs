//! Data-source connection-pool reconciliation (M8 / BE5).
//!
//! Contract: `docs/interfaces.md §9.5.1` (frozen 2026-10-27). Every 30 seconds
//! the server compares the **enabled** data sources of **all tenants** with the
//! live registry. Newly enabled sources and sources whose connection inputs
//! changed are re-resolved and rebuilt; deleted or disabled sources are removed.
//! This is what makes `platform-cli credential reencrypt` take effect without a
//! restart.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use platform_admin::spec::spec_from_record;
use platform_datasource::{fingerprint, needs_reload, CredentialResolver, DataSourceRegistry};
use platform_storage::Storage;
use tracing::{info, warn};

/// Fixed reconcile cadence (no YAML knob, by design).
pub const RECONCILE_INTERVAL: Duration = Duration::from_secs(30);

/// Upper bound on opening one pool, so a single unreachable source cannot
/// stall the rest of the pass.
pub const POOL_OPEN_TIMEOUT: Duration = Duration::from_secs(30);

/// Outcome of one reconcile pass. `reloaded` counts both newly registered and
/// rebuilt pools (the metric has no separate `added` outcome).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileReport {
    pub reloaded: usize,
    pub failed: usize,
    pub removed: usize,
    pub unchanged: usize,
}

/// Reconcile the registry with the persisted enabled data sources.
///
/// Never returns an error: a failure to list sources aborts the pass (and
/// deliberately skips removal, so a database blip cannot wipe every pool);
/// per-source failures are logged and the pass continues.
pub async fn reconcile_datasources(
    storage: &Storage,
    registry: &DataSourceRegistry,
    resolver: &dyn CredentialResolver,
    statement_timeout_secs: u64,
    open_timeout: Duration,
) -> ReconcileReport {
    let mut report = ReconcileReport::default();
    // §46.6 开关在每轮读取一次：改环境变量需重启进程，避免运行中悄悄放行。
    let options = platform_datasource::RegistryOptions::from_env();

    let records = match storage.datasources().list_all_enabled().await {
        Ok(records) => records,
        Err(e) => {
            warn!(error = %e, "data source reconcile skipped: could not list enabled sources");
            return report;
        }
    };

    let desired: HashSet<&str> = records.iter().map(|record| record.id.as_str()).collect();

    for record in &records {
        let spec = match spec_from_record(record, statement_timeout_secs) {
            Ok(spec) => spec,
            Err(e) => {
                warn!(
                    id = %record.id,
                    error = %e,
                    "invalid credential reference; data source skipped"
                );
                report.failed += 1;
                pool_reload_metric(&record.id, "failed");
                continue;
            }
        };

        let desired_fingerprint = fingerprint(&spec, record.key_version);
        let rebuild = match registry.get(&record.id) {
            Some(existing) => needs_reload(&existing, &desired_fingerprint),
            None => true,
        };
        if !rebuild {
            report.unchanged += 1;
            continue;
        }

        let opened = tokio::time::timeout(
            open_timeout,
            registry.register_from_spec_with_fingerprint(
                &spec,
                resolver,
                desired_fingerprint,
                record.key_version,
                &options,
            ),
        )
        .await;

        match opened {
            Ok(Ok(handle)) => {
                report.reloaded += 1;
                pool_reload_metric(&record.id, "reloaded");
                set_key_version_metric(&record.id, handle.key_version());
                info!(
                    id = %record.id,
                    tenant = %record.tenant_id,
                    key_version = ?handle.key_version(),
                    "data source pool rebuilt"
                );
            }
            Ok(Err(e)) => {
                warn!(id = %record.id, error = %e, "data source pool rebuild failed");
                report.failed += 1;
                pool_reload_metric(&record.id, "failed");
            }
            Err(_) => {
                warn!(
                    id = %record.id,
                    timeout_secs = open_timeout.as_secs(),
                    "data source pool rebuild timed out"
                );
                report.failed += 1;
                pool_reload_metric(&record.id, "failed");
            }
        }
    }

    // Anything still registered but no longer enabled/deleted is dropped.
    for id in registry.ids() {
        if desired.contains(id.as_str()) {
            continue;
        }
        if registry.remove(&id).is_some() {
            report.removed += 1;
            pool_reload_metric(&id, "removed");
            metrics::gauge!("platform_datasource_key_version", "datasource" => id.clone())
                .set(-1.0);
            info!(id = %id, "data source pool removed (deleted or disabled)");
        }
    }

    if report.reloaded > 0 || report.failed > 0 || report.removed > 0 {
        info!(
            reloaded = report.reloaded,
            failed = report.failed,
            removed = report.removed,
            unchanged = report.unchanged,
            "data source reconcile finished"
        );
    }

    report
}

/// Reconcile forever on a fixed 30s cadence. The first tick is one interval
/// after startup because the caller reconciles synchronously before spawning.
///
/// **Runs on every replica** (`interfaces.md §34.2`): the registry it maintains is
/// process-local. Gating this on the worker lock left standbys with the registry
/// captured at startup — a standby that took over would miss every data source
/// added since it booted.
pub async fn run_reconcile_loop(
    storage: Storage,
    registry: Arc<DataSourceRegistry>,
    resolver: Arc<dyn CredentialResolver>,
    statement_timeout_secs: u64,
) {
    let mut ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + RECONCILE_INTERVAL,
        RECONCILE_INTERVAL,
    );
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        ticker.tick().await;
        reconcile_datasources(
            &storage,
            registry.as_ref(),
            resolver.as_ref(),
            statement_timeout_secs,
            POOL_OPEN_TIMEOUT,
        )
        .await;
    }
}

fn pool_reload_metric(datasource: &str, outcome: &'static str) {
    metrics::counter!(
        "platform_datasource_pool_reload_total",
        "datasource" => datasource.to_string(),
        "outcome" => outcome
    )
    .increment(1);
}

/// `0` means the credential is not encrypted (env/vault/k8s); `-1` on removal.
fn set_key_version_metric(datasource: &str, key_version: Option<i32>) {
    metrics::gauge!("platform_datasource_key_version", "datasource" => datasource.to_string())
        .set(key_version.map(f64::from).unwrap_or(0.0));
}
