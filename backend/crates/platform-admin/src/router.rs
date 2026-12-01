//! Admin REST API routes (BE-10).
//!
//! `POST /api/v1/auth/login` is public; every other route sits behind the JWT
//! middleware ([`crate::state::require_auth`]). `GET /api/v1/health` is **not**
//! registered here — it is mounted by `platform-server` (BE-17, `docs/interfaces.md` §5).

use axum::routing::{delete, get, patch, post};
use axum::{middleware, Router};

use crate::handlers;
use crate::state::{require_auth, AdminState};

/// Build the `/api/v1/*` router with `AdminState` already injected.
pub fn build_router(state: AdminState) -> Router {
    let public = Router::new()
        .route("/api/v1/auth/login", post(handlers::auth::login))
        .route("/api/v1/auth/login/totp", post(handlers::auth::login_totp));

    let protected = Router::new()
        .route("/api/v1/auth/userinfo", get(handlers::auth::userinfo))
        .route("/api/v1/auth/totp/status", get(handlers::totp::status))
        .route("/api/v1/auth/totp/setup", post(handlers::totp::setup))
        .route("/api/v1/auth/totp/activate", post(handlers::totp::activate))
        .route("/api/v1/auth/totp/disable", post(handlers::totp::disable))
        .route(
            "/api/v1/datasources",
            get(handlers::datasource::list).post(handlers::datasource::create),
        )
        .route(
            "/api/v1/datasources/{id}",
            get(handlers::datasource::get)
                .put(handlers::datasource::update)
                .patch(handlers::datasource::set_status)
                .delete(handlers::datasource::delete),
        )
        // Issue #359: some deployments sit behind proxies that reject `DELETE`
        // (405 before the request reaches us); this alias has identical
        // permissions, cascade cleanup and response shape.
        .route(
            "/api/v1/datasources/{id}/delete",
            post(handlers::datasource::delete),
        )
        .route(
            "/api/v1/datasources/{id}/column-masks",
            get(handlers::column_masks::list).put(handlers::column_masks::replace),
        )
        .route(
            "/api/v1/datasources/{id}/column-masks/preview",
            post(handlers::column_masks::preview),
        )
        .route(
            "/api/v1/datasources/{id}/mask-policy",
            get(handlers::mask_policies::get_binding).put(handlers::mask_policies::bind),
        )
        .route(
            "/api/v1/datasources/{id}/mask-suggestions",
            post(handlers::mask_suggestions::suggest),
        )
        .route(
            "/api/v1/datasources/{id}/mask-suggestions/apply",
            post(handlers::mask_suggestions::apply),
        )
        .route(
            "/api/v1/mask-policies",
            get(handlers::mask_policies::list).post(handlers::mask_policies::create),
        )
        .route(
            "/api/v1/mask-policies/{id}",
            get(handlers::mask_policies::get)
                .put(handlers::mask_policies::update)
                .delete(handlers::mask_policies::delete),
        )
        .route(
            "/api/v1/api-keys",
            get(handlers::api_keys::list).post(handlers::api_keys::create),
        )
        .route(
            "/api/v1/api-keys/{id}",
            patch(handlers::api_keys::update).delete(handlers::api_keys::revoke),
        )
        .route(
            "/api/v1/api-keys/{id}/rotate",
            post(handlers::api_keys::rotate),
        )
        .route("/api/v1/tags", get(handlers::tags::list))
        .route(
            "/api/v1/tags/{name}",
            axum::routing::put(handlers::tags::rename).delete(handlers::tags::delete),
        )
        .route(
            "/api/v1/datasources/test",
            post(handlers::datasource::test_unsaved),
        )
        .route(
            "/api/v1/datasources/{id}/test",
            post(handlers::datasource::test),
        )
        .route(
            "/api/v1/datasources/{id}/schema",
            get(handlers::datasource::schema),
        )
        .route(
            "/api/v1/datasources/{id}/tables",
            get(handlers::datasource::table_catalog),
        )
        .route(
            "/api/v1/datasources/{id}/docs",
            get(handlers::datasource_docs::index),
        )
        .route(
            "/api/v1/datasources/{id}/docs/generate",
            post(handlers::datasource_docs::generate),
        )
        .route(
            "/api/v1/datasources/{id}/docs/check",
            post(handlers::datasource_docs::check),
        )
        .route(
            "/api/v1/datasources/{id}/docs/revisions/{revision_id}",
            get(handlers::datasource_docs::revision),
        )
        .route(
            "/api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}",
            get(handlers::datasource_docs::table).put(handlers::datasource_docs::update_table),
        )
        .route(
            "/api/v1/datasources/{id}/docs/revisions/{revision_id}/publish",
            post(handlers::datasource_docs::publish),
        )
        .route(
            "/api/v1/datasources/{id}/docs/revisions/{revision_id}/archive",
            post(handlers::datasource_docs::archive),
        )
        .route(
            "/api/v1/mcp/external",
            get(handlers::mcp::list_external).post(handlers::mcp::create_external),
        )
        .route(
            "/api/v1/mcp/external/{id}",
            delete(handlers::mcp::delete_external),
        )
        .route("/api/v1/mcp/tools", get(handlers::mcp::list_tools))
        .route(
            "/api/v1/mcp/tools/{name}/call",
            post(handlers::mcp::call_tool),
        )
        .route(
            "/api/v1/mcp/tools/{name}/policy",
            get(handlers::mcp::get_tool_policy).put(handlers::mcp::put_tool_policy),
        )
        .route("/api/v1/mcp/resources", get(handlers::mcp::list_resources))
        .route(
            "/api/v1/mcp/resources/read",
            post(handlers::mcp::read_resource),
        )
        .route("/api/v1/mcp/prompts", get(handlers::mcp::list_prompts))
        .route(
            "/api/v1/mcp/prompts/{name}/render",
            post(handlers::mcp::render_prompt),
        )
        .route(
            "/api/v1/mcp/sql/precheck",
            post(handlers::mcp::sql_precheck),
        )
        .route("/api/v1/audit/logs", get(handlers::audit::query))
        .route("/api/v1/usage", get(handlers::usage::summary))
        .route(
            "/api/v1/dashboard/summary",
            get(handlers::dashboard::summary),
        )
        .route("/api/v1/admin-changes", get(handlers::admin_changes::list))
        .route(
            "/api/v1/admin-changes/{id}/rollback",
            post(handlers::admin_changes::rollback),
        )
        .route("/api/v1/audit/logs/export", get(handlers::audit::export))
        .route(
            "/api/v1/settings",
            get(handlers::settings::get).put(handlers::settings::update),
        )
        .route(
            "/api/v1/roles/{role}/grants",
            get(handlers::roles::get_grants).put(handlers::roles::put_grants),
        )
        .route(
            "/api/v1/users",
            get(handlers::users::list).post(handlers::users::create),
        )
        .route(
            "/api/v1/users/{id}/role",
            patch(handlers::users::update_role),
        )
        .route("/api/v1/users/{id}", delete(handlers::users::delete))
        .route(
            "/api/v1/users/{id}/totp/reset",
            post(handlers::users::reset_totp),
        )
        .route(
            "/api/v1/users/{id}/tokens/revoke",
            post(handlers::users::revoke_tokens),
        )
        .route(
            "/api/v1/users/{id}/permissions",
            get(handlers::permissions::preview),
        )
        .route(
            "/api/v1/tenants",
            get(handlers::tenants::list).post(handlers::tenants::create),
        )
        .route(
            "/api/v1/platform/tenants/overview",
            get(handlers::platform::tenants_overview),
        )
        .route(
            "/api/v1/platform/support-sessions",
            get(handlers::support::list).post(handlers::support::open),
        )
        .route(
            "/api/v1/platform/support-sessions/{id}",
            delete(handlers::support::close),
        )
        // §57: AI session workspace (404 unless `ai.session_enabled`).
        .route(
            "/api/v1/ai/sessions",
            get(handlers::ai::list_sessions).post(handlers::ai::create_session),
        )
        .route(
            "/api/v1/ai/sessions/{id}",
            get(handlers::ai::get_session).delete(handlers::ai::delete_session),
        )
        .route(
            "/api/v1/ai/sessions/{id}/messages",
            post(handlers::ai::post_message),
        )
        .route(
            "/api/v1/ai/prompt-templates",
            get(handlers::ai::list_templates).post(handlers::ai::create_template),
        )
        .route(
            "/api/v1/ai/prompt-templates/{id}",
            axum::routing::put(handlers::ai::update_template).delete(handlers::ai::delete_template),
        )
        .route(
            "/api/v1/tenants/{id}",
            get(handlers::tenants::get)
                .patch(handlers::tenants::update)
                .delete(handlers::tenants::delete),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth));

    public.merge(protected).with_state(state)
}

