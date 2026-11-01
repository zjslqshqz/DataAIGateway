//! §34.2 (修订 2026-11-01): 进程本地的后台循环必须**每副本执行**，全局副作用
//! （审计保留清理）才由 worker 锁选主。
//!
//! 两个真实的 platform-server 进程共享同一个一次性 PostgreSQL：
//!   1. 恰好一个进程报告 platform_background_leader == 1（单写者仍然成立）；
//!   2. 另一个（follower）**也要** reconcile 启动后新插入的数据源，可从它的
//!      platform_datasource_pool_reload_total{datasource="..."} 观察到。
//!
//! 反向：把 run_reconcile_loop 重新挂回 is_leader() ⇒ follower 永远不出指标，
//! 本用例必须变红。
//!
//! 需要 TEST_DATABASE_URL（scratch 库）；未设置时跳过，与 db-tests 其它用例一致。

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use platform_storage::migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// 硬上限：卡住的进程不能让 CI 一直挂着。
const WATCHDOG: Duration = Duration::from_secs(240);
/// 选主收敛（worker 锁 tick 30s，留两轮余量）。
const LEADER_WAIT: Duration = Duration::from_secs(60);
/// reconcile 周期 30s，留三轮余量。
const TICK_WAIT: Duration = Duration::from_secs(90);

const LEADER_GAUGE: &str = "platform_background_leader{lock=\"dataaigateway:worker\"}";

#[tokio::test]
async fn follower_reconciles_within_one_tick() {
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
    let outcome = run_scenario(&db_opts, &db_url).await;
    let _ = drop_database(&meta_opts, &db_name).await;
    outcome
}

