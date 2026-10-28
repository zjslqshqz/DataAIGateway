//! C2 rollback guard (interfaces §19.2): a database that has migrations this
//! build does not know about must stop the server, not be served silently.
//!
//! Real dependencies only: a throwaway PostgreSQL database (created and dropped
//! here), the real platform-server binary, and a real future migration row in
//! `_sqlx_migrations`. Requires TEST_DATABASE_URL, matching the db-tests stage;
//! skipped when it is unset or unreachable.
//!
//! Two scenarios run against the same throwaway database:
//!   1. no escape hatch -> the server exits non-zero with the contract message;
//!   2. PLATFORM_ALLOW_SCHEMA_AHEAD=1 + PLATFORM_SKIP_MIGRATE=1 -> it starts.
//!
//! Scenario 2 is what makes scenario 1 meaningful: the refusal must come from
//! the guard, not from the server being unable to start at all.

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use platform_storage::{migrator, Storage};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// Migration version invented by this test; far above anything embedded.
const FUTURE_VERSION: i64 = 9999;

/// Hard ceiling for the whole scenario, so a wedged server cannot hang CI.
const WATCHDOG: Duration = Duration::from_secs(180);

#[tokio::test]
async fn schema_ahead_refuses_to_start() {
    match tokio::time::timeout(WATCHDOG, scenario()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => panic!("scenario failed: {e}"),
        Err(_) => panic!("scenario exceeded the {WATCHDOG:?} watchdog"),
    }
}

