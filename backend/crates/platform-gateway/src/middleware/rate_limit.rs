//! Global and per-data-source rate limiting (BE-06).
//!
//! Both limits are token buckets held in one `DashMap`, so concurrent tool calls
//! never contend on a global lock. The QPS values are read from the live
//! [`HotReloadConfig`] on **every** check, which is what makes
//! `PUT /api/v1/settings` (and a config-file reload) take effect immediately
//! instead of only at restart.
//!
//! `rate_limit.per_datasource_qps == 0` disables the per-source half; the global
//! limit always applies (`AppConfig::validate` rejects `global_qps == 0`).

use std::time::Instant;

use dashmap::DashMap;
use platform_core::HotReloadConfig;

use crate::error::GatewayError;

/// Reserved bucket key for the global limit. Data source ids are user supplied,
/// so the key is unlikely to collide with a real one.
const GLOBAL_KEY: &str = "__global__";

/// Bucket key **and** display label for a per-tool ceiling.
///
/// The key uses a unit separator, which cannot occur in a data source id or a
/// tool name, so two scopes can never collide. The label is what a `429` message
/// shows, so it stays human readable.
pub fn tool_scope(datasource_id: &str, tool: &str) -> (String, String) {
    (
        format!("{datasource_id}\u{1f}{tool}"),
        format!("{datasource_id}/{tool}"),
    )
}

/// A classic token bucket refilled at `refill_per_sec`, burst = `capacity`.
#[derive(Debug)]
struct TokenBucket {
    /// The QPS this bucket was built for. A runtime change rebuilds the bucket
    /// so the new rate applies immediately.
    qps: u32,
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last: Instant,
}

impl TokenBucket {
    fn new(qps: u32, now: Instant) -> Self {
        let capacity = qps.max(1) as f64;
        Self {
            qps,
            capacity,
            tokens: capacity,
            refill_per_sec: capacity,
            last: now,
        }
    }

    /// Consume one token if available. `now` is injected for deterministic tests.
    /// Seconds until one token is available again; at least 1 so callers
    /// never busy-loop on a fractional refill.
    fn retry_after_secs(&self) -> u64 {
        if self.refill_per_sec <= 0.0 {
            return 1;
        }
        (((1.0 - self.tokens) / self.refill_per_sec).ceil() as u64).max(1)
    }

