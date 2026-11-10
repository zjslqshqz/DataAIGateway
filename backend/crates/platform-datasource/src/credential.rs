//! Credential references and resolvers (BE-14).
//!
//! Credentials are never stored in plaintext: the platform only persists a
//! [`CredentialRef`], and the secret value is fetched at connection time.

use async_trait::async_trait;
use platform_core::PlatformError;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

/// How to obtain a data source password.
///
/// Serialised with an internal `type` tag (`env` / `vault` / `k8s` / `inline`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum CredentialRef {
    /// Read from an environment variable.
    Env { var: String },
    /// Read a key from a HashiCorp Vault KV path.
    Vault { path: String, key: String },
    /// Read a key from a Kubernetes `Secret`.
    K8s {
        namespace: String,
        name: String,
        key: String,
    },
    /// Plaintext value — rejected outside of tests.
    Inline { value: String },
    /// AES-256-GCM ciphertext produced by [`crate::crypto::CredentialCipher`]
    /// (P0, `docs/interfaces.md` §9.2). Never holds a plaintext secret.
    Encrypted {
        /// base64 of `ciphertext || GCM tag`.
        ciphertext: String,
        /// base64 of the 12-byte nonce.
        nonce: String,
        /// Master-key version the ciphertext was produced with.
        key_version: u32,
    },
}

impl std::fmt::Debug for CredentialRef {
    /// Redacting `Debug`: an `Inline` reference carries a plaintext secret, so
    /// its value must never reach logs, error messages or panic output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CredentialRef::Env { var } => write!(f, "CredentialRef::Env {{ var: {var:?} }}"),
            CredentialRef::Vault { path, key } => {
                write!(f, "CredentialRef::Vault {{ path: {path:?}, key: {key:?} }}")
            }
            CredentialRef::K8s {
                namespace,
                name,
                key,
            } => write!(
                f,
                "CredentialRef::K8s {{ namespace: {namespace:?}, name: {name:?}, key: {key:?} }}"
            ),
            CredentialRef::Inline { .. } => {
                write!(f, "CredentialRef::Inline {{ value: <redacted> }}")
            }
            CredentialRef::Encrypted { key_version, .. } => write!(
                f,
                "CredentialRef::Encrypted {{ ciphertext: <redacted>, nonce: <redacted>, key_version: {key_version} }}"
            ),
        }
    }
}

/// Turn a persisted JSON value into a [`CredentialRef`].
pub fn parse_credential_ref(value: &serde_json::Value) -> Result<CredentialRef, PlatformError> {
    serde_json::from_value(value.clone())
        .map_err(|e| PlatformError::Config(format!("invalid credential_ref: {e}")))
}

/// Resolves a [`CredentialRef`] into the actual secret string.
#[async_trait]
pub trait CredentialResolver: Send + Sync {
    async fn resolve(&self, reference: &CredentialRef) -> Result<SecretString, PlatformError>;

    /// Resolve a reference with the owning data source id in scope.
    ///
    /// `Encrypted` references need it because their GCM associated data is the
    /// data source id (`§9.2`); every other variant ignores it, and the default
    /// implementation simply delegates to [`Self::resolve`].
    async fn resolve_for(
        &self,
        reference: &CredentialRef,
        datasource_id: &str,
    ) -> Result<SecretString, PlatformError> {
        let _ = datasource_id;
        self.resolve(reference).await
    }

    /// Resolve a secret bound to a **purpose scope** (§46.4).
    ///
    /// Only encrypted references can be scoped; the default is "not supported"
    /// so a resolver that predates scopes fails closed instead of silently
    /// falling back to the unscoped AAD.
    async fn resolve_scoped(
        &self,
        scope: &str,
        datasource_id: &str,
        reference: &CredentialRef,
    ) -> Result<SecretString, PlatformError> {
        let _ = (scope, datasource_id, reference);
        Err(PlatformError::CredentialNotFound(
            "this resolver does not support purpose-scoped secrets".into(),
        ))
    }
}

/// Resolves `Env` references; the only backend usable with no infrastructure.
#[derive(Debug, Default, Clone, Copy)]
pub struct EnvResolver;

