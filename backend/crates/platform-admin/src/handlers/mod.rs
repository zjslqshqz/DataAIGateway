//! HTTP handlers for the admin REST API, grouped by resource.
//!
//! Every handler enforces its permission through
//! [`AdminState::authorize`](crate::state::AdminState::authorize), which delegates
//! to the shared `platform_core::GrantStore` — the same rule the gateway calls
//! (`docs/interfaces.md` §11). Do **not** read `Role::can_*` directly here.

pub mod admin_changes;
pub mod ai;
pub mod api_keys;
pub mod audit;
pub mod auth;
pub mod column_masks;
pub mod dashboard;
pub mod datasource;
pub mod datasource_docs;
pub mod mask_policies;
pub mod mask_suggestions;
pub mod mcp;
pub mod permissions;
pub mod platform;
pub mod roles;
pub mod settings;
pub mod support;
pub mod tags;
pub mod tenants;
pub mod totp;
pub mod usage;
pub mod users;
