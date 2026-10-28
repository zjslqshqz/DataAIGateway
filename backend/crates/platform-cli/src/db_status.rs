//! `platform-cli db status` — read-only schema drift report (interfaces §19.2).
//!
//! Never migrates and never writes: safe to point at production. Exit codes are
//! part of the contract — 0 clean, 2 drift (pending or unexpected), 1 error.

use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use platform_storage::{embedded_latest, Storage};
use sqlx::postgres::PgPoolOptions;

pub async fn status(url: &str, json: bool) -> anyhow::Result<ExitCode> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url)
        .await
        .context("failed to connect to the platform database")?;
    let storage = Storage::new(pool);

    // Read-only on purpose — no migrate() here, unlike the provisioning commands.
    let pending = storage
        .pending_migrations()
        .await
        .context("could not read pending migrations")?;
    let unexpected = storage
        .unexpected_applied()
        .await
        .context("could not read applied migrations")?;
    let applied_latest = storage
        .applied_migrations()
        .await
        .context("could not read applied migrations")?
        .last()
        .copied();

    let report = Report {
        pending,
        unexpected,
        embedded_latest: embedded_latest(),
        applied_latest,
    };
    println!("{}", report.render(json));
    Ok(report.exit_code())
}

struct Report {
    pending: Vec<i64>,
    unexpected: Vec<i64>,
    embedded_latest: i64,
    applied_latest: Option<i64>,
}

impl Report {
    /// Exit 2 means "the database and this build disagree" (either direction).
    fn exit_code(&self) -> ExitCode {
        if self.pending.is_empty() && self.unexpected.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(2)
        }
    }

    fn render(&self, json: bool) -> String {
        if json {
            return serde_json::json!({
                "pending": self.pending,
                "unexpected": self.unexpected,
                "embedded_latest": self.embedded_latest,
                "applied_latest": self.applied_latest,
            })
            .to_string();
        }
        format!(
            "pending: {}\nunexpected: {}\nembedded_latest: {}\napplied_latest: {}",
            join_or_dash(&self.pending),
            join_or_dash(&self.unexpected),
            self.embedded_latest,
            self.applied_latest
                .map(|version| version.to_string())
                .unwrap_or_else(|| "-".to_string()),
        )
    }
}

fn join_or_dash(versions: &[i64]) -> String {
    if versions.is_empty() {
        "-".to_string()
    } else {
        versions
            .iter()
            .map(|version| version.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(pending: Vec<i64>, unexpected: Vec<i64>) -> Report {
        Report {
            pending,
            unexpected,
            embedded_latest: 12,
            applied_latest: Some(9),
        }
    }

    #[test]
    fn clean_database_exits_zero() {
        assert_eq!(report(vec![], vec![]).exit_code(), ExitCode::SUCCESS);
    }

    #[test]
    fn pending_migrations_exit_two() {
        assert_eq!(report(vec![10, 11], vec![]).exit_code(), ExitCode::from(2));
    }

    #[test]
    fn schema_ahead_exits_two() {
        assert_eq!(report(vec![], vec![13]).exit_code(), ExitCode::from(2));
    }

    #[test]
    fn human_output_matches_the_contract() {
        let rendered = report(vec![10, 11], vec![]).render(false);
        assert_eq!(
            rendered,
            "pending: 10, 11\nunexpected: -\nembedded_latest: 12\napplied_latest: 9"
        );
    }

    #[test]
    fn human_output_uses_dash_for_an_empty_database() {
        let rendered = Report {
            pending: vec![],
            unexpected: vec![],
            embedded_latest: 12,
            applied_latest: None,
        }
        .render(false);
        assert!(rendered.ends_with("applied_latest: -"), "{rendered}");
    }

    #[test]
    fn json_output_has_the_frozen_keys() {
        let rendered = report(vec![10], vec![13]).render(true);
        let parsed: serde_json::Value = serde_json::from_str(&rendered).expect("valid JSON");
        assert_eq!(parsed["pending"], serde_json::json!([10]));
        assert_eq!(parsed["unexpected"], serde_json::json!([13]));
        assert_eq!(parsed["embedded_latest"], serde_json::json!(12));
        assert_eq!(parsed["applied_latest"], serde_json::json!(9));
    }
}