async fn scenario() -> Result<(), String> {
    let Some(meta_url) = std::env::var("TEST_DATABASE_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
    else {
        eprintln!("skipping: TEST_DATABASE_URL is not set (needs a scratch PostgreSQL)");
        return Ok(());
    };
    let meta_opts = PgConnectOptions::from_str(&meta_url)
        .map_err(|e| format!("TEST_DATABASE_URL is not a PostgreSQL URL: {e}"))?;

    let (db_opts, db_name) = create_database(&meta_opts).await?;
    let db_url = database_url(&meta_url, &db_name)?;
    let outcome = run_scenarios(&db_opts, &db_url).await;
    let _ = drop_database(&meta_opts, &db_name).await;
    outcome
}

async fn run_scenarios(db_opts: &PgConnectOptions, db_url: &str) -> Result<(), String> {
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(db_opts.clone())
        .await
        .map_err(|e| format!("could not connect to the throwaway database: {e}"))?;
    migrator()
        .run(&pool)
        .await
        .map_err(|e| format!("could not migrate the throwaway database: {e}"))?;

    let storage = Storage::new(pool.clone());
    let before = storage
        .unexpected_applied()
        .await
        .map_err(|e| format!("unexpected_applied failed on a clean schema: {e}"))?;
    if !before.is_empty() {
        return Err(format!(
            "clean schema reported unexpected migrations: {before:?}"
        ));
    }

    // Pretend a newer build already applied 9999, then rolled back to us.
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES ($1, $2, true, $3, 0)",
    )
    .bind(FUTURE_VERSION)
    .bind("applied by a newer build")
    .bind(&[0u8][..])
    .execute(&pool)
    .await
    .map_err(|e| format!("could not insert the future migration row: {e}"))?;

    let unexpected = storage
        .unexpected_applied()
        .await
        .map_err(|e| format!("unexpected_applied failed: {e}"))?;
    if unexpected != vec![FUTURE_VERSION] {
        return Err(format!("expected unexpected == [9999], got {unexpected:?}"));
    }
    let pending = storage
        .pending_migrations()
        .await
        .map_err(|e| format!("pending_migrations failed: {e}"))?;
    if !pending.is_empty() {
        return Err(format!(
            "schema ahead must not look pending too: {pending:?}"
        ));
    }
    pool.close().await;

    // --- 1. no escape hatch: refuse to start ---------------------------
    let api_port = free_port();
    let stats_port = free_port();
    let mcp_port = free_port();
    let (mut server, log_path) = spawn_server(db_url, api_port, stats_port, mcp_port, &[])?;
    let status = server.wait_for_exit(Duration::from_secs(30)).await;
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    match status {
        None => {
            return Err(format!(
                "server was still running 30s after a schema-ahead database; log:\n{log}"
            ))
        }
        Some(status) if status.success() => {
            return Err(format!("server exited 0 despite schema ahead; log:\n{log}"))
        }
        Some(_) => {}
    }
    if !log.contains("database schema is ahead of this build") {
        return Err(format!("refusal message missing from the log:\n{log}"));
    }
    if !log.contains("not in this binary: [9999]; deploy a newer build or restore a backup") {
        return Err(format!(
            "refusal message did not match the contract wording:\n{log}"
        ));
    }

    // --- 2. escape hatch: warn and serve --------------------------------
    let api_port = free_port();
    let stats_port = free_port();
    let mcp_port = free_port();
    let api = format!("http://127.0.0.1:{api_port}");
    let (mut server, log_path) = spawn_server(
        db_url,
        api_port,
        stats_port,
        mcp_port,
        &[
            ("PLATFORM_ALLOW_SCHEMA_AHEAD", "1"),
            // The migration Job ran against a newer schema; this build must
            // not try to migrate (sqlx would reject the unknown version).
            ("PLATFORM_SKIP_MIGRATE", "1"),
        ],
    )?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| format!("could not build the HTTP client: {e}"))?;
    let started = Instant::now();
    loop {
        if let Some(status) = server.try_wait() {
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!(
                "server exited ({status}) even though PLATFORM_ALLOW_SCHEMA_AHEAD was set; log:\n{log}"
            ));
        }
        if let Ok(response) = client.get(format!("{api}/api/v1/health")).send().await {
            if response.status().is_success() {
                return Ok(());
            }
        }
        if started.elapsed() > Duration::from_secs(30) {
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!(
                "server never became healthy with PLATFORM_ALLOW_SCHEMA_AHEAD set; log:\n{log}"
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

// --- fixtures ---------------------------------------------------------------

async fn create_database(
    meta_opts: &PgConnectOptions,
) -> Result<(PgConnectOptions, String), String> {
    let name = format!("c2_schema_ahead_{}", uuid::Uuid::new_v4().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(meta_opts.clone().database("postgres"))
        .await
        .map_err(|e| format!("could not connect to the postgres maintenance database: {e}"))?;
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
        .execute(&admin)
        .await
        .map_err(|e| format!("could not create the throwaway database: {e}"))?;
    Ok((meta_opts.clone().database(&name), name))
}

async fn drop_database(meta_opts: &PgConnectOptions, name: &str) -> Result<(), String> {
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(meta_opts.clone().database("postgres"))
        .await
        .map_err(|e| format!("could not connect to drop the database: {e}"))?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .map_err(|e| format!("could not drop the throwaway database: {e}"))?;
    Ok(())
}

/// Swap the database name in a PostgreSQL URL, keeping query parameters.
fn database_url(base: &str, database: &str) -> Result<String, String> {
    let (prefix, rest) = base
        .rsplit_once('/')
        .ok_or_else(|| "TEST_DATABASE_URL has no database path".to_string())?;
    Ok(match rest.split_once('?') {
        Some((_, query)) => format!("{prefix}/{database}?{query}"),
        None => format!("{prefix}/{database}"),
    })
}

fn spawn_server(
    db_url: &str,
    api_port: u16,
    stats_port: u16,
    mcp_port: u16,
    extra_env: &[(&str, &str)],
) -> Result<(ServerGuard, PathBuf), String> {
    let config_path = temp_path("config", "yaml");
    std::fs::write(
        &config_path,
        server_config(db_url, api_port, stats_port, mcp_port),
    )
    .map_err(|e| format!("could not write the server config: {e}"))?;
    let log_path = temp_path("server", "log");
    let log = File::create(&log_path).map_err(|e| format!("could not open the log: {e}"))?;
    let stderr = log
        .try_clone()
        .map_err(|e| format!("could not duplicate the log handle: {e}"))?;

    let mut command = Command::new(env!("CARGO_BIN_EXE_platform-server"));
    command
        .arg("--config")
        .arg(&config_path)
        .env("PLATFORM_MASTER_KEY", key_b64())
        .env("RUST_LOG", "info")
        .env_remove("PLATFORM_ALLOW_SCHEMA_AHEAD")
        .env_remove("PLATFORM_SKIP_MIGRATE")
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr));
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let child = command
        .spawn()
        .map_err(|e| format!("could not start platform-server: {e}"))?;
    Ok((ServerGuard(Some(child)), log_path))
}

fn server_config(db_url: &str, api: u16, stats: u16, mcp: u16) -> String {
    format!(
        "server:\n  addr: \"127.0.0.1:{api}\"\n  request_timeout_secs: 30\n\
         stats:\n  addr: \"127.0.0.1:{stats}\"\n\
         database:\n  url: \"{db_url}\"\n  max_connections: 5\n  acquire_timeout_secs: 5\n\
         auth:\n  jwt_secret: \"c2-schema-ahead-test-secret\"\n  jwt_ttl_secs: 3600\n\
         mcp:\n  http_addr: \"127.0.0.1:{mcp}\"\n  query_timeout_secs: 15\n\
         logging:\n  level: \"warn\"\n  format: \"plain\"\n"
    )
}

fn key_b64() -> String {
    STANDARD.encode([0x42u8; 32])
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .expect("could not reserve a local port")
}

fn temp_path(stem: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!("c2-{stem}-{}.{ext}", uuid::Uuid::new_v4().simple()))
}

/// Kills the child on drop so a failing assertion never leaves a server running.
struct ServerGuard(Option<Child>);

impl ServerGuard {
    /// Poll until the process exits; `None` means it is still running.
    async fn wait_for_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let started = Instant::now();
        loop {
            if let Some(status) = self.try_wait() {
                return Some(status);
            }
            if started.elapsed() > timeout {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        match self.0.as_mut() {
            Some(child) => child.try_wait().ok().flatten(),
            None => None,
        }
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
