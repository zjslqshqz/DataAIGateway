//! C1 — HTTP regression for the SQL read-only precheck endpoint
//! (`POST /api/v1/mcp/sql/precheck`, `docs/interfaces.md` §15.1).
//!
//! `docs/progress.md` §7.9 recorded that the two failure branches — "data source
//! not found → `404`" and "caller lacks `tool:call` → `403`" — were only covered
//! by an end-to-end smoke run, with no regression protection because
//! `platform-admin` had no HTTP test harness. This file uses `tests/support` to
//! close both gaps by driving the real router.
//!
//! * The `403` case rejects inside authorization, before any storage access, so
//!   it runs in a plain `cargo test` with a lazy pool.
//! * The `404` case performs a real `DataSourceRepo::get`, so it needs the
//!   platform DB; it is skipped when `TEST_DATABASE_URL` / `DATABASE_URL` is
//!   unset, matching `tests/audit_sink.rs`.

mod support;

use platform_core::{GrantStore, Role};
use serde_json::json;

use support::{build_state, deny_tool_call, lazy_pool, live_pool, post_json, token};

const PRECHECK_PATH: &str = "/api/v1/mcp/sql/precheck";

fn precheck_body() -> serde_json::Value {
    json!({ "datasource_id": "ghost-ds", "sql": "SELECT 1" })
}

/// A caller explicitly denied `tool:call` is rejected with `403` — the shared
/// §11 grant store is what narrows the role, and the response uses the standard
/// `{ code, data, message }` envelope.
#[tokio::test]
async fn precheck_without_tool_call_permission_is_403() {
    // Every role is granted `tool:call` by the legacy matrix, so an explicit
    // deny is required to reach this branch.
    let grants = GrantStore::new();
    deny_tool_call(&grants, Role::Operator);

    let harness = build_state(lazy_pool(), grants);
    let bearer = token(&harness.auth, Role::Operator);

    let (status, envelope) =
        post_json(&harness.app, PRECHECK_PATH, Some(&bearer), precheck_body()).await;

    assert_eq!(status.as_u16(), 403, "envelope: {envelope}");
    assert_eq!(envelope["code"], 403);
    assert_eq!(envelope["message"], "forbidden");
    // The request must not even reach the (unreachable) database: authorization
    // runs first, so the lazy pool is never touched.
}

/// An authenticated caller with `tool:call` but an unknown data source gets
/// `404` — the lookup returns `None` and maps to `DataSourceNotFound`.
#[tokio::test]
async fn precheck_unknown_datasource_is_404() {
    let Some(pool) = live_pool().await else {
        // No platform DB in this environment — the `403` case still covers the
        // authorization branch, and this one returns once a DB is provided.
        return;
    };

    let harness = build_state(pool, GrantStore::new());
    let bearer = token(&harness.auth, Role::Admin);

    let (status, envelope) =
        post_json(&harness.app, PRECHECK_PATH, Some(&bearer), precheck_body()).await;

    assert_eq!(status.as_u16(), 404, "envelope: {envelope}");
    assert_eq!(envelope["code"], 404);
    assert!(
        envelope["message"]
            .as_str()
            .unwrap_or_default()
            .contains("ghost-ds"),
        "message should name the missing data source: {envelope}"
    );
}

/// A missing / malformed bearer token is `401`, before authorization is even
/// considered — the `require_auth` middleware boundary.
#[tokio::test]
async fn precheck_without_a_token_is_401() {
    let harness = build_state(lazy_pool(), GrantStore::new());

    let (status, envelope) = post_json(&harness.app, PRECHECK_PATH, None, precheck_body()).await;

    assert_eq!(status.as_u16(), 401, "envelope: {envelope}");
    assert_eq!(envelope["code"], 401);
}
