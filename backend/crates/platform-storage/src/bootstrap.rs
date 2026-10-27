//! Startup bootstrap helpers shared by `platform-server` and `platform-cli`.
//!
//! These used to live inline in `platform-server::main`. They moved here so that
//! a Kubernetes **migration Job** (`platform-cli db migrate`) and the server can
//! seed the same rows through exactly one implementation: when the schema is
//! prepared out-of-band (`PLATFORM_SKIP_MIGRATE=1`), the Job owns seeding and the
//! server only reads.
//!
//! Both helpers are idempotent and **best-effort**: a failure is logged and
//! reported as `Ok(false)` rather than aborting startup, preserving the behaviour
//! the server has always had (a missing default tenant or bootstrap admin is not
//! fatal — the platform simply has no one to log in as yet).

use platform_core::PlatformError;
use tracing::{info, warn};

use crate::{NewTenant, Storage};

/// Ensure `id` exists in `tenants`; returns whether a row was created.
pub async fn ensure_tenant(storage: &Storage, id: &str, name: &str) -> Result<bool, PlatformError> {
    let tenants = storage.tenants();
    match tenants.get(id).await {
        Ok(Some(_)) => Ok(false),
        Ok(None) => match tenants.create(NewTenant::new(id, name)).await {
            Ok(_) => {
                info!(tenant = id, "created tenant");
                Ok(true)
            }
            Err(e) => {
                warn!(tenant = id, error = %e, "could not create tenant");
                Ok(false)
            }
        },
        Err(e) => {
            warn!(tenant = id, error = %e, "could not check tenant");
            Ok(false)
        }
    }
}
