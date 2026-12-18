//! What a token's person may see and do. A token is never more than its
//! person's rights (plan, 11.6), so every read and write of this slice asks
//! here, on top of the token's own access and project limit.
//!
//! The rules are the server slice's (`features::server::roles` on
//! feat/server, plan section 8), read from `user.role` and `membership`:
//! - owners and admins lead every project;
//! - members see every project, with their membership row's role, or editor
//!   when they have none;
//! - guests see only the projects they are members of, with that role.
//!
//! Merge hook: this is the one place the ai slice decides roles. At merge,
//! replace these bodies with calls to `roles::principal_for`,
//! `roles::visible_projects` and `roles::project_role` (docs/MCP.md).

use rusqlite::{Connection, OptionalExtension};

use crate::error::Result;

/// A project role, lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProjectRole {
    Viewer,
    Commenter,
    Editor,
    Lead,
}

impl ProjectRole {
    fn parse(s: &str) -> Option<ProjectRole> {
        match s {
            "lead" => Some(ProjectRole::Lead),
            "editor" => Some(ProjectRole::Editor),
            "commenter" => Some(ProjectRole::Commenter),
            "viewer" => Some(ProjectRole::Viewer),
            _ => None,
        }
    }
}

/// The person's workspace role (`owner`, `admin`, `member`, `guest`), or
/// None for an unknown, deleted or disabled person.
fn workspace_role(c: &Connection, user_id: &str) -> Result<Option<String>> {
    Ok(c.query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0", [user_id], |r| {
        r.get::<_, String>(0)
    })
    .optional()?)
}

/// Whether the person is a guest (or not an active person at all).
pub fn is_guest(c: &Connection, user_id: &str) -> Result<bool> {
    Ok(!matches!(workspace_role(c, user_id)?.as_deref(), Some("owner" | "admin" | "member")))
}

/// The project ids the person may see; None for every project.
pub fn visible_projects(c: &Connection, user_id: &str) -> Result<Option<Vec<String>>> {
    if !is_guest(c, user_id)? {
        return Ok(None);
    }
    let mut stmt = c.prepare("SELECT project_id FROM membership WHERE user_id = ?1 AND deleted_at IS NULL")?;
    let ids = stmt.query_map([user_id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(Some(ids))
}

/// The person's role in a project, or None when they may not see it.
pub fn project_role(c: &Connection, user_id: &str, project_id: &str) -> Result<Option<ProjectRole>> {
    let ws = workspace_role(c, user_id)?;
    if matches!(ws.as_deref(), Some("owner" | "admin")) {
        return Ok(Some(ProjectRole::Lead));
    }
    let row: Option<String> = c
        .query_row(
            "SELECT role FROM membership WHERE project_id = ?1 AND user_id = ?2 AND deleted_at IS NULL",
            [project_id, user_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match (row.as_deref().and_then(ProjectRole::parse), ws.as_deref()) {
        (_, None) => None,
        (Some(r), _) => Some(r),
        (None, Some("member")) => Some(ProjectRole::Editor),
        (None, _) => None,
    })
}

/// The narrower of two project limits (None is every project).
pub fn intersect(a: Option<&[String]>, b: Option<&[String]>) -> Option<Vec<String>> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) | (None, Some(x)) => Some(x.to_vec()),
        (Some(x), Some(y)) => Some(x.iter().filter(|p| y.contains(p)).cloned().collect()),
    }
}
