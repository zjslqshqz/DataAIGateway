//! Hot-reloadable configuration backed by `arc-swap` + `notify` (BE-11).
//!
//! Readers always take `current()`; the writer atomically swaps in a validated
//! `AppConfig`. A rejected reload keeps the previous config in place.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_swap::ArcSwap;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tracing::{error, info};

use crate::config::AppConfig;
use crate::error::PlatformError;

/// Shared, atomically-swappable configuration handle. Cheap to clone.
#[derive(Clone)]
pub struct HotReloadConfig {
    inner: Arc<ArcSwap<AppConfig>>,
}

impl HotReloadConfig {
    pub fn new(cfg: AppConfig) -> Self {
        Self {
            inner: Arc::new(ArcSwap::from_pointee(cfg)),
        }
    }

    /// Current configuration snapshot. In-flight requests keep the `Arc` they
    /// grabbed, so a reload never disturbs them.
    pub fn current(&self) -> Arc<AppConfig> {
        self.inner.load_full()
    }

    /// Atomically replace the configuration (caller has already validated it).
    pub fn store(&self, cfg: AppConfig) {
        self.inner.store(Arc::new(cfg));
    }

    /// Re-read `path`, validate, and swap in the new config. On any error the
    /// previous configuration stays active and the error is returned.
    pub fn reload_from_file(&self, path: impl AsRef<Path>) -> Result<(), PlatformError> {
        let cfg = AppConfig::from_file(path)?;
        self.store(cfg);
        Ok(())
    }

    /// Spawn a filesystem watcher that reloads the config on change.
    ///
    /// The returned watcher must be kept alive for the duration of the process;
    /// dropping it stops watching.
    pub fn spawn_watcher(
        &self,
        path: impl Into<PathBuf>,
    ) -> Result<RecommendedWatcher, PlatformError> {
        let path = path.into();
        let this = self.clone();
        let watch_path = path.clone();
        let mut watcher = notify::recommended_watcher(
            move |res: Result<notify::Event, notify::Error>| match res {
                Ok(event) if event.kind.is_modify() || event.kind.is_create() => {
                    match AppConfig::from_file(&watch_path) {
                        Ok(cfg) => {
                            this.store(cfg);
                            info!(path = %watch_path.display(), "configuration reloaded");
                        }
                        Err(e) => error!(
                            path = %watch_path.display(),
                            error = %e,
                            "configuration reload rejected; previous config remains active"
                        ),
                    }
                }
                Ok(_) => {}
                Err(e) => error!(error = %e, "config watcher error"),
            },
        )
        .map_err(|e| PlatformError::Config(format!("failed to create file watcher: {e}")))?;

        watcher
            .watch(&path, RecursiveMode::NonRecursive)
            .map_err(|e| {
                PlatformError::Config(format!("failed to watch `{}`: {e}", path.display()))
            })?;
        Ok(watcher)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with_rows(rows: usize) -> AppConfig {
        AppConfig::from_yaml(&format!(
            r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 5
  acquire_timeout_secs: 5
auth:
  jwt_secret: "unit-test-secret"
mcp:
  max_result_rows: {rows}
"#
        ))
        .unwrap()
    }

    #[test]
    fn store_swaps_atomically() {
        let hot = HotReloadConfig::new(cfg_with_rows(100));
        assert_eq!(hot.current().mcp.max_result_rows, 100);

        // A reader that grabbed the old Arc still sees the old value.
        let old = hot.current();
        hot.store(cfg_with_rows(500));
        assert_eq!(old.mcp.max_result_rows, 100);
        assert_eq!(hot.current().mcp.max_result_rows, 500);
    }

    #[test]
    fn invalid_reload_keeps_previous() {
        let hot = HotReloadConfig::new(cfg_with_rows(100));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.yaml");
        // Missing auth.jwt_secret -> validation fails.
        std::fs::write(
            &path,
            "database:\n  url: \"postgres://x\"\n  max_connections: 5\n  acquire_timeout_secs: 5\n",
        )
        .unwrap();
        assert!(hot.reload_from_file(&path).is_err());
        assert_eq!(hot.current().mcp.max_result_rows, 100);
    }

    #[test]
    fn valid_reload_replaces() {
        let hot = HotReloadConfig::new(cfg_with_rows(100));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("good.yaml");
        std::fs::write(
            &path,
            "database:\n  url: \"postgres://x\"\n  max_connections: 5\n  acquire_timeout_secs: 5\nauth:\n  jwt_secret: \"unit-test-secret\"\nmcp:\n  max_result_rows: 42\n",
        )
        .unwrap();
        hot.reload_from_file(&path).unwrap();
        assert_eq!(hot.current().mcp.max_result_rows, 42);
    }
}
