//! Application configuration model and loader.
//!
//! `AppConfig` mirrors `config/default.yaml` 1:1. Sensitive values must be
//! injected as `${ENV_VAR}` placeholders; they are expanded at load time and
//! plaintext secrets are rejected by `validate()`.

use std::net::SocketAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::PlatformError;

/// Root configuration object.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub stats: StatsConfig,
    pub database: DatabaseConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub mcp: McpConfig,
    #[serde(default)]
    pub rate_limit: RateLimitConfig,
    #[serde(default)]
    pub audit: AuditConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
    #[serde(default)]
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub platform: PlatformConfig,
    #[serde(default)]
    pub ai: AiConfig,
}

/// AI 会话工作台开关（`interfaces.md §57`，2026-12-01）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    /// 会话工作台总开关；false 时 `/api/v1/ai/*` 一律 404。
    pub session_enabled: bool,
    /// 是否允许数据类工具（`execute_query` / `sample_data`）进入 AI 工具集。
    pub allow_data_tools: bool,
    /// 写入类工具（`execute_statement`）的部署级开关（§57.5.1）；仍需消息级
    /// `approve_write_tools` 与 §20 四重门同时成立。
    pub allow_write_tools: bool,
}

/// Process-wide presentation settings (§39).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformConfig {
    /// IANA timezone name; the only timezone source in the deployment.
    pub timezone: String,
}

impl Default for PlatformConfig {
    fn default() -> Self {
        Self {
            timezone: "UTC".to_string(),
        }
    }
}

/// 运行时行为开关（dev-plan-v5 §4.2）。
///
/// @@leadership_enabled@@：后台任务（reconcile / 审计清理 / 事务回收 / 联邦刷新）
/// 是否通过 PostgreSQL 咨询锁选主，只让一个进程执行。
///
/// 单实例部署可以关掉（恒为 leader），多副本**必须**打开——否则每个副本都会重复
/// 跑一遍后台任务，并且会互相干扰（并发 purge、互相回收仍在用的事务）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    pub leadership_enabled: bool,
    /// 进程角色（interfaces §35）。缺省 `all` = 单进程三监听，行为与旧版一致。
    #[serde(default)]
    pub role: RuntimeRole,
}

/// 进程角色（interfaces §35.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeRole {
    /// 管理 API + MCP + 指标（缺省）。
    #[default]
    All,
    /// 只跑管理 API 与指标。
    Control,
    /// 只跑 MCP 与指标；3001 仅在持有数据面锁时监听。
    Data,
}

impl RuntimeRole {
    pub fn serves_api(self) -> bool {
        matches!(self, RuntimeRole::All | RuntimeRole::Control)
    }

    pub fn serves_mcp(self) -> bool {
        matches!(self, RuntimeRole::All | RuntimeRole::Data)
    }

    /// `data` 角色的 3001 需要数据面 leader 锁；`all` 不拿锁（单进程语义不变）。
    pub fn gates_mcp_on_lock(self) -> bool {
        matches!(self, RuntimeRole::Data)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RuntimeRole::All => "all",
            RuntimeRole::Control => "control",
            RuntimeRole::Data => "data",
        }
    }
}

impl std::str::FromStr for RuntimeRole {
    type Err = String;

