//! BE5 end-to-end: a master-key rotation run by platform-cli reaches a
//! **running** platform-server within one 30s reconcile tick
//! (docs/interfaces.md §9.5.1) — no restart, no stale pool left behind.
//!
//! Everything here is real: two PostgreSQL databases (the platform metadata and
//! a governed target), the platform-server binary started with the **new** key,
//! the platform-cli credential reencrypt binary, the Prometheus endpoint the
//! server exposes, and an admin-API tool call that runs an actual query through
//! the rebuilt pool.
//!
//! Requires TEST_DATABASE_URL (a **scratch** metadata database; the suite writes
//! and then removes its own rows). The target database comes from
//! TEST_TARGET_DATABASE_URL when set, otherwise a throwaway database is created
//! on the same server and dropped afterwards. Skipped when the URL is unset or
//! unreachable, matching platform-cli/tests/reencrypt_pg.rs.
//!
//! platform-cli must be built next to the test binary — any cargo test
//! --workspace does that, as does cargo build -p platform-cli.

use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use platform_core::{DataSourceStatus, DatabaseType, Role};
use platform_datasource::{CredentialCipher, CredentialRef, MasterKey};
use platform_storage::{
    DataSourceRecord, DataSourceRepo, NewTenant, NewUser, TenantRepo, UserRepo,
};
use secrecy::ExposeSecret;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// Hard ceiling for the whole scenario, so a stuck server or poll can never
/// hang CI forever.
const WATCHDOG: Duration = Duration::from_secs(180);

/// The contract promises <=30s; one tick of slack absorbs the polling
/// granularity and the CLI's own runtime.
const HEAL_BUDGET: Duration = Duration::from_secs(35);

/// Old and new master keys (distinct 32-byte values, base64-encoded).
const OLD_KEY: u8 = 0x5a;
const NEW_KEY: u8 = 0xa5;

const ADMIN_PASSWORD: &str = "be5-e2e-admin-password";
const SEEDED_TABLE: &str = "seeded_be5";

#[tokio::test]
async fn rotation_self_heals_a_running_server_pool() {
    // The watchdog wraps the whole body: timeout cancels the scenario instead of
    // letting a wedged poll block the test binary.
    match tokio::time::timeout(WATCHDOG, scenario()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => panic!("scenario failed: {e}"),
        Err(_) => panic!("scenario exceeded the {WATCHDOG:?} watchdog"),
    }
}