#[async_trait]
impl CredentialResolver for EnvResolver {
    async fn resolve(&self, reference: &CredentialRef) -> Result<SecretString, PlatformError> {
        match reference {
            CredentialRef::Env { var } => {
                std::env::var(var).map(SecretString::from).map_err(|_| {
                    PlatformError::CredentialNotFound(format!(
                        "environment variable `{var}` is not set"
                    ))
                })
            }
            CredentialRef::Inline { .. } => Err(PlatformError::CredentialNotFound(
                "inline credentials are not accepted".into(),
            )),
            other => Err(PlatformError::CredentialNotFound(format!(
                "EnvResolver cannot resolve {other:?}"
            ))),
        }
    }
}

/// Resolves `Vault` references against a HashiCorp Vault server.
#[derive(Debug, Clone)]
pub struct VaultResolver {
    addr: String,
    token: SecretString,
}

impl VaultResolver {
    pub fn new(addr: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            addr: addr.into(),
            token: SecretString::from(token.into()),
        }
    }
}

#[async_trait]
impl CredentialResolver for VaultResolver {
    async fn resolve(&self, reference: &CredentialRef) -> Result<SecretString, PlatformError> {
        let (path, key) = match reference {
            CredentialRef::Vault { path, key } => (path.clone(), key.clone()),
            other => {
                return Err(PlatformError::CredentialNotFound(format!(
                    "VaultResolver cannot resolve {other:?}"
                )))
            }
        };

        let addr = self.addr.clone();
        let token = self.token.expose_secret().to_string();

        // The vault client is blocking; keep it off the async worker.
        tokio::task::spawn_blocking(move || read_vault_secret(&addr, &token, &path, &key))
            .await
            .map_err(|e| PlatformError::Internal(format!("vault task join error: {e}")))?
    }
}

/// Read `key` from `path`, auto-detecting KV v2 (`secret/data/<path>`, payload
/// under `data.data`) and falling back to KV v1 (`secret/<path>`, payload under
/// `data`). Only the named field is returned — never the whole payload.
fn read_vault_secret(
    addr: &str,
    token: &str,
    path: &str,
    key: &str,
) -> Result<SecretString, PlatformError> {
    let client = hashicorp_vault::Client::new(addr, token)
        .map_err(|e| PlatformError::CredentialNotFound(format!("vault client init failed: {e}")))?;

    // KV v2 first.
    if let Some(payload) = vault_get(&client, &format!("secret/data/{path}"))? {
        if let Some(inner) = payload.get("data") {
            return match inner.get(key).and_then(|v| v.as_str()) {
                Some(value) => Ok(SecretString::from(value.to_string())),
                None => Err(PlatformError::CredentialNotFound(format!(
                    "vault secret `{path}` has no key `{key}`"
                ))),
            };
        }
    }

    // KV v1 fallback.
    if let Some(payload) = vault_get(&client, &format!("secret/{path}"))? {
        if let Some(value) = payload.get(key).and_then(|v| v.as_str()) {
            return Ok(SecretString::from(value.to_string()));
        }
    }

    Err(PlatformError::CredentialNotFound(format!(
        "vault secret `{path}` key `{key}` could not be resolved"
    )))
}

/// GET a Vault endpoint and return its top-level `data` object. A missing
/// secret (404), an empty body or a transport error all yield `Ok(None)` so the
/// caller can try the next KV layout.
fn vault_get(
    client: &hashicorp_vault::Client<hashicorp_vault::client::TokenData>,
    endpoint: &str,
) -> Result<Option<serde_json::Value>, PlatformError> {
    use hashicorp_vault::client::{EndpointResponse, HttpVerb};

    match client.call_endpoint::<serde_json::Value>(HttpVerb::GET, endpoint, None, None) {
        Ok(EndpointResponse::VaultResponse(resp)) => Ok(resp.data),
        Ok(EndpointResponse::Empty) => Ok(None),
        Err(e) => {
            tracing::debug!(endpoint, error = %e, "vault read failed; trying next layout");
            Ok(None)
        }
    }
}

/// Resolves `K8s` references from Kubernetes `Secret` objects.
pub struct K8sSecretResolver {
    client: kube::Client,
}