/// Route table exposed for tests / docs, so the set of admin paths has a single
/// source of truth.
pub const ADMIN_ROUTES: &[(&str, &str)] = &[
    ("POST", "/api/v1/auth/login"),
    ("POST", "/api/v1/auth/login/totp"),
    ("GET", "/api/v1/auth/userinfo"),
    ("GET", "/api/v1/auth/totp/status"),
    ("POST", "/api/v1/auth/totp/setup"),
    ("POST", "/api/v1/auth/totp/activate"),
    ("POST", "/api/v1/auth/totp/disable"),
    ("GET", "/api/v1/api-keys"),
    ("POST", "/api/v1/api-keys"),
    ("PATCH", "/api/v1/api-keys/{id}"),
    ("POST", "/api/v1/api-keys/{id}/rotate"),
    ("DELETE", "/api/v1/api-keys/{id}"),
    ("GET", "/api/v1/tags"),
    ("PUT", "/api/v1/tags/{name}"),
    ("DELETE", "/api/v1/tags/{name}"),
    ("GET", "/api/v1/datasources"),
    ("POST", "/api/v1/datasources"),
    ("GET", "/api/v1/datasources/{id}"),
    ("PUT", "/api/v1/datasources/{id}"),
    ("PATCH", "/api/v1/datasources/{id}"),
    ("DELETE", "/api/v1/datasources/{id}"),
    ("POST", "/api/v1/datasources/test"),
    ("POST", "/api/v1/datasources/{id}/test"),
    ("GET", "/api/v1/datasources/{id}/schema"),
    ("GET", "/api/v1/datasources/{id}/tables"),
    ("GET", "/api/v1/datasources/{id}/docs"),
    ("POST", "/api/v1/datasources/{id}/docs/generate"),
    ("POST", "/api/v1/datasources/{id}/docs/check"),
    (
        "GET",
        "/api/v1/datasources/{id}/docs/revisions/{revision_id}",
    ),
    (
        "GET",
        "/api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}",
    ),
    (
        "PUT",
        "/api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}",
    ),
    (
        "POST",
        "/api/v1/datasources/{id}/docs/revisions/{revision_id}/publish",
    ),
    (
        "POST",
        "/api/v1/datasources/{id}/docs/revisions/{revision_id}/archive",
    ),
    ("GET", "/api/v1/mcp/external"),
    ("POST", "/api/v1/mcp/external"),
    ("DELETE", "/api/v1/mcp/external/{id}"),
    ("GET", "/api/v1/mcp/tools"),
    ("POST", "/api/v1/mcp/tools/{name}/call"),
    ("GET", "/api/v1/mcp/tools/{name}/policy"),
    ("PUT", "/api/v1/mcp/tools/{name}/policy"),
    ("GET", "/api/v1/mcp/resources"),
    ("POST", "/api/v1/mcp/resources/read"),
    ("GET", "/api/v1/mcp/prompts"),
    ("POST", "/api/v1/mcp/prompts/{name}/render"),
    ("POST", "/api/v1/mcp/sql/precheck"),
    ("GET", "/api/v1/audit/logs"),
    ("GET", "/api/v1/admin-changes"),
    ("POST", "/api/v1/datasources/{id}/column-masks/preview"),
    ("GET", "/api/v1/datasources/{id}/mask-policy"),
    ("PUT", "/api/v1/datasources/{id}/mask-policy"),
    ("POST", "/api/v1/datasources/{id}/mask-suggestions"),
    ("POST", "/api/v1/datasources/{id}/mask-suggestions/apply"),
    ("GET", "/api/v1/mask-policies"),
    ("POST", "/api/v1/mask-policies"),
    ("GET", "/api/v1/mask-policies/{id}"),
    ("PUT", "/api/v1/mask-policies/{id}"),
    ("DELETE", "/api/v1/mask-policies/{id}"),
    ("POST", "/api/v1/admin-changes/{id}/rollback"),
    ("GET", "/api/v1/audit/logs/export"),
    ("GET", "/api/v1/settings"),
    ("PUT", "/api/v1/settings"),
    ("GET", "/api/v1/roles/{role}/grants"),
    ("PUT", "/api/v1/roles/{role}/grants"),
    ("GET", "/api/v1/users"),
    ("POST", "/api/v1/users"),
    ("PATCH", "/api/v1/users/{id}/role"),
    ("DELETE", "/api/v1/users/{id}"),
    ("POST", "/api/v1/users/{id}/totp/reset"),
    ("GET", "/api/v1/dashboard/summary"),
    ("GET", "/api/v1/platform/tenants/overview"),
    ("GET", "/api/v1/platform/support-sessions"),
    ("POST", "/api/v1/platform/support-sessions"),
    ("DELETE", "/api/v1/platform/support-sessions/{id}"),
    ("GET", "/api/v1/ai/sessions"),
    ("POST", "/api/v1/ai/sessions"),
    ("GET", "/api/v1/ai/sessions/{id}"),
    ("DELETE", "/api/v1/ai/sessions/{id}"),
    ("POST", "/api/v1/ai/sessions/{id}/messages"),
    ("GET", "/api/v1/ai/prompt-templates"),
    ("POST", "/api/v1/ai/prompt-templates"),
    ("PUT", "/api/v1/ai/prompt-templates/{id}"),
    ("DELETE", "/api/v1/ai/prompt-templates/{id}"),
    ("GET", "/api/v1/tenants"),
    ("POST", "/api/v1/tenants"),
    ("GET", "/api/v1/tenants/{id}"),
    ("PATCH", "/api/v1/tenants/{id}"),
    ("DELETE", "/api/v1/tenants/{id}"),
];

