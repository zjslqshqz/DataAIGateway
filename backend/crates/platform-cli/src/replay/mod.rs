//! Audit-replay regression sets (E1a, interfaces.md §28).
//!
//! Two subcommands: `seed` builds the deterministic dataset, `run` replays a
//! fixture over HTTP and diffs the results. Both are also documented in
//! `docs/e1-replay-design.md`.

pub mod capture;
pub mod fixture;
pub mod run;
pub mod seed;

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Subcommand};

/// Failure classes of the replay commands. Both map to exit code 2 (§28.4):
/// `Env` means "the environment is not ready", `Usage` means "the input is wrong".
/// Neither is a regression — that is what exit code 1 is for.
#[derive(Debug)]
pub enum ReplayError {
    Env(String),
    Usage(String),
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplayError::Env(message) => write!(f, "environment not ready: {message}"),
            ReplayError::Usage(message) => write!(f, "invalid replay input: {message}"),
        }
    }
}

impl std::error::Error for ReplayError {}

/// Exit code shared by every environment / usage failure.
pub const EXIT_ENV: u8 = 2;

#[derive(Subcommand)]
pub enum ReplayCmd {
    /// Build the deterministic seed database referenced by fixtures.
    Seed(SeedArgs),
    /// Replay a fixture against a running platform.
    Run(RunArgs),
    /// Turn audited calls into a fixture (needs the metadata database).
    Capture(capture::CaptureArgs),
}

#[derive(Args)]
pub struct SeedArgs {
    /// Directory that receives `demo.sqlite` (created if missing).
    #[arg(long)]
    pub out: PathBuf,
}

#[derive(Args)]
pub struct RunArgs {
    /// Fixture file (`fixtures/replay/*.json`).
    #[arg(long)]
    pub file: PathBuf,
    /// Dataset registry; defaults to `datasets.json` next to the fixture.
    #[arg(long)]
    pub datasets: Option<PathBuf>,
    /// Base URL of the running platform.
    #[arg(long, default_value = "http://127.0.0.1:3000")]
    pub base_url: String,
    /// Machine-readable report on stdout.
    #[arg(long)]
    pub json: bool,
}

pub async fn dispatch(cmd: ReplayCmd) -> anyhow::Result<ExitCode> {
    match cmd {
        ReplayCmd::Seed(args) => {
            let path = seed::seed(&args.out).await?;
            println!("seed written: {}", path.display());
            println!("dataset: {}", seed::DATASET_ID);
            Ok(ExitCode::SUCCESS)
        }
        ReplayCmd::Capture(_) => {
            anyhow::bail!("replay capture needs a database connection; it is dispatched from main")
        }
        ReplayCmd::Run(args) => {
            let registry_path = args.datasets.clone().unwrap_or_else(|| {
                args.file
                    .parent()
                    .map(|dir| dir.join("datasets.json"))
                    .unwrap_or_else(|| PathBuf::from("datasets.json"))
            });
            match run_fixture(&args, &registry_path).await {
                Ok(code) => Ok(ExitCode::from(code)),
                Err(err) => {
                    eprintln!("{err}");
                    Ok(ExitCode::from(EXIT_ENV))
                }
            }
        }
    }
}

async fn run_fixture(args: &RunArgs, registry_path: &std::path::Path) -> Result<u8, ReplayError> {
    let registry = fixture::DatasetsFile::load(registry_path)?;
    let parsed = fixture::Fixture::load(&args.file)?;
    let dataset = registry.require(&parsed.dataset)?;
    parsed.validate(dataset)?;

    let session = run::Session::login(&args.base_url).await?;
    let outcomes = run::execute(&parsed, &session).await?;
    let name = args
        .file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&run::render_json(&name, &dataset.id, &outcomes))
                .unwrap_or_default()
        );
    } else {
        print!("{}", run::render_text(&name, &dataset.id, &outcomes));
    }
    Ok(run::exit_code(&outcomes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classes_are_reported_differently() {
        assert!(ReplayError::Env("x".into())
            .to_string()
            .starts_with("environment not ready"));
        assert!(ReplayError::Usage("x".into())
            .to_string()
            .starts_with("invalid replay input"));
    }
}
