//! A single page of results plus the total row count for the filtered query.
//!
//! Used by [`crate::AuditRepo::query`] and reused by the admin API when it
//! renders paginated lists (`{ code, data: { items, total }, message }`).

use serde::{Deserialize, Serialize};

/// Paginated result set. `total` is the count of rows matching the filter,
/// ignoring `limit` / `offset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
}

impl<T> Page<T> {
    pub fn new(items: Vec<T>, total: i64) -> Self {
        Self { items, total }
    }

    /// Map the items to another type while preserving `total`.
    pub fn map<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(f).collect(),
            total: self.total,
        }
    }
}
