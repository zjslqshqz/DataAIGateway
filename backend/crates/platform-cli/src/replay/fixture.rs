//! Fixture + dataset registry parsing and validation (interfaces.md §28.2 / §28.3).
//!
//! Validation happens *before* any HTTP call: an unregistered data-source alias
//! (or an unknown dataset) is an environment error, never a silently skipped
//! case. That is the structural guard that keeps production SQL out of the repo
//! (design §8, decision 2).

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::replay::ReplayError;

/// `fixtures/replay/datasets.json` — the only place aliases are whitelisted.
#[derive(Debug, Deserialize)]
pub struct DatasetsFile {
    pub datasets: Vec<DatasetEntry>,
}

/// One dataset: which generator produced it, what it may be called, who may call.
#[derive(Debug, Deserialize)]
pub struct DatasetEntry {
    pub id: String,
    pub generator: String,
    #[serde(default)]
    pub datasources: Vec<String>,
    #[serde(default)]
    pub roles: Vec<String>,
}

impl DatasetsFile {
    pub fn load(path: &Path) -> Result<Self, ReplayError> {
        let raw = std::fs::read_to_string(path).map_err(|err| {
            ReplayError::Env(format!(
                "failed to read datasets registry `{}`: {err}",
                path.display()
            ))
        })?;
        let parsed: Self = serde_json::from_str(&raw)
            .map_err(|err| ReplayError::Usage(format!("invalid `{}`: {err}", path.display())))?;
        Ok(parsed)
    }

