//! `platform-cli credential …` — master-key rotation (A2).
//!
//! `platform-cli credential reencrypt --from-version N` walks every stored data
//! source whose encrypted credential still carries key version `N`, decrypts it
//! with the matching **old** key and re-encrypts it under the **new** key at
//! version `N+1` (or an explicit `--to-version`). The AAD (data source id) is
//! preserved, so the rotated ciphertext stays bound to its source (`§9.2`).
//!
//! Key material never comes from the database:
//! - the **old** key (decrypt) is `--old-key` → `--old-key-file` → the
//!   `PLATFORM_MASTER_KEY_OLD` / `PLATFORM_MASTER_KEY_OLD_FILE` env pair;
//! - the **new** key (encrypt) is `--new-key` → `--new-key-file` → the standard
//!   `PLATFORM_MASTER_KEY` / `PLATFORM_MASTER_KEY_FILE` resolution.
//!
//! Rotating is idempotent: a second run finds nothing at `--from-version` and
//! reports zero changes.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use platform_core::PlatformError;
use platform_datasource::{
    parse_credential_ref, CredentialCipher, CredentialRef, MasterKey, SSH_SECRET_SCOPE,
    USER_TOTP_SCOPE,
};
use platform_storage::{DataSourceFilter, DataSourceRecord, Storage};

use crate::ReencryptArgs;

/// Env fallbacks for the old key, mirroring the server's KEY → FILE priority.
const OLD_KEY_ENV: &str = "PLATFORM_MASTER_KEY_OLD";
const OLD_KEY_FILE_ENV: &str = "PLATFORM_MASTER_KEY_OLD_FILE";

/// What happened to a single record during a sweep.
#[derive(Debug, PartialEq, Eq)]
enum RotateOutcome {
    /// Re-wrapped onto the new key version; the record was mutated in place.
    Rotated,
    /// Not an `encrypted` credential (env / vault / k8s / inline) — left alone.
    NotEncrypted,
    /// Encrypted, but under a different version than `--from-version`.
    OtherVersion,
}

/// Re-encrypt every matching credential. Exits non-zero if any record fails.
pub async fn reencrypt(storage: &Storage, args: ReencryptArgs) -> anyhow::Result<ExitCode> {
    let to_version = args.to_version.unwrap_or(args.from_version + 1);
    if to_version <= args.from_version {
        anyhow::bail!(
            "--to-version ({to_version}) must be greater than --from-version ({})",
            args.from_version
        );
    }

    let old_cipher = CredentialCipher::with_version(resolve_old_key(&args)?, args.from_version);
    let new_cipher = CredentialCipher::with_version(resolve_new_key(&args)?, to_version);

    // Default: every tenant. `--tenant` narrows the sweep.
    let tenants: Vec<String> = match &args.tenant {
        Some(tenant) => vec![tenant.clone()],
        None => storage
            .tenants()
            .list()
            .await
            .context("failed to list tenants")?
            .into_iter()
            .map(|t| t.id)
            .collect(),
    };

    let mut rotated = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for tenant in tenants {
        let records = storage
            .datasources()
            .list_by_tenant(&tenant, &DataSourceFilter::default())
            .await
            .with_context(|| format!("failed to list data sources for tenant `{tenant}`"))?;

        for mut record in records {
            match rotate_record(&mut record, &old_cipher, &new_cipher, args.from_version) {
                Ok(RotateOutcome::NotEncrypted | RotateOutcome::OtherVersion) => {}
                Ok(RotateOutcome::Rotated) => {
                    if args.dry_run {
                        println!(
                            "{}: would rotate version {} -> {}",
                            record.id, args.from_version, to_version
                        );
                    } else {
                        storage
                            .datasources()
                            .update(&record)
                            .await
                            .with_context(|| {
                                format!("failed to update data source `{}`", record.id)
                            })?;
                        println!("{}: rotated to version {to_version}", record.id);
                    }
                    rotated += 1;
                }
                Err(e) => failures.push(format!("{}: {e}", record.id)),
            }
        }

        // §51 / §9.5: user TOTP secrets are encrypted with the same master key.
        // Missing this sweep would lock every 2FA user out after a rotation.
        let users = storage
            .users()
            .list_totp_for_rotation(&tenant)
            .await
            .with_context(|| format!("failed to list TOTP users for tenant `{tenant}`"))?;
        for user in users {
            match rotate_totp_secret(
                &user.secret_enc,
                &old_cipher,
                &new_cipher,
                args.from_version,
                &user.id,
            ) {
                Ok(None) => {}
                Ok(Some(rewrapped)) => {
                    if args.dry_run {
                        println!(
                            "user {}: would rotate TOTP secret version {} -> {}",
                            user.id, args.from_version, to_version
                        );
                    } else {
                        storage
                            .users()
                            .set_totp_rewrapped(&tenant, &user.id, &rewrapped)
                            .await
                            .with_context(|| {
                                format!("failed to update TOTP secret for user `{}`", user.id)
                            })?;
                        println!(
                            "user {}: TOTP secret rotated to version {to_version}",
                            user.id
                        );
                    }
                    rotated += 1;
                }
                Err(e) => failures.push(format!("user {}: {e}", user.id)),
            }
        }
    }

    if args.dry_run {
        println!("dry-run: {rotated} credential(s) would be rotated");
    } else {
        println!("rotated {rotated} credential(s) to version {to_version}");
    }

    if failures.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        for failure in &failures {
            eprintln!("FAIL: {failure}");
        }
        eprintln!("{} credential(s) could not be rotated", failures.len());
        Ok(ExitCode::FAILURE)
    }
}