async fn scenario() -> Result<(), String> {
    let Some(meta_url) = std::env::var("TEST_DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
    else {
        eprintln!("skipping: TEST_DATABASE_URL is not set (needs a scratch PostgreSQL)");
        return Ok(());
    };

    let meta_opts = match PgConnectOptions::from_str(&meta_url) {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("skipping: TEST_DATABASE_URL is not a PostgreSQL URL: {e}");
            return Ok(());
        }
    };
    let Ok(meta) = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(meta_opts.clone())
        .await
    else {
        eprintln!("skipping: TEST_DATABASE_URL is unreachable");
        return Ok(());
    };
    if let Err(e) = platform_storage::migrator().run(&meta).await {
        eprintln!("skipping: could not migrate TEST_DATABASE_URL: {e}");
        return Ok(());
    }

    // --- the governed target database ---------------------------------
    let (target_opts, created_db) = match target_database(&meta_opts).await {
        Ok(pair) => pair,
        Err(reason) => {
            eprintln!("skipping: {reason}");
            return Ok(());
        }
    };
    let target_host = target_opts.get_host().to_string();
    let target_url = std::env::var("TEST_TARGET_DATABASE_URL").unwrap_or_else(|_| meta_url.clone());
    let Some(target_password) = password_from_url(&target_url) else {
        eprintln!("skipping: the target database URL carries no password");
        return Ok(());
    };
    let target_port = target_opts.get_port();
    let target_name = target_opts.get_database().unwrap_or("postgres").to_string();
    let target_user = target_opts.get_username().to_string();

    let Ok(target) = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(target_opts.clone())
        .await
    else {
        eprintln!("skipping: the target database is unreachable");
        return Ok(());
    };
    sqlx::query("CREATE TABLE IF NOT EXISTS seeded_be5 (id INT PRIMARY KEY, name TEXT)")
        .execute(&target)
        .await
        .map_err(|e| format!("could not seed the target table: {e}"))?;

    // --- seed a tenant, an admin and a v1 data source ------------------
    let tenant = format!("be5-{}", uuid::Uuid::new_v4().simple());
    let ds_id = format!("{tenant}-pg");
    let admin_user = "be5admin";

    TenantRepo::new(meta.clone())
        .create(NewTenant::new(tenant.clone(), tenant.clone()))
        .await
        .map_err(|e| format!("could not create the tenant: {e}"))?;
    let password_hash = platform_auth::hash_password(ADMIN_PASSWORD)
        .map_err(|e| format!("could not hash the admin password: {e}"))?;
    UserRepo::new(meta.clone())
        .create(NewUser::new(
            uuid::Uuid::new_v4().to_string(),
            tenant.clone(),
            admin_user,
            password_hash,
            Role::Admin,
        ))
        .await
        .map_err(|e| format!("could not create the admin: {e}"))?;

    // The stored credential is at version 1 and encrypted with the OLD key —
    // exactly the state a rotation is supposed to migrate away from.
    let old_cipher = CredentialCipher::with_version(
        MasterKey::from_base64(&key_b64(OLD_KEY)).expect("valid old key"),
        1,
    );
    let reference = old_cipher
        .encrypt(&ds_id, &target_password)
        .map_err(|e| format!("could not encrypt the seed credential: {e}"))?;
    let CredentialRef::Encrypted { ciphertext, .. } = &reference else {
        unreachable!("encrypt always yields an encrypted reference")
    };
    let now = Utc::now();
    let record = DataSourceRecord {
        id: ds_id.clone(),
        tenant_id: tenant.clone(),
        name: "be5 target".to_string(),
        db_type: DatabaseType::Postgres,
        host: Some(target_host),
        port: Some(i32::from(target_port)),
        database: Some(target_name),
        username: Some(target_user),
        credential_ref: serde_json::to_value(&reference)
            .map_err(|e| format!("could not serialise the credential: {e}"))?,
        credential_enc: Some(ciphertext.clone()),
        key_version: Some(1),
        pool_config: json!({}),
        readonly: true,
        write_enabled: false,
        ssh_tunnel: None,
        ssh_secret_enc: None,
        ssh_key_version: None,
        allowed_schemas: vec![],
        status: DataSourceStatus::Enabled,
        created_at: now,
        updated_at: now,
        tags: Vec::new(),
    };
    let repo = DataSourceRepo::new(meta.clone());
    repo.save(&record)
        .await
        .map_err(|e| format!("could not seed the data source: {e}"))?;

    // --- start the real server with the NEW key ------------------------
    let api_port = free_port();
    let stats_port = free_port();
    let mcp_port = free_port();
    let api = format!("http://127.0.0.1:{api_port}");
    let stats = format!("http://127.0.0.1:{stats_port}");

    let config_path = temp_path("server", "yaml");
    std::fs::write(
        &config_path,
        server_config(&meta_url, api_port, stats_port, mcp_port),
    )
    .map_err(|e| format!("could not write the server config: {e}"))?;
    let log_path = temp_path("server", "log");
    let log = File::create(&log_path).map_err(|e| format!("could not open the server log: {e}"))?;
    let stderr = log
        .try_clone()
        .map_err(|e| format!("could not duplicate the server log handle: {e}"))?;

    let child = Command::new(env!("CARGO_BIN_EXE_platform-server"))
        .arg("--config")
        .arg(&config_path)
        .env("PLATFORM_MASTER_KEY", key_b64(NEW_KEY))
        // Which generation this process's key is: without it the server stamps
        // itself version 1 and rejects every rotated (v2) credential.
        .env("PLATFORM_MASTER_KEY_VERSION", "2")
        .env("RUST_LOG", "warn")
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|e| format!("could not start platform-server: {e}"))?;
    let mut server = ServerGuard(Some(child));

    if server.wait_healthy(&api).await.is_err() {
        return Err(format!(
            "platform-server never became healthy; log tail:\n{}",
            tail(&log_path)
        ));
    }

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("could not build the HTTP client: {e}"))?;

    // --- before the rotation: the source is genuinely unusable ----------
    let startup = scrape(&http, &stats).await?;
    let failed = counter(&startup, &ds_id, "failed");
    assert!(
        failed >= 1.0,
        "the startup pass should have failed on the v1 ciphertext under the v2 key, \
         outcome=failed is {failed}; metrics:\n{startup}"
    );
    assert_eq!(
        counter(&startup, &ds_id, "reloaded"),
        0.0,
        "nothing should be rebuilt before the rotation; metrics:\n{startup}"
    );

    let token = login(&http, &api, &tenant, admin_user).await?;
    let before = call_list_tables(&http, &api, &token, &ds_id).await?;
    assert_eq!(
        before.0, 404,
        "before the rotation the tool must be unusable (no pool), got {}: {}",
        before.0, before.1
    );
    // A bare 404 could also mean a wrong route; require the dispatcher's envelope
    // so this negative case proves the *tool* is unavailable, nothing else.
    assert!(
        before.1.contains("\"code\":404"),
        "the 404 must come from the MCP dispatcher, not a missing route; body: {}",
        before.1
    );

    // Wait for the first periodic pass so the CLI commits *just after* a tick;
    // otherwise a tick could read the pre-rotation row and the next attempt
    // would only come a full interval later (a flaky 60s measurement).
    server
        .wait_for_pass(&http, &stats, &ds_id, 2.0, Duration::from_secs(45))
        .await?;

    // --- rotate with the real CLI --------------------------------------
    let cli = cli_binary();
    let output = Command::new(&cli)
        .args([
            "credential",
            "reencrypt",
            "--from-version",
            "1",
            "--old-key",
            &key_b64(OLD_KEY),
            "--new-key",
            &key_b64(NEW_KEY),
            "--tenant",
            &tenant,
        ])
        .env("DATABASE_URL", &meta_url)
        .output()
        .map_err(|e| format!("could not run {}: {e}", cli.display()))?;
    let rotated_at = Instant::now();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "credential reencrypt failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("rotated 1 credential"),
        "expected exactly one rotation, stdout: {stdout}"
    );

    // --- the promise: the running server picks it up within one tick ----
    let mut healed = None;
    let mut last = String::new();
    while rotated_at.elapsed() < HEAL_BUDGET {
        let body = scrape(&http, &stats).await?;
        if counter(&body, &ds_id, "reloaded") >= 1.0 && gauge(&body, &ds_id) == 2.0 {
            healed = Some(rotated_at.elapsed());
            break;
        }
        last = body;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let Some(elapsed) = healed else {
        return Err(format!(
            "the pool did not self-heal within {HEAL_BUDGET:?} of the CLI exiting; \
             last metrics:\n{last}"
        ));
    };
    eprintln!(
        "self-heal observed {:.3}s after platform-cli credential reencrypt exited",
        elapsed.as_secs_f64()
    );

    // --- functional proof: a real query through the rebuilt pool -------
    let after = call_list_tables(&http, &api, &token, &ds_id).await?;
    assert_eq!(
        after.0, 200,
        "list_tables through the rebuilt pool failed: {}",
        after.1
    );
    assert!(
        after.1.contains(SEEDED_TABLE),
        "the tool call did not reach the target database, body: {}",
        after.1
    );

    // --- and the row really moved to v2 --------------------------------
    let rotated = repo
        .get(&ds_id)
        .await
        .map_err(|e| format!("could not reload the data source: {e}"))?
        .ok_or("the data source vanished after rotation")?;
    assert_eq!(rotated.key_version, Some(2));
    let rotated_ref = platform_datasource::parse_credential_ref(&rotated.credential_ref)
        .map_err(|e| format!("the rotated reference is invalid: {e}"))?;
    let new_cipher = CredentialCipher::with_version(
        MasterKey::from_base64(&key_b64(NEW_KEY)).expect("valid new key"),
        2,
    );
    assert_eq!(
        new_cipher
            .decrypt(&ds_id, &rotated_ref)
            .map_err(|e| format!("the new key cannot decrypt the rotated row: {e}"))?
            .expose_secret(),
        target_password
    );

    // --- cleanup -------------------------------------------------------
    server.stop();
    sqlx::query("DELETE FROM datasources WHERE id = $1")
        .bind(&ds_id)
        .execute(&meta)
        .await
        .map_err(|e| format!("could not delete the seeded data source: {e}"))?;
    sqlx::query("DELETE FROM users WHERE tenant_id = $1")
        .bind(&tenant)
        .execute(&meta)
        .await
        .map_err(|e| format!("could not delete the seeded user: {e}"))?;
    sqlx::query("DELETE FROM audit_logs WHERE tenant_id = $1")
        .bind(&tenant)
        .execute(&meta)
        .await
        .map_err(|e| format!("could not delete the seeded audit rows: {e}"))?;
    sqlx::query("DELETE FROM tenants WHERE id = $1")
        .bind(&tenant)
        .execute(&meta)
        .await
        .map_err(|e| format!("could not delete the seeded tenant: {e}"))?;
    drop(repo);
    drop(meta);

    if let Some(db) = created_db {
        drop_database(&meta_opts, &db).await?;
    }

    let _ = std::fs::remove_file(&config_path);
    let _ = std::fs::remove_file(&log_path);
    Ok(())
}

