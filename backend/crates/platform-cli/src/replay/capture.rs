//! `replay capture`: turn real audited calls into a fixture (E1b, interfaces §28.8).
//!
//! Candidates come from `audit_logs`; each one is replayed once against the live
//! platform to record the full expectation set. A call that cannot be replayed
//! degrades to `audit-only` (status + row count from the audit row) instead of
//! aborting the whole capture.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;

use chrono::{DateTime, Duration, Utc};
use clap::Args;
use platform_storage::{AuditQuery, Storage};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::replay::fixture::{
    classify_tool, Case, DatasetsFile, Expectations, Fixture, Mode, ToolKind,
};
use crate::replay::run::{Observed, Session};
use crate::replay::{ReplayError, EXIT_ENV};

#[derive(Args)]
pub struct CaptureArgs {
    /// Fixture file to write (must not exist unless --force).
    #[arg(long)]
    pub out: PathBuf,
    /// Registered data-source alias the audit rows must belong to.
    #[arg(long)]
    pub datasource: String,
    /// Tenant whose audit log is read.
    #[arg(long, default_value = "default")]
    pub tenant: String,
    /// Time window, e.g. `30m`, `24h`, `7d`.
    #[arg(long, default_value = "24h")]
    pub since: String,
    /// Maximum number of cases written (1..=200).
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
    /// Role recorded in the fixture; defaults to the logged-in role.
    #[arg(long)]
    pub role: Option<String>,
    /// Dataset registry; defaults to `datasets.json` next to `--out`.
    #[arg(long)]
    pub datasets: Option<PathBuf>,
    /// Base URL of the running platform.
    #[arg(long, default_value = "http://127.0.0.1:3000")]
    pub base_url: String,
    /// Do not replay: build `audit-only` cases straight from the audit rows.
    #[arg(long)]
    pub audit_only: bool,
    /// Overwrite an existing fixture.
    #[arg(long)]
    pub force: bool,
}

/// Widest `--limit` accepted (§28.8).
pub const MAX_LIMIT: usize = 200;

/// One audit row reduced to what a fixture needs.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub tool: String,
    pub params: Value,
    pub status: String,
    pub result_rows: Option<u32>,
    pub created_at: DateTime<Utc>,
}

/// Result of filtering + de-duplicating the audit rows.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    /// Ascending by `created_at`, so the fixture is stable and diffable.
    pub cases: Vec<Candidate>,
    /// `execute_statement` rows: never replayed.
    pub unsafe_skipped: usize,
    /// Catalog tools (`list_tables` …): not tabular, out of scope for E1a/E1b.
    pub non_tabular_skipped: usize,
}

/// Parse `30m` / `24h` / `7d` into a duration. Rejects everything else.
pub fn parse_since(raw: &str) -> Result<Duration, ReplayError> {
    let trimmed = raw.trim();
    let (digits, unit) = trimmed.split_at(trimmed.len().saturating_sub(1));
    let value: i64 = digits
        .parse()
        .map_err(|_| ReplayError::Usage(format!("invalid --since `{raw}` (use 30m / 24h / 7d)")))?;
    if value <= 0 {
        return Err(ReplayError::Usage(format!(
            "--since `{raw}` must be positive"
        )));
    }
    match unit {
        "m" => Ok(Duration::minutes(value)),
        "h" => Ok(Duration::hours(value)),
        "d" => Ok(Duration::days(value)),
        _ => Err(ReplayError::Usage(format!(
            "invalid --since `{raw}` (unit must be m / h / d)"
        ))),
    }
}

/// `execute_query` with an explicit `ORDER BY` has a stable first row; anything
/// else (including `sample_data`) does not (§28.8).
pub fn derive_stable_order(tool: &str, params: &Value) -> bool {
    if !tool.ends_with("_execute_query") {
        return false;
    }
    params
        .get("sql")
        .and_then(Value::as_str)
        .map(|sql| sql.to_ascii_lowercase().contains("order by"))
        .unwrap_or(false)
}

/// Keep replayable rows, drop duplicates (newest wins), stop at `limit`.
/// `rows` must arrive newest-first, as `AuditQuery` returns them.
pub fn select(rows: Vec<Candidate>, alias: &str, limit: usize) -> Selection {
    let mut selection = Selection::default();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for row in rows {
        match classify_tool(&row.tool, alias) {
            Ok(ToolKind::Unsafe) => {
                selection.unsafe_skipped += 1;
                continue;
            }
            Ok(ToolKind::ReadOnly) => {}
            Err(_) => {
                selection.non_tabular_skipped += 1;
                continue;
            }
        }
        let key = (row.tool.clone(), row.params.to_string());
        if !seen.insert(key) {
            continue;
        }
        selection.cases.push(row);
        if selection.cases.len() >= limit {
            break;
        }
    }
    selection.cases.reverse();
    selection
}

