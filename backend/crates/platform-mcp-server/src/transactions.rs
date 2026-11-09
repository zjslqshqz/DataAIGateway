//! Platform-issued session transactions (docs/interfaces.md section 20.5).
//!
//! The MCP protocol version this platform speaks is stateless — there is no
//! `Mcp-Session-Id` to hang a transaction on — so the gateway mints its own
//! opaque `transaction_id` and pins one write-pool connection per handle.
//! Everything here is process-local: a restart drops open transactions and the
//! database rolls back the connections it loses (§20.5.3 #6).
//!
//! Two expiry paths are mandatory (§20.5.3 #9): the background sweep here and
//! the lazy check every call performs before using a handle. The sweep alone
//! would leave up to one tick (30s) of dead-but-usable handles.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use platform_core::{DatabaseType, PlatformError};
use platform_datasource::{DataSourceHandle, StatementSession};
use tokio::sync::Mutex;

/// How often the background sweep looks for expired transactions (§14.1 #16:
/// fixed interval, never a backoff).
const REAPER_INTERVAL: Duration = Duration::from_secs(30);

/// Upper bound on a cleanup ROLLBACK. A cancelled statement can leave the
/// connection busy; when the rollback does not answer we still have to release
/// the handle and let the session close its connection.
const ABORT_TIMEOUT: Duration = Duration::from_secs(5);

/// Deployment-level knobs (§20.5.5). Read once at startup: changing any of
/// them needs a restart, unlike the hot-reloadable rate limits.
#[derive(Debug, Clone, Copy)]
pub struct TransactionConfig {
    pub enabled: bool,
    pub idle_timeout_secs: u64,
    pub max_lifetime_secs: u64,
    pub max_open_per_datasource: usize,
}

impl Default for TransactionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            idle_timeout_secs: 60,
            max_lifetime_secs: 600,
            max_open_per_datasource: 4,
        }
    }
}

impl TransactionConfig {
    fn idle(&self) -> Duration {
        Duration::from_secs(self.idle_timeout_secs.max(1))
    }

    fn lifetime(&self) -> Duration {
        Duration::from_secs(self.max_lifetime_secs.max(1))
    }
}

/// Handle states reported on the wire (§20.5.2 #2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxState {
    Open,
    Committed,
    RolledBack,
    Aborted,
}

impl TxState {
    pub fn as_str(self) -> &'static str {
        match self {
            TxState::Open => "open",
            TxState::Committed => "committed",
            TxState::RolledBack => "rolled_back",
            TxState::Aborted => "aborted",
        }
    }
}

/// One open transaction: the pinned connection plus everything the identity
/// check needs. The handle is bound to the tenant / user / data source that
/// opened it, and to nothing else (no protocol session).
pub struct TxEntry {
    pub id: String,
    pub tenant_id: String,
    /// `None` for API keys, which carry no user identity (§18.2). Two keys of
    /// the same tenant are therefore interchangeable on a handle — the tenant
    /// and data-source binding is what protects the data.
    pub user_id: Option<String>,
    pub datasource_id: String,
    pub db_type: DatabaseType,
    pub created: Instant,
    pub last_used: Instant,
    pub state: TxState,
    pub session: Option<Box<dyn StatementSession>>,
}

impl TxEntry {
    /// Expired when either the idle window or the hard lifetime is spent
    /// (§20.5.3 #4/#5). Both are absolute deadlines, evaluated the same way by
    /// the sweep and by the lazy path.
    pub fn is_expired(&self, now: Instant, cfg: &TransactionConfig) -> bool {
        now.duration_since(self.last_used) >= cfg.idle()
            || now.duration_since(self.created) >= cfg.lifetime()
    }

    /// Remaining whole seconds for the `transaction` object (§20.5.2 #2).
    pub fn remaining(&self, now: Instant, cfg: &TransactionConfig) -> (u64, u64) {
        let idle_left = cfg
            .idle()
            .saturating_sub(now.duration_since(self.last_used));
        let life_left = cfg
            .lifetime()
            .saturating_sub(now.duration_since(self.created));
        (idle_left.as_secs(), life_left.as_secs())
    }
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Arc<Mutex<TxEntry>>>,
    /// Open transactions per data source, for the concurrency cap (§20.5.3 #8).
    per_datasource: HashMap<String, usize>,
}

/// Process-local transaction table shared by every surface that dispatches the
/// write tool (MCP transports and the admin REST mirror).
pub struct TransactionStore {
    cfg: TransactionConfig,
    inner: Mutex<Inner>,
}

impl TransactionStore {
    pub fn new(cfg: TransactionConfig) -> Self {
        Self {
            cfg,
            inner: Mutex::new(Inner::default()),
        }
    }

    pub fn config(&self) -> &TransactionConfig {
        &self.cfg
    }

    pub fn enabled(&self) -> bool {
        self.cfg.enabled
    }

    /// `tx_` + 26 lowercase alphanumerics; no tenant, data source or timestamp
    /// is encoded and the value carries no authority (§20.5.1 #1).
    pub fn new_id() -> String {
        let raw = uuid::Uuid::new_v4().simple().to_string();
        format!("tx_{}", &raw[..26])
    }

    /// Per-data-source cap: `max(1, min(write pool capacity - 1, configured))`.
    /// One connection is deliberately left free so reads and administrative
    /// work cannot be starved by transactions (§20.5.3 #8).
    pub fn effective_limit(&self, handle: &DataSourceHandle) -> usize {
        handle
            .write_pool_capacity()
            .saturating_sub(1)
            .min(self.cfg.max_open_per_datasource)
            .max(1)
    }

