//! Self-check endpoint and probe split (interfaces §31).
//!
//! `GET /api/v1/health` stays a **liveness** signal (the process is up), which is
//! all a constant can honestly report. Readiness needs the dependencies, so it
//! points here instead: a broken database or master key takes the pod out of the
//! Service without restarting it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use platform_admin::ApiResponse;
use platform_datasource::{CredentialCipher, DataSourceRegistry};
use platform_storage::Storage;
use secrecy::ExposeSecret;
use serde::Serialize;

/// Per-check ceiling (§31.2). A wedged dependency must not hang the probe.
const CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// Probes created and removed inside `archive_dir` by the writability check.
const PROBE_FILE: &str = ".platform-selfcheck";

/// Everything the checks need, cloned per request.
#[derive(Clone)]
pub struct CheckState {
    pub storage: Storage,
    pub cipher: Arc<CredentialCipher>,
    pub registry: Arc<DataSourceRegistry>,
    /// `audit.archive_dir`; `None` means archival is not enabled (treated as ok).
    pub archive_dir: Option<PathBuf>,
}

/// One line of the report. `name` is part of the contract (§31.2).
#[derive(Debug, Serialize)]
pub struct CheckItem {
    pub name: &'static str,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `data` of `GET /api/v1/system/check`.
#[derive(Debug, Serialize)]
pub struct CheckReport {
    pub status: &'static str,
    pub checks: Vec<CheckItem>,
}

fn pass(name: &'static str, detail: Option<String>) -> CheckItem {
    CheckItem {
        name,
        ok: true,
        detail,
    }
}

fn fail(name: &'static str, detail: &str) -> CheckItem {
    CheckItem {
        name,
        ok: false,
        detail: Some(detail.to_string()),
    }
}

/// `GET /api/v1/system/check` — 200 when every check passes, 503 otherwise (§31.1).
pub async fn system_check(State(state): State<CheckState>) -> Response {
    let checks = vec![
        database(&state).await,
        schema(&state).await,
        master_key(&state).await,
        archive_dir(&state).await,
        pools(&state),
    ];
    let degraded = checks.iter().any(|check| !check.ok);
    let report = CheckReport {
        status: if degraded { "degraded" } else { "ok" },
        checks,
    };

    let (status, code, message) = if degraded {
        (StatusCode::SERVICE_UNAVAILABLE, 503, "degraded")
    } else {
        (StatusCode::OK, 0, "ok")
    };

    (
        status,
        Json(ApiResponse {
            code,
            data: Some(report),
            message: message.to_string(),
        }),
    )
        .into_response()
}

async fn database(state: &CheckState) -> CheckItem {
    let query = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(state.storage.pool());
    match tokio::time::timeout(CHECK_TIMEOUT, query).await {
        Ok(Ok(_)) => pass("database", None),
        // Never echo the driver message: it can carry the host and, for some
        // drivers, the connection string (§31.3).
        Ok(Err(_)) => fail("database", "query failed"),
        Err(_) => fail("database", "timeout"),
    }
}

async fn schema(state: &CheckState) -> CheckItem {
    let pending = tokio::time::timeout(CHECK_TIMEOUT, state.storage.pending_migrations()).await;
    let unexpected = tokio::time::timeout(CHECK_TIMEOUT, state.storage.unexpected_applied()).await;

    match (pending, unexpected) {
        (Ok(Ok(pending)), Ok(Ok(unexpected))) => {
            let detail = format!("pending={} unexpected={}", pending.len(), unexpected.len());
            if pending.is_empty() && unexpected.is_empty() {
                pass("schema", Some(detail))
            } else {
                // Either the database is behind (pending) or ahead of this
                // build (unexpected, §19.2) — both mean "not ready to serve".
                fail("schema", &detail)
            }
        }
        (Err(_), _) | (_, Err(_)) => fail("schema", "timeout"),
        _ => fail("schema", "migration state unreadable"),
    }
}

async fn master_key(state: &CheckState) -> CheckItem {
    let cipher = state.cipher.clone();
    let roundtrip = tokio::task::spawn_blocking(move || {
        const PROBE: &str = "self-check-probe";
        let reference = cipher.encrypt("__self_check__", PROBE)?;
        let plain = cipher.decrypt("__self_check__", &reference)?;
        Ok::<bool, platform_core::PlatformError>(plain.expose_secret() == PROBE)
    });

    match tokio::time::timeout(CHECK_TIMEOUT, roundtrip).await {
        Ok(Ok(Ok(true))) => pass("master_key", None),
        Ok(Ok(Ok(false))) => fail("master_key", "round-trip mismatch"),
        Ok(Ok(Err(_))) => fail("master_key", "cipher unavailable"),
        Ok(Err(_)) => fail("master_key", "check aborted"),
        Err(_) => fail("master_key", "timeout"),
    }
}

async fn archive_dir(state: &CheckState) -> CheckItem {
    let Some(dir) = state.archive_dir.clone() else {
        return pass("archive_dir", Some("not configured".to_string()));
    };
    let probe = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(PROBE_FILE);
        std::fs::write(&path, b"ok")?;
        std::fs::remove_file(&path)?;
        Ok::<(), std::io::Error>(())
    });

    match tokio::time::timeout(CHECK_TIMEOUT, probe).await {
        Ok(Ok(Ok(()))) => pass("archive_dir", None),
        // The path itself is not disclosed: this endpoint is unauthenticated.
        Ok(Ok(Err(_))) => fail("archive_dir", "directory is not writable"),
        Ok(Err(_)) => fail("archive_dir", "check aborted"),
        Err(_) => fail("archive_dir", "timeout"),
    }
}

fn pools(state: &CheckState) -> CheckItem {
    // Informational only: an unreachable upstream database is a data-source
    // health problem, not a reason to drop this instance out of the Service.
    pass("pools", Some(state.registry.len().to_string()))
}
