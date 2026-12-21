//! The ai slice: API tokens, `teambrew mcp` over stdio, `/mcp` over HTTP,
//! the tools, full-text search and the Connect Claude screen (plan, section
//! 11, and section 10's token rules). Paths under /api/ai/... and /mcp.
//! Owned by the ai slice alone (docs/dev/SLICES.md).
//!
//! - `tokens`: making, hashing and checking API tokens (reads only)
//! - `service`: every write this slice makes (tokens, confirm ids, comments)
//! - `search`: FTS5 search over tasks
//! - `tools`: the MCP tools, run synchronously against the service
//! - `mcp`: the MCP server (rmcp) for stdio and Streamable HTTP
//! - `http`: the `/mcp` gate (Host, Origin, tokens, limits) and the REST routes
//! - `limits`: per-token and failed-token rate limits

pub mod connect;
pub mod http;
pub mod limits;
pub mod mcp;
pub mod mcpb;
pub mod rights;
pub mod search;
pub mod service;
pub mod tokens;
pub mod tools;

use std::sync::{Arc, Mutex, OnceLock, RwLock};

use axum::Router;
use axum::http::Method;

use crate::api::App;

pub use service::{revoke_all, revoke_for_user};

/// This slice's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    http::routes()
}

/// Paths this slice serves on the desktop listener without the launch secret.
/// None: on the desktop, Claude connects through `teambrew mcp` (stdio), and
/// `/mcp` stays behind the desktop guard (plan, D7 and 11.2).
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables. Token and
/// confirmation rows are credentials and short-lived state (their changes
/// are logged as api_token events, never with the hash); `task_fts` and its
/// shadow tables are the search index, rebuilt from task rows by triggers.
pub const NOT_CONTENT: &[&str] = &[
    "pending_confirmation",
    "api_token",
    "task_fts",
    "task_fts_data",
    "task_fts_idx",
    "task_fts_content",
    "task_fts_docsize",
    "task_fts_config",
];

/// This slice's state on `App` (`app.slices.ai`), made with Default.
#[derive(Default)]
pub struct State {
    /// The Streamable HTTP service behind `/mcp`, built on first use.
    pub(crate) mcp: OnceLock<http::McpService>,
    /// The public address of a team server (for example
    /// `https://plan.example.com`). It sets `/mcp`'s allowed hosts and
    /// origins and the links in tool results. The server slice sets it with
    /// [`set_public_url`]; until then `TEAMBREW_PUBLIC_URL` is read, and
    /// without either only loopback hosts are allowed.
    pub(crate) public_url: RwLock<Option<String>>,
    pub(crate) limits: Mutex<limits::Limits>,
}

/// Sets the server's public address (hook for the server slice). Call it
/// before the first `/mcp` request: the allowed hosts are fixed then.
pub fn set_public_url(app: &App, url: &str) {
    *app.slices.ai.public_url.write().unwrap_or_else(|e| e.into_inner()) = Some(url.trim_end_matches('/').to_string());
}

/// The server's public address, if one is known.
pub fn public_url(app: &App) -> Option<String> {
    if let Some(u) = app.slices.ai.public_url.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return Some(u);
    }
    std::env::var("TEAMBREW_PUBLIC_URL").ok().filter(|s| !s.is_empty()).map(|s| s.trim_end_matches('/').to_string())
}