async fn run_scenario(db_opts: &PgConnectOptions, db_url: &str) -> Result<(), String> {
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

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("could not build the HTTP client: {e}"))?;

    // 顺序启动：两个进程同时跑 migrator 会互相等锁。
    let mut first = start(db_url)?;
    wait_healthy(&client, &mut first).await?;
    let mut second = start(db_url)?;
    wait_healthy(&client, &mut second).await?;

    // --- 1. 恰好一个 worker leader ------------------------------------
    let deadline = Instant::now() + LEADER_WAIT;
    let (leader_url, follower_url) = loop {
        let a = fetch_metrics(&client, &first.stats).await?;
        let b = fetch_metrics(&client, &second.stats).await?;
        let av = gauge(&a, LEADER_GAUGE);
        let bv = gauge(&b, LEADER_GAUGE);
        if let (Some(av), Some(bv)) = (av, bv) {
            if av + bv == 1.0 {
                break if av == 1.0 {
                    (first.stats.clone(), second.stats.clone())
                } else {
                    (second.stats.clone(), first.stats.clone())
                };
            }
            if av + bv > 1.0 {
                return Err(format!(
                    "both replicas claim the worker lock (a={av}, b={bv}) — single writer broken"
                ));
            }
        }
        if Instant::now() > deadline {
            return Err(format!(
                "no single worker leader within {LEADER_WAIT:?} (a={av:?}, b={bv:?})"
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let _ = leader_url;

    // --- 2. 启动后插入的数据源，follower 也必须 reconcile --------------
    sqlx::query(
        "INSERT INTO tenants (id, name) VALUES ('default', 'Default') ON CONFLICT (id) DO NOTHING",
    )
    .execute(&pool)
    .await
    .map_err(|e| format!("could not seed the default tenant: {e}"))?;

    let id = format!("probe-{}", uuid::Uuid::new_v4().simple());
    let sqlite_path = std::env::temp_dir().join(format!("{id}.db"));
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, database, credential_ref, pool_config) \
         VALUES ($1, 'default', $1, 'sqlite', $2, $3::jsonb, '{}'::jsonb)",
    )
    .bind(&id)
    .bind(sqlite_path.to_string_lossy().to_string())
    .bind("{\"type\":\"env\",\"var\":\"PROBE_DB_PASSWORD\"}")
    .execute(&pool)
    .await
    .map_err(|e| format!("could not insert the probe data source: {e}"))?;

    let needle = format!("platform_datasource_pool_reload_total{{datasource=\"{id}\"");
    let deadline = Instant::now() + TICK_WAIT;
    loop {
        let text = fetch_metrics(&client, &follower_url).await?;
        if text.contains(&needle) {
            break;
        }
        if Instant::now() > deadline {
            return Err(format!(
                "the follower never reconciled {id} within {TICK_WAIT:?}: \
                 process-local loops must run on every replica (interfaces §34.2)"
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    first.stop();
    second.stop();
    let _ = std::fs::remove_file(&sqlite_path);
    pool.close().await;
    Ok(())
}

// --- fixtures ---------------------------------------------------------------

async fn fetch_metrics(client: &reqwest::Client, base: &str) -> Result<String, String> {
    client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .map_err(|e| format!("could not scrape {base}/metrics: {e}"))?
        .text()
        .await
        .map_err(|e| format!("could not read {base}/metrics: {e}"))
}

/// 取一条 gauge 的最后一个字段（Prometheus 文本格式：name{labels} 1）。
fn gauge(text: &str, needle: &str) -> Option<f64> {
    text.lines()
        .find(|line| line.starts_with(needle))
        .and_then(|line| line.rsplit(' ').next())
        .and_then(|value| value.parse().ok())
}

async fn wait_healthy(client: &reqwest::Client, server: &mut Server) -> Result<(), String> {
    let started = Instant::now();
    loop {
        if let Some(status) = server.try_wait() {
            let log = std::fs::read_to_string(server.log_path()).unwrap_or_default();
            return Err(format!(
                "server exited ({status}) before becoming healthy; log:\n{log}"
            ));
        }
        if let Ok(response) = client
            .get(format!("{}/api/v1/health", server.api))
            .send()
            .await
        {
            if response.status().is_success() {
                return Ok(());
            }
        }
        if started.elapsed() > Duration::from_secs(30) {
            let log = std::fs::read_to_string(server.log_path()).unwrap_or_default();
            return Err(format!("server never became healthy; log:\n{log}"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn create_database(
    meta_opts: &PgConnectOptions,
) -> Result<(PgConnectOptions, String), String> {
    let name = format!("c3_per_replica_{}", uuid::Uuid::new_v4().simple());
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

/// 只替换 URL 里的库名，保留 query 参数。
fn database_url(base: &str, database: &str) -> Result<String, String> {
    let (prefix, rest) = base
        .rsplit_once('/')
        .ok_or_else(|| "TEST_DATABASE_URL has no database path".to_string())?;
    Ok(match rest.split_once('?') {
        Some((_, query)) => format!("{prefix}/{database}?{query}"),
        None => format!("{prefix}/{database}"),
    })
}

struct Server {
    child: Option<Child>,
    api: String,
    stats: String,
    log_path: PathBuf,
}

impl Server {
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

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start(db_url: &str) -> Result<Server, String> {
    let api_port = free_port();
    let stats_port = free_port();
    let mcp_port = free_port();
    let api = format!("http://127.0.0.1:{api_port}");
    let stats = format!("http://127.0.0.1:{stats_port}");

    let config_path = temp_path("config", "yaml");
    let mut file =
        File::create(&config_path).map_err(|e| format!("could not write the config: {e}"))?;
    file.write_all(server_config(db_url, api_port, stats_port, mcp_port).as_bytes())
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
        // env 型凭证：reconcile 解析它；SQLite 不使用密码，但解析必须成功。
        .env("PROBE_DB_PASSWORD", "probe-password")
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|e| format!("could not start platform-server: {e}"))?;

    Ok(Server {
        child: Some(child),
        api,
        stats,
        log_path,
    })
}

fn server_config(db_url: &str, api: u16, stats: u16, mcp: u16) -> String {
    format!(
        "server:\n  addr: \"127.0.0.1:{api}\"\n  request_timeout_secs: 30\n\
         stats:\n  addr: \"127.0.0.1:{stats}\"\n\
         database:\n  url: \"{db_url}\"\n  max_connections: 5\n  acquire_timeout_secs: 5\n\
         auth:\n  jwt_secret: \"c3-per-replica-test-secret\"\n  jwt_ttl_secs: 3600\n\
         mcp:\n  http_addr: \"127.0.0.1:{mcp}\"\n  query_timeout_secs: 15\n\
         runtime:\n  leadership_enabled: true\n  role: all\n\
         audit:\n  enabled: false\n\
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
    std::env::temp_dir().join(format!(
        "c3-per-replica-{stem}-{}.{ext}",
        uuid::Uuid::new_v4().simple()
    ))
}