    /// Reserve one slot before touching the pool, so an over-limit call fails
    /// fast with 409 instead of waiting on `acquire_timeout`.
    pub async fn reserve(&self, datasource_id: &str, limit: usize) -> Result<(), PlatformError> {
        let mut inner = self.inner.lock().await;
        let used = inner
            .per_datasource
            .get(datasource_id)
            .copied()
            .unwrap_or(0);
        if used >= limit {
            return Err(PlatformError::TransactionLimitReached {
                datasource_id: datasource_id.to_string(),
                limit,
            });
        }
        *inner
            .per_datasource
            .entry(datasource_id.to_string())
            .or_insert(0) += 1;
        Ok(())
    }

    /// Give a reservation back (the session could not be opened).
    pub async fn release(&self, datasource_id: &str) {
        let mut inner = self.inner.lock().await;
        if let Some(count) = inner.per_datasource.get_mut(datasource_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                inner.per_datasource.remove(datasource_id);
            }
        }
    }

    /// Publish an already-reserved entry.
    pub async fn insert_reserved(&self, entry: TxEntry) -> Arc<Mutex<TxEntry>> {
        let shared = Arc::new(Mutex::new(entry));
        let id = shared.lock().await.id.clone();
        self.inner.lock().await.entries.insert(id, shared.clone());
        shared
    }

    pub async fn get(&self, id: &str) -> Option<Arc<Mutex<TxEntry>>> {
        self.inner.lock().await.entries.get(id).cloned()
    }

    /// Remove a handle and free its slot. Returns `false` when the handle was
    /// already gone, so callers never double-count a metric.
    pub async fn remove(&self, id: &str, datasource_id: &str) -> bool {
        let mut inner = self.inner.lock().await;
        if inner.entries.remove(id).is_none() {
            return false;
        }
        if let Some(count) = inner.per_datasource.get_mut(datasource_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                inner.per_datasource.remove(datasource_id);
            }
        }
        true
    }

    /// Roll an entry back and mark it aborted. The caller holds the entry lock
    /// and is responsible for `remove` afterwards.
    pub async fn abort_locked(entry: &mut TxEntry) {
        if let Some(session) = entry.session.as_mut() {
            // Best effort and bounded: the session closes the connection when
            // the ROLLBACK itself fails, so the pool never sees a dirty one.
            let _ = tokio::time::timeout(ABORT_TIMEOUT, session.rollback()).await;
        }
        entry.session = None;
        entry.state = TxState::Aborted;
    }

    /// Snapshot for the sweep. Cloning the `Arc`s keeps the map lock hold time
    /// constant regardless of how long each rollback takes.
    async fn snapshot(&self) -> Vec<(String, Arc<Mutex<TxEntry>>)> {
        self.inner
            .lock()
            .await
            .entries
            .iter()
            .map(|(id, entry)| (id.clone(), entry.clone()))
            .collect()
    }

    /// Fixed 30s sweep over idle / overtime handles. Runs only when the feature
    /// is enabled; the lazy path in `DatabaseTools` covers the rest.
    ///
    /// **Runs on every replica** (`interfaces.md §34.2`): the handles live in this
    /// process only, so a follower that skipped the sweep would leak its own
    /// write-pool connections. Gating this on the worker lock protected nothing —
    /// replicas never share handles.
    pub async fn run_reaper(self: Arc<Self>) {
        if !self.cfg.enabled {
            return;
        }
        let mut ticker = tokio::time::interval(REAPER_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let now = Instant::now();
            for (id, shared) in self.snapshot().await {
                let mut entry = shared.lock().await;
                if entry.state != TxState::Open || !entry.is_expired(now, &self.cfg) {
                    continue;
                }
                let datasource_id = entry.datasource_id.clone();
                let db_type = entry.db_type;
                Self::abort_locked(&mut entry).await;
                drop(entry);
                if self.remove(&id, &datasource_id).await {
                    record_transaction_metric(db_type, "expired");
                }
            }
        }
    }
}

/// interfaces.md section 20.6 #6: one counter per transaction outcome.
pub fn record_transaction_metric(db_type: DatabaseType, outcome: &str) {
    metrics::counter!(
        "platform_privileged_transactions_total",
        "db_type" => db_type.as_str(),
        "outcome" => outcome.to_string()
    )
    .increment(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_opaque_and_well_formed() {
        let a = TransactionStore::new_id();
        let b = TransactionStore::new_id();
        assert!(a.starts_with("tx_"));
        assert_eq!(a.len(), 3 + 26);
        assert!(a[3..]
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        assert_ne!(a, b);
    }

    #[test]
    fn expiry_uses_both_windows() {
        let cfg = TransactionConfig {
            enabled: true,
            idle_timeout_secs: 60,
            max_lifetime_secs: 600,
            max_open_per_datasource: 4,
        };
        let now = Instant::now();
        let mut entry = TxEntry {
            id: "tx_x".into(),
            tenant_id: "default".into(),
            user_id: None,
            datasource_id: "ds".into(),
            db_type: DatabaseType::Sqlite,
            created: now,
            last_used: now,
            state: TxState::Open,
            session: None,
        };
        assert!(!entry.is_expired(now, &cfg));
        entry.last_used = now - Duration::from_secs(61);
        assert!(entry.is_expired(now, &cfg), "idle window must expire it");
        entry.last_used = now;
        entry.created = now - Duration::from_secs(601);
        assert!(entry.is_expired(now, &cfg), "lifetime cap must expire it");
    }
}