/// A `captured` case: every dimension comes from the replay we just ran.
pub fn captured_case(
    alias: &str,
    candidate: &Candidate,
    observed: &Observed,
    stable_order: bool,
) -> Case {
    Case {
        id: case_id(alias, candidate),
        tool: candidate.tool.clone(),
        datasource: alias.to_string(),
        params: candidate.params.clone(),
        expectations: Expectations {
            mode: Mode::Captured,
            status: observed.status.to_string(),
            error_code: Some(observed.code),
            columns: Some(observed.columns.clone()),
            row_count: observed.row_count,
            first_row_hash: observed.first_row_hash.clone(),
            stable_order,
        },
    }
}

/// Fallback case (§28.8): the audit row only carries status + row count.
pub fn audit_only_case(alias: &str, candidate: &Candidate) -> Case {
    Case {
        id: case_id(alias, candidate),
        tool: candidate.tool.clone(),
        datasource: alias.to_string(),
        params: candidate.params.clone(),
        expectations: Expectations {
            mode: Mode::AuditOnly,
            status: candidate.status.clone(),
            error_code: None,
            columns: None,
            row_count: candidate.result_rows.map(u64::from),
            first_row_hash: None,
            stable_order: false,
        },
    }
}

/// Stable, human-readable case id: bare tool name + short hash of the parameters.
fn case_id(alias: &str, candidate: &Candidate) -> String {
    let prefix = format!("{alias}_");
    let base = candidate
        .tool
        .strip_prefix(&prefix)
        .unwrap_or(candidate.tool.as_str());
    let digest = Sha256::digest(candidate.params.to_string().as_bytes());
    let hex: String = digest.iter().take(3).map(|b| format!("{b:02x}")).collect();
    format!("{base}-{hex}")
}

/// Find the dataset entry that whitelists `alias` (§28.8). An unregistered alias
/// is an environment error, so nothing reads the audit log for it.
pub fn resolve_dataset<'a>(
    registry: &'a DatasetsFile,
    alias: &str,
) -> Result<&'a crate::replay::fixture::DatasetEntry, ReplayError> {
    registry
        .datasets
        .iter()
        .find(|entry| entry.datasources.iter().any(|known| known == alias))
        .ok_or_else(|| {
            ReplayError::Env(format!(
                "datasource `{alias}` is not registered in datasets.json; refusing to capture"
            ))
        })
}

/// Entry point: map every failure to exit code 2 (§28.8), like `replay run`.
pub async fn capture(storage: &Storage, args: CaptureArgs) -> anyhow::Result<ExitCode> {
    match run_capture(storage, &args).await {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(err) => {
            eprintln!("{err}");
            Ok(ExitCode::from(EXIT_ENV))
        }
    }
}

