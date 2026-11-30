//! platform-datasource — data source registry, connection pools, adapters and
//! credential resolvers (BE-02, BE-14).
//!
//! The public API is frozen in `docs/interfaces.md` §8.1.

pub mod adapter;
pub mod credential;
pub mod crypto;
pub mod registry;
pub mod spec;
pub mod tunnel;

pub use adapter::{
    DatabaseAdapter, MetadataColumn, MetadataForeignKey, MetadataIndex, MetadataPage, QueryLimits,
    StatementOutcome, StatementSession, TableMetadata, TableStats, ROWS_DROPPED_METRIC,
};
pub use credential::{
    parse_credential_ref, CompositeResolver, CredentialRef, CredentialResolver, EncryptedResolver,
    EnvResolver, K8sSecretResolver, VaultResolver,
};
pub use crypto::{
    parse_master_key, CredentialCipher, MasterKey, DB_CREDENTIAL_SCOPE, DEFAULT_KEY_VERSION,
    MASTER_KEY_ENV, MASTER_KEY_FILE_ENV, MASTER_KEY_VERSION_ENV, SSH_SECRET_SCOPE, USER_TOTP_SCOPE,
};
pub use registry::{needs_reload, DataSourceHandle, DataSourceRegistry, RegistryOptions};
pub use spec::{
    fingerprint, DataSourceSpec, PoolConfig, SshAuthKind, SshTunnelJson, SshTunnelSpec,
};
pub use tunnel::{
    normalize_private_key, reconnect_backoff, SshAuth, SshTunnel, SshTunnelConfig, TunnelState,
};