    /// Look up a dataset id; unknown ids and unsupported generators are both
    /// environment errors (exit 2), not skips.
    pub fn require(&self, id: &str) -> Result<&DatasetEntry, ReplayError> {
        let entry = self
            .datasets
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| {
                ReplayError::Env(format!(
                    "dataset `{id}` is not registered in datasets.json (known: {})",
                    self.datasets
                        .iter()
                        .map(|entry| entry.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        if entry.generator != "sqlite" {
            return Err(ReplayError::Env(format!(
                "dataset `{id}` uses unsupported generator `{}` (only `sqlite` exists)",
                entry.generator
            )));
        }
        Ok(entry)
    }
}

/// One fixture file: a set of read-only cases against one dataset.
#[derive(Debug, Deserialize, Serialize)]
pub struct Fixture {
    pub version: u32,
    pub dataset: String,
    pub tenant: String,
    pub role: String,
    pub cases: Vec<Case>,
}

/// A single replay case.
#[derive(Debug, Deserialize, Serialize)]
pub struct Case {
    pub id: String,
    /// Qualified name: `<datasource>_<tool>`.
    pub tool: String,
    pub datasource: String,
    #[serde(default)]
    pub params: Value,
    pub expectations: Expectations,
}

/// What the recorded call looked like (§28.4). Missing fields are simply not
/// compared, which is what `audit-only` fixtures rely on.
#[derive(Debug, Deserialize, Serialize)]
pub struct Expectations {
    pub mode: Mode,
    pub status: String,
    #[serde(default)]
    pub error_code: Option<i64>,
    #[serde(default)]
    pub columns: Option<Vec<String>>,
    #[serde(default)]
    pub row_count: Option<u64>,
    #[serde(default)]
    pub first_row_hash: Option<String>,
    #[serde(default)]
    pub stable_order: bool,
}

/// How much of the expectation set is trustworthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Captured with a real replay: every dimension is compared.
    Captured,
    /// Derivation from the audit row only: status / error_code / row_count.
    AuditOnly,
}

impl Fixture {
    pub fn load(path: &Path) -> Result<Self, ReplayError> {
        let raw = std::fs::read_to_string(path).map_err(|err| {
            ReplayError::Usage(format!(
                "failed to read fixture `{}`: {err}",
                path.display()
            ))
        })?;
        let parsed: Self = serde_json::from_str(&raw)
            .map_err(|err| ReplayError::Usage(format!("invalid `{}`: {err}", path.display())))?;
        Ok(parsed)
    }

    /// Check the fixture against the registry entry it claims.
    pub fn validate(&self, dataset: &DatasetEntry) -> Result<(), ReplayError> {
        if self.version != 1 {
            return Err(ReplayError::Usage(format!(
                "unsupported fixture version {} (only 1)",
                self.version
            )));
        }
        if self.dataset != dataset.id {
            return Err(ReplayError::Usage(format!(
                "fixture declares dataset `{}` but `{}` was resolved",
                self.dataset, dataset.id
            )));
        }
        if !dataset.roles.iter().any(|role| role == &self.role) {
            return Err(ReplayError::Usage(format!(
                "role `{}` is not allowed for dataset `{}` (allowed: {})",
                self.role,
                dataset.id,
                dataset.roles.join(", ")
            )));
        }
        for case in &self.cases {
            if !dataset
                .datasources
                .iter()
                .any(|alias| alias == &case.datasource)
            {
                return Err(ReplayError::Env(format!(
                    "case `{}`: datasource `{}` is not registered for dataset `{}` (allowed: {})",
                    case.id,
                    case.datasource,
                    dataset.id,
                    dataset.datasources.join(", ")
                )));
            }
            classify_tool(&case.tool, &case.datasource)?;
        }
        let mut ids = std::collections::HashSet::new();
        for case in &self.cases {
            if !ids.insert(case.id.as_str()) {
                return Err(ReplayError::Usage(format!(
                    "duplicate case id `{}`",
                    case.id
                )));
            }
        }
        Ok(())
    }
}

/// Whether a case may be replayed at all (design §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    ReadOnly,
    /// `execute_statement`: not idempotent, never replayed.
    Unsafe,
}

/// Tools that may be replayed. E1a compares tabular payloads only, so the set is
/// the read-only subset that returns `{columns, rows}` (28.3): the catalog tools
/// return arrays or objects of a different shape and are left to E1b.
pub const REPLAYABLE_TOOLS: [&str; 2] = ["execute_query", "sample_data"];

/// Split `<datasource>_<tool>` and decide whether the tool is replayable.
pub fn classify_tool(tool: &str, datasource: &str) -> Result<ToolKind, ReplayError> {
    let base = tool
        .strip_prefix(datasource)
        .and_then(|rest| rest.strip_prefix('_'));
    let Some(base) = base.filter(|base| !base.is_empty()) else {
        return Err(ReplayError::Usage(format!(
            "tool `{tool}` must be qualified as `{datasource}_<tool>`"
        )));
    };
    if base == "execute_statement" {
        return Ok(ToolKind::Unsafe);
    }
    if REPLAYABLE_TOOLS.contains(&base) {
        return Ok(ToolKind::ReadOnly);
    }
    Err(ReplayError::Usage(format!(
        "tool `{tool}` does not return a tabular payload; E1a replays only {}",
        REPLAYABLE_TOOLS.join(" / ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dataset() -> DatasetEntry {
        DatasetEntry {
            id: "sqlite-seed-v1".into(),
            generator: "sqlite".into(),
            datasources: vec!["demo_sqlite".into()],
            roles: vec!["admin".into(), "viewer".into()],
        }
    }

    fn fixture(datasource: &str, tool: &str) -> Fixture {
        Fixture {
            version: 1,
            dataset: "sqlite-seed-v1".into(),
            tenant: "default".into(),
            role: "admin".into(),
            cases: vec![Case {
                id: "c1".into(),
                tool: tool.into(),
                datasource: datasource.into(),
                params: Value::Null,
                expectations: Expectations {
                    mode: Mode::Captured,
                    status: "ok".into(),
                    error_code: None,
                    columns: None,
                    row_count: None,
                    first_row_hash: None,
                    stable_order: true,
                },
            }],
        }
    }

    #[test]
    fn unregistered_datasource_is_rejected() {
        let err = fixture("prod_pg", "prod_pg_list_tables")
            .validate(&dataset())
            .expect_err("aliases outside datasets.json must be refused");
        assert!(
            matches!(err, ReplayError::Env(_)),
            "must be an environment error: {err}"
        );
    }

    #[test]
    fn registered_alias_passes_validation() {
        fixture("demo_sqlite", "demo_sqlite_execute_query")
            .validate(&dataset())
            .expect("demo_sqlite is whitelisted");
    }

    #[test]
    fn unknown_dataset_is_rejected() {
        let registry = DatasetsFile {
            datasets: vec![dataset()],
        };
        assert!(matches!(registry.require("nope"), Err(ReplayError::Env(_))));
    }

    #[test]
    fn unsafe_and_unknown_tools_are_classified() {
        assert_eq!(
            classify_tool("demo_sqlite_execute_statement", "demo_sqlite").unwrap(),
            ToolKind::Unsafe
        );
        assert_eq!(
            classify_tool("demo_sqlite_execute_query", "demo_sqlite").unwrap(),
            ToolKind::ReadOnly
        );
        assert!(classify_tool("demo_sqlite_nope", "demo_sqlite").is_err());
        assert!(classify_tool("list_tables", "demo_sqlite").is_err());
        // Catalog tools return non-tabular payloads: out of scope for E1a.
        assert!(classify_tool("demo_sqlite_list_tables", "demo_sqlite").is_err());
    }
}
