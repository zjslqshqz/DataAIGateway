//! Single-writer gate for background work (dev-plan-v5 §4.2).
//!
//! Background loops (data-source reconcile, audit retention, transaction reaper,
//! federation refresh) must run in **one** process, otherwise replicas duplicate
//! the work and race each other. Each loop therefore asks a `Leadership` per tick:
//! not the leader → skip this tick.
//!
//! The trait lives here (not in the server crate) so the loops can stay where they
//! are — `platform-storage` / `platform-gateway` / `platform-mcp-server` only
//! need a predicate, not a database handle.

use std::sync::Arc;

/// Who may run background work right now.
pub trait Leadership: Send + Sync {
    /// `true` when this process currently owns the writer role.
    fn is_leader(&self) -> bool;
}

/// Always the leader: the loop runs everywhere.
///
/// Used for single-instance deployments and for tests that do not exercise
/// leadership.
#[derive(Debug, Default, Clone, Copy)]
pub struct AlwaysLeader;

impl Leadership for AlwaysLeader {
    fn is_leader(&self) -> bool {
        true
    }
}

/// Convenience constructor for the always-leader gate.
pub fn always_leader() -> Arc<dyn Leadership> {
    Arc::new(AlwaysLeader)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_leader_reports_true() {
        assert!(always_leader().is_leader());
        assert!(AlwaysLeader.is_leader());
    }
}
