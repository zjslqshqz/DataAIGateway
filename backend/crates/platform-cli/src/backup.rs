//! `db backup` / `db restore` (C1, interfaces §26).
//!
//! Shells out to the PostgreSQL client tools: `pg_dump --format=custom` and
//! `pg_restore`. The connection URL travels through `PGDATABASE`, never argv, so
//! it does not show up in `ps`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

use anyhow::{bail, Context};
use chrono::Utc;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgSslMode};

const DUMP_ENV: &str = "PLATFORM_PG_DUMP";
const RESTORE_ENV: &str = "PLATFORM_PG_RESTORE";

fn client(env: &str, default: &str) -> String {
    std::env::var(env)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// §26.3: a restore overwrites the target in place, so it must be explicit.
pub fn force_guard(force: bool) -> Result<(), &'static str> {
    if force {
        Ok(())
    } else {
        Err("refusing to restore without --force: this overwrites the target database")
    }
}

/// libpq reads discrete PG* variables, not a URL. Splitting the URL here keeps
/// the password out of argv (ps is world-readable) and out of our logs.
fn apply_connection(command: &mut Command, url: &str) -> anyhow::Result<()> {
    let options = PgConnectOptions::from_str(url).context("invalid DATABASE_URL")?;
    match options.get_socket() {
        Some(socket) => {
            command.env("PGHOST", socket);
        }
        None => {
            command.env("PGHOST", options.get_host());
        }
    }
    command.env("PGPORT", options.get_port().to_string());
    command.env("PGUSER", options.get_username());
    command.env("PGDATABASE", options.get_database().unwrap_or("postgres"));
    if let Some(password) = url_password(url) {
        command.env("PGPASSWORD", password);
    }
    command.env(
        "PGSSLMODE",
        match options.get_ssl_mode() {
            PgSslMode::Disable => "disable",
            PgSslMode::Allow => "allow",
            PgSslMode::Prefer => "prefer",
            PgSslMode::Require => "require",
            PgSslMode::VerifyCa => "verify-ca",
            PgSslMode::VerifyFull => "verify-full",
        },
    );
    Ok(())
}

/// Percent-encoded password out of a connection URL (`sqlx` keeps its copy private).
fn url_password(url: &str) -> Option<String> {
    let after_scheme = url.split_once("://")?.1;
    let authority = after_scheme.split('/').next()?;
    let (userinfo, _) = authority.rsplit_once('@')?;
    let (_, password) = userinfo.split_once(':')?;
    Some(percent_decode(password))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = &input[index + 1..index + 3];
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn sha256(path: &Path) -> anyhow::Result<String> {
    let bytes = fs::read(path).with_context(|| format!("failed to read `{}`", path.display()))?;
    let digest = Sha256::digest(&bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Dump `url` into `out`, returning the dump path.
pub fn backup(url: &str, out: &Path) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(out).with_context(|| format!("failed to create `{}`", out.display()))?;

    let stamp = platform_core::time::stamp(platform_core::time::timezone(), Utc::now());
    let final_path = out.join(format!("backup-{stamp}.dump"));
    let temp_path = out.join(format!(".backup-{stamp}.dump.part"));
    let program = client(DUMP_ENV, "pg_dump");

    let mut command = Command::new(&program);
    apply_connection(&mut command, url)?;
    let status = command
        .args(["--format=custom", "--no-owner", "--no-privileges", "--file"])
        .arg(&temp_path)
        .status()
        .with_context(|| {
            format!(
                "failed to launch `{program}` (install postgresql-client with major >= the server)"
            )
        })?;
    if !status.success() {
        let _ = fs::remove_file(&temp_path);
        bail!("`{program}` exited with {status}");
    }
    // §26.2: never leave a half-written dump behind.
    fs::rename(&temp_path, &final_path)
        .with_context(|| format!("failed to finalise `{}`", final_path.display()))?;

    let bytes = fs::metadata(&final_path)?.len();
    let sha = sha256(&final_path)?;
    let file_name = final_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let manifest = format!(
        "created_at: {}
file: {}
bytes: {}
sha256: {}
tool: {}
",
        Utc::now().to_rfc3339(),
        file_name,
        bytes,
        sha,
        program
    );
    fs::write(out.join("MANIFEST.txt"), manifest).context("failed to write MANIFEST.txt")?;

    Ok(final_path)
}

/// Restore `from` into `url` (§26.3). The caller must have checked
/// [`force_guard`] first.
pub fn restore(url: &str, from: &Path) -> anyhow::Result<()> {
    if !from.is_file() {
        bail!("backup file `{}` not found", from.display());
    }
    if fs::metadata(from)?.len() == 0 {
        bail!("backup file `{}` is empty", from.display());
    }

    let program = client(RESTORE_ENV, "pg_restore");
    // pg_restore insists on an explicit target database; the connection itself
    // (host / port / user / password) still comes from the PG* environment.
    let database = PgConnectOptions::from_str(url)
        .context("invalid DATABASE_URL")?
        .get_database()
        .unwrap_or("postgres")
        .to_string();
    let mut command = Command::new(&program);
    apply_connection(&mut command, url)?;
    let status = command
        .args(["-d", &database])
        .args([
            "--clean",
            "--if-exists",
            "--no-owner",
            "--no-privileges",
            "--exit-on-error",
        ])
        .arg(from)
        .status()
        .with_context(|| {
            format!(
                "failed to launch `{program}` (install postgresql-client with major >= the server)"
            )
        })?;
    if !status.success() {
        bail!("`{program}` exited with {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_requires_force() {
        assert!(force_guard(false).is_err());
        assert!(force_guard(true).is_ok());
    }

    #[test]
    fn password_is_percent_decoded_and_never_in_argv() {
        assert_eq!(
            url_password("postgres://user:p%40ss%3Aword@host:5432/db").as_deref(),
            Some("p@ss:word")
        );
        assert_eq!(url_password("postgres://host:5432/db"), None);
    }

    #[test]
    fn missing_file_is_rejected_before_any_client_runs() {
        let err = restore(
            "postgres://unused/db",
            Path::new("/nonexistent/backup.dump"),
        )
        .expect_err("missing file must fail");
        assert!(err.to_string().contains("not found"), "{err}");
    }
}
