//! t17 — A2 master-key rotation, end to end against a real PostgreSQL.
//!
//! `platform-cli credential reencrypt` is exercised as a **process**: a v1
//! ciphertext is written to `datasources`, the real binary is invoked, and the
//! stored row is inspected afterwards. This covers the parts the `credential`
//! unit tests cannot — the database sweep, the mirrored columns
//! (`credential_ref` / `credential_enc` / `key_version`) and idempotency.
//!
//! Requires a PostgreSQL reachable via `TEST_DATABASE_URL` (a **scratch** DB, not
//! the dev database); skipped when unset, matching `platform-admin/tests/audit_sink.rs`.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use platform_core::{DataSourceStatus, DatabaseType};
use platform_datasource::{CredentialCipher, CredentialRef, MasterKey};
use platform_storage::{DataSourceRecord, DataSourceRepo, NewTenant, TenantRepo};
use secrecy::ExposeSecret;
use sqlx::PgPool;
use std::process::Command;

const OLD: u8 = 0x11;
const NEW: u8 = 0x22;

fn master_key(byte: u8) -> MasterKey {
    MasterKey::from_base64(&STANDARD.encode([byte; 32])).expect("valid 32-byte key")
}

async fn setup() -> Option<PgPool> {
    // `TEST_DATABASE_URL` only — no `DATABASE_URL` fallback, so a plain
    // `cargo test` cannot write into the dev database.
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    platform_storage::migrator().run(&pool).await.ok()?;
    Some(pool)
}

fn db_url() -> String {
    std::env::var("TEST_DATABASE_URL").expect("checked by setup()")
}

/// Build the record the CLI is expected to rotate: an encrypted credential at
/// version 1, with the three §9.4 columns mirroring one another.
fn v1_record(id: &str, tenant: &str, cipher: &CredentialCipher) -> DataSourceRecord {
    // Encrypt once: `credential_enc` must mirror the reference's ciphertext.
    let reference = cipher.encrypt(id, "s3cret").unwrap();
    let CredentialRef::Encrypted { ciphertext, .. } = &reference else {
        unreachable!("encrypt always yields an encrypted reference")
    };
    let credential_enc = ciphertext.clone();
    let now = Utc::now();
    DataSourceRecord {
        id: id.to_string(),
        tenant_id: tenant.to_string(),
        name: id.to_string(),
        db_type: DatabaseType::Postgres,
        host: Some("127.0.0.1".into()),
        port: Some(5432),
        database: Some("postgres".into()),
        username: Some("postgres".into()),
        credential_ref: serde_json::to_value(&reference).unwrap(),
        credential_enc: Some(credential_enc),
        key_version: Some(1),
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

#[tokio::test]
async fn reencrypt_rotates_a_real_row_and_is_idempotent() {
    let Some(pool) = setup().await else {
        return;
    };
    let repo = DataSourceRepo::new(pool.clone());

    // Unique ids keep the run independent of any pre-existing rows.
    let tenant = format!("t17-{}", uuid::Uuid::new_v4());
    let ds_id = format!("{tenant}_pg");
    // `datasources.tenant_id` references `tenants`, so the tenant must exist.
    TenantRepo::new(pool.clone())
        .create(NewTenant::new(tenant.clone(), tenant.clone()))
        .await
        .expect("create tenant");

    let old = CredentialCipher::with_version(master_key(OLD), 1);
    let record = v1_record(&ds_id, &tenant, &old);
    let stored_ref = record.credential_ref.clone();
    repo.save(&record).await.expect("seed v1 row");

    // --- rotate via the real CLI ---------------------------------------
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_platform-cli"))
            .args([
                "credential",
                "reencrypt",
                "--from-version",
                "1",
                "--old-key",
                &STANDARD.encode([OLD; 32]),
                "--new-key",
                &STANDARD.encode([NEW; 32]),
                "--tenant",
                &tenant,
            ])
            .args(extra)
            .env("DATABASE_URL", db_url())
            .output()
            .expect("platform-cli should run")
    };

    let first = run(&[]);
    assert!(
        first.status.success(),
        "reencrypt failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        String::from_utf8_lossy(&first.stdout).contains("rotated 1 credential"),
        "expected one rotation, stdout: {}",
        String::from_utf8_lossy(&first.stdout)
    );

    // --- the row moved to the new key, columns still mirror ------------
    let rotated = repo.get(&ds_id).await.unwrap().expect("row survives");
    assert_eq!(rotated.key_version, Some(2));
    assert_ne!(rotated.credential_ref, stored_ref, "ciphertext must change");

    let rotated_ref = platform_datasource::parse_credential_ref(&rotated.credential_ref).unwrap();
    let CredentialRef::Encrypted {
        ciphertext,
        key_version,
        ..
    } = &rotated_ref
    else {
        panic!("rotated credential must stay encrypted");
    };
    assert_eq!(*key_version, 2);
    assert_eq!(
        rotated.credential_enc.as_deref(),
        Some(ciphertext.as_str()),
        "credential_enc must mirror the ref ciphertext"
    );

    // --- the new key decrypts; the old key does not --------------------
    let new = CredentialCipher::with_version(master_key(NEW), 2);
    assert_eq!(
        new.decrypt(&ds_id, &rotated_ref).unwrap().expose_secret(),
        "s3cret"
    );
    assert!(
        old.decrypt(&ds_id, &rotated_ref).is_err(),
        "the old key must not decrypt the rotated ciphertext"
    );
    // §9.2: the AAD is the data source id, so a different id cannot decrypt it.
    assert!(
        new.decrypt("some-other-ds", &rotated_ref).is_err(),
        "the ciphertext must stay bound to the data source id"
    );

    // --- a second sweep is a no-op -------------------------------------
    let second = run(&[]);
    assert!(
        second.status.success(),
        "idempotent reencrypt failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        String::from_utf8_lossy(&second.stdout).contains("rotated 0 credential"),
        "second sweep should rotate nothing, stdout: {}",
        String::from_utf8_lossy(&second.stdout)
    );
    let after_second = repo.get(&ds_id).await.unwrap().expect("row survives");
    assert_eq!(after_second.credential_ref, rotated.credential_ref);

    // Cleanup: this test must not leave rows behind in a shared database.
    repo.delete(&ds_id).await.expect("cleanup data source");
    sqlx::query("DELETE FROM tenants WHERE id = $1")
        .bind(&tenant)
        .execute(&pool)
        .await
        .expect("cleanup tenant");
}
