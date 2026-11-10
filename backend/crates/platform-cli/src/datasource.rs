//! `platform-cli datasource …` — add / list / test (BE-12).
//!
//! Wired against the frozen platform-datasource API (`docs/interfaces.md` §8.1):
//! `datasource test` resolves the credential and probes via
//! [`DataSourceRegistry::register_from_spec`] + `health_check` rather than
//! talking to the database itself.

use std::process::ExitCode;

use anyhow::Context;
use platform_core::{DataSourceStatus, HealthStatus};
use platform_datasource::{
    parse_credential_ref, CompositeResolver, CredentialRef, DataSourceRegistry, DataSourceSpec,
    EnvResolver, K8sSecretResolver, PoolConfig, VaultResolver,
};
use platform_storage::{DataSourceFilter, DataSourceRecord, Storage};

use crate::DatasourceAddArgs;

/// Register or update a data source, ensuring the owning tenant exists.
pub async fn add(storage: &Storage, args: DatasourceAddArgs) -> anyhow::Result<ExitCode> {
    let credential_ref = parse_credential_ref(
        &serde_json::from_str(&args.credential_ref)
            .context("--credential-ref must be valid JSON")?,
    )
    .context(
        "--credential-ref must be one of {\"type\":\"env\",...}, \
         {\"type\":\"vault\",...} or {\"type\":\"k8s\",...}",
    )?;
    if matches!(credential_ref, CredentialRef::Inline { .. }) {
        let allow = std::env::var("PLATFORM_ALLOW_INLINE_CREDENTIALS")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false);
        if !allow {
            anyhow::bail!(
                "inline (plaintext) credentials are not allowed; use env / vault / k8s, \
                 or set PLATFORM_ALLOW_INLINE_CREDENTIALS=true for local testing"
            );
        }
    }
    let credential_ref =
        serde_json::to_value(&credential_ref).context("failed to serialize credential_ref")?;

    let pool_config = parse_pool_config(&args.pool_config)?;
    let allowed_schemas = parse_schemas(&args.allowed_schemas);

    // The `datasources.tenant_id` FK requires the tenant row to exist.
    storage
        .tenants()
        .ensure(&args.tenant, &args.tenant)
        .await
        .context("failed to ensure tenant")?;

    let now = chrono::Utc::now();
    let record = DataSourceRecord {
        id: args.id.clone(),
        tenant_id: args.tenant.clone(),
        name: args.name.unwrap_or_else(|| args.id.clone()),
        db_type: args.db_type.into(),
        host: args.host,
        port: args.port,
        database: args.database,
        username: args.username,
        credential_ref,
        credential_enc: None,
        key_version: None,
        pool_config: serde_json::to_value(pool_config)?,
        readonly: !args.allow_write,
        write_enabled: false,
        ssh_tunnel: None,
        ssh_secret_enc: None,
        ssh_key_version: None,
        allowed_schemas,
        tags: Vec::new(),
        status: DataSourceStatus::Enabled,
        created_at: now,
        updated_at: now,
    };

    storage
        .datasources()
        .save(&record)
        .await
        .context("failed to save data source")?;

    println!("{}", serde_json::to_string_pretty(&record)?);
    Ok(ExitCode::SUCCESS)
}

/// List a tenant's data sources as JSON. An empty list is still exit 0.
pub async fn list(storage: &Storage, tenant: &str) -> anyhow::Result<ExitCode> {
    let items = storage
        .datasources()
        .list_by_tenant(tenant, &DataSourceFilter::default())
        .await
        .context("failed to list data sources")?;

    if items.is_empty() {
        eprintln!("no data sources registered for tenant `{tenant}`");
    }
    println!("{}", serde_json::to_string_pretty(&items)?);
    Ok(ExitCode::SUCCESS)
}