async fn run_capture(storage: &Storage, args: &CaptureArgs) -> Result<(), ReplayError> {
    if args.limit == 0 || args.limit > MAX_LIMIT {
        return Err(ReplayError::Usage(format!(
            "--limit must be between 1 and {MAX_LIMIT}"
        )));
    }
    if args.out.exists() && !args.force {
        return Err(ReplayError::Usage(format!(
            "`{}` already exists; pass --force to overwrite",
            args.out.display()
        )));
    }
    let since = parse_since(&args.since)?;

    // The whitelist is checked *before* the audit query: an unregistered alias
    // must not even read the log (28.8).
    let registry_path = args.datasets.clone().unwrap_or_else(|| {
        args.out
            .parent()
            .map(|dir| dir.join("datasets.json"))
            .unwrap_or_else(|| PathBuf::from("datasets.json"))
    });
    let registry = DatasetsFile::load(&registry_path)?;
    let dataset = resolve_dataset(&registry, &args.datasource).map_err(|err| match err {
        ReplayError::Env(message) => ReplayError::Env(format!(
            "{message} (registry: `{}`)",
            registry_path.display()
        )),
        other => other,
    })?;
    if dataset.generator != "sqlite" {
        return Err(ReplayError::Env(format!(
            "dataset `{}` uses unsupported generator `{}`",
            dataset.id, dataset.generator
        )));
    }
    if let Some(role) = &args.role {
        if !dataset.roles.iter().any(|allowed| allowed == role) {
            return Err(ReplayError::Usage(format!(
                "role `{role}` is not allowed for dataset `{}` (allowed: {})",
                dataset.id,
                dataset.roles.join(", ")
            )));
        }
    }

    let mut query = AuditQuery::for_tenant(&args.tenant);
    query.datasource_id = Some(args.datasource.clone());
    query.from = Some(Utc::now() - since);
    // Over-fetch: de-duplication and tool filtering happen below.
    query.limit = i64::try_from(args.limit.saturating_mul(5).clamp(20, 500)).unwrap_or(500);
    let page = storage
        .audit()
        .query(&query)
        .await
        .map_err(|err| ReplayError::Env(format!("audit query failed: {err}")))?;

    let prefix = format!("{}_", args.datasource);
    let rows: Vec<Candidate> = page
        .items
        .into_iter()
        .filter(|log| log.tool_name.starts_with(&prefix))
        .map(|log| Candidate {
            tool: log.tool_name,
            params: log.params.unwrap_or_else(|| json!({})),
            status: log.status,
            result_rows: log.result_rows.and_then(|n| u32::try_from(n).ok()),
            created_at: log.created_at,
        })
        .collect();

    let selection = select(rows, &args.datasource, args.limit);
    if selection.cases.is_empty() {
        return Err(ReplayError::Env(format!(
            "no replayable calls for `{}` in the last {} (unsafe: {}, non-tabular: {})",
            args.datasource, args.since, selection.unsafe_skipped, selection.non_tabular_skipped
        )));
    }

    let mut replayed = 0usize;
    let mut fell_back = 0usize;
    let (role, cases): (String, Vec<Case>) = if args.audit_only {
        let role = args.role.clone().ok_or_else(|| {
            ReplayError::Usage("--role is required together with --audit-only".into())
        })?;
        let cases = selection
            .cases
            .iter()
            .map(|candidate| audit_only_case(&args.datasource, candidate))
            .collect::<Vec<_>>();
        (role, cases)
    } else {
        let session = Session::login(&args.base_url).await?;
        let role = args.role.clone().unwrap_or_else(|| session.role.clone());
        if role != session.role {
            return Err(ReplayError::Env(format!(
                "logged in as `{}` but --role is `{role}`",
                session.role
            )));
        }
        let mut cases = Vec::with_capacity(selection.cases.len());
        for candidate in &selection.cases {
            let stable = derive_stable_order(&candidate.tool, &candidate.params);
            match session.call_tool(&candidate.tool, &candidate.params).await {
                Ok((status, envelope)) => {
                    let observed = Observed::from_envelope(status, &envelope, stable);
                    cases.push(captured_case(
                        &args.datasource,
                        candidate,
                        &observed,
                        stable,
                    ));
                    replayed += 1;
                }
                Err(err) => {
                    eprintln!(
                        "warn: `{}` could not be replayed ({err}); recording it as audit-only",
                        candidate.tool
                    );
                    cases.push(audit_only_case(&args.datasource, candidate));
                    fell_back += 1;
                }
            }
        }
        (role, cases)
    };

    let fixture = Fixture {
        version: 1,
        dataset: dataset.id.clone(),
        tenant: args.tenant.clone(),
        role,
        cases,
    };
    if let Some(parent) = args.out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                ReplayError::Env(format!("failed to create `{}`: {err}", parent.display()))
            })?;
        }
    }
    let mut rendered = serde_json::to_string_pretty(&fixture)
        .map_err(|err| ReplayError::Env(format!("failed to serialise the fixture: {err}")))?;
    rendered.push('\n');
    std::fs::write(&args.out, rendered).map_err(|err| {
        ReplayError::Env(format!("failed to write `{}`: {err}", args.out.display()))
    })?;

    println!(
        "captured {} case(s) into {} ({} replayed, {} audit-only)",
        fixture.cases.len(),
        args.out.display(),
        replayed,
        fell_back
    );
    if selection.unsafe_skipped > 0 || selection.non_tabular_skipped > 0 {
        println!(
            "skipped: {} unsafe, {} non-tabular",
            selection.unsafe_skipped, selection.non_tabular_skipped
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(tool: &str, sql: &str, at: i64) -> Candidate {
        Candidate {
            tool: tool.into(),
            params: json!({ "sql": sql }),
            status: "ok".into(),
            result_rows: Some(3),
            created_at: DateTime::from_timestamp(at, 0).expect("timestamp"),
        }
    }

    #[test]
    fn parse_since_accepts_minutes_hours_days() {
        assert_eq!(parse_since("30m").unwrap(), Duration::minutes(30));
        assert_eq!(parse_since("24h").unwrap(), Duration::hours(24));
        assert_eq!(parse_since("7d").unwrap(), Duration::days(7));
        assert!(parse_since("24").is_err());
        assert!(parse_since("0h").is_err());
        assert!(parse_since("1w").is_err());
    }

    #[test]
    fn capture_derives_stable_order_from_sql() {
        assert!(derive_stable_order(
            "demo_sqlite_execute_query",
            &json!({ "sql": "SELECT * FROM customers ORDER BY id" })
        ));
        assert!(!derive_stable_order(
            "demo_sqlite_execute_query",
            &json!({ "sql": "SELECT * FROM customers" })
        ));
        assert!(!derive_stable_order(
            "demo_sqlite_sample_data",
            &json!({ "table": "customers" })
        ));
    }

    #[test]
    fn capture_dedupes_and_keeps_newest() {
        // Newest first, as AuditQuery returns them.
        let rows = vec![
            candidate("demo_sqlite_execute_query", "SELECT 2 ORDER BY 1", 300),
            candidate("demo_sqlite_execute_query", "SELECT 2 ORDER BY 1", 200),
            candidate("demo_sqlite_execute_query", "SELECT 1 ORDER BY 1", 100),
        ];
        let selection = select(rows, "demo_sqlite", 10);
        assert_eq!(selection.cases.len(), 2, "duplicate params collapse");
        assert_eq!(
            selection.cases[0].created_at.timestamp(),
            100,
            "ascending output"
        );
        assert_eq!(
            selection.cases[1].created_at.timestamp(),
            300,
            "newest kept"
        );
    }

    #[test]
    fn capture_skips_unsafe_and_non_tabular_tools() {
        let rows = vec![
            candidate("demo_sqlite_execute_statement", "DELETE FROM orders", 300),
            candidate("demo_sqlite_list_tables", "{}", 200),
            candidate("demo_sqlite_execute_query", "SELECT 1 ORDER BY 1", 100),
        ];
        let selection = select(rows, "demo_sqlite", 10);
        assert_eq!(selection.cases.len(), 1);
        assert_eq!(selection.unsafe_skipped, 1);
        assert_eq!(selection.non_tabular_skipped, 1);
    }

    #[test]
    fn capture_falls_back_to_audit_only() {
        let candidate = candidate("demo_sqlite_execute_query", "SELECT 1 ORDER BY 1", 100);
        let case = audit_only_case("demo_sqlite", &candidate);
        assert_eq!(case.expectations.mode, Mode::AuditOnly);
        assert_eq!(
            case.expectations.row_count,
            Some(3),
            "row count comes from the audit row"
        );
        assert!(case.expectations.first_row_hash.is_none());
        assert_eq!(case.datasource, "demo_sqlite");
    }

    #[test]
    fn captured_case_records_every_dimension() {
        let candidate = candidate(
            "demo_sqlite_execute_query",
            "SELECT id FROM customers ORDER BY id",
            100,
        );
        let observed = Observed {
            status: "ok",
            code: 0,
            columns: vec!["id".into()],
            row_count: Some(3),
            first_row_hash: Some("sha256:abc".into()),
        };
        let case = captured_case("demo_sqlite", &candidate, &observed, true);
        assert_eq!(case.expectations.mode, Mode::Captured);
        assert_eq!(case.expectations.status, "ok");
        assert_eq!(
            case.expectations.columns.as_deref(),
            Some(&["id".to_string()][..])
        );
        assert_eq!(case.expectations.row_count, Some(3));
        assert_eq!(
            case.expectations.first_row_hash.as_deref(),
            Some("sha256:abc")
        );
        assert!(case.expectations.stable_order);
        assert!(case.id.starts_with("execute_query-"), "id: {}", case.id);
    }

    #[test]
    fn capture_requires_registered_alias() {
        let registry = DatasetsFile {
            datasets: vec![crate::replay::fixture::DatasetEntry {
                id: "sqlite-seed-v1".into(),
                generator: "sqlite".into(),
                datasources: vec!["demo_sqlite".into()],
                roles: vec!["admin".into()],
            }],
        };
        assert!(resolve_dataset(&registry, "demo_sqlite").is_ok());
        let err = resolve_dataset(&registry, "prod_pg").expect_err("must refuse");
        assert!(matches!(err, ReplayError::Env(_)), "{err}");
    }
}
