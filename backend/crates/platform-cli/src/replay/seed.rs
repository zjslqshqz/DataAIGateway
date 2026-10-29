//! Deterministic seed database for E1a replay (interfaces.md §28.1).
//!
//! The dataset is *code*, not a committed binary: `replay seed` rebuilds it from
//! this file every time, so the fixture's `dataset` id (`sqlite-seed-v1`) always
//! maps to exactly these rows. Change the data here ⇒ bump [`DATASET_ID`] and
//! regenerate the fixtures, otherwise `replay run` reports an environment error.

use std::path::{Path, PathBuf};

use anyhow::Context;
use sqlx::sqlite::SqlitePoolOptions;

/// Dataset identifier written into every fixture (§28.3).
pub const DATASET_ID: &str = "sqlite-seed-v1";

/// File name produced inside `--out`.
pub const SEED_FILE: &str = "demo.sqlite";

/// DDL, executed in order. Kept deliberately small: the point of E1a is the
/// shape of the result (columns / rows / hash), not a rich schema.
const SCHEMA: [&str; 2] = [
    "CREATE TABLE customers (
         id INTEGER PRIMARY KEY,
         email TEXT NOT NULL,
         phone TEXT,
         name TEXT NOT NULL
     )",
    "CREATE TABLE orders (
         id INTEGER PRIMARY KEY,
         customer_id INTEGER NOT NULL,
         amount INTEGER NOT NULL,
         status TEXT NOT NULL
     )",
];

/// Fixed rows: no timestamps, no randomness, no sequences beyond the literal ids.
const CUSTOMERS: [(i64, &str, &str, &str); 3] = [
    (1, "alice@example.com", "+10000000001", "Alice"),
    (2, "bob@example.com", "+10000000002", "Bob"),
    (3, "carol@example.com", "+10000000003", "Carol"),
];

const ORDERS: [(i64, i64, i64, &str); 4] = [
    (1, 1, 120, "paid"),
    (2, 1, 80, "pending"),
    (3, 2, 200, "paid"),
    (4, 3, 60, "refunded"),
];

/// Create (or recreate) `<out>/demo.sqlite` and return its path.
pub async fn seed(out: &Path) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(out)
        .with_context(|| format!("failed to create `{}`", out.display()))?;
    let path = out.join(SEED_FILE);
    // Rebuild from scratch so a stale file can never leak into a replay run.
    if path.exists() {
        std::fs::remove_file(&path)
            .with_context(|| format!("failed to remove stale `{}`", path.display()))?;
    }

    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .with_context(|| format!("failed to open `{}`", path.display()))?;

    for statement in SCHEMA {
        sqlx::query(statement).execute(&pool).await?;
    }
    for (id, email, phone, name) in CUSTOMERS {
        sqlx::query("INSERT INTO customers (id, email, phone, name) VALUES (?1, ?2, ?3, ?4)")
            .bind(id)
            .bind(email)
            .bind(phone)
            .bind(name)
            .execute(&pool)
            .await?;
    }
    for (id, customer_id, amount, status) in ORDERS {
        sqlx::query("INSERT INTO orders (id, customer_id, amount, status) VALUES (?1, ?2, ?3, ?4)")
            .bind(id)
            .bind(customer_id)
            .bind(amount)
            .bind(status)
            .execute(&pool)
            .await?;
    }

    pool.close().await;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn dump(dir: &Path) -> (Vec<(i64, String)>, i64) {
        let path = seed(dir).await.expect("seed");
        let url = format!("sqlite://{}", path.display());
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .expect("open");
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT id, email FROM customers ORDER BY id")
                .fetch_all(&pool)
                .await
                .expect("query");
        let orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
            .fetch_one(&pool)
            .await
            .expect("count");
        pool.close().await;
        (rows, orders)
    }

    #[tokio::test]
    async fn seed_is_deterministic() {
        let root = std::env::temp_dir().join(format!("replay-seed-{}", std::process::id()));
        let a = dump(&root.join("a")).await;
        let b = dump(&root.join("b")).await;
        assert_eq!(a, b, "two seeds must produce identical rows");
        assert_eq!(a.1, 4, "orders row count is part of the dataset");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn seed_overwrites_a_previous_file() {
        let root = std::env::temp_dir().join(format!("replay-reseed-{}", std::process::id()));
        let path = seed(&root).await.expect("first");
        // Pollute the file, then reseed: the stale row must be gone.
        let url = format!("sqlite://{}", path.display());
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .expect("open");
        sqlx::query(
            "INSERT INTO customers (id, email, name) VALUES (99, 'stale@example.com', 'Stale')",
        )
        .execute(&pool)
        .await
        .expect("insert");
        pool.close().await;

        let (rows, _) = dump(&root).await;
        assert!(
            rows.iter().all(|(id, _)| *id != 99),
            "reseed must drop the stale row"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