/// Re-wrap a single record in place when it sits at `from_version`. Other
/// versions and non-encrypted references are reported and left untouched.
fn rotate_record(
    record: &mut DataSourceRecord,
    old: &CredentialCipher,
    new: &CredentialCipher,
    from_version: u32,
) -> Result<RotateOutcome, PlatformError> {
    let mut outcome = RotateOutcome::NotEncrypted;

    // 1) DB password (§9.2): ciphertext lives in `credential_enc`, nonce in
    //    `credential_ref`, so both are re-wrapped together.
    let reference = parse_credential_ref(&record.credential_ref)?;
    if let CredentialRef::Encrypted { key_version, .. } = &reference {
        if *key_version == from_version {
            let rotated = new.rewrap(old, &record.id, &reference)?;
            let CredentialRef::Encrypted {
                ciphertext,
                key_version,
                ..
            } = &rotated
            else {
                return Err(PlatformError::Internal(
                    "re-wrap produced a non-encrypted reference".into(),
                ));
            };
            record.credential_ref = serde_json::to_value(&rotated).map_err(|e| {
                PlatformError::Internal(format!("failed to serialize credential_ref: {e}"))
            })?;
            record.credential_enc = Some(ciphertext.clone());
            record.key_version = Some(*key_version as i32);
            outcome = RotateOutcome::Rotated;
        } else {
            outcome = RotateOutcome::OtherVersion;
        }
    }

    // 2) SSH tunnel secret (§46.4): a single TEXT column holding the same
    //    `CredentialRef::Encrypted` envelope, but bound to the `ssh-secret`
    //    AAD scope. Rotation must preserve that scope, never re-scope it.
    if let Some(raw) = record.ssh_secret_enc.clone() {
        let ssh_ref: CredentialRef = serde_json::from_str(&raw).map_err(|e| {
            PlatformError::Internal(format!("ssh_secret_enc is not a credential envelope: {e}"))
        })?;
        if let CredentialRef::Encrypted { key_version, .. } = &ssh_ref {
            if *key_version == from_version {
                let rotated = new.rewrap_scoped(old, SSH_SECRET_SCOPE, &record.id, &ssh_ref)?;
                let CredentialRef::Encrypted {
                    key_version: rotated_version,
                    ..
                } = &rotated
                else {
                    return Err(PlatformError::Internal(
                        "re-wrap produced a non-encrypted SSH reference".into(),
                    ));
                };
                record.ssh_secret_enc = Some(serde_json::to_string(&rotated).map_err(|e| {
                    PlatformError::Internal(format!("failed to serialize ssh_secret_enc: {e}"))
                })?);
                record.ssh_key_version = Some(*rotated_version as i32);
                outcome = RotateOutcome::Rotated;
            } else if matches!(outcome, RotateOutcome::NotEncrypted) {
                outcome = RotateOutcome::OtherVersion;
            }
        }
    }

    Ok(outcome)
}

/// Re-wrap one user's TOTP secret (§51 / §9.5). `None` leaves it untouched
/// (not encrypted, or on another key version); the `user-totp` scope and the
/// `user.id` AAD binding are preserved exactly.
fn rotate_totp_secret(
    secret_enc: &str,
    old: &CredentialCipher,
    new: &CredentialCipher,
    from_version: u32,
    user_id: &str,
) -> Result<Option<String>, PlatformError> {
    let reference: CredentialRef = serde_json::from_str(secret_enc).map_err(|e| {
        PlatformError::Internal(format!("totp_secret_enc is not a credential envelope: {e}"))
    })?;
    let CredentialRef::Encrypted { key_version, .. } = &reference else {
        return Ok(None);
    };
    if *key_version != from_version {
        return Ok(None);
    }
    let rotated = new.rewrap_scoped(old, USER_TOTP_SCOPE, user_id, &reference)?;
    let stored = serde_json::to_string(&rotated).map_err(|e| {
        PlatformError::Internal(format!("failed to serialize rotated TOTP secret: {e}"))
    })?;
    Ok(Some(stored))
}