/// Probe a registered data source through the datasource registry; exits
/// non-zero when the probe fails.
pub async fn test(storage: &Storage, id: &str) -> anyhow::Result<ExitCode> {
    let record = storage
        .datasources()
        .get(id)
        .await
        .context("failed to load data source")?
        .with_context(|| format!("data source `{id}` not found"))?;

    let spec = build_spec(&record)?;
    let resolver = build_resolver().await;
    let registry = DataSourceRegistry::new();

    if let Err(err) = registry.register_from_spec(&spec, &resolver).await {
        eprintln!("FAIL: `{id}` is not reachable: {err}");
        return Ok(ExitCode::FAILURE);
    }

    let report = registry
        .health_check(id)
        .await
        .context("health check failed")?;
    match report.status {
        HealthStatus::Healthy => {
            println!(
                "OK: `{id}` ({}) reachable in {} ms",
                record.db_type,
                report.latency_ms.unwrap_or(0)
            );
            Ok(ExitCode::SUCCESS)
        }
        HealthStatus::Unhealthy => {
            eprintln!(
                "FAIL: `{id}` unhealthy: {}",
                report.error.unwrap_or_else(|| "unknown error".into())
            );
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Build a [`DataSourceSpec`] from a stored record.
fn build_spec(record: &DataSourceRecord) -> anyhow::Result<DataSourceSpec> {
    let credential_ref = parse_credential_ref(&record.credential_ref)
        .with_context(|| format!("data source `{}` has an invalid credential_ref", record.id))?;
    let port = match record.port {
        Some(port) if (1..=65535).contains(&port) => Some(port as u16),
        Some(port) => anyhow::bail!("data source `{}` has out-of-range port {port}", record.id),
        None => None,
    };

    let mut spec = DataSourceSpec::new(
        record.id.clone(),
        record.tenant_id.clone(),
        record.db_type,
        credential_ref,
    );
    spec.name = record.name.clone();
    spec.host = record.host.clone();
    spec.port = port;
    spec.database = record.database.clone();
    spec.username = record.username.clone();
    spec.pool = parse_pool_config(&record.pool_config.to_string())?;
    spec.readonly = record.readonly;
    spec.allowed_schemas = record.allowed_schemas.clone();
    Ok(spec)
}

/// A resolver covering env always, Vault when `VAULT_ADDR`/`VAULT_TOKEN` are
/// set, and Kubernetes Secrets when running in-cluster. Inline is refused.
async fn build_resolver() -> CompositeResolver {
    let vault = match (std::env::var("VAULT_ADDR"), std::env::var("VAULT_TOKEN")) {
        (Ok(addr), Ok(token)) => Some(VaultResolver::new(addr, token)),
        _ => None,
    };
    let k8s = if std::env::var("KUBERNETES_SERVICE_HOST").is_ok() {
        K8sSecretResolver::try_default().await.ok()
    } else {
        None
    };
    CompositeResolver::new(EnvResolver, vault, k8s, false)
}

/// Parse `--pool-config`. An empty object or blank value yields defaults;
/// otherwise both fields must be present.
fn parse_pool_config(raw: &str) -> anyhow::Result<PoolConfig> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(PoolConfig::default());
    }
    serde_json::from_str(trimmed)
        .context("--pool-config must be {\"max_connections\": N, \"acquire_timeout_secs\": N}")
}

fn parse_schemas(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_pool_config, parse_schemas};
    use platform_datasource::PoolConfig;

    #[test]
    fn schemas_are_split_and_trimmed() {
        assert_eq!(parse_schemas("public, sales"), vec!["public", "sales"]);
        assert!(parse_schemas("").is_empty());
        assert!(parse_schemas("  ,  ").is_empty());
    }

    #[test]
    fn blank_pool_config_uses_defaults() {
        assert_eq!(parse_pool_config("").unwrap(), PoolConfig::default());
        assert_eq!(parse_pool_config("  {}  ").unwrap(), PoolConfig::default());
    }

    #[test]
    fn explicit_pool_config_is_parsed() {
        let cfg =
            parse_pool_config(r#"{"max_connections": 4, "acquire_timeout_secs": 3}"#).unwrap();
        assert_eq!(cfg.max_connections, 4);
        assert_eq!(cfg.acquire_timeout_secs, 3);
    }

    #[test]
    fn partial_pool_config_is_rejected() {
        assert!(parse_pool_config(r#"{"max_connections": 4}"#).is_err());
    }
}
