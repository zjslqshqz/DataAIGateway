//! `replay run`: log in, replay every case over HTTP, diff, report (§28.4).
//!
//! The comparison layer is pure so the diff rules are unit-testable without a
//! server; only `Session::login` and `Session::call` touch the network.

use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::replay::fixture::{Case, Expectations, Fixture, Mode};
use crate::replay::ReplayError;

/// One failed dimension of a case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub dimension: &'static str,
    pub expected: String,
    pub actual: String,
}

/// Per-case verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail(Vec<Diff>),
    /// Write tool found in the fixture: refuse to replay, exit 2.
    Skip(&'static str),
}

/// Per-case result, in fixture order.
#[derive(Debug, Clone)]
pub struct CaseOutcome {
    pub id: String,
    pub verdict: Verdict,
}

/// What the replay observed for one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observed {
    pub status: &'static str,
    pub code: i64,
    pub columns: Vec<String>,
    pub row_count: Option<u64>,
    pub first_row_hash: Option<String>,
}

impl Observed {
    /// Derive the observed shape from the envelope.
    pub fn from_envelope(http_status: u16, envelope: &Value, stable_order: bool) -> Self {
        let code = envelope
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or(i64::from(http_status));
        let status = if code == 0 && http_status < 400 {
            "ok"
        } else if code == 403 || http_status == 403 {
            "denied"
        } else {
            "error"
        };

        let data = envelope.get("data").cloned().unwrap_or(Value::Null);
        let columns = data
            .get("columns")
            .and_then(Value::as_array)
            .map(|columns| {
                columns
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|name| name.to_ascii_lowercase())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let rows = data
            .get("rows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let row_count = if data.get("rows").is_some() {
            Some(rows.len() as u64)
        } else {
            None
        };
        let first_row_hash = first_row_hash(&rows, stable_order);

        Self {
            status,
            code,
            columns,
            row_count,
            first_row_hash,
        }
    }
}

/// sha256 over the first row, or over the **sorted** first row when row order is
/// not guaranteed (see 28.3 stable_order).
pub fn first_row_hash(rows: &[Value], stable_order: bool) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let encode = |row: &Value| serde_json::to_string(row).unwrap_or_default();
    let first = if stable_order {
        encode(&rows[0])
    } else {
        let mut rendered: Vec<String> = rows.iter().map(encode).collect();
        rendered.sort();
        rendered.into_iter().next().unwrap_or_default()
    };
    let digest = Sha256::digest(first.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    Some(format!("sha256:{hex}"))
}

/// Compare one case (28.4). Missing expectation fields are not compared, which
/// is what audit-only fixtures rely on.
pub fn compare(expected: &Expectations, observed: &Observed) -> Vec<Diff> {
    let mut diffs = Vec::new();

    if expected.status != observed.status {
        diffs.push(Diff {
            dimension: "status",
            expected: expected.status.clone(),
            actual: observed.status.to_string(),
        });
    }
    let expected_code = expected.error_code.unwrap_or(0);
    if expected_code != observed.code {
        diffs.push(Diff {
            dimension: "error_code",
            expected: expected_code.to_string(),
            actual: observed.code.to_string(),
        });
    }
    let compare_rows = expected.mode == Mode::Captured || expected.row_count.is_some();
    if compare_rows {
        if let Some(row_count) = expected.row_count {
            if Some(row_count) != observed.row_count {
                diffs.push(Diff {
                    dimension: "row_count",
                    expected: row_count.to_string(),
                    actual: observed
                        .row_count
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "none".into()),
                });
            }
        }
    }
    if expected.mode == Mode::Captured {
        if let Some(columns) = &expected.columns {
            let mut want: Vec<String> = columns.iter().map(|c| c.to_ascii_lowercase()).collect();
            want.sort();
            let mut got = observed.columns.clone();
            got.sort();
            if want != got {
                diffs.push(Diff {
                    dimension: "columns",
                    expected: want.join(","),
                    actual: got.join(","),
                });
            }
        }
        if let Some(hash) = &expected.first_row_hash {
            let actual = observed
                .first_row_hash
                .clone()
                .unwrap_or_else(|| "none".into());
            if hash != &actual {
                diffs.push(Diff {
                    dimension: "first_row_hash",
                    expected: hash.clone(),
                    actual,
                });
            }
        }
    }
    diffs
}

/// Aggregate exit code: any SKIP wins (2), then any FAIL (1), else 0.
pub fn exit_code(outcomes: &[CaseOutcome]) -> u8 {
    if outcomes
        .iter()
        .any(|outcome| matches!(outcome.verdict, Verdict::Skip(_)))
    {
        return 2;
    }
    if outcomes
        .iter()
        .any(|outcome| matches!(outcome.verdict, Verdict::Fail(_)))
    {
        return 1;
    }
    0
}

