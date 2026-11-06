//! platform-cli — data source & user provisioning and configuration management (BE-12).
//!
//! ```text
//! platform-cli datasource add --id prod-pg --type postgres \
//!   --host pg.internal --port 5432 --database analytics --username mcp_readonly \
//!   --credential-ref '{"type":"env","var":"PROD_PG_PASSWORD"}'
//! platform-cli datasource list
//! platform-cli datasource test --id prod-pg
//! platform-cli user add --username alice --password '...' --role admin
//! platform-cli user list
//! platform-cli credential reencrypt --from-version 1 --old-key-file old.key
//! platform-cli config validate --file config.yaml
//! platform-cli audit purge --older-than-days 90 [--archive-dir DIR] [--dry-run] [--tenant ID]
//! platform-cli db migrate      # 迁移 + 默认租户种子（k8s 迁移 Job 用）
//! platform-cli db status [--json]   # 只读：schema 落后/超前于本二进制（退出码 0/2/1）
//! ```
//!
//! The platform metadata database URL comes from `--database-url` or the
//! `DATABASE_URL` environment variable.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use clap::{Args, Parser, Subcommand, ValueEnum};
use platform_core::{DatabaseType, Role};
use platform_storage::Storage;
use sqlx::postgres::PgPoolOptions;

mod api_key;
mod audit;
mod backup;
mod config_cmd;
mod credential;
mod datasource;
mod db_status;
mod replay;
mod user;

#[derive(Parser)]
#[command(
    name = "platform-cli",
    version,
    about = "DataAIGateway platform CLI — provision data sources & users, validate configuration"
)]
struct Cli {
    /// Platform metadata database URL (PostgreSQL). Falls back to `DATABASE_URL`.
    #[arg(long, env = "DATABASE_URL", global = true)]
    database_url: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage registered data sources.
    Datasource {
        #[command(subcommand)]
        cmd: DatasourceCmd,
    },
    /// Provision platform users.
    User {
        #[command(subcommand)]
        cmd: UserCmd,
    },
    /// Manage agent API keys (interfaces §18.2).
    ApiKey {
        #[command(subcommand)]
        cmd: ApiKeyCmd,
    },
    /// Rotate the credential master key.
    Credential {
        #[command(subcommand)]
        cmd: CredentialCmd,
    },
    /// Configuration utilities.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Audit-log retention maintenance.
    Audit {
        #[command(subcommand)]
        cmd: AuditCmd,
    },
    /// Database schema maintenance.
    Db {
        #[command(subcommand)]
        cmd: DbCmd,
    },
    /// Audit-replay regression sets (interfaces §28).
    Replay {
        #[command(subcommand)]
        cmd: replay::ReplayCmd,
    },
}

#[derive(Subcommand)]
enum DatasourceCmd {
    /// Register (or update) a data source.
    Add(Box<DatasourceAddArgs>),
    /// List a tenant's data sources.
    List(DatasourceListArgs),
    /// Probe connectivity for a registered data source.
    Test(DatasourceTestArgs),
}

#[derive(Args)]
pub struct DatasourceAddArgs {
    /// Data source id (primary key).
    #[arg(long)]
    pub id: String,
    /// Engine type.
    #[arg(long = "type", value_enum)]
    pub db_type: DbTypeArg,
    /// Display name (defaults to `--id`).
    #[arg(long)]
    pub name: Option<String>,
    #[arg(long)]
    pub host: Option<String>,
    #[arg(long)]
    pub port: Option<i32>,
    #[arg(long)]
    pub database: Option<String>,
    #[arg(long)]
    pub username: Option<String>,
    /// Credential reference as JSON, e.g. `{"type":"env","var":"PG_PASSWORD"}`.
    #[arg(long)]
    pub credential_ref: String,
    /// Comma-separated allow-list of schemas (empty = all allowed).
    #[arg(long, default_value = "")]
    pub allowed_schemas: String,
    /// Connection-pool configuration as JSON.
    #[arg(long, default_value = "{}")]
    pub pool_config: String,
    /// Allow writes (default: read-only).
    #[arg(long)]
    pub allow_write: bool,
    /// Owning tenant (created if missing).
    #[arg(long, default_value = "default")]
    pub tenant: String,
}

#[derive(Args)]
pub struct DatasourceListArgs {
    #[arg(long, default_value = "default")]
    pub tenant: String,
}