impl K8sSecretResolver {
    pub async fn try_default() -> Result<Self, PlatformError> {
        let client = kube::Client::try_default().await.map_err(|e| {
            PlatformError::CredentialNotFound(format!("kubernetes client init failed: {e}"))
        })?;
        Ok(Self { client })
    }
}

#[async_trait]
impl CredentialResolver for K8sSecretResolver {
    async fn resolve(&self, reference: &CredentialRef) -> Result<SecretString, PlatformError> {
        use k8s_openapi::api::core::v1::Secret;

        let (namespace, name, key) = match reference {
            CredentialRef::K8s {
                namespace,
                name,
                key,
            } => (namespace, name, key),
            other => {
                return Err(PlatformError::CredentialNotFound(format!(
                    "K8sSecretResolver cannot resolve {other:?}"
                )))
            }
        };

        let api: kube::Api<Secret> = kube::Api::namespaced(self.client.clone(), namespace);
        let secret = api.get(name).await.map_err(|e| {
            PlatformError::CredentialNotFound(format!("kubernetes get secret `{name}` failed: {e}"))
        })?;
        let data = secret.data.ok_or_else(|| {
            PlatformError::CredentialNotFound(format!("secret `{name}` has no data"))
        })?;
        let bytes = data.get(key).ok_or_else(|| {
            PlatformError::CredentialNotFound(format!("secret `{name}` has no key `{key}`"))
        })?;
        let value = String::from_utf8(bytes.0.clone()).map_err(|e| {
            PlatformError::CredentialNotFound(format!(
                "secret `{name}` key `{key}` is not UTF-8: {e}"
            ))
        })?;
        Ok(SecretString::from(value))
    }
}

/// Dispatches to whichever backend the reference asks for.
pub struct CompositeResolver {
    env: EnvResolver,
    vault: Option<VaultResolver>,
    k8s: Option<K8sSecretResolver>,
    allow_inline: bool,
    encrypted: Option<EncryptedResolver>,
}

impl CompositeResolver {
    pub fn new(
        env: EnvResolver,
        vault: Option<VaultResolver>,
        k8s: Option<K8sSecretResolver>,
        allow_inline: bool,
    ) -> Self {
        Self {
            env,
            vault,
            k8s,
            allow_inline,
            encrypted: None,
        }
    }

    /// Environment-only resolver (inline rejected).
    pub fn environment_only() -> Self {
        Self::new(EnvResolver, None, None, false)
    }

    /// Attach the master-key cipher so `Encrypted` references resolve (`§9.2`).
    pub fn with_encrypted(mut self, resolver: EncryptedResolver) -> Self {
        self.encrypted = Some(resolver);
        self
    }

    /// Convenience wrapper: attach a [`CredentialCipher`](crate::crypto::CredentialCipher).
    pub fn with_cipher(mut self, cipher: crate::crypto::CredentialCipher) -> Self {
        self.encrypted = Some(EncryptedResolver::new(cipher));
        self
    }
}

#[async_trait]
impl CredentialResolver for CompositeResolver {
    async fn resolve(&self, reference: &CredentialRef) -> Result<SecretString, PlatformError> {
        match reference {
            CredentialRef::Env { .. } => self.env.resolve(reference).await,
            CredentialRef::Vault { .. } => match &self.vault {
                Some(r) => r.resolve(reference).await,
                None => Err(PlatformError::CredentialNotFound(
                    "vault is not configured on this platform".into(),
                )),
            },
            CredentialRef::K8s { .. } => match &self.k8s {
                Some(r) => r.resolve(reference).await,
                None => Err(PlatformError::CredentialNotFound(
                    "kubernetes secrets are not configured on this platform".into(),
                )),
            },
            CredentialRef::Inline { value } => {
                if self.allow_inline {
                    Ok(SecretString::from(value.clone()))
                } else {
                    Err(PlatformError::CredentialNotFound(
                        "inline credentials are refused in this configuration".into(),
                    ))
                }
            }
            CredentialRef::Encrypted { .. } => Err(PlatformError::Internal(
                "encrypted credentials need the data source id; use resolve_for".into(),
            )),
        }
    }

