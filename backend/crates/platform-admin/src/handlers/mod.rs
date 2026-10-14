//! HTTP handlers for the admin REST API, grouped by resource.

pub mod audit;
pub mod auth;
pub mod datasource;
pub mod mcp;
pub mod settings;

use platform_core::PlatformError;

/// RBAC guard: turn a failed permission check into `403 Forbidden`.
pub fn authorize(permitted: bool) -> Result<(), PlatformError> {
    if permitted {
        Ok(())
    } else {
        Err(PlatformError::Forbidden)
    }
}
