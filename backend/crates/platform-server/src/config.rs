//! Configuration loading with container-friendly environment overrides (BE-17).

use std::path::Path;

use anyhow::Context;
use platform_core::AppConfig;

/// Default config path baked into the CLI and the container image (OPS-01).
pub const DEFAULT_CONFIG_PATH: &str = "/etc/platform/default.yaml";

/// Load config from `path`, expand `${ENV}` placeholders, apply the environment
/// overrides below, then validate — so an invalid override fails fast.
///
/// The override set is frozen in `docs/interfaces.md` §7. It lets a single
/// `config/default.yaml` serve both bare-metal (`cargo run`, localhost defaults)
/// and container deployments (compose injects the real addresses).
pub fn load(path: &Path) -> anyhow::Result<AppConfig> {
    let mut cfg = AppConfig::from_file(path)
        .with_context(|| format!("failed to load config `{}`", path.display()))?;

    apply_env_overrides(&mut cfg)?;

    cfg.validate().context("invalid configuration")?;
    Ok(cfg)
}

/// Frozen env-override whitelist (`docs/interfaces.md` §7).
fn apply_env_overrides(cfg: &mut AppConfig) -> anyhow::Result<()> {
    apply("DATABASE_URL", &mut cfg.database.url);
    apply("PLATFORM_SERVER_ADDR", &mut cfg.server.addr);
    apply("PLATFORM_STATS_ADDR", &mut cfg.stats.addr);
    apply("PLATFORM_MCP_HTTP_ADDR", &mut cfg.mcp.http_addr);

    // §6.1/§7（2026-11-05）：旧 SDK 回滚监听；未设 = 关闭（3001 由 rmcp 提供）。
    if let Ok(value) = std::env::var("PLATFORM_LEGACY_MCP_HTTP_ADDR") {
        let value = value.trim();
        if !value.is_empty() {
            cfg.mcp.legacy_http_addr = Some(value.to_string());
        }
    }

    // §35（P2b，2026-10-30）：同一个镜像要能按 Deployment 切成 control / data，
    // 不必为每个角色维护一份 ConfigMap。非法值直接失败（不回退 all）。
    if let Ok(value) = std::env::var("PLATFORM_RUNTIME_ROLE") {
        let value = value.trim();
        if !value.is_empty() {
            cfg.runtime.role = value
                .parse()
                .map_err(|e| anyhow::anyhow!("PLATFORM_RUNTIME_ROLE: {e}"))?;
        }
    }

    Ok(())
}

/// Overwrite `target` when `var` is set to a non-empty value.
fn apply(var: &str, target: &mut String) {
    if let Ok(value) = std::env::var(var) {
        if !value.trim().is_empty() {
            *target = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JWT_VAR: &str = "PLATFORM_CFG_TEST_JWT";

    fn write_config() -> std::path::PathBuf {
        std::env::set_var(JWT_VAR, "unit-test-secret");
        let path = std::env::temp_dir().join("platform-server-cfg-test.yaml");
        std::fs::write(
            &path,
            "server:\n  addr: \"0.0.0.0:3000\"\n  request_timeout_secs: 30\n\
             stats:\n  addr: \"127.0.0.1:15020\"\n\
             database:\n  url: \"postgres://localhost/platform\"\n  max_connections: 5\n  acquire_timeout_secs: 5\n\
             auth:\n  jwt_secret: \"${PLATFORM_CFG_TEST_JWT}\"\n",
        )
        .unwrap();
        path
    }

    // The two cases share process-wide env vars, so keep them in one test to
    // avoid racing with parallel test threads.
    #[test]
    fn env_overrides_win_then_validate() {
        let path = write_config();

        std::env::set_var("DATABASE_URL", "postgres://override/db");
        std::env::set_var("PLATFORM_STATS_ADDR", "0.0.0.0:15020");
        let cfg = load(&path).unwrap();
        assert_eq!(cfg.database.url, "postgres://override/db");
        assert_eq!(cfg.stats.addr, "0.0.0.0:15020");
        assert_eq!(cfg.server.addr, "0.0.0.0:3000");

        // A bad override must fail validation, not slip through.
        std::env::set_var("PLATFORM_STATS_ADDR", "not-an-address");
        let err = format!("{:#}", load(&path).unwrap_err());
        assert!(err.contains("socket address"), "unexpected error: {err}");

        // Unset -> the YAML values apply again.
        std::env::remove_var("DATABASE_URL");
        std::env::remove_var("PLATFORM_STATS_ADDR");
        let cfg = load(&path).unwrap();
        assert_eq!(cfg.database.url, "postgres://localhost/platform");
        assert_eq!(cfg.stats.addr, "127.0.0.1:15020");

        // §35：角色覆盖（P2b）——同一镜像按 env 切成 data，非法值必须失败。
        std::env::set_var("PLATFORM_RUNTIME_ROLE", "data");
        let cfg = load(&path).unwrap();
        assert_eq!(cfg.runtime.role, platform_core::RuntimeRole::Data);

        std::env::set_var("PLATFORM_RUNTIME_ROLE", "worker");
        let err = format!("{:#}", load(&path).unwrap_err());
        assert!(
            err.contains("unknown runtime role"),
            "非法角色必须拒绝启动（否则会静默按 all 跑）: {err}"
        );
        std::env::remove_var("PLATFORM_RUNTIME_ROLE");

        // §6.1/§7：旧 SDK 回滚监听——未设 = 关闭；设置后落到配置。
        std::env::remove_var("PLATFORM_LEGACY_MCP_HTTP_ADDR");
        assert!(load(&path).unwrap().mcp.legacy_http_addr.is_none());
        std::env::set_var("PLATFORM_LEGACY_MCP_HTTP_ADDR", "127.0.0.1:3002");
        assert_eq!(
            load(&path).unwrap().mcp.legacy_http_addr.as_deref(),
            Some("127.0.0.1:3002")
        );
        std::env::remove_var("PLATFORM_LEGACY_MCP_HTTP_ADDR");

        std::env::remove_var(JWT_VAR);
    }
}
