//! What a token's person may see and do. A token is never more than its
//! person's rights (plan, 11.6), so every read and write of this slice asks
//! here, on top of the token's own access and project limit.
//!
//! The rules are the server slice's (`features::server::roles`, plan
//! section 8); this file only puts them in terms of a user id:
//! - owners and admins lead every project;
//! - members see every project, with their membership row's role, or editor
//!   when they have none (lead when they are the project's lead);
//! - guests see only the projects they are members of, with that role.
//!
//! An unknown, deleted or disabled person sees nothing.

use rusqlite::Connection;

use crate::error::Result;
use crate::features::server::roles::{self, Principal, WsRole};
use crate::service::{Actor, Via};

pub use crate::features::server::roles::ProjectRole;

/// The person as the server's role rules see them, or None for an unknown,
/// deleted or disabled person.
fn principal(c: &Connection, user_id: &str) -> Result<Option<Principal>> {
    roles::principal_for(c, &Actor { user_id: Some(user_id.to_string()), via: Via::Mcp, agent: None })
}

/// Whether the person is a guest (or not an active person at all).
pub fn is_guest(c: &Connection, user_id: &str) -> Result<bool> {
    Ok(principal(c, user_id)?.is_none_or(|p| p.role == WsRole::Guest))
}

/// The project ids the person may see; None for every project.
pub fn visible_projects(c: &Connection, user_id: &str) -> Result<Option<Vec<String>>> {
    match principal(c, user_id)? {
        Some(p) => roles::visible_projects(c, &p),
        None => Ok(Some(Vec::new())),
    }
}

/// The person's role in a project, or None when they may not see it.
pub fn project_role(c: &Connection, user_id: &str, project_id: &str) -> Result<Option<ProjectRole>> {
    match principal(c, user_id)? {
        Some(p) => roles::project_role(c, &p, project_id),
        None => Ok(None),
    }
}

/// The narrower of two project limits (None is every project).
pub fn intersect(a: Option<&[String]>, b: Option<&[String]>) -> Option<Vec<String>> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) | (None, Some(x)) => Some(x.to_vec()),
        (Some(x), Some(y)) => Some(x.iter().filter(|p| y.contains(p)).cloned().collect()),
    }
}
