//! platform-datasource — data source registry, connection pools, adapters and
//! credential resolvers (BE-02, BE-14).
//!
//! The public API is frozen in `docs/interfaces.md` §8.1.

pub mod adapter;
pub mod credential;
pub mod registry;
pub mod spec;

pub use adapter::DatabaseAdapter;
pub use credential::{
    parse_credential_ref, CompositeResolver, CredentialRef, CredentialResolver, EnvResolver,
    K8sSecretResolver, VaultResolver,
};
pub use registry::{DataSourceHandle, DataSourceRegistry};
pub use spec::{DataSourceSpec, PoolConfig};
