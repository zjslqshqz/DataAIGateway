//! Role-based access control (BE-08).
//!
//! [`Role`] itself lives in `platform-core` (the frozen permission matrix).
//! This module layers a named [`Permission`] surface on top so admin handlers
//! can express checks with a single enum instead of the individual
//! `can_*` methods.

pub use platform_core::Role;

/// A single capability that an endpoint may require.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    /// Read data source configuration.
    DatasourceRead,
    /// Create / update / delete data sources.
    DatasourceWrite,
    /// Invoke MCP tools.
    ToolCall,
    /// Query the audit log.
    AuditRead,
    /// Manage platform settings.
    SettingsManage,
}

impl Permission {
    /// Whether `role` is granted this permission, per the §BE-08 matrix.
    pub fn is_granted(self, role: Role) -> bool {
        match self {
            Permission::DatasourceRead => role.can_read_datasource(),
            Permission::DatasourceWrite => role.can_write_datasource(),
            Permission::ToolCall => role.can_call_tools(),
            Permission::AuditRead => role.can_view_audit(),
            Permission::SettingsManage => role.can_manage_settings(),
        }
    }
}

impl std::fmt::Display for Permission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Permission::DatasourceRead => "datasource:read",
            Permission::DatasourceWrite => "datasource:write",
            Permission::ToolCall => "tool:call",
            Permission::AuditRead => "audit:read",
            Permission::SettingsManage => "settings:manage",
        })
    }
}

/// Enforce a permission, returning [`platform_core::PlatformError::Forbidden`]
/// when the role is not allowed.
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
