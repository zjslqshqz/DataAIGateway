//! platform-mcp-server — SQL read-only guard and database MCP tools (BE-03, BE-04).
//!
//! The public API is frozen in `docs/interfaces.md` §8.2.

pub mod sql_guard;
pub mod tools;

pub use sql_guard::guard_sql;
pub use tools::{DatabaseTools, Limits, ToolSpec, BASE_TOOLS};