/// An authenticated session against the running platform.
pub struct Session {
    client: reqwest::Client,
    base: String,
    token: String,
    pub role: String,
    pub tenant_id: String,
}

impl Session {
    /// Log in with the credentials from the environment (28.1) and return it.
    pub async fn login(base: &str) -> Result<Self, ReplayError> {
        let user = std::env::var("PLATFORM_REPLAY_USERNAME")
            .map_err(|_| ReplayError::Usage("PLATFORM_REPLAY_USERNAME is not set".into()))?;
        let password = std::env::var("PLATFORM_REPLAY_PASSWORD")
            .map_err(|_| ReplayError::Usage("PLATFORM_REPLAY_PASSWORD is not set".into()))?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|err| ReplayError::Env(format!("failed to build HTTP client: {err}")))?;
        let base = base.trim_end_matches('/').to_string();

        let response = client
            .post(format!("{base}/api/v1/auth/login"))
            .json(&json!({ "username": user, "password": password }))
            .send()
            .await
            .map_err(|err| ReplayError::Env(format!("cannot reach {base}: {err}")))?;
        let http_status = response.status().as_u16();
        let envelope: Value = response
            .json()
            .await
            .map_err(|err| ReplayError::Env(format!("invalid login response: {err}")))?;
        if http_status >= 400 || envelope.get("code").and_then(Value::as_i64) != Some(0) {
            return Err(ReplayError::Env(format!(
                "login failed (HTTP {http_status}): {}",
                envelope
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no message")
            )));
        }
        let data = &envelope["data"];
        let token = data
            .get("token")
            .and_then(Value::as_str)
            .ok_or_else(|| ReplayError::Env("login response has no token".into()))?
            .to_string();
        let role = data
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let tenant_id = data
            .get("tenant_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(Self {
            client,
            base,
            token,
            role,
            tenant_id,
        })
    }

    /// Call one tool through the REST mirror (the same path the MCP port uses).
    pub async fn call_tool(&self, tool: &str, params: &Value) -> Result<(u16, Value), ReplayError> {
        let url = format!("{}/api/v1/mcp/tools/{}/call", self.base, tool);
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.token)
            .json(&json!({ "arguments": params }))
            .send()
            .await
            .map_err(|err| ReplayError::Env(format!("call to {tool} failed: {err}")))?;
        let status = response.status().as_u16();
        let envelope: Value = response
            .json()
            .await
            .map_err(|err| ReplayError::Env(format!("invalid response for {tool}: {err}")))?;
        Ok((status, envelope))
    }

    async fn call(&self, case: &Case) -> Result<(u16, Value), ReplayError> {
        self.call_tool(&case.tool, &case.params).await
    }
}

/// Replay every case of the fixture and return per-case outcomes.
pub async fn execute(
    fixture: &Fixture,
    session: &Session,
) -> Result<Vec<CaseOutcome>, ReplayError> {
    if session.role != fixture.role {
        return Err(ReplayError::Env(format!(
            "logged in as `{}` but the fixture expects `{}`",
            session.role, fixture.role
        )));
    }
    if session.tenant_id != fixture.tenant {
        return Err(ReplayError::Env(format!(
            "logged in to tenant `{}` but the fixture expects `{}`",
            session.tenant_id, fixture.tenant
        )));
    }

    let mut outcomes = Vec::with_capacity(fixture.cases.len());
    for case in &fixture.cases {
        let kind = crate::replay::fixture::classify_tool(&case.tool, &case.datasource)?;
        if kind == crate::replay::fixture::ToolKind::Unsafe {
            outcomes.push(CaseOutcome {
                id: case.id.clone(),
                verdict: Verdict::Skip("write tool is not replayable"),
            });
            continue;
        }
        let (http_status, envelope) = session.call(case).await?;
        let observed =
            Observed::from_envelope(http_status, &envelope, case.expectations.stable_order);
        let diffs = compare(&case.expectations, &observed);
        outcomes.push(CaseOutcome {
            id: case.id.clone(),
            verdict: if diffs.is_empty() {
                Verdict::Pass
            } else {
                Verdict::Fail(diffs)
            },
        });
    }
    Ok(outcomes)
}

/// Human-readable report.
pub fn render_text(fixture: &str, dataset: &str, outcomes: &[CaseOutcome]) -> String {
    let mut out = format!("dataset: {dataset}  fixture: {fixture}\n");
    for outcome in outcomes {
        match &outcome.verdict {
            Verdict::Pass => out.push_str(&format!("PASS {}\n", outcome.id)),
            Verdict::Skip(reason) => {
                out.push_str(&format!("SKIP {} ({reason})\n", outcome.id));
            }
            Verdict::Fail(diffs) => {
                out.push_str(&format!("FAIL {}\n", outcome.id));
                for diff in diffs {
                    out.push_str(&format!(
                        "     {}: expected `{}` actual `{}`\n",
                        diff.dimension, diff.expected, diff.actual
                    ));
                }
            }
        }
    }
    let passed = outcomes
        .iter()
        .filter(|outcome| outcome.verdict == Verdict::Pass)
        .count();
    out.push_str(&format!(
        "{passed} passed, {} failed, {} skipped\n",
        outcomes
            .iter()
            .filter(|o| matches!(o.verdict, Verdict::Fail(_)))
            .count(),
        outcomes
            .iter()
            .filter(|o| matches!(o.verdict, Verdict::Skip(_)))
            .count()
    ));
    out
}