// --- fixtures ---------------------------------------------------------------

/// Resolve the target database: TEST_TARGET_DATABASE_URL when provided,
/// otherwise a throwaway database on the metadata server (created here, dropped
/// at the end).
async fn target_database(
    meta_opts: &PgConnectOptions,
) -> Result<(PgConnectOptions, Option<String>), String> {
    if let Some(url) = std::env::var("TEST_TARGET_DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
    {
        let opts = PgConnectOptions::from_str(&url)
            .map_err(|e| format!("TEST_TARGET_DATABASE_URL is not a PostgreSQL URL: {e}"))?;
        return Ok((opts, None));
    }

    let db = format!("be5_target_{}", uuid::Uuid::new_v4().simple());
    let Ok(admin) = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(meta_opts.clone().database("postgres"))
        .await
    else {
        return Err("could not connect to the postgres maintenance database".into());
    };
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{db}\"")))
        .execute(&admin)
        .await
        .map_err(|e| {
            format!("could not create the target database (set TEST_TARGET_DATABASE_URL): {e}")
        })?;
    Ok((meta_opts.clone().database(&db), Some(db)))
}

async fn drop_database(meta_opts: &PgConnectOptions, db: &str) -> Result<(), String> {
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(meta_opts.clone().database("postgres"))
        .await
        .map_err(|e| format!("could not connect to drop the target database: {e}"))?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .map_err(|e| format!("could not drop the target database: {e}"))?;
    Ok(())
}

