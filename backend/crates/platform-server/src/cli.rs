//! Command-line interface for the platform server (BE-17).

use std::path::PathBuf;

use clap::Parser;

use crate::config::DEFAULT_CONFIG_PATH;

/// DataAIGateway platform server: assembles every backend crate into one binary.
#[derive(Debug, Parser)]
#[command(
    name = "platform-server",
    version,
    about = "DataAIGateway platform server (BE-17)"
)]
pub struct Cli {
    /// Path to the YAML configuration file.
    #[arg(short = 'f', long = "config", default_value = DEFAULT_CONFIG_PATH)]
    pub config: PathBuf,
}
