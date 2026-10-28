//! P0 credential-encryption acceptance (`docs/interfaces.md` §9).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use platform_core::{DatabaseType, PlatformError};
use platform_datasource::{
    crypto::MASTER_KEY_LEN, CompositeResolver, CredentialCipher, CredentialRef, CredentialResolver,
    DataSourceRegistry, DataSourceSpec, EncryptedResolver, MasterKey,
};
use secrecy::{ExposeSecret, SecretString};

fn cipher() -> CredentialCipher {
    let key = STANDARD.encode([42u8; MASTER_KEY_LEN]);
    CredentialCipher::new(MasterKey::from_base64(&key).unwrap())
}

#[tokio::test]
async fn composite_resolver_decrypts_encrypted_refs() {
    let cipher = cipher();
    let resolver = CompositeResolver::environment_only()
        .with_encrypted(EncryptedResolver::new(cipher.clone()));

    let reference = cipher.encrypt("ds-1", "s3cret").unwrap();
    let out = resolver.resolve_for(&reference, "ds-1").await.unwrap();
    assert_eq!(out.expose_secret(), "s3cret");

    // AAD binding: the same ciphertext under a different data source id fails.
    assert!(resolver.resolve_for(&reference, "ds-2").await.is_err());

    // Without a data source id the reference cannot be decrypted.
    assert!(resolver.resolve(&reference).await.is_err());
}

#[tokio::test]
async fn composite_resolver_still_handles_env_refs() {
    std::env::set_var("DS_ENC_TEST_ENV", "env-secret");
    let resolver =
        CompositeResolver::environment_only().with_encrypted(EncryptedResolver::new(cipher()));

    let env_ref = CredentialRef::Env {
        var: "DS_ENC_TEST_ENV".into(),
    };
    // The default `resolve_for` delegates to `resolve` for non-encrypted refs.
    let out = resolver.resolve_for(&env_ref, "whatever").await.unwrap();
    assert_eq!(out.expose_secret(), "env-secret");
}

#[tokio::test]
async fn encrypted_without_cipher_is_refused() {
    let reference = cipher().encrypt("ds-1", "x").unwrap();
    // No master key attached: the platform must not silently fall back.
    let resolver = CompositeResolver::environment_only();
    assert!(resolver.resolve_for(&reference, "ds-1").await.is_err());
}

/// Records the data source id the registry hands to `resolve_for`.
struct RecordingResolver {
    seen: Mutex<Option<String>>,
}

#[async_trait]
impl CredentialResolver for RecordingResolver {
    async fn resolve(&self, _reference: &CredentialRef) -> Result<SecretString, PlatformError> {
        Err(PlatformError::CredentialNotFound(
            "resolve called without id".into(),
        ))
    }

    async fn resolve_for(
        &self,
        _reference: &CredentialRef,
        datasource_id: &str,
    ) -> Result<SecretString, PlatformError> {
        *self.seen.lock().unwrap() = Some(datasource_id.to_string());
        Err(PlatformError::CredentialNotFound(
            "stop before connecting".into(),
        ))
    }
}

#[tokio::test]
async fn registry_passes_datasource_id_to_resolver() {
    let resolver = Arc::new(RecordingResolver {
        seen: Mutex::new(None),
    });
    let registry = DataSourceRegistry::new();

    let mut spec = DataSourceSpec::new(
        "pg-77",
        "t1",
        DatabaseType::Postgres,
        CredentialRef::Env {
            var: "UNUSED".into(),
        },
    );
    spec.host = Some("127.0.0.1".into());
    spec.database = Some("db".into());
    spec.username = Some("user".into());

    let _ = registry.register_from_spec(&spec, resolver.as_ref()).await;

    assert_eq!(resolver.seen.lock().unwrap().as_deref(), Some("pg-77"));
}