#[cfg(test)]
mod tests {
    use super::ADMIN_ROUTES;

    /// The resources / prompts mirror (§12 / §12.1) must stay registered; the
    /// frontend and the e2e suite address these exact paths.
    #[test]
    fn resources_and_prompts_routes_are_registered() {
        for route in [
            ("GET", "/api/v1/mcp/resources"),
            ("POST", "/api/v1/mcp/resources/read"),
            ("GET", "/api/v1/mcp/prompts"),
            ("POST", "/api/v1/mcp/prompts/{name}/render"),
        ] {
            assert!(ADMIN_ROUTES.contains(&route), "missing route {route:?}");
        }
    }

    /// §15.1: the SQL read-only precheck the call panel polls as the user types.
    #[test]
    fn sql_precheck_route_is_registered() {
        assert!(ADMIN_ROUTES.contains(&("POST", "/api/v1/mcp/sql/precheck")));
    }

    /// §57: AI session workspace routes (sessions + prompt templates).
    #[test]
    fn ai_session_routes_are_registered() {
        for route in [
            ("GET", "/api/v1/ai/sessions"),
            ("POST", "/api/v1/ai/sessions"),
            ("GET", "/api/v1/ai/sessions/{id}"),
            ("DELETE", "/api/v1/ai/sessions/{id}"),
            ("POST", "/api/v1/ai/sessions/{id}/messages"),
            ("GET", "/api/v1/ai/prompt-templates"),
            ("POST", "/api/v1/ai/prompt-templates"),
            ("PUT", "/api/v1/ai/prompt-templates/{id}"),
            ("DELETE", "/api/v1/ai/prompt-templates/{id}"),
        ] {
            assert!(ADMIN_ROUTES.contains(&route), "missing route {route:?}");
        }
    }

