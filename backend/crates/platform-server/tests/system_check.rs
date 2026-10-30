//! C3 self-check endpoint (interfaces §31): readiness must reflect dependencies.
//!
//! Real binary + a throwaway PostgreSQL database. Two scenarios share the same
//! database:
//!   1. writable `audit.archive_dir` -> 200, every check ok;
//!   2. unwritable `audit.archive_dir` -> 503, `status=degraded`, and **only**
//!      that check fails (the others must stay ok, which is what separates a
//!      per-item verdict from an early bail-out).
//!
//! Requires TEST_DATABASE_URL, matching the db-tests stage; skipped when unset.

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use platform_storage::migrator;
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection};

use std::io::Write;

/// Hard ceiling for the whole scenario, so a wedged server cannot hang CI.
const WATCHDOG: Duration = Duration::from_secs(180);

#[tokio::test]
async fn system_check_reports_ok_and_degraded() {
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
    let outcome = run_scenarios(&db_opts, &db_url, &db_name).await;
    let _ = drop_database(&meta_opts, &db_name).await;
    outcome
}

async fn run_scenarios(
    db_opts: &PgConnectOptions,
    db_url: &str,
    db_name: &str,
) -> Result<(), String> {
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
    pool.close().await;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("could not build the HTTP client: {e}"))?;

    // --- 1. healthy: writable archive_dir ---------------------------------
    let archive =
        std::env::temp_dir().join(format!("c3-archive-{}", uuid::Uuid::new_v4().simple()));
    let (mut server, api, _mcp) = start(db_url, Some(&archive), "")?;
    let (status, body) = wait_for_check(&client, &mut server, &api).await?;
    server.stop();

    if status != 200 {
        return Err(format!(
            "healthy server must answer 200, got {status}: {body}"
        ));
    }
    let report = &body["data"];
    if report["status"] != "ok" {
        return Err(format!("healthy server must report ok: {body}"));
    }
    let names: Vec<&str> = report["checks"]
        .as_array()
        .ok_or_else(|| format!("checks must be an array: {body}"))?
        .iter()
        .map(|check| check["name"].as_str().unwrap_or_default())
        .collect();
    if names
        != [
            "database",
            "schema",
            "master_key",
            "archive_dir",
            "pools",
            "leader",
        ]
    {
        return Err(format!(
            "check names/order are part of §31.2, got {names:?}"
        ));
    }
    if body.to_string().contains(db_name) || body.to_string().contains("SELECT") {
        return Err(format!("the report leaks internals: {body}"));
    }

    // --- 2. degraded: archive_dir cannot be created/written ---------------
    let unwritable = PathBuf::from("/proc/self/c3-not-writable");
    let (mut server, api, _mcp) = start(db_url, Some(&unwritable), "")?;
    let (status, body) = wait_for_check(&client, &mut server, &api).await?;
    server.stop();

    if status != 503 {
        return Err(format!(
            "an unwritable archive_dir must answer 503, got {status}: {body}"
        ));
    }
    let checks = body["data"]["checks"]
        .as_array()
        .ok_or_else(|| format!("checks must be an array: {body}"))?;
    let failed: Vec<&str> = checks
        .iter()
        .filter(|check| check["ok"] != true)
        .map(|check| check["name"].as_str().unwrap_or_default())
        .collect();
    if failed != ["archive_dir"] {
        return Err(format!(
            "only archive_dir may fail (per-item verdict), got {failed:?}: {body}"
        ));
    }
    if body["data"]["status"] != "degraded" {
        return Err(format!("status must be degraded: {body}"));
    }

    // --- 3. role=data 且锁被外部持有 -> standby（§35.2 / §35.6）----------
    // 反向：去掉 `role=data` 的持锁门禁后，这里会 bind 3001，`port_open` 断言立刻变红。
    let mut holder = PgConnection::connect(db_url)
        .await
        .map_err(|e| format!("could not open the lock-holder connection: {e}"))?;
    let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtext($1))")
        .bind("dataaigateway:dataplane")
        .fetch_one(&mut holder)
        .await
        .map_err(|e| format!("could not take the data-plane lock: {e}"))?;
    if !held {
        return Err("the data-plane lock was already taken; cannot stage a standby".into());
    }

    let role_data = "runtime:\n  role: data\n";
    let (mut standby, api, mcp_port) = start(db_url, Some(&archive), role_data)?;
    let (status, body) = wait_for_check(&client, &mut standby, &api).await?;
    if status != 503 {
        standby.stop();
        return Err(format!(
            "a standby (data role without the lock) must answer 503, got {status}: {body}"
        ));
    }
    let checks = body["data"]["checks"]
        .as_array()
        .ok_or_else(|| format!("checks must be an array: {body}"))?;
    let failed: Vec<&str> = checks
        .iter()
        .filter(|check| check["ok"] != true)
        .map(|check| check["name"].as_str().unwrap_or_default())
        .collect();
    if failed != ["leader"] {
        standby.stop();
        return Err(format!(
            "on a standby only the leader item may fail, got {failed:?}: {body}"
        ));
    }
    let detail = checks
        .iter()
        .find(|check| check["name"] == "leader")
        .and_then(|check| check["detail"].as_str())
        .unwrap_or_default();
    if detail != "standby" {
        standby.stop();
        return Err(format!(
            "leader detail must be standby, got {detail:?}: {body}"
        ));
    }
    if port_open(mcp_port) {
        standby.stop();
        return Err(format!(
            "a standby must not listen on the MCP port {mcp_port} (the lock gate is missing)"
        ));
    }

    // --- 4. 释放锁 -> 在 ≤2 个探针周期内接管 3001 并翻绿 ------------------
    // 数据面锁的竞争间隔是 5s（DATA_PLANE_TICK），30s 是宽松上界。
    drop(holder);
    let started = Instant::now();
    let mut took_over = false;
    while started.elapsed() < Duration::from_secs(30) {
        let (status, body) = wait_for_check(&client, &mut standby, &api).await?;
        if status == 200 && port_open(mcp_port) {
            let detail = body["data"]["checks"]
                .as_array()
                .and_then(|checks| checks.iter().find(|check| check["name"] == "leader"))
                .and_then(|check| check["detail"].as_str())
                .unwrap_or_default();
            if detail != "leader" {
                standby.stop();
                return Err(format!(
                    "leader detail must be leader after takeover: {body}"
                ));
            }
            took_over = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    standby.stop();
    if !took_over {
        return Err(format!(
            "standby did not take over within 30s after the lock was released (port {mcp_port})"
        ));
    }

    let _ = std::fs::remove_dir_all(&archive);
    Ok(())
}

/// 判断某端口是否有人在监听（standby 断言用）。
fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

/// Poll `/api/v1/system/check` until the server answers (200 or 503), so a
/// slow start does not look like a verdict.
async fn wait_for_check(
    client: &reqwest::Client,
    server: &mut ServerGuard,
    api: &str,
) -> Result<(u16, Value), String> {
    let started = Instant::now();
    loop {
        if let Some(status) = server.try_wait() {
            let log = std::fs::read_to_string(server.log_path()).unwrap_or_default();
            return Err(format!(
                "server exited ({status}) before answering; log:\n{log}"
            ));
        }
        if let Ok(response) = client
            .get(format!("{api}/api/v1/system/check"))
            .send()
            .await
        {
            let status = response.status().as_u16();
            if status == 200 || status == 503 {
                let body = response
                    .json::<Value>()
                    .await
                    .map_err(|e| format!("check body is not JSON: {e}"))?;
                return Ok((status, body));
            }
        }
        if started.elapsed() > Duration::from_secs(30) {
            let log = std::fs::read_to_string(server.log_path()).unwrap_or_default();
            return Err(format!("server never answered /system/check; log:\n{log}"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

// --- fixtures ---------------------------------------------------------------

async fn create_database(
    meta_opts: &PgConnectOptions,
) -> Result<(PgConnectOptions, String), String> {
    let name = format!("c3_selfcheck_{}", uuid::Uuid::new_v4().simple());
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

fn start(
    db_url: &str,
    archive_dir: Option<&PathBuf>,
    extra_yaml: &str,
) -> Result<(ServerGuard, String, u16), String> {
    let api_port = free_port();
    let stats_port = free_port();
    let mcp_port = free_port();
    let api = format!("http://127.0.0.1:{api_port}");

    let config_path = temp_path("config", "yaml");
    let mut file =
        File::create(&config_path).map_err(|e| format!("could not write the config: {e}"))?;
    file.write_all(
        server_config(
            db_url,
            api_port,
            stats_port,
            mcp_port,
            archive_dir,
            extra_yaml,
        )
        .as_bytes(),
    )
    .map_err(|e| format!("could not write the config: {e}"))?;

    let log_path = temp_path("server", "log");
    let log = File::create(&log_path).map_err(|e| format!("could not open the log: {e}"))?;
    let stderr = log
        .try_clone()
        .map_err(|e| format!("could not duplicate the log handle: {e}"))?;

    let child = Command::new(env!("CARGO_BIN_EXE_platform-server"))
        .arg("--config")
        .arg(&config_path)
        .env("PLATFORM_MASTER_KEY", key_b64())
        .env("RUST_LOG", "info")
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|e| format!("could not start platform-server: {e}"))?;
    Ok((
        ServerGuard {
            child: Some(child),
            log_path,
        },
        api,
        mcp_port,
    ))
}

fn server_config(
    db_url: &str,
    api: u16,
    stats: u16,
    mcp: u16,
    archive_dir: Option<&PathBuf>,
    extra_yaml: &str,
) -> String {
    let audit = match archive_dir {
        Some(dir) => format!(
            "audit:\n  enabled: false\n  archive_dir: \"{}\"\n",
            dir.display()
        ),
        None => String::new(),
    };
    format!(
        "server:\n  addr: \"127.0.0.1:{api}\"\n  request_timeout_secs: 30\n\
         stats:\n  addr: \"127.0.0.1:{stats}\"\n\
         database:\n  url: \"{db_url}\"\n  max_connections: 5\n  acquire_timeout_secs: 5\n\
         auth:\n  jwt_secret: \"c3-self-check-test-secret\"\n  jwt_ttl_secs: 3600\n\
         mcp:\n  http_addr: \"127.0.0.1:{mcp}\"\n  query_timeout_secs: 15\n\
         logging:\n  level: \"warn\"\n  format: \"plain\"\n{audit}{extra_yaml}"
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
    std::env::temp_dir().join(format!("c3-{stem}-{}.{ext}", uuid::Uuid::new_v4().simple()))
}

/// Kills the child on drop so a failing assertion never leaves a server running.
struct ServerGuard {
    child: Option<Child>,
    log_path: PathBuf,
}

impl ServerGuard {
    fn log_path(&self) -> &std::path::Path {
        &self.log_path
    }

    fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        self.child
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten())
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.stop();
    }
}
