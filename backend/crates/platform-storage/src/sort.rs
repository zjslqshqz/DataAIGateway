//! Server-side list sorting (M9 / FE1, docs/interfaces.md §2.1).
//!
//! Sorting never accepts a user string as SQL: the handler parses `sort_by`
//! against a per-repository whitelist enum, and the repository builds the
//! `ORDER BY` from static column names chosen by that enum. `order` maps to
//! [`SortDirection`], whose SQL keyword is also a compile-time constant.
//!
//! Every ordered column is followed by `id` in the **same direction** as a
//! tie-breaker, so equal keys cannot shuffle rows between pages (§2.1).

/// Sort direction for a whitelisted list column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    /// SQL keyword — chosen by enum, never interpolated from request input.
    pub fn as_sql(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

/// A validated sort request: a per-repository field enum plus a direction.
///
/// Handlers only construct this after whitelist validation, so a repository can
/// trust that `field` is one of its own variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec<F> {
    pub field: F,
    pub direction: SortDirection,
}

impl<F> SortSpec<F> {
    pub fn new(field: F, direction: SortDirection) -> Self {
        Self { field, direction }
    }
}

/// `<column> <direction>, id <direction>` — the stable-pagination clause.
///
/// `column` must be a static name owned by a whitelist enum; `order_clause` is
/// never called with request text.
pub fn order_clause(column: &'static str, direction: SortDirection) -> String {
    let dir = direction.as_sql();
    format!("{column} {dir}, id {dir}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_appends_id_tie_breaker_in_same_direction() {
        assert_eq!(
            order_clause("username", SortDirection::Asc),
            "username ASC, id ASC"
        );
        assert_eq!(
            order_clause("created_at", SortDirection::Desc),
            "created_at DESC, id DESC"
        );
    }

    #[test]
    fn direction_maps_to_sql_keyword() {
        assert_eq!(SortDirection::Asc.as_sql(), "ASC");
        assert_eq!(SortDirection::Desc.as_sql(), "DESC");
    }
}
