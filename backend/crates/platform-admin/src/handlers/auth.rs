//! `POST /api/v1/auth/login` (public) and `GET /api/v1/auth/userinfo` (authed).

use std::net::{IpAddr, SocketAddr};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Extension, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::Utc;
use dashmap::DashMap;
use platform_auth::verify_password;
use platform_core::{PlatformError, TenantContext};
use platform_datasource::{parse_credential_ref, CredentialRef, USER_TOTP_SCOPE};
use platform_storage::User;
use secrecy::ExposeSecret;

use crate::dto::{LoginRequest, LoginResponse, LoginTotpRequest, UserInfoResponse};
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
/// is served by `platform-admin` (`docs/interfaces.md` §4.1).///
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
        ..ApiError::default()
    }
}

/// Environment switch for trusting a reverse proxy (§19.3b): `1` / `true`.
fn trust_proxy() -> bool {
    matches!(
        std::env::var("PLATFORM_TRUST_PROXY").as_deref(),
        Ok("1") | Ok("true")
    )
}

/// IP half of the rate-limit key (§4.1 / §19.3b).
///
/// With a trusted proxy the left-most parseable `X-Forwarded-For` hop is used
/// (port 0: the key must be stable across connections from the same client);
/// a missing or fully malformed header falls back to the socket peer. Without
/// the switch the peer address is used verbatim, so a client cannot spoof the
/// key by sending the header itself.
fn client_ip(peer: SocketAddr, headers: &HeaderMap, trust_proxy: bool) -> SocketAddr {
    if !trust_proxy {
        return peer;
    }
    let Some(value) = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
    else {
        return peer;
    };
    value
        .split(',')
        .filter_map(|hop| hop.trim().parse::<IpAddr>().ok())
        .next()
        .map(|ip| SocketAddr::new(ip, 0))
        .unwrap_or(peer)
}

/// The process-wide login limiter (§4.1): at most `LOGIN_ATTEMPT_LIMIT`
/// attempts per window per `(client IP, username)`.
static LOGIN_LIMITER: LazyLock<LoginRateLimiter> =
    LazyLock::new(|| LoginRateLimiter::new(LOGIN_ATTEMPT_LIMIT, LOGIN_ATTEMPT_WINDOW));

/// §51: how many code guesses one challenge tolerates before it is burned.
const TOTP_CHALLENGE_LIMIT: u32 = 5;

/// `jti` → `(first failure, failures)` for the current challenge.
static TOTP_CHALLENGE_ATTEMPTS: LazyLock<DashMap<String, (Instant, u32)>> =
    LazyLock::new(DashMap::new);

fn totp_challenge_blocked(jti: &str) -> bool {
    TOTP_CHALLENGE_ATTEMPTS
        .get(jti)
        .map(|entry| entry.1 >= TOTP_CHALLENGE_LIMIT)
        .unwrap_or(false)
}

fn record_totp_failure(jti: &str) {
    // Opportunistically drop abandoned challenges so a long-running process
    // does not accumulate them forever.
    if TOTP_CHALLENGE_ATTEMPTS.len() > 1024 {
        TOTP_CHALLENGE_ATTEMPTS
            .retain(|_, (started, _)| started.elapsed() < Duration::from_secs(600));
    }
    let mut entry = TOTP_CHALLENGE_ATTEMPTS
        .entry(jti.to_string())
        .or_insert((Instant::now(), 0));
    entry.1 += 1;
}

fn clear_totp_failures(jti: &str) {
    TOTP_CHALLENGE_ATTEMPTS.remove(jti);
}

/// A `400` for the TOTP endpoints (§4.1 / §51): never 401, because the frontend
/// treats 401 as "session expired" and would clear state mid-login.
fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError {
        status: 400,
        code: 400,
        message: message.into(),
        ..ApiError::default()
    }
}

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
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> ApiResult<LoginResponse> {
    // Brute-force guard first (§4.1) — before any database work.
    let client = client_ip(addr, &headers, trust_proxy());
    LOGIN_LIMITER.check(client, req.username.trim())?;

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

    // §51: a TOTP user gets a short-lived challenge instead of a session. The
    // limiter is intentionally **not** reset here; only the second step clears
    // it, so a password-only attacker cannot burn through fresh challenges.
    if user.totp_enabled {
        let (challenge, expires_at) = state.auth.issue_challenge(
            user.id.clone(),
            user.tenant_id.clone(),
            user.token_version,
        )?;
        return Ok(Json(ApiResponse::ok(LoginResponse::totp_required(
            challenge,
            expires_at as i64,
        ))));
    }

    LOGIN_LIMITER.record_success(client, req.username.trim());
    session_response(&state, &user)
}