    async fn resolve_for(
        &self,
        reference: &CredentialRef,
        datasource_id: &str,
    ) -> Result<SecretString, PlatformError> {
        if matches!(reference, CredentialRef::Encrypted { .. }) {
            return match &self.encrypted {
                Some(resolver) => resolver.resolve_for(reference, datasource_id).await,
                None => Err(PlatformError::CredentialNotFound(
                    "encrypted credentials are not configured (no master key)".into(),
                )),
            };
        }
        self.resolve(reference).await
    }

    async fn resolve_scoped(
        &self,
        scope: &str,
        datasource_id: &str,
        reference: &CredentialRef,
    ) -> Result<SecretString, PlatformError> {
        match (&self.encrypted, reference) {
            (Some(resolver), CredentialRef::Encrypted { .. }) => {
                resolver.decrypt_scoped(scope, datasource_id, reference)
            }
            (None, CredentialRef::Encrypted { .. }) => Err(PlatformError::CredentialNotFound(
                "encrypted credentials are not configured (no master key)".into(),
            )),
            // v1: SSH secrets only come from the encrypted column (§46.9).
            (_, other) => Err(PlatformError::CredentialNotFound(format!(
                "scoped secrets support encrypted references only, got {other:?}"
            ))),
        }
    }
}

/// Resolves `Encrypted` references with the platform master key (`§9.2`).
pub struct EncryptedResolver {
    cipher: crate::crypto::CredentialCipher,
}

impl EncryptedResolver {
    pub fn new(cipher: crate::crypto::CredentialCipher) -> Self {
        Self { cipher }
    }
}

impl std::fmt::Debug for EncryptedResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptedResolver").finish_non_exhaustive()
    }
}

impl EncryptedResolver {
    /// Decrypt a secret that was sealed with a purpose scope (§46.4).
    pub fn decrypt_scoped(
        &self,
        scope: &str,
        datasource_id: &str,
        reference: &CredentialRef,
    ) -> Result<SecretString, PlatformError> {
        self.cipher.decrypt_scoped(scope, datasource_id, reference)
    }
}

#[async_trait]
impl CredentialResolver for EncryptedResolver {
    async fn resolve(&self, reference: &CredentialRef) -> Result<SecretString, PlatformError> {
        match reference {
            CredentialRef::Encrypted { .. } => Err(PlatformError::Internal(
                "encrypted credentials need the data source id; use resolve_for".into(),
            )),
            other => Err(PlatformError::CredentialNotFound(format!(
                "EncryptedResolver cannot resolve {other:?}"
            ))),
        }
    }

    async fn resolve_for(
        &self,
        reference: &CredentialRef,
        datasource_id: &str,
    ) -> Result<SecretString, PlatformError> {
        match reference {
            CredentialRef::Encrypted { .. } => self.cipher.decrypt(datasource_id, reference),
            other => Err(PlatformError::CredentialNotFound(format!(
                "EncryptedResolver cannot resolve {other:?}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tagged_refs() {
        let v = serde_json::json!({"type": "env", "var": "PGPASSWORD"});
        assert_eq!(
            parse_credential_ref(&v).unwrap(),
            CredentialRef::Env {
                var: "PGPASSWORD".into()
            }
        );
        let v = serde_json::json!({"type": "k8s", "namespace": "ns", "name": "s", "key": "k"});
        assert_eq!(
            parse_credential_ref(&v).unwrap(),
            CredentialRef::K8s {
                namespace: "ns".into(),
                name: "s".into(),
                key: "k".into()
            }
        );
        assert!(parse_credential_ref(&serde_json::json!({"type": "nope"})).is_err());
    }

    #[tokio::test]
    async fn env_resolver_reads_variable() {
        std::env::set_var("DS_TEST_SECRET", "hunter2");
        let resolver = EnvResolver;
        let secret = resolver
            .resolve(&CredentialRef::Env {
                var: "DS_TEST_SECRET".into(),
            })
            .await
            .unwrap();
        assert_eq!(secret.expose_secret(), "hunter2");

        let err = resolver
            .resolve(&CredentialRef::Env {
                var: "DS_TEST_MISSING".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::CredentialNotFound(_)));
    }

    #[tokio::test]
    async fn inline_is_rejected_by_default() {
        let resolver = CompositeResolver::environment_only();
        let err = resolver
            .resolve(&CredentialRef::Inline {
                value: "plain".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(err, PlatformError::CredentialNotFound(_)));
    }
}