fn server_config(meta_url: &str, api: u16, stats: u16, mcp: u16) -> String {
    format!(
        "server:\n  addr: \"127.0.0.1:{api}\"\n  request_timeout_secs: 30\n\
         stats:\n  addr: \"127.0.0.1:{stats}\"\n\
         database:\n  url: \"{meta_url}\"\n  max_connections: 5\n  acquire_timeout_secs: 5\n\
         auth:\n  jwt_secret: \"be5-e2e-jwt-secret\"\n  jwt_ttl_secs: 3600\n\
         mcp:\n  http_addr: \"127.0.0.1:{mcp}\"\n  query_timeout_secs: 15\n\
         logging:\n  level: \"warn\"\n  format: \"plain\"\n"
    )
}

fn key_b64(byte: u8) -> String {
    STANDARD.encode([byte; 32])
}

/// Extract the password from a PostgreSQL URL. PgConnectOptions has no getter,
/// and the seeded data source needs the plaintext to prove a real login.
/// Percent-encoded credentials are not supported (the test URLs are plain).
fn password_from_url(url: &str) -> Option<String> {
    let authority = url.split_once("://")?.1.split('/').next()?;
    let userinfo = authority.rsplit_once('@')?.0;
    let password = userinfo.split_once(':')?.1;
    (!password.is_empty()).then(|| password.to_string())
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .expect("could not reserve a local port")
}

fn temp_path(stem: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "be5-{stem}-{}.{ext}",
        uuid::Uuid::new_v4().simple()
    ))
}

