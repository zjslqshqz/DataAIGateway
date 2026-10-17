//! `POST /api/v1/auth/login` (public) and `GET /api/v1/auth/userinfo` (authed).

use std::net::SocketAddr;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Extension, State};
use axum::Json;
use chrono::Utc;
use dashmap::DashMap;
use platform_auth::verify_password;
use platform_core::{PlatformError, TenantContext};

use crate::dto::{LoginRequest, LoginResponse, UserInfoResponse};
use crate::response::{ApiError, ApiResponse, ApiResult};
use crate::state::AdminState;

/// Login attempts per `(client IP, username)` before a `429` (§4.1).
const LOGIN_ATTEMPT_LIMIT: u32 = 10;
/// Fixed-window width for the login attempt counter (§4.1).
const LOGIN_ATTEMPT_WINDOW: Duration = Duration::from_secs(60);

/// Fixed-window attempt counter for the login endpoint (§4.1).
///
/// The limiter lives in the **admin** handler rather than the gateway because
/// the gateway's `ToolGovernor` only covers MCP paths, while the login endpoint
/// is served by `platform-admin` (`docs/interfaces.md` §4.1).
///
/// The first attempt for a key opens its window; further attempts inside the
/// window add one; the window rolls over once it has elapsed. A **successful**
/// login drops the key, so a legitimate user is never punished for earlier
/// typos. Keys are `(client IP, username)` — one brute-forced account must not
/// lock out others sharing the IP, and spraying one password across accounts
/// must not dilute the counter.
pub struct LoginRateLimiter {
    limit: u32,
    window: Duration,
    /// `(client IP, username)` → `(window start, attempts so far)`.
    attempts: DashMap<(SocketAddr, String), (Instant, u32)>,
}

impl LoginRateLimiter {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit,
            window,
            attempts: DashMap::new(),
        }
    }

    /// Spend one attempt for `(ip, username)`; `Err` carries the `429`.
    pub fn check(&self, ip: SocketAddr, username: &str) -> Result<(), ApiError> {
        self.check_at(ip, username, Instant::now())
    }

    /// `check` with an injected clock, for deterministic tests.
    fn check_at(&self, ip: SocketAddr, username: &str, now: Instant) -> Result<(), ApiError> {
        let mut entry = self
            .attempts
            .entry((ip, username.to_string()))
            .or_insert((now, 0));
        let (window_start, count) = entry.value_mut();
        if now.saturating_duration_since(*window_start) >= self.window {
            *window_start = now;
            *count = 0;
        }
        *count += 1;
        if *count > self.limit {
            Err(too_many_requests())
        } else {
            Ok(())
        }
    }

    /// Forget the counter after a successful login.
    pub fn record_success(&self, ip: SocketAddr, username: &str) {
        self.attempts.remove(&(ip, username.to_string()));
    }

    /// Number of tracked keys (mainly for tests).
    pub fn tracked(&self) -> usize {
        self.attempts.len()
    }
}

/// A `429` in the standard envelope. `PlatformError` has no fitting variant
/// (its only `429` is the per-tool daily quota), so the status is explicit —
/// the same pattern as `handlers::tenants::not_found`.
fn too_many_requests() -> ApiError {
    ApiError {
        status: 429,
        code: 429,
        message: "too many login attempts, please retry later".to_string(),
    }
}

/// The process-wide login limiter (§4.1): at most `LOGIN_ATTEMPT_LIMIT`
/// attempts per window per `(client IP, username)`.
static LOGIN_LIMITER: LazyLock<LoginRateLimiter> =
    LazyLock::new(|| LoginRateLimiter::new(LOGIN_ATTEMPT_LIMIT, LOGIN_ATTEMPT_WINDOW));