#[derive(Args)]
pub struct DatasourceTestArgs {
    #[arg(long)]
    pub id: String,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum DbTypeArg {
    Postgres,
    Mysql,
    Sqlite,
}

impl From<DbTypeArg> for DatabaseType {
    fn from(value: DbTypeArg) -> Self {
        match value {
            DbTypeArg::Postgres => DatabaseType::Postgres,
            DbTypeArg::Mysql => DatabaseType::Mysql,
            DbTypeArg::Sqlite => DatabaseType::Sqlite,
        }
    }
}

#[derive(Subcommand)]
enum UserCmd {
    /// Create a user (password is hashed with Argon2id before storage).
    Add(UserAddArgs),
    /// List a tenant's users.
    List(UserListArgs),
}

#[derive(Args)]
pub struct UserAddArgs {
    #[arg(long)]
    pub username: String,
    /// Plaintext password. Hashed immediately; never stored or logged.
    #[arg(long)]
    pub password: String,
    #[arg(long, value_enum, default_value = "viewer")]
    pub role: RoleArg,
    /// Owning tenant (created if missing).
    #[arg(long, default_value = "default")]
    pub tenant: String,
}

#[derive(Args)]
pub struct UserListArgs {
    #[arg(long, default_value = "default")]
    pub tenant: String,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum RoleArg {
    Admin,
    Operator,
    Viewer,
}

impl From<RoleArg> for Role {
    fn from(value: RoleArg) -> Self {
        match value {
            RoleArg::Admin => Role::Admin,
            RoleArg::Operator => Role::Operator,
            RoleArg::Viewer => Role::Viewer,
        }
    }
}

#[derive(Subcommand)]
enum ApiKeyCmd {
    /// Issue a key; the plaintext is printed exactly once.
    Issue(ApiKeyIssueArgs),
    /// Revoke a key (idempotent).
    Revoke(ApiKeyRevokeArgs),
    /// Replace the secret in place; the new plaintext is printed exactly once.
    Rotate(ApiKeyRotateArgs),
    /// List a tenant's keys (never the plaintext).
    List(ApiKeyListArgs),
}

#[derive(Args)]
pub struct ApiKeyIssueArgs {
    /// Owning tenant. Must already exist.
    #[arg(long, default_value = "default")]
    pub tenant: String,
    /// Human-readable label.
    #[arg(long)]
    pub name: String,
    #[arg(long, value_enum, default_value = "viewer")]
    pub role: RoleArg,
    /// Restrict the key to one data source; repeatable. Omitted = whole tenant.
    #[arg(long = "datasource")]
    pub datasource: Vec<String>,
}

#[derive(Args)]
pub struct ApiKeyRevokeArgs {
    #[arg(long, default_value = "default")]
    pub tenant: String,
    #[arg(long)]
    pub id: String,
}

#[derive(Args)]
pub struct ApiKeyRotateArgs {
    #[arg(long, default_value = "default")]
    pub tenant: String,
    #[arg(long)]
    pub id: String,
}

#[derive(Args)]
pub struct ApiKeyListArgs {
    #[arg(long, default_value = "default")]
    pub tenant: String,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Validate a configuration YAML file. Exits non-zero when invalid.
    Validate {
        #[arg(long)]
        file: PathBuf,
    },
}

#[derive(Subcommand)]
enum AuditCmd {
    /// Purge audit rows older than a retention window (archiving first when asked).
    Purge(audit::PurgeArgs),
}

#[derive(Subcommand)]
enum DbCmd {
    /// Apply pending migrations and seed the default tenant.
    ///
    /// Idempotent: safe to run from a Kubernetes pre-upgrade Job. The server
    /// pairs with it via `PLATFORM_SKIP_MIGRATE=1`, which makes every replica
    /// skip migrations (and refuse to start if the schema still lags).
    Migrate,
    /// Report schema drift without touching the database (interfaces §19.2).
    ///
    /// Exits 0 when the schema matches this build, 2 when migrations are
    /// pending or the database is ahead of the binary, 1 on connection errors.
    Status {
        /// Machine-readable output (single JSON object on stdout).
        #[arg(long)]
        json: bool,
    },
    /// Logical backup of the platform database (interfaces §26).
    ///
    /// Writes <out>/backup-<utc>.dump (pg_dump custom format) plus MANIFEST.txt.
    Backup {
        /// Directory that receives the dump and manifest (created if missing).
        #[arg(long)]
        out: std::path::PathBuf,
    },
    /// Restore a dump produced by 'db backup' (interfaces §26).
    ///
    /// Overwrites the target in place, so --force is mandatory.
    Restore {
        /// Dump file to restore.
        #[arg(long)]
        from: std::path::PathBuf,
        /// Required acknowledgement that the target will be overwritten.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum CredentialCmd {
    /// Re-encrypt stored credentials onto a newer master-key version.
    Reencrypt(Box<ReencryptArgs>),
}

#[derive(Args)]
pub struct ReencryptArgs {
    /// Only credentials stored at this key version are rotated.
    #[arg(long)]
    pub from_version: u32,
    /// Target version. Defaults to `--from-version + 1`; must be greater.
    #[arg(long)]
    pub to_version: Option<u32>,
    /// Old master key (base64 of 32 bytes) that decrypts `--from-version`.
    #[arg(long, conflicts_with = "old_key_file")]
    pub old_key: Option<String>,
    /// File holding the old master key (base64).
    #[arg(long)]
    pub old_key_file: Option<PathBuf>,
    /// New master key (base64 of 32 bytes). Defaults to `PLATFORM_MASTER_KEY`
    /// (or `PLATFORM_MASTER_KEY_FILE`).
    #[arg(long, conflicts_with = "new_key_file")]
    pub new_key: Option<String>,
    /// File holding the new master key (base64).
    #[arg(long)]
    pub new_key_file: Option<PathBuf>,
    /// Restrict the sweep to one tenant (default: every tenant).
    #[arg(long)]
    pub tenant: Option<String>,
    /// Report what would change without writing anything.
    #[arg(long)]
    pub dry_run: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    // §39: CLI-side day boundaries / file names follow the same single zone as
    // the server. No config file is read here, so the env var is the source.
    let tz_name = std::env::var("PLATFORM_TIMEZONE").unwrap_or_else(|_| "UTC".to_string());
    match platform_core::time::parse_timezone(&tz_name) {
        Ok(tz) => {
            let _ = platform_core::time::set_timezone(tz);
        }
        Err(err) => {
            eprintln!("PLATFORM_TIMEZONE: {err}");
            return ExitCode::from(2);
        }
    }

