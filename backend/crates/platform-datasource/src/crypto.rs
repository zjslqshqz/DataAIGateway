//! Credential encryption (P0, `docs/interfaces.md` §9).
//!
//! Administrator-supplied passwords are encrypted with **AES-256-GCM** before
//! being persisted; only a [`CredentialRef::Encrypted`] is stored.
//!
//! - The master key comes from `PLATFORM_MASTER_KEY` (base64 of exactly 32
//!   bytes) and is **required** — a missing or invalid key is a hard error,
//!   never a silent fallback to plaintext (`§9.1`).
//! - The GCM **additional authenticated data is the data source id**, so a
//!   ciphertext cannot be replayed against a different data source (`§9.2`).
//! - Every encryption uses a fresh random 96-bit nonce, so the same password
//!   under two data sources produces different ciphertexts.

use std::fmt;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use platform_core::PlatformError;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use secrecy::SecretString;

use crate::credential::CredentialRef;

/// Environment variable that carries the base64 master key (`§9.1`).
pub const MASTER_KEY_ENV: &str = "PLATFORM_MASTER_KEY";

/// Required master-key length in bytes (AES-256).
pub const MASTER_KEY_LEN: usize = 32;

/// Key version written into new ciphertexts (`§9.2`).
pub const DEFAULT_KEY_VERSION: u32 = 1;

/// A validated 32-byte AES-256 master key.
#[derive(Clone)]
pub struct MasterKey([u8; MASTER_KEY_LEN]);

impl MasterKey {
    /// Parse `PLATFORM_MASTER_KEY` from the process environment.
    pub fn from_env() -> Result<Self, PlatformError> {
        let raw = std::env::var(MASTER_KEY_ENV).map_err(|_| {
            PlatformError::Config(format!(
                "{MASTER_KEY_ENV} is not set; expected base64-encoded {MASTER_KEY_LEN}-byte key"
            ))
        })?;
        Self::from_base64(&raw)
    }

    /// Parse a base64-encoded 32-byte key (`§9.1`).
    pub fn from_base64(encoded: &str) -> Result<Self, PlatformError> {
        let bytes = STANDARD.decode(encoded.trim()).map_err(|e| {
            PlatformError::Config(format!(
                "{MASTER_KEY_ENV} is not valid base64 (expected {MASTER_KEY_LEN} bytes): {e}"
            ))
        })?;
        if bytes.len() != MASTER_KEY_LEN {
            return Err(PlatformError::Config(format!(
                "{MASTER_KEY_ENV} must decode to exactly {MASTER_KEY_LEN} bytes, got {}",
                bytes.len()
            )));
        }
        let mut key = [0u8; MASTER_KEY_LEN];
        key.copy_from_slice(&bytes);
        Ok(Self(key))
    }

    fn less_safe(&self) -> Result<LessSafeKey, PlatformError> {
        UnboundKey::new(&AES_256_GCM, &self.0)
            .map(LessSafeKey::new)
            .map_err(|_| PlatformError::Internal("failed to initialise AES-256-GCM key".into()))
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(<redacted>)")
    }
}

/// Encrypts and decrypts data source passwords (`§9.2`).
#[derive(Clone)]
pub struct CredentialCipher {
    key: MasterKey,
    key_version: u32,
}

impl CredentialCipher {
    pub fn new(key: MasterKey) -> Self {
        Self {
            key,
            key_version: DEFAULT_KEY_VERSION,
        }
    }

    /// Build from `PLATFORM_MASTER_KEY`; fails fast when it is missing/invalid.
    pub fn from_env() -> Result<Self, PlatformError> {
        Ok(Self::new(MasterKey::from_env()?))
    }

    pub fn key_version(&self) -> u32 {
        self.key_version
    }

    /// Encrypt `plaintext`, binding the ciphertext to `datasource_id`.
    ///
    /// `ciphertext` is the base64 of `AES-256-GCM ciphertext || 16-byte tag`;
    /// `nonce` is the base64 of the 12-byte nonce.
    pub fn encrypt(
        &self,
        datasource_id: &str,
        plaintext: &str,
    ) -> Result<CredentialRef, PlatformError> {
        let key = self.key.less_safe()?;

        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| PlatformError::Internal("failed to generate a nonce".into()))?;

