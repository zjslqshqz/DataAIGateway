//! §34.1 跨副本收敛（DoD）：在 A 上改工具策略，B 必须在**一个对账周期（30s）**内看到。
//!
//! 两个真实 platform-server 共享一个一次性 PostgreSQL：
//!   1. 启动前插入一个 SQLite 数据源，两个进程的启动 reconcile 都会加载它；
//!   2. 登录 A 调用 PUT /api/v1/mcp/tools/{id}_list_tables/policy 关掉该工具；
//!   3. B 的 GET /api/v1/mcp/tools 必须在 60s（两个 30s 周期余量）内不再包含它。
//!
//! 反向：去掉 main.rs 里的 run_state_sync_loop ⇒ B 永远保持旧快照，本用例变红。
//!
//! 需要 TEST_DATABASE_URL（scratch 库）；未设置时跳过。

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use platform_storage::migrator;
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

const WATCHDOG: Duration = Duration::from_secs(240);
const CONVERGENCE: Duration = Duration::from_secs(60);
const ADMIN_PASSWORD: &str = "conv-test-admin-password";

#[tokio::test]
async fn policy_change_reaches_the_other_replica_within_one_tick() {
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

    // 启动前插入：两个进程的启动 reconcile 都能加载它，本用例只考察版本收敛。
    sqlx::query(
        "INSERT INTO tenants (id, name) VALUES ('default', 'Default') ON CONFLICT (id) DO NOTHING",
    )
    .execute(&pool)
    .await
    .map_err(|e| format!("could not seed the default tenant: {e}"))?;

    let id = format!("conv-{}", uuid::Uuid::new_v4().simple());
    let sqlite_path = std::env::temp_dir().join(format!("{id}.db"));
    File::create(&sqlite_path).map_err(|e| format!("could not create {sqlite_path:?}: {e}"))?;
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
    pool.close().await;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("could not build the HTTP client: {e}"))?;

    let mut a = start(db_url)?;
    wait_healthy(&client, &mut a).await?;
    let mut b = start(db_url)?;
    wait_healthy(&client, &mut b).await?;

    let token = login(&client, &a.api).await?;
    let tool = format!("{id}_list_tables");

    // 两个进程的启动 reconcile 都已经加载该数据源。
    wait_tool(
        &client,
        &a.api,
        &token,
        &tool,
        true,
        Duration::from_secs(20),
    )
    .await?;
    wait_tool(
        &client,
        &b.api,
        &token,
        &tool,
        true,
        Duration::from_secs(20),
    )
    .await?;

    // --- 在 A 上关掉该工具 --------------------------------------------
    let response = client
        .put(format!("{}/api/v1/mcp/tools/{tool}/policy", a.api))
        .bearer_auth(&token)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .map_err(|e| format!("could not PUT the policy: {e}"))?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("PUT policy failed with {status}: {body}"));
    }

    // 写入方自己立即生效。
    wait_tool(
        &client,
        &a.api,
        &token,
        &tool,
        false,
        Duration::from_secs(10),
    )
    .await?;
    // 另一个副本最多一个对账周期（30s）后跟上。
    wait_tool(&client, &b.api, &token, &tool, false, CONVERGENCE).await?;

    a.stop();
    b.stop();
    let _ = std::fs::remove_file(&sqlite_path);
    Ok(())
}

/// 轮询 tools 列表，直到 (包含|不包含) 该工具。
async fn wait_tool(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    tool: &str,
    present: bool,
    budget: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + budget;
    let mut last = String::from("<none>");
    loop {
        let response = client
            .get(format!("{base}/api/v1/mcp/tools"))
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| format!("could not GET tools from {base}: {e}"))?;
        if response.status().is_success() {
            let body: Value = response
                .json()
                .await
                .map_err(|e| format!("tools body is not JSON: {e}"))?;
            let names: Vec<String> = body["data"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item["name"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let found = names.iter().any(|name| name == tool);
            if found == present {
                return Ok(());
            }
            last = names.join(",");
        }
        if Instant::now() > deadline {
            return Err(format!(
                "tool {tool} stayed {} on {base} beyond {budget:?} (tools: {last})",
                if present { "absent" } else { "present" }
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn login(client: &reqwest::Client, base: &str) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let response = client
            .post(format!("{base}/api/v1/auth/login"))
            .json(&json!({ "username": "admin", "password": ADMIN_PASSWORD }))
            .send()
            .await;
        if let Ok(response) = response {
            if response.status().is_success() {
                let body: Value = response
                    .json()
                    .await
                    .map_err(|e| format!("login body is not JSON: {e}"))?;
                if let Some(token) = body["data"]["token"].as_str() {
                    return Ok(token.to_string());
                }
            }
        }
        if Instant::now() > deadline {
            return Err("could not log in as the bootstrap admin".to_string());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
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
    let name = format!("c3_convergence_{}", uuid::Uuid::new_v4().simple());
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
        .env("PLATFORM_BOOTSTRAP_ADMIN_PASSWORD", ADMIN_PASSWORD)
        .env("PROBE_DB_PASSWORD", "probe-password")
        .env("RUST_LOG", "info")
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|e| format!("could not start platform-server: {e}"))?;

    Ok(Server {
        child: Some(child),
        api,
        log_path,
    })
}

fn server_config(db_url: &str, api: u16, stats: u16, mcp: u16) -> String {
    format!(
        "server:\n  addr: \"127.0.0.1:{api}\"\n  request_timeout_secs: 30\n\
         stats:\n  addr: \"127.0.0.1:{stats}\"\n\
         database:\n  url: \"{db_url}\"\n  max_connections: 5\n  acquire_timeout_secs: 5\n\
         auth:\n  jwt_secret: \"c3-convergence-test-secret\"\n  jwt_ttl_secs: 3600\n\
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
        "c3-convergence-{stem}-{}.{ext}",
        uuid::Uuid::new_v4().simple()
    ))
}