    fn try_acquire(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Enforces the global QPS and the per-data-source QPS from the live config,
/// plus any policy-driven per-tool ceiling.
pub struct RateLimiter {
    hot: HotReloadConfig,
    buckets: DashMap<String, TokenBucket>,
    /// Buckets for the per-tool ceilings, which come from the tool policy rather
    /// than the config. Kept separate so their keys can never collide with a
    /// data source id.
    scoped: DashMap<String, TokenBucket>,
}

impl RateLimiter {
    /// Build a limiter that reads its QPS values from `hot`.
    pub fn new(hot: HotReloadConfig) -> Self {
        Self {
            hot,
            buckets: DashMap::new(),
            scoped: DashMap::new(),
        }
    }

    /// Check the global limit, then the per-data-source limit for
    /// `datasource_id`. `None` means the call has no resolvable target, so only
    /// the global limit applies.
    pub fn check(&self, datasource_id: Option<&str>) -> Result<(), GatewayError> {
        self.check_at(datasource_id, Instant::now())
    }

    fn check_at(&self, datasource_id: Option<&str>, now: Instant) -> Result<(), GatewayError> {
        let cfg = self.hot.current();
        self.consume(
            &self.buckets,
            GLOBAL_KEY,
            GLOBAL_KEY,
            cfg.rate_limit.global_qps,
            now,
        )?;
        if let Some(id) = datasource_id {
            self.consume(
                &self.buckets,
                id,
                id,
                cfg.rate_limit.per_datasource_qps,
                now,
            )?;
        }
        Ok(())
    }

    /// Spend one token on an extra, policy-supplied ceiling. `key` should be
    /// unique per (data source, tool) — see [`tool_scope`] — and `label` is what
    /// a rejection reports. `qps` of `None`/`0` means "no limit".
    pub fn check_scoped(
        &self,
        key: &str,
        label: &str,
        qps: Option<u32>,
    ) -> Result<(), GatewayError> {
        self.check_scoped_at(key, label, qps, Instant::now())
    }

    fn check_scoped_at(
        &self,
        key: &str,
        label: &str,
        qps: Option<u32>,
        now: Instant,
    ) -> Result<(), GatewayError> {
        match qps {
            Some(qps) => self.consume(&self.scoped, key, label, qps, now),
            None => Ok(()),
        }
    }

    /// Spend one token for `key`. `qps == 0` means "no limit" for that scope.
    fn consume(
        &self,
        map: &DashMap<String, TokenBucket>,
        key: &str,
        label: &str,
        qps: u32,
        now: Instant,
    ) -> Result<(), GatewayError> {
        if qps == 0 {
            return Ok(());
        }
        let mut bucket = map
            .entry(key.to_string())
            .or_insert_with(|| TokenBucket::new(qps, now));
        if bucket.qps != qps {
            *bucket = TokenBucket::new(qps, now);
        }
        if bucket.try_acquire(now) {
            Ok(())
        } else {
            Err(GatewayError::RateLimited {
                target: label.to_string(),
                retry_after_secs: bucket.retry_after_secs(),
            })
        }
    }

    /// Number of config-driven buckets currently tracked (mainly for tests).
    pub fn tracked(&self) -> usize {
        self.buckets.len()
    }

    /// Number of per-tool buckets currently tracked (mainly for tests).
    pub fn tracked_scoped(&self) -> usize {
        self.scoped.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_core::AppConfig;
    use std::time::Duration;

    fn cfg(global: u32, per_datasource: u32) -> AppConfig {
        AppConfig::from_yaml(&format!(
            r#"
database:
  url: "postgres://localhost/platform"
  max_connections: 5
  acquire_timeout_secs: 5
auth:
  jwt_secret: "unit-test-secret"
rate_limit:
  global_qps: {global}
  per_datasource_qps: {per_datasource}
"#
        ))
        .unwrap()
    }

    fn limiter(global: u32, per_datasource: u32) -> RateLimiter {
        RateLimiter::new(HotReloadConfig::new(cfg(global, per_datasource)))
    }

    #[test]
    fn allows_burst_then_limits_per_datasource() {
        let limiter = limiter(1000, 2);
        let t0 = Instant::now();
        assert!(limiter.check_at(Some("ds"), t0).is_ok());
        assert!(limiter.check_at(Some("ds"), t0).is_ok());
        assert!(matches!(
            limiter.check_at(Some("ds"), t0),
            Err(GatewayError::RateLimited { .. })
        ));
    }

    #[test]
    fn rate_limit_carries_a_retry_after_second() {
        let limiter = limiter(1000, 1);
        let t0 = Instant::now();
        assert!(limiter.check_at(Some("ds"), t0).is_ok());
        match limiter.check_at(Some("ds"), t0) {
            Err(GatewayError::RateLimited {
                retry_after_secs, ..
            }) => assert!(retry_after_secs >= 1),
            other => panic!("expected a rate limit, got {other:?}"),
        }
    }

    #[test]
    fn buckets_are_independent_per_datasource() {
        let limiter = limiter(1000, 1);
        let t0 = Instant::now();
        assert!(limiter.check_at(Some("ds-a"), t0).is_ok());
        assert!(limiter.check_at(Some("ds-b"), t0).is_ok());
        assert!(limiter.check_at(Some("ds-a"), t0).is_err());
        assert!(limiter.check_at(Some("ds-b"), t0).is_err());
        // global + ds-a + ds-b
        assert_eq!(limiter.tracked(), 3);
    }

    #[test]
    fn global_limit_applies_across_datasources() {
        let limiter = limiter(2, 1000);
        let t0 = Instant::now();
        assert!(limiter.check_at(Some("ds-a"), t0).is_ok());
        assert!(limiter.check_at(Some("ds-b"), t0).is_ok());
        // Third call in the same instant: each source is far below its own
        // limit, so this can only be the global bucket rejecting.
        assert!(matches!(
            limiter.check_at(Some("ds-c"), t0),
            Err(GatewayError::RateLimited { target: key, .. }) if key == GLOBAL_KEY
        ));
    }

    #[test]
    fn zero_per_datasource_qps_disables_the_per_source_limit() {
        let limiter = limiter(1000, 0);
        let t0 = Instant::now();
        for _ in 0..50 {
            assert!(limiter.check_at(Some("ds"), t0).is_ok());
        }
        // Only the global bucket was ever created.
        assert_eq!(limiter.tracked(), 1);
    }

    #[test]
    fn refills_over_time() {
        let limiter = limiter(1000, 1);
        let t0 = Instant::now();
        assert!(limiter.check_at(Some("ds"), t0).is_ok());
        assert!(limiter.check_at(Some("ds"), t0).is_err());
        assert!(limiter
            .check_at(Some("ds"), t0 + Duration::from_secs(1))
            .is_ok());
    }

    #[test]
    fn qps_change_takes_effect_without_restart() {
        let hot = HotReloadConfig::new(cfg(1000, 1));
        let limiter = RateLimiter::new(hot.clone());
        let t0 = Instant::now();
        assert!(limiter.check_at(Some("ds"), t0).is_ok());
        assert!(limiter.check_at(Some("ds"), t0).is_err());

        // Raising the limit restarts the bucket at the new capacity.
        hot.store(cfg(1000, 10));
        assert!(limiter.check_at(Some("ds"), t0).is_ok());
        assert!(limiter.check_at(Some("ds"), t0).is_ok());

        // Lowering it applies just as promptly.
        hot.store(cfg(1000, 1));
        assert!(limiter.check_at(Some("ds"), t0).is_ok());
        assert!(limiter.check_at(Some("ds"), t0).is_err());
    }

    #[test]
    fn bare_call_checks_only_the_global_limit() {
        let limiter = limiter(1, 1000);
        let t0 = Instant::now();
        assert!(limiter.check_at(None, t0).is_ok());
        assert!(matches!(
            limiter.check_at(None, t0),
            Err(GatewayError::RateLimited { .. })
        ));
        assert_eq!(limiter.tracked(), 1);
    }

    #[test]
    fn scoped_ceiling_is_separate_from_the_config_limits() {
        // Both config limits effectively off: only the scoped ceiling bites.
        let limiter = limiter(1000, 0);
        let t0 = Instant::now();
        let (query_key, query_label) = tool_scope("prod-pg", "execute_query");
        let (tables_key, _) = tool_scope("prod-pg", "list_tables");

        assert!(limiter
            .check_scoped_at(&query_key, &query_label, Some(1), t0)
            .is_ok());
        // The rejection names the tool readably, not the internal bucket key.
        match limiter.check_scoped_at(&query_key, &query_label, Some(1), t0) {
            Err(GatewayError::RateLimited { target: label, .. }) => {
                assert_eq!(label, "prod-pg/execute_query")
            }
            other => panic!("expected a rate limit, got {other:?}"),
        }

        // A different tool has its own bucket.
        assert!(limiter
            .check_scoped_at(&tables_key, "prod-pg/list_tables", Some(1), t0)
            .is_ok());
        assert_eq!(limiter.tracked_scoped(), 2);
        // The config-driven buckets were never touched.
        assert_eq!(limiter.tracked(), 0);

        // `None` / `0` mean "no scoped ceiling at all".
        assert!(limiter.check_scoped_at("other", "other", None, t0).is_ok());
        assert!(limiter
            .check_scoped_at("other", "other", Some(0), t0)
            .is_ok());
        assert_eq!(limiter.tracked_scoped(), 2);
    }
}
