//! Credential encryption (P0, `docs/interfaces.md` §9).
//!
//! Administrator-supplied passwords are encrypted with **AES-256-GCM** before
//! being persisted; only a [`CredentialRef::Encrypted`] is stored.
//!
//! - The master key comes from `PLATFORM_MASTER_KEY` (base64 of exactly 32
//!   bytes) or, when that is unset/blank, `PLATFORM_MASTER_KEY_FILE` (a file
//!   holding the same value). It is **required** — a missing or invalid key is
//!   a hard error, never a silent fallback to plaintext (`§9.1`).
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
use secrecy::{ExposeSecret, SecretString};

use crate::credential::CredentialRef;

/// Environment variable that carries the base64 master key (`§9.1`).
pub const MASTER_KEY_ENV: &str = "PLATFORM_MASTER_KEY";

/// Environment variable pointing at a file that carries the base64 master key
/// (`§9.1`). Consulted only when [`MASTER_KEY_ENV`] is unset or empty.
pub const MASTER_KEY_FILE_ENV: &str = "PLATFORM_MASTER_KEY_FILE";

/// Optional environment variable carrying the **generation** of the configured
/// master key (§9.5.1).
///
/// The version is written into every new ciphertext and checked when
/// decrypting (see [`CredentialCipher::decrypt`]), so a process that rotated its
/// key must say which generation it now holds. Without this a running server
/// would keep claiming [`DEFAULT_KEY_VERSION`] and reject every rotated
/// credential — the 30s self-heal of §9.5.1 could never take effect. Unset or
/// blank keeps the historical version 1.
pub const MASTER_KEY_VERSION_ENV: &str = "PLATFORM_MASTER_KEY_VERSION";

/// Required master-key length in bytes (AES-256).
pub const MASTER_KEY_LEN: usize = 32;

/// Key version written into new ciphertexts (`§9.2`).
pub const DEFAULT_KEY_VERSION: u32 = 1;

/// A validated 32-byte AES-256 master key.
#[derive(Clone)]
pub struct MasterKey([u8; MASTER_KEY_LEN]);

/// Read `var` from the environment, treating an unset **or blank** value as
/// absent (so an empty `PLATFORM_MASTER_KEY` still falls through to the file).
fn non_empty_env(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|v| !v.trim().is_empty())
}

/// Read [`MASTER_KEY_VERSION_ENV`]; unset or blank means [`DEFAULT_KEY_VERSION`].
fn key_version_from_env() -> Result<u32, PlatformError> {
    let Some(raw) = non_empty_env(MASTER_KEY_VERSION_ENV) else {
        return Ok(DEFAULT_KEY_VERSION);
    };
    let version = raw.trim().parse::<u32>().map_err(|e| {
        PlatformError::Config(format!(
            "{MASTER_KEY_VERSION_ENV} must be a positive integer (got {raw:?}): {e}"
        ))
    })?;
    if version == 0 {
        return Err(PlatformError::Config(format!(
            "{MASTER_KEY_VERSION_ENV} must be greater than 0"
        )));
    }
    Ok(version)
}

impl MasterKey {
    /// Resolve the master key from the process environment (`§9.1`).
    ///
    /// Priority: `PLATFORM_MASTER_KEY` (when non-empty) → `PLATFORM_MASTER_KEY_FILE`
    /// (path to a file holding the base64 key). A missing source is a hard error
    /// naming both variables; we never fall back to plaintext.
    pub fn from_env() -> Result<Self, PlatformError> {
        Self::resolve(
            non_empty_env(MASTER_KEY_ENV),
            non_empty_env(MASTER_KEY_FILE_ENV),
        )
    }

    /// Pure resolution shared by [`Self::from_env`]; the file is read only when
    /// no inline key is present.
    fn resolve(key: Option<String>, file: Option<String>) -> Result<Self, PlatformError> {
        if let Some(raw) = key {
            return Self::from_base64_named(&raw, MASTER_KEY_ENV);
        }
        if let Some(path) = file {
            return Self::from_file(std::path::Path::new(&path));
        }
        Err(PlatformError::Config(format!(
            "no master key configured; set {MASTER_KEY_ENV} (base64 of {MASTER_KEY_LEN} bytes) \
             or {MASTER_KEY_FILE_ENV} (path to a file containing it)"
        )))
    }