/// platform-cli lives next to platform-server in target/<profile>/; the test
/// binary itself sits one level down in deps/.
fn cli_binary() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("target/<profile> directory")
        .to_path_buf();
    let cli = dir.join("platform-cli");
    assert!(
        cli.exists(),
        "{} is missing — run cargo build -p platform-cli (or cargo test --workspace) first",
        cli.display()
    );
    cli
}

fn tail(path: &Path) -> String {
    let mut text = String::new();
    if let Ok(mut file) = File::open(path) {
        let _ = file.read_to_string(&mut text);
    }
    let start = text.len().saturating_sub(4_000);
    text[start..].to_string()
}

// --- metrics ----------------------------------------------------------------

async fn scrape(http: &reqwest::Client, stats: &str) -> Result<String, String> {
    http.get(format!("{stats}/metrics"))
        .send()
        .await
        .map_err(|e| format!("could not scrape {stats}/metrics: {e}"))?
        .text()
        .await
        .map_err(|e| format!("could not read {stats}/metrics: {e}"))
}

fn counter(body: &str, datasource: &str, outcome: &str) -> f64 {
    sample(
        body,
        &format!("platform_datasource_pool_reload_total{{datasource=\"{datasource}\",outcome=\"{outcome}\"}}"),
    )
}

fn gauge(body: &str, datasource: &str) -> f64 {
    sample(
        body,
        &format!("platform_datasource_key_version{{datasource=\"{datasource}\"}}"),
    )
}

fn sample(body: &str, series: &str) -> f64 {
    body.lines()
        .find_map(|line| line.strip_prefix(series)?.trim_start().parse::<f64>().ok())
        .unwrap_or(0.0)
}

// --- HTTP calls -------------------------------------------------------------

async fn login(
    http: &reqwest::Client,
    api: &str,
    tenant: &str,
    username: &str,
) -> Result<String, String> {
    let response = http
        .post(format!("{api}/api/v1/auth/login"))
        .json(&json!({
            "username": username,
            "password": ADMIN_PASSWORD,
            "tenant": tenant,
        }))
        .send()
        .await
        .map_err(|e| format!("login request failed: {e}"))?;
    let status = response.status();
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("login response is not JSON: {e}"))?;
    if !status.is_success() {
        return Err(format!("login failed with {status}: {body}"));
    }
    body["data"]["token"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("login response has no token: {body}"))
}

/// POST /api/v1/mcp/tools/<id>_list_tables; returns (status, body).
async fn call_list_tables(
    http: &reqwest::Client,
    api: &str,
    token: &str,
    datasource: &str,
) -> Result<(u16, String), String> {
    let response = http
        .post(format!(
            "{api}/api/v1/mcp/tools/{datasource}_list_tables/call"
        ))
        .bearer_auth(token)
        .json(&json!({ "arguments": { "schema": "public" } }))
        .send()
        .await
        .map_err(|e| format!("tool call failed: {e}"))?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .await
        .map_err(|e| format!("tool call body could not be read: {e}"))?;
    Ok((status, body))
}

// --- server process ---------------------------------------------------------

struct ServerGuard(Option<Child>);

impl ServerGuard {
    async fn wait_healthy(&mut self, api: &str) -> Result<(), ()> {
        if self.0.is_none() {
            return Err(());
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|_| ())?;
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(30) {
            if let Ok(response) = client.get(format!("{api}/api/v1/health")).send().await {
                if response.status().is_success() {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(())
    }

    /// Poll the reconcile counter until it reaches target, i.e. until a periodic
    /// pass has run (the startup pass is the first increment).
    async fn wait_for_pass(
        &self,
        http: &reqwest::Client,
        stats: &str,
        datasource: &str,
        target: f64,
        budget: Duration,
    ) -> Result<(), String> {
        let started = Instant::now();
        let mut last = String::new();
        while started.elapsed() < budget {
            if self.0.is_none() {
                return Err("platform-server exited during the scenario".into());
            }
            last = scrape(http, stats).await?;
            if counter(&last, datasource, "failed") >= target {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(format!(
            "no periodic reconcile pass within {budget:?}; metrics:\n{last}"
        ))
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.0.take() {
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