/// Old key: flag → file flag → `PLATFORM_MASTER_KEY_OLD` → `..._OLD_FILE`.
fn resolve_old_key(args: &ReencryptArgs) -> anyhow::Result<MasterKey> {
    if let Some(encoded) = &args.old_key {
        return MasterKey::from_base64(encoded).context("invalid --old-key");
    }
    if let Some(path) = &args.old_key_file {
        return MasterKey::from_file(path).context("invalid --old-key-file");
    }
    if let Some(encoded) = non_empty_env(OLD_KEY_ENV) {
        return MasterKey::from_base64(&encoded).with_context(|| format!("invalid {OLD_KEY_ENV}"));
    }
    if let Some(path) = non_empty_env(OLD_KEY_FILE_ENV) {
        return MasterKey::from_file(Path::new(&path))
            .with_context(|| format!("invalid {OLD_KEY_FILE_ENV}"));
    }
    anyhow::bail!(
        "the old master key is required: pass --old-key / --old-key-file, \
         or set {OLD_KEY_ENV} / {OLD_KEY_FILE_ENV}"
    )
}

/// New key: flag → file flag → the server's `PLATFORM_MASTER_KEY[_FILE]` pair.
fn resolve_new_key(args: &ReencryptArgs) -> anyhow::Result<MasterKey> {
    if let Some(encoded) = &args.new_key {
        return MasterKey::from_base64(encoded).context("invalid --new-key");
    }
    if let Some(path) = &args.new_key_file {
        return MasterKey::from_file(path).context("invalid --new-key-file");
    }
    MasterKey::from_env().context("could not resolve the new master key")
}

