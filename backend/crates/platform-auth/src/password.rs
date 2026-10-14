//! Password hashing and verification using Argon2id (BE-08).

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::Argon2;

use platform_core::PlatformError;

/// Hash a plaintext password into a PHC string (`$argon2id$v=19$...`) using
/// Argon2id with default parameters and a fresh random salt.
pub fn hash_password(password: &str) -> Result<String, PlatformError> {
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| PlatformError::Internal(format!("password hashing failed: {e}")))?;
    Ok(hash.to_string())
}

/// Verify a plaintext password against a stored PHC string.
///
/// Returns [`PlatformError::Unauthorized`] on mismatch, and
/// [`PlatformError::Internal`] when the stored hash itself cannot be parsed.
pub fn verify_password(password: &str, stored_hash: &str) -> Result<(), PlatformError> {
    let parsed = PasswordHash::new(stored_hash)
        .map_err(|e| PlatformError::Internal(format!("stored password hash is invalid: {e}")))?;
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .map_err(|_| PlatformError::Unauthorized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_then_verify() {
        let hash = hash_password("hunter2").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("hunter2", &hash).is_ok());
    }

    #[test]
    fn wrong_password_is_unauthorized() {
        let hash = hash_password("hunter2").unwrap();
        assert!(matches!(
            verify_password("wrong", &hash),
            Err(PlatformError::Unauthorized)
        ));
    }

    #[test]
    fn salts_differ_between_hashes() {
        let a = hash_password("same").unwrap();
        let b = hash_password("same").unwrap();
        assert_ne!(a, b, "each hash must use a fresh random salt");
        assert!(verify_password("same", &a).is_ok());
        assert!(verify_password("same", &b).is_ok());
    }

    #[test]
    fn malformed_stored_hash_is_internal_error() {
        assert!(matches!(
            verify_password("x", "not-a-phc-string"),
            Err(PlatformError::Internal(_))
        ));
    }
}