/// `POST /api/v1/auth/login/totp` — second step (§4.1 / §51).
///
/// Every failure is a `400`: the client has no session yet, and a 401 would
/// make the SPA clear its state and jump to `/login`.
pub async fn login_totp(
    State(state): State<AdminState>,
    Extension(ConnectInfo(addr)): Extension<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(req): Json<LoginTotpRequest>,
) -> ApiResult<LoginResponse> {
    let client = client_ip(addr, &headers, trust_proxy());
    let claims = state
        .auth
        .verify_challenge(&req.challenge)
        .map_err(|_| bad_request("invalid or expired login challenge"))?;

    let user = state
        .users
        .get(&claims.sub)
        .await?
        .filter(|user| {
            user.tenant_id == claims.tenant_id && user.token_version == claims.token_version
        })
        .ok_or_else(|| bad_request("invalid or expired login challenge"))?;
    if !user.totp_enabled {
        return Err(bad_request(
            "two-step login is not enabled for this account",
        ));
    }

    LOGIN_LIMITER.check(client, &user.username)?;
    if totp_challenge_blocked(&claims.jti) {
        return Err(too_many_requests());
    }

    let stored = state
        .users
        .get_totp_secret(&user.tenant_id, &user.id)
        .await?
        .filter(|secret| secret.enabled)
        .ok_or_else(|| PlatformError::Internal("TOTP is enabled but no secret is stored".into()))?;
    let value: serde_json::Value = serde_json::from_str(&stored.secret_enc)
        .map_err(|_| PlatformError::Internal("invalid TOTP secret envelope".into()))?;
    let reference: CredentialRef = parse_credential_ref(&value)?;
    let plaintext = state
        .cipher
        .decrypt_scoped(USER_TOTP_SCOPE, &user.id, &reference)
        .map_err(|e| {
            tracing::error!(user = %user.id, error = %e, "TOTP secret could not be decrypted");
            PlatformError::Internal("TOTP secret could not be decrypted".into())
        })?;
    let secret = platform_auth::totp::base32_decode(plaintext.expose_secret())
        .map_err(|_| PlatformError::Internal("stored TOTP secret is not base32".into()))?;

    let now = Utc::now().timestamp().max(0) as u64;
    let Some(step) = platform_auth::totp::verify(&secret, &req.code, now) else {
        record_totp_failure(&claims.jti);
        return Err(bad_request("invalid verification code"));
    };
    if !state
        .users
        .consume_totp_step(&user.tenant_id, &user.id, step)
        .await?
    {
        return Err(bad_request(
            "this verification code was already used; wait for the next code",
        ));
    }

    clear_totp_failures(&claims.jti);
    LOGIN_LIMITER.record_success(client, &user.username);
    session_response(&state, &user)
}

/// Mint the normal session response for a verified user (§4).
fn session_response(state: &AdminState, user: &User) -> ApiResult<LoginResponse> {
    let token = state.auth.issue_token_with_version(
        user.id.clone(),
        user.tenant_id.clone(),
        user.role,
        Vec::new(),
        user.token_version,
    )?;
    let expires_at = Utc::now().timestamp() + state.auth.ttl_secs() as i64;
    Ok(Json(ApiResponse::ok(LoginResponse::session(
        token,
        user.role.as_str().to_string(),
        user.tenant_id.clone(),
        expires_at,
    ))))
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
        timezone: platform_core::time::timezone().name().to_string(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddrV4};

    fn ip(last: u8) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, last), 5000))
    }

    fn forwarded(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", value.parse().unwrap());
        headers
    }

    #[test]
    fn login_rate_limit_uses_leftmost_forwarded_ip() {
        let peer = ip(1);
        let headers = forwarded("203.0.113.9, 10.0.0.1");
        assert_eq!(
            client_ip(peer, &headers, true),
            "203.0.113.9:0".parse().unwrap()
        );
    }

    #[test]
    fn leftmost_parseable_hop_wins() {
        let headers = forwarded("unknown, 198.51.100.7, 10.0.0.1");
        assert_eq!(
            client_ip(ip(1), &headers, true),
            "198.51.100.7:0".parse().unwrap()
        );
    }

    #[test]
    fn untrusted_proxy_ignores_the_forwarded_header() {
        let peer = ip(1);
        let headers = forwarded("203.0.113.9");
        assert_eq!(client_ip(peer, &headers, false), peer);
    }

    #[test]
    fn malformed_or_missing_forwarded_header_falls_back_to_the_peer() {
        let peer = ip(1);
        assert_eq!(client_ip(peer, &forwarded("nonsense"), true), peer);
        assert_eq!(client_ip(peer, &HeaderMap::new(), true), peer);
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
