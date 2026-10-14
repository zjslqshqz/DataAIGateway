//! `platform-cli user …` — provision platform users (BE-12).

use std::process::ExitCode;

use anyhow::Context;
use platform_auth::hash_password;
use platform_storage::{NewUser, Storage};

use crate::UserAddArgs;

/// Create a user. The plaintext password is hashed (Argon2id) immediately and
/// never stored or echoed — only the non-secret fields are printed.
pub async fn add(storage: &Storage, args: UserAddArgs) -> anyhow::Result<ExitCode> {
    let username = args.username.trim();
    if username.is_empty() {
        anyhow::bail!("--username must not be empty");
    }
    if args.password.is_empty() {
        anyhow::bail!("--password must not be empty");
    }
    let role: platform_core::Role = args.role.into();

    // `users.tenant_id` FKs to `tenants`.
    storage
        .tenants()
        .ensure(&args.tenant, &args.tenant)
        .await
        .context("failed to ensure tenant")?;

    let password_hash = hash_password(&args.password).context("failed to hash password")?;

    let user = storage
        .users()
        .create(NewUser::new(
            uuid::Uuid::new_v4().to_string(),
            &args.tenant,
            username,
            password_hash,
            role,
        ))
        .await
        .with_context(|| {
            format!(
                "failed to create user `{username}` (already present in tenant `{}`?)",
                args.tenant
            )
        })?;

    println!("{}", serde_json::to_string_pretty(&public_view(&user))?);
    Ok(ExitCode::SUCCESS)
}

/// List a tenant's users (never including password hashes).
pub async fn list(storage: &Storage, tenant: &str) -> anyhow::Result<ExitCode> {
    let users = storage
        .users()
        .list_by_tenant(tenant)
        .await
        .context("failed to list users")?;

    if users.is_empty() {
        eprintln!("no users for tenant `{tenant}`");
    }
    let view: Vec<serde_json::Value> = users.iter().map(public_view).collect();
    println!("{}", serde_json::to_string_pretty(&view)?);
    Ok(ExitCode::SUCCESS)
}

/// The non-secret projection of a user.
fn public_view(user: &platform_storage::User) -> serde_json::Value {
    serde_json::json!({
        "id": user.id,
        "tenant_id": user.tenant_id,
        "username": user.username,
        "role": user.role.as_str(),
        "created_at": user.created_at,
    })
}