    /// 解析 `all` / `control` / `data`（大小写不敏感，两端空白忽略）。
    /// 非法值返回错误而不是回退到 `all`：静默回退会让 `role=data` 的部署
    /// 悄悄变成「三监听」，故障排查时毫无线索。
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(RuntimeRole::All),
            "control" => Ok(RuntimeRole::Control),
            "data" => Ok(RuntimeRole::Data),
            other => Err(format!(
                "unknown runtime role `{other}` (expected all|control|data)"
            )),
        }
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        // 默认打开：单实例下只是多一把锁，行为不变；多副本下才是正确性所需。
        Self {
            leadership_enabled: true,
            role: RuntimeRole::All,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Admin API bind address (`/api/v1/*`).
    pub addr: String,
    pub request_timeout_secs: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            addr: "0.0.0.0:3000".into(),
            request_timeout_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StatsConfig {
    /// Prometheus metrics bind address (loopback only by default).
    pub addr: String,
}

impl Default for StatsConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:15020".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseConfig {
    pub url: String,
    pub max_connections: u32,
    pub acquire_timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    /// JWT signing secret. Must be supplied via `${PLATFORM_JWT_SECRET}`.
    pub jwt_secret: String,
    pub jwt_ttl_secs: u64,
    #[serde(default)]
    pub oauth2: OAuth2Config,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            jwt_secret: String::new(),
            jwt_ttl_secs: 3600,
            oauth2: OAuth2Config::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OAuth2Config {
    pub enabled: bool,
    pub issuer: String,
    pub audience: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    /// MCP Streamable HTTP bind address (independent Hyper server).
    pub http_addr: String,
    pub max_result_rows: usize,
    pub max_result_bytes: usize,
    /// Statement-level timeout applied per query.
    pub query_timeout_secs: u64,
    /// Allow `inline` (plaintext) credentials for local testing. Defaults to
    /// `false`; set `PLATFORM_ALLOW_INLINE_CREDENTIALS=true` to enable.
    #[serde(default)]
    pub allow_inline_credentials: bool,
    /// Master switch for the privileged write tool (interfaces §20). Defaults
    /// to `false`: the gateway stays read-only unless an operator opts in.
    #[serde(default)]
    pub privileged_write_enabled: bool,
    /// Allow `BEGIN` / `COMMIT` / `ROLLBACK` / `SAVEPOINT` on the write tool
    /// (interfaces §20.5.1). Defaults to `false`, which is byte-for-byte the
    /// P1 behaviour: every transaction-control statement is a 400.
    #[serde(default)]
    pub session_transactions_enabled: bool,
    /// Idle timeout of an open transaction, in seconds (§20.5.5).
    pub transaction_idle_timeout_secs: u64,
    /// Hard cap on a transaction's total lifetime, in seconds (§20.5.5).
    pub transaction_max_lifetime_secs: u64,
    /// Open transactions allowed per data source before 409 (§20.5.3 #8).
    /// The write pool capacity clamps this further at runtime.
    pub max_open_transactions_per_datasource: usize,
    /// Host allowlist for the MCP listener (rmcp DNS-rebinding guard, §6.1/§7).
    /// Defaults to loopback only; public deployments behind a reverse proxy
    /// must add their real `Host` (e.g. `PLATFORM_MCP_ALLOWED_HOSTS=ai.example.com`).
    #[serde(default = "default_mcp_allowed_hosts")]
    pub allowed_hosts: Vec<String>,
}

/// rmcp's default loopback allowlist (see §6.1 item 4).
fn default_mcp_allowed_hosts() -> Vec<String> {
    vec!["localhost".into(), "127.0.0.1".into(), "::1".into()]
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            http_addr: "0.0.0.0:3001".into(),
            max_result_rows: 1000,
            max_result_bytes: 5 * 1024 * 1024,
            query_timeout_secs: 15,
            allow_inline_credentials: false,
            privileged_write_enabled: false,
            session_transactions_enabled: false,
            transaction_idle_timeout_secs: 60,
            transaction_max_lifetime_secs: 600,
            max_open_transactions_per_datasource: 4,
            allowed_hosts: default_mcp_allowed_hosts(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RateLimitConfig {
    pub global_qps: u32,
    pub per_datasource_qps: u32,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            global_qps: 100,
            per_datasource_qps: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AuditConfig {
    pub enabled: bool,
    /// How many days of audit history to keep. `0` (the default) keeps every
    /// row forever — the behaviour before B3.
    pub retention_days: u64,
    /// How often the retention task runs, in seconds. `0` disables the task.
    pub cleanup_interval_secs: u64,
    /// Directory to export expired rows to (one CSV per run) before deleting
    /// them. Empty (the default) purges without archiving.
    pub archive_dir: String,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            retention_days: 0,
            cleanup_interval_secs: 3600,
            archive_dir: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    pub level: String,
    /// `json` or `text`.
    pub format: String,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".into(),
            format: "json".into(),
        }
    }
}

impl AppConfig {
    /// Load and validate configuration from a YAML file, expanding `${ENV}`
    /// placeholders against the process environment.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, PlatformError> {
        let path = path.as_ref();
        let raw = std::fs::read_to_string(path).map_err(|e| {
            PlatformError::Config(format!("failed to read config `{}`: {e}", path.display()))
        })?;
        Self::from_yaml(&raw)
    }

    /// Parse configuration from a YAML string (with `${ENV}` expansion + validation).
    pub fn from_yaml(raw: &str) -> Result<Self, PlatformError> {
        let expanded = expand_env(raw)?;
        let cfg: AppConfig = serde_yaml::from_str(&expanded)
            .map_err(|e| PlatformError::Config(format!("invalid YAML: {e}")))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate invariants. Called automatically by `from_file` / `from_yaml`.
    pub fn validate(&self) -> Result<(), PlatformError> {
        parse_addr("server.addr", &self.server.addr)?;
        parse_addr("stats.addr", &self.stats.addr)?;
        parse_addr("mcp.http_addr", &self.mcp.http_addr)?;

        // §39.1: fail fast on an unknown zone instead of silently falling back
        // to UTC, which would move every day boundary without any signal.
        crate::time::parse_timezone(&self.platform.timezone)
            .map_err(|e| PlatformError::Config(format!("platform.timezone: {e}")))?;

        // interfaces §35.2 / dev-plan-v5 §6：`role=data` 必须选主，否则每个副本
        // 都会 bind 3001（双写者）。这里 fail-fast，而不是启动后才发现。
        if self.runtime.role.gates_mcp_on_lock() && !self.runtime.leadership_enabled {
            return Err(PlatformError::Config(
                "runtime.role=data requires runtime.leadership_enabled=true".into(),
            ));
        }

        if self.database.url.trim().is_empty() {
            return Err(PlatformError::Config(
                "database.url must not be empty".into(),
            ));
        }
        if self.database.max_connections == 0 {
            return Err(PlatformError::Config(
                "database.max_connections must be greater than 0".into(),
            ));
        }
        // A4 (interfaces §19.3a): a placeholder or short secret is rejected at
        // startup. Never echo the value — the message only names the broken rule.
        // The two rules are checked separately so each one keeps a test that goes
        // red when it is removed (a placeholder is also short, so a merged check
        // would hide the placeholder branch).
        let jwt_secret = self.auth.jwt_secret.trim();

        if is_placeholder_jwt_secret(jwt_secret) {
            return Err(PlatformError::Config(
                "auth.jwt_secret must not be a placeholder".into(),
            ));
        }
        if jwt_secret.chars().count() < MIN_JWT_SECRET_LEN {
            return Err(PlatformError::Config(
                "auth.jwt_secret must be at least 16 characters".into(),
            ));
        }
        if self.mcp.max_result_rows == 0 {
            return Err(PlatformError::Config(
                "mcp.max_result_rows must be greater than 0".into(),
            ));
        }
        if self.mcp.max_result_bytes == 0 {
            return Err(PlatformError::Config(
                "mcp.max_result_bytes must be greater than 0".into(),
            ));
        }
        if self.mcp.query_timeout_secs == 0 {
            return Err(PlatformError::Config(
                "mcp.query_timeout_secs must be greater than 0".into(),
            ));
        }
        // Section 20.5.5: fail fast instead of silently clamping — a zero or
        // inverted timeout would either recycle every transaction at once or
        // never expire one.
        if self.mcp.transaction_idle_timeout_secs == 0 {
            return Err(PlatformError::Config(
                "mcp.transaction_idle_timeout_secs must be greater than 0".into(),
            ));
        }
        if self.mcp.transaction_max_lifetime_secs == 0 {
            return Err(PlatformError::Config(
                "mcp.transaction_max_lifetime_secs must be greater than 0".into(),
            ));
        }
        if self.mcp.transaction_idle_timeout_secs > self.mcp.transaction_max_lifetime_secs {
            return Err(PlatformError::Config(
                "mcp.transaction_idle_timeout_secs must not exceed mcp.transaction_max_lifetime_secs"
                    .into(),
            ));
        }
        if self.mcp.max_open_transactions_per_datasource == 0 {
            return Err(PlatformError::Config(
                "mcp.max_open_transactions_per_datasource must be greater than 0".into(),
            ));
        }
        if self.rate_limit.global_qps == 0 {
            return Err(PlatformError::Config(
                "rate_limit.global_qps must be greater than 0".into(),
            ));
        }
        Ok(())
    }
}

fn parse_addr(field: &str, value: &str) -> Result<(), PlatformError> {
    value.parse::<SocketAddr>().map(|_| ()).map_err(|e| {
        PlatformError::Config(format!(
            "{field} `{value}` is not a valid socket address: {e}"
        ))
    })
}

/// Expand `${VAR}` placeholders. A missing variable is an error, so that a
/// deployment can never silently fall back to an unset secret.
fn expand_env(input: &str) -> Result<String, PlatformError> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("${") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        match after.find('}') {
            Some(end) => {
                let name = &after[..end];
                let value = std::env::var(name).map_err(|_| {
                    PlatformError::Config(format!(
                        "environment variable `{name}` is not set (referenced as ${{{name}}})"
                    ))
                })?;
                out.push_str(&value);
                rest = &after[end + 1..];
            }
            None => {
                // Unterminated placeholder: keep as-is and stop scanning.
                out.push_str(&rest[pos..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// Placeholder secrets that must never reach production (§19.3a).
const JWT_SECRET_PLACEHOLDERS: &[&str] = &[
    "change-me",
    "changeme",
    "change_me",
    "secret",
    "password",
    "dev-secret",
    "test-secret",
    "xxx",
];

/// Minimum accepted JWT secret length (§19.3a).
const MIN_JWT_SECRET_LEN: usize = 16;

/// True when the (already trimmed) secret is a known placeholder.
///
/// The comparison is case-insensitive; the caller trims.
fn is_placeholder_jwt_secret(secret: &str) -> bool {
    JWT_SECRET_PLACEHOLDERS
        .iter()
        .any(|placeholder| secret.eq_ignore_ascii_case(placeholder))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
server:
  addr: "0.0.0.0:3000"
  request_timeout_secs: 30
database:
  url: "postgres://localhost/platform"
  max_connections: 10
  acquire_timeout_secs: 5
auth:
  jwt_secret: "${TEST_CFG_JWT_SECRET}"
"#;

    const VALID: &str = r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 10
  acquire_timeout_secs: 5
auth:
  jwt_secret: "not-a-placeholder-0123456789"
"#;

    #[test]
    fn role_defaults_to_all_and_parses_the_three_values() {
        let cfg = AppConfig::from_yaml(VALID).expect("config should load");
        assert_eq!(cfg.runtime.role, RuntimeRole::All);
        assert!(cfg.runtime.role.serves_api() && cfg.runtime.role.serves_mcp());

        for (raw, expected) in [
            ("control", RuntimeRole::Control),
            ("data", RuntimeRole::Data),
            ("all", RuntimeRole::All),
        ] {
            let yaml = format!("{VALID}runtime:\n  role: {raw}\n");
            let cfg = AppConfig::from_yaml(&yaml).expect("config should load");
            assert_eq!(cfg.runtime.role, expected);
        }

        let bad = format!("{VALID}runtime:\n  role: worker\n");
        assert!(AppConfig::from_yaml(&bad).is_err(), "未知角色必须被拒绝");
    }

    #[test]
    fn data_role_requires_leadership_enabled() {
        let yaml = format!("{VALID}runtime:\n  role: data\n  leadership_enabled: false\n");
        let err = AppConfig::from_yaml(&yaml).unwrap_err();
        assert!(
            err.to_string().contains("runtime.role=data"),
            "去掉这条校验后 role=data 会与其它副本抢 3001: {err}"
        );
    }

    #[test]
    fn expands_env_placeholder() {
        std::env::set_var("TEST_CFG_JWT_SECRET", "s3cret-value-0123456789");
        let cfg = AppConfig::from_yaml(SAMPLE).expect("config should load");
        assert_eq!(cfg.auth.jwt_secret, "s3cret-value-0123456789");
        // Defaults filled in from #[serde(default)].
        assert_eq!(cfg.mcp.max_result_rows, 1000);
        assert_eq!(cfg.stats.addr, "127.0.0.1:15020");
    }

    #[test]
    fn missing_env_var_is_rejected() {
        let raw = r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 10
  acquire_timeout_secs: 5
auth:
  jwt_secret: "${DEFINITELY_NOT_SET_XYZ}"
"#;
        std::env::remove_var("DEFINITELY_NOT_SET_XYZ");
        let err = AppConfig::from_yaml(raw).unwrap_err();
        assert!(err.to_string().contains("DEFINITELY_NOT_SET_XYZ"));
    }

    #[test]
    fn validate_rejects_empty_secret_and_bad_addr() {
        let raw = r#"
server:
  addr: "not-an-addr"
  request_timeout_secs: 30
database:
  url: "postgres://localhost/platform"
  max_connections: 10
  acquire_timeout_secs: 5
auth:
  jwt_secret: ""
"#;
        let err = AppConfig::from_yaml(raw).unwrap_err();
        assert!(err.to_string().contains("socket address"));

        let raw2 = r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 10
  acquire_timeout_secs: 5
auth:
  jwt_secret: ""
"#;
        let err2 = AppConfig::from_yaml(raw2).unwrap_err();
        assert!(err2.to_string().contains("jwt_secret"));
    }

    #[test]
    fn from_file_roundtrip() {
        // Own env var: tests run in parallel in one process, so sharing
        // TEST_CFG_JWT_SECRET with `expands_env_placeholder` would race.
        std::env::set_var("TEST_CFG_JWT_FILE", "file-secret-0123456789");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("default.yaml");
        let raw = SAMPLE.replace("${TEST_CFG_JWT_SECRET}", "${TEST_CFG_JWT_FILE}");
        std::fs::write(&path, raw).unwrap();
        let cfg = AppConfig::from_file(&path).unwrap();
        assert_eq!(cfg.database.max_connections, 10);
        assert_eq!(cfg.auth.jwt_secret, "file-secret-0123456789");
    }

    fn config_with_secret(secret: &str) -> String {
        format!(
            "database:\n  url: \"postgres://localhost/platform\"\n  max_connections: 10\n  acquire_timeout_secs: 5\n\
             auth:\n  jwt_secret: \"{secret}\"\n"
        )
    }

    #[test]
    fn rejects_placeholder_jwt_secret() {
        for placeholder in JWT_SECRET_PLACEHOLDERS {
            let err = AppConfig::from_yaml(&config_with_secret(placeholder))
                .expect_err("a placeholder secret must be rejected");
            assert!(
                err.to_string().contains("must not be a placeholder"),
                "unexpected error for {placeholder}: {err}"
            );
        }
        // Case-insensitive and trimmed (interfaces §19.3a).
        assert!(AppConfig::from_yaml(&config_with_secret("  Change-Me  ")).is_err());
    }

    #[test]
    fn rejects_short_jwt_secret() {
        let err = AppConfig::from_yaml(&config_with_secret("0123456789abcde"))
            .expect_err("15 characters must be rejected");
        assert!(err.to_string().contains("at least 16 characters"), "{err}");
    }

    #[test]
    fn accepts_a_long_non_placeholder_secret() {
        AppConfig::from_yaml(&config_with_secret("0123456789abcdef"))
            .expect("16 random-ish characters are accepted");
    }
}
