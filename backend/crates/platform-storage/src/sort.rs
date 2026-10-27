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

/// `<column> <direction> NULLS LAST, id <direction>` — the stable-pagination
/// clause.
///
/// `column` must be a static name owned by a whitelist enum; `order_clause` is
/// never called with request text.
///
/// `NULLS LAST` is explicit rather than inherited from PostgreSQL: the default
/// is direction-dependent (`ASC` ⇒ NULLS LAST, `DESC` ⇒ NULLS FIRST), which
/// would put "unknown" rows at the **top** when sorting descending — exactly
/// where the biggest values are expected (`duration_ms DESC` is "slowest
/// first", not "unknown first"). One rule for both directions keeps the UI
/// predictable: **unknown always sinks to the bottom** (docs/interfaces.md
/// §2.1). Non-nullable columns are unaffected; the `id` tie-breaker never
/// needs it because `id` is a primary key.
pub fn order_clause(column: &'static str, direction: SortDirection) -> String {
    let dir = direction.as_sql();
    format!("{column} {dir} NULLS LAST, id {dir}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_appends_id_tie_breaker_in_same_direction() {
        assert_eq!(
            order_clause("username", SortDirection::Asc),
            "username ASC NULLS LAST, id ASC"
        );
        assert_eq!(
            order_clause("created_at", SortDirection::Desc),
            "created_at DESC NULLS LAST, id DESC"
        );
    }

    /// NULL 恒最后，与方向无关 —— 见 `docs/interfaces.md` §2.1。
    #[test]
    fn nulls_sort_last_in_both_directions() {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let clause = order_clause("duration_ms", direction);
            assert!(
                clause.contains("NULLS LAST"),
                "missing NULLS LAST in {clause}"
            );
            // 不能写成 NULLS FIRST，也不能依赖 PostgreSQL 的方向相关默认值
            assert!(!clause.contains("NULLS FIRST"), "unexpected NULLS FIRST");
        }
    }

    #[test]
    fn direction_maps_to_sql_keyword() {
        assert_eq!(SortDirection::Asc.as_sql(), "ASC");
        assert_eq!(SortDirection::Desc.as_sql(), "DESC");
    }
}
