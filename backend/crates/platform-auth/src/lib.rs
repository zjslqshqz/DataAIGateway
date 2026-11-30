//! platform-auth — JWT issuing/verification, RBAC and password hashing (BE-08).
//!
//! Consumed by the gateway middleware chain (BE-06 / BE-13) and the admin
//! login endpoint (BE-10).

pub mod identity;
pub mod jwt;
pub mod password;
pub mod rbac;
pub mod totp;

pub use identity::{IdentityGuard, NoopIdentity};
pub use jwt::{AuthService, ChallengeClaims, Claims, CHALLENGE_PURPOSE};
pub use password::{hash_password, verify_password};
pub use rbac::{authorize, Permission, Role};
