//! Bridge from a stored data-source row to an openable [`DataSourceSpec`].
//!
//! Shared by the admin handlers (create / update / test) and by
//! `platform-server` when it registers pools at startup, so the mapping lives in
//! exactly one place.

use platform_core::PlatformError;
use platform_datasource::{
    parse_credential_ref, CredentialRef, DataSourceSpec, PoolConfig, SshTunnelJson, SshTunnelSpec,
};
use platform_storage::DataSourceRecord;

/// Translate a stored row into a [`DataSourceSpec`], parsing the opaque
/// `credential_ref` JSON and `pool_config` JSON.
pub fn spec_from_record(
    record: &DataSourceRecord,
    statement_timeout_secs: u64,
) -> Result<DataSourceSpec, PlatformError> {
    let credential_ref = parse_credential_ref(&record.credential_ref)?;
    let pool: PoolConfig = serde_json::from_value(record.pool_config.clone()).unwrap_or_default();

    let mut spec = DataSourceSpec::new(
        record.id.clone(),
        record.tenant_id.clone(),
        record.db_type,
        credential_ref,
    );
    spec.name = record.name.clone();
    spec.host = record.host.clone();
    spec.port = record.port.map(|p| p as u16);
    spec.database = record.database.clone();
    spec.username = record.username.clone();
    spec.pool = pool;
    spec.readonly = record.readonly;
    spec.write_enabled = record.write_enabled;
    spec.allowed_schemas = record.allowed_schemas.clone();
    spec.statement_timeout_secs = statement_timeout_secs;
    spec.ssh_tunnel = ssh_tunnel_from_record(record)?;
    Ok(spec)
}

/// Rebuild the tunnel spec from the two columns (§46.3). The secret column holds
/// a serialised `CredentialRef` envelope; decryption happens in the registry,
/// through the resolver, so no key material is needed here.
fn ssh_tunnel_from_record(
    record: &DataSourceRecord,
) -> Result<Option<SshTunnelSpec>, PlatformError> {
    let Some(value) = &record.ssh_tunnel else {
        return Ok(None);
    };
    let Some(secret) = record.ssh_secret_enc.as_deref() else {
        return Err(PlatformError::Config(format!(
            "data source `{}` has ssh_tunnel without ssh_secret_enc",
            record.id
        )));
    };
    let parsed: SshTunnelJson = serde_json::from_value(value.clone())
        .map_err(|e| PlatformError::Config(format!("invalid ssh_tunnel JSON: {e}")))?;
    let reference: CredentialRef = serde_json::from_str(secret)
        .map_err(|e| PlatformError::Config(format!("invalid ssh_secret_enc: {e}")))?;
    Ok(Some(SshTunnelSpec {
        host: parsed.host,
        port: parsed.port,
        user: parsed.user,
        auth: parsed.auth,
        secret: reference,
        host_key_sha256: parsed.host_key_sha256,
        connect_timeout_secs: parsed.connect_timeout_secs,
        keepalive_secs: parsed.keepalive_secs,
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use platform_core::{DataSourceStatus, DatabaseType};
    use platform_storage::DataSourceRecord;
    use serde_json::json;

    fn record() -> DataSourceRecord {
        DataSourceRecord {
            id: "ds-a".into(),
            tenant_id: "t1".into(),
            name: "Analytics".into(),
            db_type: DatabaseType::Postgres,
            host: Some("pg.internal".into()),
            port: Some(5432),
            database: Some("analytics".into()),
            username: Some("reader".into()),
            credential_ref: json!({"type": "env", "var": "PG_PW"}),
            credential_enc: None,
            key_version: None,
            pool_config: json!({"max_connections": 7, "acquire_timeout_secs": 3}),
            readonly: true,
            write_enabled: false,
            ssh_tunnel: None,
            ssh_secret_enc: None,
            ssh_key_version: None,
            allowed_schemas: vec!["public".into()],
            status: DataSourceStatus::Enabled,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            tags: Vec::new(),
        }
    }

    #[test]
    fn maps_record_to_spec() {
        let spec = spec_from_record(&record(), 15).unwrap();
        assert_eq!(spec.id, "ds-a");
        assert_eq!(spec.db_type, DatabaseType::Postgres);
        assert_eq!(spec.host.as_deref(), Some("pg.internal"));
        assert_eq!(spec.port, Some(5432));
        assert_eq!(spec.database.as_deref(), Some("analytics"));
        assert_eq!(spec.pool.max_connections, 7);
        assert_eq!(spec.pool.acquire_timeout_secs, 3);
        assert!(spec.readonly);
        assert_eq!(spec.statement_timeout_secs, 15);
    }

    #[test]
    fn unknown_credential_ref_is_rejected() {
        let mut rec = record();
        rec.credential_ref = json!({"type": "bogus"});
        assert!(spec_from_record(&rec, 15).is_err());
    }
}
