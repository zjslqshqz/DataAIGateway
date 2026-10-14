//! Role-based access control (BE-08).
//!
//! The named [`Permission`] surface and the per-tenant grant store now live in
//! `platform-core` (interfaces v2 §11), so the gateway can call the very same
//! rule the admin API does. This module keeps the historical `platform-auth`
//! paths working.

pub use platform_core::{Permission, Role};

/// Enforce a permission against the §BE-08 matrix, without grants.
///
/// Prefer `platform_core::GrantStore::authorize_operation`, which additionally
/// honours per-tenant `role_grants`. This helper remains for callers that have a
/// bare `Role` and no store.
pub fn authorize(role: Role, permission: Permission) -> Result<(), platform_core::PlatformError> {
    if permission.is_granted(role) {
        Ok(())
    } else {
        Err(platform_core::PlatformError::Forbidden)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_matches_spec() {
        assert!(Permission::DatasourceWrite.is_granted(Role::Admin));
        assert!(Permission::DatasourceWrite.is_granted(Role::Operator));
        assert!(!Permission::DatasourceWrite.is_granted(Role::Viewer));

        assert!(Permission::AuditRead.is_granted(Role::Operator));
        assert!(!Permission::AuditRead.is_granted(Role::Viewer));

        assert!(Permission::SettingsManage.is_granted(Role::Admin));
        assert!(!Permission::SettingsManage.is_granted(Role::Operator));

        // Everyone can read data sources and call tools.
        for role in [Role::Admin, Role::Operator, Role::Viewer] {
            assert!(Permission::DatasourceRead.is_granted(role));
            assert!(Permission::ToolCall.is_granted(role));
        }
    }

    #[test]
    fn authorize_returns_forbidden() {
        assert!(authorize(Role::Admin, Permission::SettingsManage).is_ok());
        assert!(matches!(
            authorize(Role::Viewer, Permission::SettingsManage),
            Err(platform_core::PlatformError::Forbidden)
        ));
    }
}