/// Machine-readable report (--json).
pub fn render_json(fixture: &str, dataset: &str, outcomes: &[CaseOutcome]) -> Value {
    json!({
        "dataset": dataset,
        "fixture": fixture,
        "cases": outcomes
            .iter()
            .map(|outcome| {
                let (result, diffs) = match &outcome.verdict {
                    Verdict::Pass => ("pass", Value::Null),
                    Verdict::Skip(reason) => ("skip", json!({ "reason": reason })),
                    Verdict::Fail(diffs) => (
                        "fail",
                        Value::Array(
                            diffs
                                .iter()
                                .map(|diff| {
                                    json!({
                                        "dimension": diff.dimension,
                                        "expected": diff.expected,
                                        "actual": diff.actual,
                                    })
                                })
                                .collect(),
                        ),
                    ),
                };
                json!({ "id": outcome.id, "result": result, "diffs": diffs })
            })
            .collect::<Vec<_>>(),
        "exit_code": exit_code(outcomes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expectations(mode: Mode, stable_order: bool) -> Expectations {
        Expectations {
            mode,
            status: "ok".into(),
            error_code: None,
            columns: None,
            row_count: None,
            first_row_hash: None,
            stable_order,
        }
    }

    fn observed(rows: Value, stable_order: bool) -> Observed {
        Observed::from_envelope(
            200,
            &json!({ "code": 0, "data": { "columns": ["ID", "Email"], "rows": rows } }),
            stable_order,
        )
    }

    #[test]
    fn unordered_cases_hash_sorted_rows() {
        let a = json!([[1, "a@example.com"], [2, "b@example.com"]]);
        let b = json!([[2, "b@example.com"], [1, "a@example.com"]]);
        assert_eq!(
            observed(a.clone(), false).first_row_hash,
            observed(b.clone(), false).first_row_hash,
            "stable_order=false must sort before hashing"
        );
        assert_ne!(
            observed(a, true).first_row_hash,
            observed(b, true).first_row_hash,
            "stable_order=true must keep the original order"
        );
    }

    #[test]
    fn row_count_and_hash_diffs_are_failures() {
        let mut expected = expectations(Mode::Captured, true);
        expected.row_count = Some(3);
        expected.first_row_hash = Some("sha256:deadbeef".into());
        expected.columns = Some(vec!["id".into(), "email".into()]);

        let diffs = compare(&expected, &observed(json!([[1, "a@example.com"]]), true));
        let dims: Vec<&str> = diffs.iter().map(|d| d.dimension).collect();
        assert!(dims.contains(&"row_count"), "{dims:?}");
        assert!(dims.contains(&"first_row_hash"), "{dims:?}");
        assert!(!dims.contains(&"columns"), "column sets match: {dims:?}");
    }

    #[test]
    fn denied_status_is_a_failure() {
        let expected = expectations(Mode::Captured, true);
        let denied = Observed::from_envelope(
            403,
            &json!({ "code": 403, "data": null, "message": "forbidden" }),
            true,
        );
        let diffs = compare(&expected, &denied);
        assert_eq!(diffs[0].dimension, "status");
        assert_eq!(diffs[0].actual, "denied");
        assert_eq!(diffs[1].dimension, "error_code");
    }

    #[test]
    fn audit_only_ignores_columns_and_hash() {
        let mut expected = expectations(Mode::AuditOnly, false);
        expected.row_count = Some(1);
        let diffs = compare(&expected, &observed(json!([[9]]), false));
        assert!(diffs.is_empty(), "{diffs:?}");
    }

    #[test]
    fn exit_code_prefers_skips_then_failures() {
        let pass = |id: &str| CaseOutcome {
            id: id.into(),
            verdict: Verdict::Pass,
        };
        assert_eq!(exit_code(&[pass("a")]), 0);
        assert_eq!(
            exit_code(&[CaseOutcome {
                id: "b".into(),
                verdict: Verdict::Fail(vec![]),
            }]),
            1
        );
        assert_eq!(
            exit_code(&[
                pass("a"),
                CaseOutcome {
                    id: "c".into(),
                    verdict: Verdict::Skip("write tool is not replayable"),
                }
            ]),
            2
        );
    }
}