        let mut buf = plaintext.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(datasource_id.as_bytes()),
            &mut buf,
        )
        .map_err(|_| PlatformError::Internal("failed to encrypt credential".into()))?;

        Ok(CredentialRef::Encrypted {
            ciphertext: STANDARD.encode(&buf),
            nonce: STANDARD.encode(nonce_bytes),
            key_version: self.key_version,
        })
    }

    /// Decrypt an `Encrypted` reference, checking key version and data source.
    pub fn decrypt(
        &self,
        datasource_id: &str,
        reference: &CredentialRef,
    ) -> Result<SecretString, PlatformError> {
        match reference {
            CredentialRef::Encrypted {
                ciphertext,
                nonce,
                key_version,
            } => {
                if *key_version != self.key_version {
                    return Err(PlatformError::CredentialNotFound(format!(
                        "credential key version {key_version} is not available (have {})",
                        self.key_version
                    )));
                }
                self.decrypt_parts(datasource_id, ciphertext, nonce)
            }
            other => Err(PlatformError::CredentialNotFound(format!(
                "CredentialCipher cannot decrypt {other:?}"
            ))),
        }
    }

    /// Decrypt raw base64 `ciphertext` / `nonce` parts (used by storage/admin).
    pub fn decrypt_parts(
        &self,
        datasource_id: &str,
        ciphertext_b64: &str,
        nonce_b64: &str,
    ) -> Result<SecretString, PlatformError> {
        let mut buf = STANDARD.decode(ciphertext_b64).map_err(|e| {
            PlatformError::CredentialNotFound(format!("ciphertext is not valid base64: {e}"))
        })?;
        let nonce_bytes = STANDARD.decode(nonce_b64).map_err(|e| {
            PlatformError::CredentialNotFound(format!("nonce is not valid base64: {e}"))
        })?;
        let nonce: [u8; NONCE_LEN] = nonce_bytes.as_slice().try_into().map_err(|_| {
            PlatformError::CredentialNotFound(format!(
                "nonce must be {NONCE_LEN} bytes, got {}",
                nonce_bytes.len()
            ))
        })?;

        let key = self.key.less_safe()?;
        let plain = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(datasource_id.as_bytes()),
                &mut buf,
            )
            .map_err(|_| {
                PlatformError::CredentialNotFound(
                    "credential could not be decrypted (wrong master key or data source mismatch)"
                        .into(),
                )
            })?;
        let text = String::from_utf8(plain.to_vec()).map_err(|e| {
            PlatformError::CredentialNotFound(format!("decrypted credential is not UTF-8: {e}"))
        })?;
        Ok(SecretString::from(text))
    }
}

impl fmt::Debug for CredentialCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialCipher")
            .field("key_version", &self.key_version)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// Parse a base64-encoded 32-byte master key into a ready-to-use cipher
/// (`§9.1`). Convenience wrapper over [`MasterKey::from_base64`].
pub fn parse_master_key(encoded: &str) -> Result<CredentialCipher, PlatformError> {
    Ok(CredentialCipher::new(MasterKey::from_base64(encoded)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use secrecy::ExposeSecret;

    fn key_b64(byte: u8) -> String {
        STANDARD.encode([byte; MASTER_KEY_LEN])
    }

    fn cipher() -> CredentialCipher {
        CredentialCipher::new(MasterKey::from_base64(&key_b64(7)).unwrap())
    }

    #[test]
    fn master_key_parsing_is_strict() {
        assert!(MasterKey::from_base64("not base64!!").is_err());
        assert!(MasterKey::from_base64(&STANDARD.encode([0u8; 31])).is_err());
        assert!(MasterKey::from_base64(&STANDARD.encode([0u8; 33])).is_err());
        assert!(MasterKey::from_base64(&key_b64(1)).is_ok());

        match MasterKey::from_base64("!!!").unwrap_err() {
            PlatformError::Config(m) => assert!(m.contains(MASTER_KEY_ENV)),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn rounds_trip_and_binds_to_datasource() {
        let cipher = cipher();
        let reference = cipher.encrypt("ds-a", "hunter2").unwrap();

        match &reference {
            CredentialRef::Encrypted {
                ciphertext,
                nonce,
                key_version,
            } => {
                assert_eq!(*key_version, DEFAULT_KEY_VERSION);
                assert!(!ciphertext.is_empty());
                assert!(!nonce.is_empty());
            }
            other => panic!("expected Encrypted, got {other:?}"),
        }

        let out = cipher.decrypt("ds-a", &reference).unwrap();
        assert_eq!(out.expose_secret(), "hunter2");

        // AAD binding: another data source cannot decrypt this ciphertext.
        assert!(cipher.decrypt("ds-b", &reference).is_err());
    }

    #[test]
    fn nonce_is_unique_per_encryption() {
        let cipher = cipher();
        let a = cipher.encrypt("ds", "same-secret").unwrap();
        let b = cipher.encrypt("ds", "same-secret").unwrap();
        let (ca, na, cb, nb) = match (&a, &b) {
            (
                CredentialRef::Encrypted {
                    ciphertext: ca,
                    nonce: na,
                    ..
                },
                CredentialRef::Encrypted {
                    ciphertext: cb,
                    nonce: nb,
                    ..
                },
            ) => (ca, na, cb, nb),
            _ => panic!("expected Encrypted"),
        };
        assert_ne!(na, nb, "nonce must be fresh per encryption");
        assert_ne!(ca, cb, "same plaintext must not yield identical ciphertext");
    }

    #[test]
    fn wrong_key_cannot_decrypt() {
        let reference = cipher().encrypt("ds", "secret").unwrap();
        let other = CredentialCipher::new(MasterKey::from_base64(&key_b64(9)).unwrap());
        assert!(other.decrypt("ds", &reference).is_err());
    }

    #[test]
    fn json_shape_matches_spec() {
        let reference = cipher().encrypt("ds-1", "pw").unwrap();
        let value = serde_json::to_value(&reference).unwrap();
        assert_eq!(value["type"], "encrypted");
        assert!(value["ciphertext"].is_string());
        assert!(value["nonce"].is_string());
        assert_eq!(value["key_version"], 1);

        let back: CredentialRef = serde_json::from_value(value).unwrap();
        assert_eq!(back, reference);
    }
}