/// Resolve the user within the requested (or default) tenant, verify the
/// password and mint a JWT (§4 / §4.1).
///
/// **Uniform failure semantics** (§4.1): an unknown tenant, an unknown user and
/// a wrong password all answer with the same `401 Unauthorized` — the response
/// must not reveal whether a tenant exists. For the same reason a tenant that
/// fails the §5.4 id lexicon is *not* pre-checked with a `400`: the
/// parameterized `(tenant, username)` lookup simply finds nobody, which is
/// exactly the same 401, and no separate error code can be used as a tenant
/// existence probe.
pub async fn login(
    State(state): State<AdminState>,
    // Requires the router to be served with connect-info
    // (`into_make_service_with_connect_info`, `platform-server`); the IP is
    // half of the rate-limit key (§4.1).
    Extension(ConnectInfo(addr)): Extension<ConnectInfo<SocketAddr>>,
    Json(req): Json<LoginRequest>,
) -> ApiResult<LoginResponse> {
    // Brute-force guard first (§4.1) — before any database work.
    LOGIN_LIMITER.check(addr, req.username.trim())?;

    let tenant = match req.tenant.as_deref().map(str::trim) {
        Some(tenant) if !tenant.is_empty() => tenant,
        _ => state.default_tenant.as_str(),
    };

    let user = state
        .users
        .get_by_username(tenant, &req.username)
        .await?
        .ok_or(PlatformError::Unauthorized)?;

    // A mismatch is `PlatformError::Unauthorized` → 401, i.e. byte-identical
    // to the "no such user" answer above (§4.1).
    verify_password(&req.password, &user.password_hash)?;

    let token = state.auth.issue_token(
        user.id.clone(),
        user.tenant_id.clone(),
        user.role,
        Vec::new(),
    )?;
    let expires_at = Utc::now().timestamp() + state.auth.ttl_secs() as i64;

    LOGIN_LIMITER.record_success(addr, req.username.trim());

    Ok(Json(ApiResponse::ok(LoginResponse {
        token,
        role: user.role.as_str().to_string(),
        tenant_id: user.tenant_id,
        expires_at,
    })))
}

/// `GET /api/v1/auth/userinfo` — the caller's profile, rebuilt from the JWT
/// (`docs/interfaces.md` §5.2). The username is looked up by subject; if the
/// user row is gone, the subject id is returned so the session still resolves.
pub async fn userinfo(
    State(state): State<AdminState>,
    Extension(ctx): Extension<TenantContext>,
) -> ApiResult<UserInfoResponse> {
    let username = match &ctx.user_id {
        Some(id) => state
            .users
            .get(id)
            .await?
            .map(|user| user.username)
            .unwrap_or_else(|| id.clone()),
        None => String::new(),
    };

    Ok(Json(ApiResponse::ok(UserInfoResponse {
        username,
        role: ctx.role.as_str().to_string(),
        tenant_id: ctx.tenant_id.clone(),
        datasource_ids: ctx.datasource_ids.clone(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddrV4};

    fn ip(last: u8) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, last), 5000))
    }

    fn limiter(limit: u32) -> LoginRateLimiter {
        LoginRateLimiter::new(limit, Duration::from_secs(60))
    }

    #[test]
    fn attempts_within_the_window_are_capped() {
        let limiter = limiter(LOGIN_ATTEMPT_LIMIT);
        let t0 = Instant::now();
        for _ in 0..LOGIN_ATTEMPT_LIMIT {
            assert!(limiter.check_at(ip(1), "admin", t0).is_ok());
        }
        // The 11th attempt in the same window is the 429.
        let err = limiter.check_at(ip(1), "admin", t0).unwrap_err();
        assert_eq!((err.status, err.code), (429, 429));
        assert_eq!(limiter.tracked(), 1);
    }

    #[test]
    fn the_window_rolls_over() {
        let limiter = limiter(LOGIN_ATTEMPT_LIMIT);
        let t0 = Instant::now();
        for _ in 0..LOGIN_ATTEMPT_LIMIT {
            assert!(limiter.check_at(ip(1), "admin", t0).is_ok());
        }
        assert!(limiter.check_at(ip(1), "admin", t0).is_err());
        // A minute later the same key starts with a fresh budget.
        let t1 = t0 + Duration::from_secs(60);
        assert!(limiter.check_at(ip(1), "admin", t1).is_ok());
    }

    #[test]
    fn a_successful_login_resets_the_key() {
        let limiter = limiter(LOGIN_ATTEMPT_LIMIT);
        let t0 = Instant::now();
        for _ in 0..LOGIN_ATTEMPT_LIMIT - 1 {
            assert!(limiter.check_at(ip(1), "admin", t0).is_ok());
        }
        limiter.record_success(ip(1), "admin");
        assert_eq!(limiter.tracked(), 0);
        // The full budget is available again in the same window.
        for _ in 0..LOGIN_ATTEMPT_LIMIT {
            assert!(limiter.check_at(ip(1), "admin", t0).is_ok());
        }
        assert!(limiter.check_at(ip(1), "admin", t0).is_err());
    }

    #[test]
    fn username_and_ip_are_independent_keys() {
        let limiter = limiter(1);
        let t0 = Instant::now();
        assert!(limiter.check_at(ip(1), "admin", t0).is_ok());
        assert!(limiter.check_at(ip(1), "admin", t0).is_err());
        // A different username from the same IP is untouched.
        assert!(limiter.check_at(ip(1), "viewer", t0).is_ok());
        // A different IP for the same username is untouched.
        assert!(limiter.check_at(ip(2), "admin", t0).is_ok());
        assert_eq!(limiter.tracked(), 3);
    }
}
