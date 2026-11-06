//! platform-mcp-server — SQL read-only guard, database MCP tools, and the MCP
//! resource/prompt catalog (BE-03, BE-04, §12).
//!
//! The public API is frozen in `docs/interfaces.md` §8.2 and §12.1.

pub mod catalog;
pub mod sql_guard;
pub mod tools;
pub mod transactions;

pub use catalog::{
    McpCatalog, PromptArgument, PromptBody, PromptMessageBody, PromptSpec, ResourceBody,
    ResourceSpec, ANALYZE_TABLE, EXPLAIN_QUERY, MIME_JSON, MIME_SQL,
};
pub use sql_guard::{cursor_capable, guard_sql, guard_statements, StatementKind, VettedStatement};
pub use tools::{DatabaseTools, Limits, ToolSpec, BASE_TOOLS, GATEWAY_STATUS, WRITE_TOOL};
pub use transactions::{TransactionConfig, TransactionStore, TxState};