    /// §54: documentation CRUD, publish/archive and live drift check.
    #[test]
    fn datasource_docs_routes_are_registered() {
        for route in [
            ("GET", "/api/v1/datasources/{id}/docs"),
            ("POST", "/api/v1/datasources/{id}/docs/generate"),
            ("POST", "/api/v1/datasources/{id}/docs/check"),
            (
                "GET",
                "/api/v1/datasources/{id}/docs/revisions/{revision_id}",
            ),
            (
                "GET",
                "/api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}",
            ),
            (
                "PUT",
                "/api/v1/datasources/{id}/docs/revisions/{revision_id}/tables/{schema}/{table}",
            ),
            (
                "POST",
                "/api/v1/datasources/{id}/docs/revisions/{revision_id}/publish",
            ),
            (
                "POST",
                "/api/v1/datasources/{id}/docs/revisions/{revision_id}/archive",
            ),
        ] {
            assert!(ADMIN_ROUTES.contains(&route), "missing route {route:?}");
        }
    }

    /// §55: read-only suggestions and the explicit merge-apply endpoint.
    #[test]
    fn mask_suggestion_routes_are_registered() {
        for route in [
            ("POST", "/api/v1/datasources/{id}/mask-suggestions"),
            ("POST", "/api/v1/datasources/{id}/mask-suggestions/apply"),
        ] {
            assert!(ADMIN_ROUTES.contains(&route), "missing route {route:?}");
        }
    }

    /// §5.3: the four user-management endpoints (t11) must be registered.
    #[test]
    fn user_management_routes_are_registered() {
        for route in [
            ("GET", "/api/v1/users"),
            ("POST", "/api/v1/users"),
            ("PATCH", "/api/v1/users/{id}/role"),
            ("DELETE", "/api/v1/users/{id}"),
        ] {
            assert!(ADMIN_ROUTES.contains(&route), "missing route {route:?}");
        }
    }

    /// §5.4: the tenant-management endpoints (B4) must be registered.
    #[test]
    fn tenant_management_routes_are_registered() {
        for route in [
            ("GET", "/api/v1/tenants"),
            ("POST", "/api/v1/tenants"),
            ("GET", "/api/v1/tenants/{id}"),
            ("PATCH", "/api/v1/tenants/{id}"),
            ("DELETE", "/api/v1/tenants/{id}"),
        ] {
            assert!(ADMIN_ROUTES.contains(&route), "missing route {route:?}");
        }
    }
}