    let cli = Cli::parse();
    match run(cli).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    match cli.command {
        Command::Config {
            cmd: ConfigCmd::Validate { file },
        } => config_cmd::validate(&file),
        Command::Datasource { cmd } => {
            let storage = connect(&require_db_url(cli.database_url)?).await?;
            match cmd {
                DatasourceCmd::Add(args) => datasource::add(&storage, *args).await,
                DatasourceCmd::List(args) => datasource::list(&storage, &args.tenant).await,
                DatasourceCmd::Test(args) => datasource::test(&storage, &args.id).await,
            }
        }
        Command::User { cmd } => {
            let storage = connect(&require_db_url(cli.database_url)?).await?;
            match cmd {
                UserCmd::Add(args) => user::add(&storage, args).await,
                UserCmd::List(args) => user::list(&storage, &args.tenant).await,
            }
        }
        Command::ApiKey { cmd } => {
            let storage = connect(&require_db_url(cli.database_url)?).await?;
            match cmd {
                ApiKeyCmd::Issue(args) => api_key::issue(&storage, args).await,
                ApiKeyCmd::Revoke(args) => api_key::revoke(&storage, args).await,
                ApiKeyCmd::Rotate(args) => api_key::rotate(&storage, args).await,
                ApiKeyCmd::List(args) => api_key::list(&storage, &args.tenant).await,
            }
        }
        Command::Credential { cmd } => {
            let storage = connect(&require_db_url(cli.database_url)?).await?;
            match cmd {
                CredentialCmd::Reencrypt(args) => credential::reencrypt(&storage, *args).await,
            }
        }
        Command::Audit { cmd } => {
            let storage = connect(&require_db_url(cli.database_url)?).await?;
            match cmd {
                AuditCmd::Purge(args) => audit::purge(&storage, args).await,
            }
        }
        Command::Db { cmd } => match cmd {
            // `connect` already applied every pending migration; seeding is the
            // remaining half of "prepare the schema" (see `PLATFORM_SKIP_MIGRATE`).
            DbCmd::Migrate => {
                let storage = connect(&require_db_url(cli.database_url)?).await?;
                let created = platform_storage::bootstrap::ensure_tenant(
                    &storage,
                    DEFAULT_TENANT,
                    DEFAULT_TENANT,
                )
                .await
                .context("failed to seed the default tenant")?;
                if created {
                    println!("migrations applied · created tenant '{DEFAULT_TENANT}'");
                } else {
                    println!("migrations applied · tenant '{DEFAULT_TENANT}' already present");
                }
                Ok(ExitCode::SUCCESS)
            }
            DbCmd::Status { json } => {
                let url = require_db_url(cli.database_url)?;
                db_status::status(&url, json).await
            }
            DbCmd::Backup { out } => {
                let url = require_db_url(cli.database_url)?;
                let path = backup::backup(&url, &out)?;
                println!("backup written: {}", path.display());
                Ok(ExitCode::SUCCESS)
            }
            DbCmd::Restore { from, force } => {
                if let Err(message) = backup::force_guard(force) {
                    eprintln!("{message}");
                    return Ok(ExitCode::from(2));
                }
                let url = require_db_url(cli.database_url)?;
                backup::restore(&url, &from)?;
                println!("restore complete: {}", from.display());
                Ok(ExitCode::SUCCESS)
            }
        },
        // §28: `seed` / `run` need no metadata database; `capture` reads audit
        // rows, so only it opens a connection.
        Command::Replay { cmd } => match cmd {
            replay::ReplayCmd::Capture(args) => {
                let url = require_db_url(cli.database_url)?;
                let storage = connect(&url).await?;
                replay::capture::capture(&storage, args).await
            }
            other => replay::dispatch(other).await,
        },
    }
}

/// Tenant the login endpoint resolves usernames against (`docs/interfaces.md` §4).
const DEFAULT_TENANT: &str = "default";

fn require_db_url(url: Option<String>) -> anyhow::Result<String> {
    url.context("--database-url or the DATABASE_URL environment variable is required")
}

/// Connect to the metadata database and ensure the schema is up to date.
async fn connect(url: &str) -> anyhow::Result<Storage> {
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url)
        .await
        .context("failed to connect to the platform database")?;
    let storage = Storage::new(pool);
    storage
        .migrate()
        .await
        .context("failed to apply platform migrations")?;
    Ok(storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    #[test]
    fn cli_definition_is_well_formed() {
        // Fails if the clap derive setup is internally inconsistent.
        Cli::command().debug_assert();
    }

    #[test]
    fn audit_purge_parses_its_flags() {
        let cli = Cli::try_parse_from([
            "platform-cli",
            "audit",
            "purge",
            "--older-than-days",
            "30",
            "--archive-dir",
            "/tmp/audit",
            "--dry-run",
            "--tenant",
            "acme",
        ])
        .expect("valid audit purge invocation");

        match cli.command {
            Command::Audit {
                cmd: AuditCmd::Purge(args),
            } => {
                assert_eq!(args.older_than_days, 30);
                assert_eq!(
                    args.archive_dir.as_deref(),
                    Some(std::path::Path::new("/tmp/audit"))
                );
                assert!(args.dry_run);
                assert_eq!(args.tenant.as_deref(), Some("acme"));
            }
            _ => panic!("expected `audit purge`"),
        }
    }

    #[test]
    fn audit_purge_tenant_is_optional() {
        let cli = Cli::try_parse_from(["platform-cli", "audit", "purge", "--older-than-days", "7"])
            .expect("valid audit purge invocation");
        match cli.command {
            Command::Audit {
                cmd: AuditCmd::Purge(args),
            } => assert_eq!(args.tenant, None, "omitted --tenant means the global batch"),
            _ => panic!("expected `audit purge`"),
        }
    }

    #[test]
    fn db_migrate_parses() {
        let cli = Cli::try_parse_from(["platform-cli", "db", "migrate"]).expect("valid db migrate");
        assert!(matches!(
            cli.command,
            Command::Db {
                cmd: DbCmd::Migrate
            }
        ));
    }

    #[test]
    fn db_status_parses_the_json_flag() {
        let cli = Cli::try_parse_from(["platform-cli", "db", "status", "--json"])
            .expect("valid db status with --json");
        match cli.command {
            Command::Db {
                cmd: DbCmd::Status { json },
            } => assert!(json),
            _ => panic!("expected a db status command"),
        }
    }

    #[test]
    fn db_status_json_defaults_to_false() {
        let cli = Cli::try_parse_from(["platform-cli", "db", "status"]).expect("valid db status");
        match cli.command {
            Command::Db {
                cmd: DbCmd::Status { json },
            } => assert!(!json, "human-readable output is the default"),
            _ => panic!("expected a db status command"),
        }
    }

    #[test]
    fn audit_purge_requires_older_than_days() {
        let err = Cli::try_parse_from(["platform-cli", "audit", "purge"])
            .err()
            .expect("missing --older-than-days must be rejected");
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn db_type_arg_maps_to_core_enum() {
        assert_eq!(
            DatabaseType::from(DbTypeArg::Postgres),
            DatabaseType::Postgres
        );
        assert_eq!(DatabaseType::from(DbTypeArg::Mysql), DatabaseType::Mysql);
        assert_eq!(DatabaseType::from(DbTypeArg::Sqlite), DatabaseType::Sqlite);
    }

    #[test]
    fn role_arg_maps_to_core_enum() {
        assert_eq!(Role::from(RoleArg::Admin), Role::Admin);
        assert_eq!(Role::from(RoleArg::Operator), Role::Operator);
        assert_eq!(Role::from(RoleArg::Viewer), Role::Viewer);
    }
}
