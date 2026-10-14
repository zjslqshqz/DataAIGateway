//! `platform-cli config validate` — validate a YAML config file (BE-12).

use std::path::Path;
use std::process::ExitCode;

/// Validate the config file. Returns [`ExitCode::FAILURE`] when it is invalid so
/// scripts (and the acceptance test) see a non-zero exit code.
pub fn validate(file: &Path) -> anyhow::Result<ExitCode> {
    match platform_core::AppConfig::from_file(file) {
        Ok(_) => {
            println!("config OK: {}", file.display());
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            eprintln!("config invalid: {err}");
            Ok(ExitCode::FAILURE)
        }
    }
}
