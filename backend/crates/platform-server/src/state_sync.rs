//! 运行时状态版本对账（dev-plan-v5 §4.1）。
//!
//! 每个 tick 读一次 `platform_state_version`，与本地缓存的版本比对；只有严格变大
//! 才重新 `load_table` 并 `replace` 进共享快照。
//!
//! 这是「跨副本最终一致」的兜底：写请求所在的副本仍然是立即刷新自己（handler 里
//! 的 `refresh_*`），其它副本最迟一个 tick（30s）后跟上。没有这一步，
//! 多副本下策略与授权会**无限期**陈旧。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use platform_core::{GrantStore, PlatformError, PolicyStore};
use platform_storage::{Storage, KEY_ROLE_GRANTS, KEY_TOOL_POLICIES};
use tokio::sync::Mutex;
use tracing::{info, warn};

/// 固定 30s（§14.1 #16：等待一律固定间隔，禁止逐次累加）。
pub const STATE_SYNC_INTERVAL: Duration = Duration::from_secs(30);

/// 版本比较的**唯一**判据：只有严格变大才重载。
///
/// - 相等 → 不重载，避免每次 tick 都做全表扫描；
/// - 变小 → 不重载，可能是库被回滚或读到旧快照，重载反而会把新策略换回旧的。
pub fn should_reload(cached: Option<i64>, incoming: i64) -> bool {
    match cached {
        Some(current) => incoming > current,
        None => true,
    }
}

/// 共享快照的版本对账器。
pub struct StateSync {
    storage: Storage,
    policies: PolicyStore,
    grants: GrantStore,
    versions: Mutex<BTreeMap<String, i64>>,
}

impl StateSync {
    pub fn new(
        storage: Storage,
        policies: PolicyStore,
        grants: GrantStore,
        versions: BTreeMap<String, i64>,
    ) -> Self {
        Self {
            storage,
            policies,
            grants,
            versions: Mutex::new(versions),
        }
    }

    /// 对账一次；返回本 tick 真正重载过的 key。
    pub async fn sync_once(&self) -> Result<Vec<&'static str>, PlatformError> {
        let current = self.storage.state_version().versions().await?;
        let mut reloaded = Vec::new();
        let mut cached = self.versions.lock().await;

        let incoming = current.get(KEY_TOOL_POLICIES).copied().unwrap_or(0);
        if should_reload(cached.get(KEY_TOOL_POLICIES).copied(), incoming) {
            let table = self.storage.tool_policies().load_table().await?;
            self.policies.replace(table);
            cached.insert(KEY_TOOL_POLICIES.to_string(), incoming);
            reloaded.push(KEY_TOOL_POLICIES);
        }

        let incoming = current.get(KEY_ROLE_GRANTS).copied().unwrap_or(0);
        if should_reload(cached.get(KEY_ROLE_GRANTS).copied(), incoming) {
            let table = self.storage.role_grants().load_table().await?;
            self.grants.replace(table);
            cached.insert(KEY_ROLE_GRANTS.to_string(), incoming);
            reloaded.push(KEY_ROLE_GRANTS);
        }

        Ok(reloaded)
    }
}

/// 常驻对账循环。读取失败只告警：保留当前快照好过清空。
pub async fn run_state_sync_loop(sync: Arc<StateSync>) {
    loop {
        tokio::time::sleep(STATE_SYNC_INTERVAL).await;
        match sync.sync_once().await {
            Ok(keys) if !keys.is_empty() => {
                info!(keys = ?keys, "runtime state reloaded after version change");
            }
            Ok(_) => {}
            Err(e) => warn!(error = %e, "state version sync failed; keeping current snapshots"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::should_reload;

    #[test]
    fn reloads_only_when_the_version_strictly_increases() {
        // 首次见到该 key：必须加载。
        assert!(should_reload(None, 0));
        // 没变：不加载（否则每 30s 全表扫一次）。
        assert!(!should_reload(Some(1), 1));
        // 变大：加载。
        assert!(should_reload(Some(1), 2));
        // 变小：不加载（库回滚/旧快照，重载会把新数据换回旧的）。
        assert!(!should_reload(Some(2), 1));
    }
}
