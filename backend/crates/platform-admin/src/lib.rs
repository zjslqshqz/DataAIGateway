//! platform-admin — admin REST API for the frontend (BE-10).
//!
//! Serves `/api/v1/*` for the console: login, data-source CRUD, external MCP
//! targets, audit logs (JSON + CSV) and system settings. Every response uses the
//! `{ code, data, message }` envelope (`docs/interfaces.md` §1); failures map a
//! [`platform_core::PlatformError`] onto the matching HTTP status.
//!
//! `platform-server` (BE-17) owns assembly: it builds [`AdminState`], calls
//! [`build_router`], and mounts `GET /api/v1/health` itself.
//!
//! Implemented so far: auth, data sources, audit, settings and external MCP
//! targets. The tool-listing / tool-calling endpoints are added once
//! `platform-gateway`'s `McpRouter` is available.

pub mod ai;
pub mod audit_sink;
pub mod csv;
pub mod dto;
pub mod dto_ai;
pub mod handlers;
pub mod mask_suggestions;
pub mod response;
pub mod router;
pub mod spec;
pub mod state;

pub use audit_sink::StorageAuditSink;
pub use response::{ApiError, ApiResponse, ApiResult, PageResult};
pub use router::{build_router, ADMIN_ROUTES};
pub use state::{require_auth, AdminState};
