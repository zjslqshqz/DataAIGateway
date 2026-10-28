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

    apply_env_overrides(&mut cfg);

    cfg.validate().context("invalid configuration")?;
    Ok(cfg)
}

/// Frozen env-override whitelist (`docs/interfaces.md` §7).
fn apply_env_overrides(cfg: &mut AppConfig) {
    apply("DATABASE_URL", &mut cfg.database.url);
    apply("PLATFORM_SERVER_ADDR", &mut cfg.server.addr);
    apply("PLATFORM_STATS_ADDR", &mut cfg.stats.addr);
    apply("PLATFORM_MCP_HTTP_ADDR", &mut cfg.mcp.http_addr);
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

        std::env::remove_var(JWT_VAR);
    }
}
