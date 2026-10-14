//! Per-data-source rate limiting (BE-06).
//!
//! The global limit is enforced by `tower_governor` at the router level; this
//! module provides the *per-data-source* half: an independent token bucket for
//! every data source id, held in a `DashMap` so concurrent tool calls do not
//! contend on a global lock.

use std::time::Instant;

use dashmap::DashMap;

use crate::error::GatewayError;

/// A classic token bucket refilled at `refill_per_sec`, burst = `capacity`.
#[derive(Debug)]
struct TokenBucket {
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last: Instant,
}

impl TokenBucket {
    fn new(qps: u32) -> Self {
        let capacity = qps.max(1) as f64;
        Self {
            capacity,
            tokens: capacity,
            refill_per_sec: capacity,
            last: Instant::now(),
        }
    }

    /// Consume one token if available. `now` is injected for deterministic tests.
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

/// Rate limiter with one bucket per data source.
#[derive(Debug)]
pub struct PerDatasourceLimiter {
    qps: u32,
    buckets: DashMap<String, TokenBucket>,
}

impl PerDatasourceLimiter {
    /// Create a limiter allowing `qps` requests/second per data source (burst = qps).
    pub fn new(qps: u32) -> Self {
        Self {
            qps,
            buckets: DashMap::new(),
        }
    }

    /// Configured per-data-source QPS.
    pub fn qps(&self) -> u32 {
        self.qps
    }

    /// Number of data sources currently tracked (mainly for tests/metrics).
    pub fn tracked(&self) -> usize {
        self.buckets.len()
    }

    /// Attempt to spend one token for `datasource_id`.
    pub fn check(&self, datasource_id: &str) -> Result<(), GatewayError> {
        self.check_at(datasource_id, Instant::now())
    }

    fn check_at(&self, datasource_id: &str, now: Instant) -> Result<(), GatewayError> {
        let mut bucket = self
            .buckets
            .entry(datasource_id.to_string())
            .or_insert_with(|| TokenBucket::new(self.qps));
        if bucket.try_acquire(now) {
            Ok(())
        } else {
            Err(GatewayError::RateLimited(datasource_id.to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn allows_burst_then_limits() {
        let limiter = PerDatasourceLimiter::new(2);
        let t0 = Instant::now();
        assert!(limiter.check_at("ds", t0).is_ok());
        assert!(limiter.check_at("ds", t0).is_ok());
        assert!(matches!(
            limiter.check_at("ds", t0),
            Err(GatewayError::RateLimited(_))
        ));
    }

    #[test]
    fn refills_over_time() {
        let limiter = PerDatasourceLimiter::new(1);
        let t0 = Instant::now();
        assert!(limiter.check_at("ds", t0).is_ok());
        assert!(limiter.check_at("ds", t0).is_err());
        // After a full second, one token is back.
        assert!(limiter.check_at("ds", t0 + Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn buckets_are_independent_per_datasource() {
        let limiter = PerDatasourceLimiter::new(1);
        let t0 = Instant::now();
        assert!(limiter.check_at("ds-a", t0).is_ok());
        assert!(limiter.check_at("ds-b", t0).is_ok());
        assert!(limiter.check_at("ds-a", t0).is_err());
        assert!(limiter.check_at("ds-b", t0).is_err());
        assert_eq!(limiter.tracked(), 2);
    }
}
