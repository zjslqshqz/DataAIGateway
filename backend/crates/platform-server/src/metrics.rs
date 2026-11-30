//! Prometheus metrics setup (BE-17 / OPS-05).
//!
//! Installs the global recorder, describes the `platform_*` metric families and
//! publishes the data-source health gauge. The MCP request counter/histogram are
//! emitted from `platform-gateway`'s `ServerHandler`.

use std::sync::Arc;
use std::time::Duration;

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use platform_core::HealthStatus;
use platform_datasource::DataSourceRegistry;

/// How often the data-source health gauge is refreshed.
pub const HEALTH_REFRESH: Duration = Duration::from_secs(15);

/// Install the Prometheus recorder and describe the metric families.
///
/// Must be called once, before any metric is emitted.
pub fn install() -> PrometheusHandle {
    let handle = PrometheusBuilder::new()
        .install_recorder()
        .expect("failed to install Prometheus recorder");

    metrics::describe_counter!(
        "platform_mcp_requests_total",
        "MCP requests handled, labelled by method, tool and outcome."
    );
    metrics::describe_histogram!(
        "platform_mcp_request_duration_seconds",
        "MCP tool call latency in seconds."
    );
    metrics::describe_gauge!(
        "platform_datasource_health",
        "1 when a data source is healthy, 0 otherwise."
    );
    metrics::describe_gauge!(
        "platform_background_leader",
        "1 when this process holds a background-writer advisory lock, 0 otherwise."
    );
    metrics::describe_counter!(
        "platform_query_rows_dropped_total",
        "Reads stopped by the row/byte budget, labelled by db_type (interfaces.md section 19.1)."
    );
    metrics::describe_counter!(
        "platform_privileged_statements_total",
        "Privileged statements by db_type, kind and outcome (interfaces.md section 20.6)."
    );
    metrics::describe_counter!(
        "platform_privileged_transactions_total",
        "Session transactions by db_type and outcome (began|committed|rolled_back|aborted|expired|rejected), interfaces.md section 20.6."
    );
    metrics::describe_counter!(
        "platform_audit_purged_total",
        "Audit rows deleted by the retention task or `platform-cli audit purge`."
    );
    metrics::describe_counter!(
        "platform_datasource_pool_reload_total",
        "Data-source pools rebuilt or removed by the 30s reconcile loop, labelled by datasource and outcome (reloaded|failed|removed)."
    );
    metrics::describe_gauge!(
        "platform_datasource_key_version",
        "Master-key version of an encrypted credential (0 = unencrypted, -1 = pool removed)."
    );
    metrics::describe_gauge!(
        "platform_build_info",
        "Constant 1; carries the build version label."
    );

    // Constant series so the exporter is never empty and the running version is observable.
    metrics::gauge!("platform_build_info", "version" => env!("CARGO_PKG_VERSION")).set(1.0);

    handle
}

/// Refresh the `platform_datasource_health` gauge once.
pub async fn publish_datasource_health(registry: &DataSourceRegistry) {
    for (id, report) in registry.health_check_all().await {
        let value = if report.status == HealthStatus::Healthy {
            1.0
        } else {
            0.0
        };
        metrics::gauge!("platform_datasource_health", "datasource" => id).set(value);
    }
}

/// Periodically publish data-source health until the task is dropped.
///
/// §48.1: probes run with bounded concurrency inside `health_check_all`, and a
/// slow pass must not trigger an immediate catch-up burst (`Delay` instead of
/// the default `Burst`) — otherwise unreachable sources would be probed almost
/// continuously.
pub async fn run_datasource_health_reporter(registry: Arc<DataSourceRegistry>) {
    let mut ticker = tokio::time::interval(HEALTH_REFRESH);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let started = std::time::Instant::now();
        let sources = registry.len();
        publish_datasource_health(&registry).await;
        tracing::debug!(
            sources,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "data source health snapshot refreshed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn health_reporter_runs_without_panicking() {
        let registry = DataSourceRegistry::new();
        publish_datasource_health(&registry).await;
    }
}