    /// Read and parse a base64 master key from `path` (contents are trimmed).
    pub fn from_file(path: &std::path::Path) -> Result<Self, PlatformError> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            PlatformError::Config(format!(
                "{MASTER_KEY_FILE_ENV}={} could not be read: {e}",
                path.display()
            ))
        })?;
        Self::from_base64_named(raw.trim(), MASTER_KEY_FILE_ENV)
    }

    /// Parse a base64-encoded 32-byte key (`§9.1`). Errors name
    /// [`MASTER_KEY_ENV`].
    pub fn from_base64(encoded: &str) -> Result<Self, PlatformError> {
        Self::from_base64_named(encoded, MASTER_KEY_ENV)
    }

    /// Parse a base64-encoded 32-byte key, attributing errors to `var`.
    fn from_base64_named(encoded: &str, var: &str) -> Result<Self, PlatformError> {
        let bytes = STANDARD.decode(encoded.trim()).map_err(|e| {
            PlatformError::Config(format!(
                "{var} is not valid base64 (expected {MASTER_KEY_LEN} bytes): {e}"
            ))
        })?;
        if bytes.len() != MASTER_KEY_LEN {
            return Err(PlatformError::Config(format!(
                "{var} must decode to exactly {MASTER_KEY_LEN} bytes, got {}",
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
        Self::with_version(key, DEFAULT_KEY_VERSION)
    }

    /// Build a cipher bound to an explicit `key_version`. The version is written
    /// into new ciphertexts and checked when decrypting (`§9.2`); master-key
    /// rotation uses it to target a specific generation.
    pub fn with_version(key: MasterKey, key_version: u32) -> Self {
        Self { key, key_version }
    }

    /// Build from `PLATFORM_MASTER_KEY` and the optional
    /// `PLATFORM_MASTER_KEY_VERSION` stamp; fails fast when either is invalid.
    pub fn from_env() -> Result<Self, PlatformError> {
        Ok(Self::with_version(
            MasterKey::from_env()?,
            key_version_from_env()?,
        ))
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
        self.encrypt_with_aad(datasource_id.as_bytes(), plaintext)
    }

    /// Encrypt a secret bound to a **purpose scope** (§46.4).
    ///
    /// AAD becomes `{datasource_id}#{scope}`, so a ciphertext written for the
    /// DB password cannot be moved into `ssh_secret_enc` (and vice versa):
    /// decrypting with the wrong scope fails authentication. Existing
    /// `encrypt` / `decrypt` keep the bare-`datasource_id` AAD so stored
    /// ciphertexts stay readable.
    pub fn encrypt_scoped(
        &self,
        scope: &str,
        datasource_id: &str,
        plaintext: &str,
    ) -> Result<CredentialRef, PlatformError> {
        self.encrypt_with_aad(scoped_aad(scope, datasource_id).as_bytes(), plaintext)
    }

    fn encrypt_with_aad(
        &self,
        aad: &[u8],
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
            Aad::from(aad),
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
                self.check_key_version(*key_version)?;
                self.decrypt_parts(datasource_id, ciphertext, nonce)
            }
            other => Err(PlatformError::CredentialNotFound(format!(
                "CredentialCipher cannot decrypt {other:?}"
            ))),
        }
    }

    /// Decrypt raw base64 ciphertext / nonce parts (used by storage/admin).
    pub fn decrypt_parts(
        &self,
        datasource_id: &str,
        ciphertext_b64: &str,
        nonce_b64: &str,
    ) -> Result<SecretString, PlatformError> {
        self.decrypt_parts_with_aad(datasource_id.as_bytes(), ciphertext_b64, nonce_b64)
    }

    /// Reject a ciphertext produced by another master-key generation (§9.2).
    fn check_key_version(&self, key_version: u32) -> Result<(), PlatformError> {
        if key_version != self.key_version {
            return Err(PlatformError::CredentialNotFound(format!(
                "credential key version {key_version} is not available (have {})",
                self.key_version
            )));
        }
        Ok(())
    }

    /// Decrypt an Encrypted reference under a **purpose scope** (§46.4).
    pub fn decrypt_scoped(
        &self,
        scope: &str,
        datasource_id: &str,
        reference: &CredentialRef,
    ) -> Result<SecretString, PlatformError> {
        match reference {
            CredentialRef::Encrypted {
                ciphertext,
                nonce,
                key_version,
            } => {
                self.check_key_version(*key_version)?;
                self.decrypt_parts_scoped(scope, datasource_id, ciphertext, nonce)
            }
            other => Err(PlatformError::CredentialNotFound(format!(
                "CredentialCipher cannot decrypt {other:?}"
            ))),
        }
    }

    /// Raw-parts variant of decrypt_scoped.
    pub fn decrypt_parts_scoped(
        &self,
        scope: &str,
        datasource_id: &str,
        ciphertext_b64: &str,
        nonce_b64: &str,
    ) -> Result<SecretString, PlatformError> {
        self.decrypt_parts_with_aad(
            scoped_aad(scope, datasource_id).as_bytes(),
            ciphertext_b64,
            nonce_b64,
        )
    }

    fn decrypt_parts_with_aad(
        &self,
        aad: &[u8],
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
                Aad::from(aad),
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

    /// Decrypt `reference` with `from` and re-encrypt it under **this** cipher
    /// (`§9.2`). The AAD (data source id) is preserved across the re-wrap, so
    /// the result still binds to the same data source. Master-key rotation uses
    /// this to move `key_version`-`N` ciphertexts onto a newer key.
    pub fn rewrap(
        &self,
        from: &CredentialCipher,
        datasource_id: &str,
        reference: &CredentialRef,
    ) -> Result<CredentialRef, PlatformError> {
        let plaintext = from.decrypt(datasource_id, reference)?;
        self.encrypt(datasource_id, plaintext.expose_secret())
    }

    /// Scope-aware counterpart of [`Self::rewrap`] (§46.4). Keeps the AAD
    /// scope across the re-wrap, so `ssh-secret` ciphertexts stay scoped.
    pub fn rewrap_scoped(
        &self,
        from: &CredentialCipher,
        scope: &str,
        datasource_id: &str,
        reference: &CredentialRef,
    ) -> Result<CredentialRef, PlatformError> {
        let plaintext = from.decrypt_scoped(scope, datasource_id, reference)?;
        self.encrypt_scoped(scope, datasource_id, plaintext.expose_secret())
    }
}

/// AAD scope for the data-source password column (§9.4 / §46.4).
pub const DB_CREDENTIAL_SCOPE: &str = "db-credential";

/// AAD scope for the SSH tunnel secret column (§46.4).
pub const SSH_SECRET_SCOPE: &str = "ssh-secret";

/// AAD scope for a user's TOTP secret (§51); the binding id is `user.id`.
pub const USER_TOTP_SCOPE: &str = "user-totp";

/// AAD for a scoped ciphertext: `{datasource_id}#{scope}`.
///
/// The literal separator is frozen: changing it would make every stored
/// scoped ciphertext undecryptable.
fn scoped_aad(scope: &str, datasource_id: &str) -> String {
    format!("{datasource_id}#{scope}")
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

    fn key_b64(byte: u8) -> String {
        STANDARD.encode([byte; MASTER_KEY_LEN])
    }

    fn cipher() -> CredentialCipher {
        CredentialCipher::new(MasterKey::from_base64(&key_b64(7)).unwrap())
    }

    /// §9.5.1: the process must be able to state which generation its key is,
    /// otherwise a rotated ciphertext can never be decrypted by a live server.
    #[test]
    fn key_version_env_stamps_the_cipher() {
        std::env::remove_var(MASTER_KEY_VERSION_ENV);
        assert_eq!(key_version_from_env().unwrap(), DEFAULT_KEY_VERSION);

        std::env::set_var(MASTER_KEY_VERSION_ENV, "3");
        assert_eq!(key_version_from_env().unwrap(), 3);

        std::env::set_var(MASTER_KEY_VERSION_ENV, "0");
        assert!(key_version_from_env().is_err());

        std::env::set_var(MASTER_KEY_VERSION_ENV, "not-a-number");
        assert!(key_version_from_env().is_err());

        // Blank behaves like unset, so an empty compose variable stays safe.
        std::env::set_var(MASTER_KEY_VERSION_ENV, "  ");
        assert_eq!(key_version_from_env().unwrap(), DEFAULT_KEY_VERSION);

        std::env::remove_var(MASTER_KEY_VERSION_ENV);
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

    /// §46.4：作用域隔离 —— DB 口令密文与 SSH 密钥密文不可互换。
    #[test]
    fn scoped_ciphertexts_do_not_cross_purposes() {
        let cipher = cipher();
        let ssh = cipher
            .encrypt_scoped(SSH_SECRET_SCOPE, "ds-a", "ssh-pass")
            .unwrap();

        // 正确作用域可解
        assert_eq!(
            cipher
                .decrypt_scoped(SSH_SECRET_SCOPE, "ds-a", &ssh)
                .unwrap()
                .expose_secret(),
            "ssh-pass"
        );

        // 作用域换位必须失败（这是本用例的核心：不是靠 datasource_id 区分）
        assert!(cipher
            .decrypt_scoped(DB_CREDENTIAL_SCOPE, "ds-a", &ssh)
            .is_err());
        // 无作用域的旧 AAD 也不能解它
        assert!(cipher.decrypt("ds-a", &ssh).is_err());

        // 反向：旧式（无作用域）密文不能被作用域解密
        let legacy = cipher.encrypt("ds-a", "db-pass").unwrap();
        assert!(cipher
            .decrypt_scoped(SSH_SECRET_SCOPE, "ds-a", &legacy)
            .is_err());
        assert_eq!(
            cipher.decrypt("ds-a", &legacy).unwrap().expose_secret(),
            "db-pass"
        );
    }

    /// 轮换必须保持作用域：跨作用域 rewrap 不允许把 SSH 密钥变成 DB 口令。
    #[test]
    fn scoped_rewrap_preserves_scope_and_version() {
        let old = CredentialCipher::with_version(MasterKey::from_base64(&key_b64(7)).unwrap(), 1);
        let new = CredentialCipher::with_version(MasterKey::from_base64(&key_b64(9)).unwrap(), 2);
        let reference = old
            .encrypt_scoped(SSH_SECRET_SCOPE, "ds-a", "key-material")
            .unwrap();

        let rotated = new
            .rewrap_scoped(&old, SSH_SECRET_SCOPE, "ds-a", &reference)
            .unwrap();
        assert_eq!(
            new.decrypt_scoped(SSH_SECRET_SCOPE, "ds-a", &rotated)
                .unwrap()
                .expose_secret(),
            "key-material"
        );
        assert!(new
            .decrypt_scoped(DB_CREDENTIAL_SCOPE, "ds-a", &rotated)
            .is_err());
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

    #[test]
    fn key_source_prefers_inline_over_file() {
        // Inline key wins even when a (bogus) file is also configured.
        let by_key = MasterKey::resolve(Some(key_b64(3)), Some("/no/such/file".into())).unwrap();
        let direct = MasterKey::from_base64(&key_b64(3)).unwrap();
        assert_eq!(by_key.0, direct.0);

        // No source at all is a hard error naming both variables (§9.1).
        match MasterKey::resolve(None, None) {
            Err(PlatformError::Config(m)) => {
                assert!(m.contains(MASTER_KEY_ENV));
                assert!(m.contains(MASTER_KEY_FILE_ENV));
            }
            other => panic!("expected Config error, got {other:?}"),
        }
    }

    #[test]
    fn key_file_is_read_and_trimmed() {
        let path = std::env::temp_dir().join(format!(
            "platform-master-key-{}-{}.b64",
            std::process::id(),
            line!()
        ));
        // Trailing newline is common when a secret is mounted from a file.
        std::fs::write(&path, format!("{}\n", key_b64(5))).unwrap();

        let from_file =
            MasterKey::resolve(None, Some(path.to_string_lossy().into_owned())).unwrap();
        assert_eq!(from_file.0, MasterKey::from_base64(&key_b64(5)).unwrap().0);

        // A missing file surfaces the FILE variable name, not a bare io error.
        match MasterKey::from_file(std::path::Path::new("/no/such/master.key")) {
            Err(PlatformError::Config(m)) => assert!(m.contains(MASTER_KEY_FILE_ENV)),
            other => panic!("expected Config error, got {other:?}"),
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rewrap_rotates_version_and_preserves_binding() {
        let old = CredentialCipher::with_version(MasterKey::from_base64(&key_b64(1)).unwrap(), 1);
        let new = CredentialCipher::with_version(MasterKey::from_base64(&key_b64(2)).unwrap(), 2);

        let reference = old.encrypt("ds-a", "hunter2").unwrap();
        let rotated = new.rewrap(&old, "ds-a", &reference).unwrap();

        match &rotated {
            CredentialRef::Encrypted { key_version, .. } => assert_eq!(*key_version, 2),
            other => panic!("expected Encrypted, got {other:?}"),
        }

        // New cipher reads it; the old one cannot (different key/version).
        assert_eq!(
            new.decrypt("ds-a", &rotated).unwrap().expose_secret(),
            "hunter2"
        );
        assert!(old.decrypt("ds-a", &rotated).is_err());

        // The original ciphertext is untouched and still decrypts under the old key.
        assert_eq!(
            old.decrypt("ds-a", &reference).unwrap().expose_secret(),
            "hunter2"
        );

        // AAD still binds to the data source after rotation.
        assert!(new.decrypt("ds-b", &rotated).is_err());
    }
}