fn non_empty_env(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use platform_core::{DataSourceStatus, DatabaseType};
    use secrecy::ExposeSecret;

    const OLD: u8 = 11;
    const NEW: u8 = 22;

    fn master_key(byte: u8) -> MasterKey {
        MasterKey::from_base64(&STANDARD.encode([byte; 32])).unwrap()
    }

    fn record_with(reference: CredentialRef) -> DataSourceRecord {
        let now = chrono::Utc::now();
        DataSourceRecord {
            id: "ds-a".into(),
            tenant_id: "default".into(),
            name: "ds-a".into(),
            db_type: DatabaseType::Postgres,
            host: Some("localhost".into()),
            port: Some(5432),
            database: Some("db".into()),
            username: Some("u".into()),
            credential_ref: serde_json::to_value(&reference).unwrap(),
            credential_enc: None,
            key_version: None,
            pool_config: serde_json::json!({}),
            readonly: true,
            write_enabled: false,
            ssh_tunnel: None,
            ssh_secret_enc: None,
            ssh_key_version: None,
            allowed_schemas: vec![],
            status: DataSourceStatus::Enabled,
            created_at: now,
            updated_at: now,
            tags: Vec::new(),
        }
    }

    fn args_with_keys() -> ReencryptArgs {
        ReencryptArgs {
            from_version: 1,
            to_version: None,
            old_key: Some(STANDARD.encode([OLD; 32])),
            old_key_file: None,
            new_key: Some(STANDARD.encode([NEW; 32])),
            new_key_file: None,
            tenant: None,
            dry_run: true,
        }
    }

    #[test]
    fn rotates_a_matching_version_and_mirrors_columns() {
        let old = CredentialCipher::with_version(master_key(OLD), 1);
        let new = CredentialCipher::with_version(master_key(NEW), 2);
        let mut record = record_with(old.encrypt("ds-a", "hunter2").unwrap());

        assert_eq!(
            rotate_record(&mut record, &old, &new, 1).unwrap(),
            RotateOutcome::Rotated
        );
        assert_eq!(record.key_version, Some(2));

        // credential_enc mirrors the ref ciphertext; the new key decrypts it.
        let parsed = parse_credential_ref(&record.credential_ref).unwrap();
        match (&parsed, &record.credential_enc) {
            (
                CredentialRef::Encrypted {
                    ciphertext,
                    key_version,
                    ..
                },
                Some(enc),
            ) => {
                assert_eq!(*key_version, 2);
                assert_eq!(ciphertext, enc);
            }
            other => panic!("expected mirrored encrypted columns, got {other:?}"),
        }
        assert_eq!(
            new.decrypt("ds-a", &parsed).unwrap().expose_secret(),
            "hunter2"
        );
    }

    /// §46.4 / §9.5：轮换必须覆盖 ssh_secret_enc，且不得改变作用域。
    #[test]
    fn rotates_the_ssh_secret_without_changing_its_scope() {
        let old = CredentialCipher::with_version(master_key(OLD), 1);
        let new = CredentialCipher::with_version(master_key(NEW), 2);
        let ssh = old
            .encrypt_scoped(SSH_SECRET_SCOPE, "ds-a", "key-material")
            .unwrap();

        let mut record = record_with(CredentialRef::Env {
            var: "PG_PW".into(),
        });
        record.ssh_tunnel = Some(serde_json::json!({ "host": "bastion.example.com" }));
        record.ssh_secret_enc = Some(serde_json::to_string(&ssh).unwrap());
        record.ssh_key_version = Some(1);

        assert_eq!(
            rotate_record(&mut record, &old, &new, 1).unwrap(),
            RotateOutcome::Rotated
        );
        assert_eq!(record.ssh_key_version, Some(2));

        let stored: CredentialRef =
            serde_json::from_str(record.ssh_secret_enc.as_deref().unwrap()).unwrap();
        assert_eq!(
            new.decrypt_scoped(SSH_SECRET_SCOPE, "ds-a", &stored)
                .unwrap()
                .expose_secret(),
            "key-material"
        );
        // 作用域没被换掉：DB 作用域仍然解不开
        assert!(new
            .decrypt_scoped(platform_datasource::DB_CREDENTIAL_SCOPE, "ds-a", &stored)
            .is_err());
        // 旧钥解不开
        assert!(old
            .decrypt_scoped(SSH_SECRET_SCOPE, "ds-a", &stored)
            .is_err());
    }

    #[test]
    fn leaves_other_versions_and_non_encrypted_refs_alone() {
        let old = CredentialCipher::with_version(master_key(OLD), 1);
        let new = CredentialCipher::with_version(master_key(NEW), 2);

        // Already at version 2 — a sweep from version 1 must not touch it.
        let v2 = CredentialCipher::with_version(master_key(NEW), 2)
            .encrypt("ds-a", "pw")
            .unwrap();
        let mut at_v2 = record_with(v2.clone());
        assert_eq!(
            rotate_record(&mut at_v2, &old, &new, 1).unwrap(),
            RotateOutcome::OtherVersion
        );
        assert_eq!(at_v2.credential_ref, serde_json::to_value(&v2).unwrap());

        // An env reference has no ciphertext at all.
        let mut env = record_with(CredentialRef::Env {
            var: "PG_PASSWORD".into(),
        });
        assert_eq!(
            rotate_record(&mut env, &old, &new, 1).unwrap(),
            RotateOutcome::NotEncrypted
        );
    }

    #[test]
    fn resolve_keys_from_flags_without_env() {
        let args = args_with_keys();
        assert!(resolve_old_key(&args).is_ok());
        assert!(resolve_new_key(&args).is_ok());

        let missing_old = ReencryptArgs {
            old_key: None,
            ..args
        };
        assert!(resolve_old_key(&missing_old).is_err());
    }

    /// §51 / §9.5: rotation covers user TOTP secrets, preserving scope + AAD.
    #[test]
    fn rotates_user_totp_scope_without_rewriting_it() {
        let old = CredentialCipher::with_version(master_key(OLD), 1);
        let new = CredentialCipher::with_version(master_key(NEW), 2);
        let secret = old
            .encrypt_scoped(USER_TOTP_SCOPE, "user-1", "GEZDGNBV")
            .unwrap();
        let stored = serde_json::to_string(&secret).unwrap();

        let rewrapped = rotate_totp_secret(&stored, &old, &new, 1, "user-1")
            .unwrap()
            .expect("version 1 must be re-wrapped");
        let parsed: CredentialRef = serde_json::from_str(&rewrapped).unwrap();
        assert_eq!(
            new.decrypt_scoped(USER_TOTP_SCOPE, "user-1", &parsed)
                .unwrap()
                .expose_secret(),
            "GEZDGNBV"
        );
        assert!(new
            .decrypt_scoped(platform_datasource::DB_CREDENTIAL_SCOPE, "user-1", &parsed)
            .is_err());
        assert!(new
            .decrypt_scoped(USER_TOTP_SCOPE, "user-2", &parsed)
            .is_err());
        assert!(rotate_totp_secret(&stored, &old, &new, 2, "user-1")
            .unwrap()
            .is_none());
    }
}
