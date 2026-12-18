//! Who may do what on a team server (plan, section 8), enforced in the API.
//!
//! - Workspace roles: owner > admin > member > guest.
//! - Project roles: lead > editor > commenter > viewer.
//! - Owners and admins lead every project. Members see every project; their
//!   role in one is their membership row, or editor when they have none
//!   (judgment: the plan has members see every project, and a member with
//!   no row should still be able to work); a member with no row who is
//!   named as the project's lead (`project.lead_id`, set to whoever creates
//!   it) leads it. Guests
//!   reach only the projects they are members of, and a project or task
//!   they may not see answers exactly as one that does not exist.
//!
//! The server guard calls [`authorize`] on every request before any
//! handler runs, so a refused write never reaches the service. Other slices
//! call [`require_project`] or [`require_workspace`] in their handlers for
//! anything the path alone does not say (docs/dev/SLICES.md, rule 5).

use axum::http::Method;
use rusqlite::{Connection, OptionalExtension};

use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WsRole {
    Guest,
    Member,
    Admin,
    Owner,
}

impl WsRole {
    pub fn parse(s: &str) -> Option<WsRole> {
        Some(match s {
            "owner" => WsRole::Owner,
            "admin" => WsRole::Admin,
            "member" => WsRole::Member,
            "guest" => WsRole::Guest,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WsRole::Owner => "owner",
            WsRole::Admin => "admin",
            WsRole::Member => "member",
            WsRole::Guest => "guest",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProjectRole {
    Viewer,
    Commenter,
    Editor,
    Lead,
}

impl ProjectRole {
    pub fn parse(s: &str) -> Option<ProjectRole> {
        Some(match s {
            "lead" => ProjectRole::Lead,
            "editor" => ProjectRole::Editor,
            "commenter" => ProjectRole::Commenter,
            "viewer" => ProjectRole::Viewer,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ProjectRole::Lead => "lead",
            ProjectRole::Editor => "editor",
            ProjectRole::Commenter => "commenter",
            ProjectRole::Viewer => "viewer",
        }
    }

    fn says(self) -> &'static str {
        match self {
            ProjectRole::Lead => "project leads",
            ProjectRole::Editor => "editors",
            ProjectRole::Commenter => "commenters",
            ProjectRole::Viewer => "viewers",
        }
    }
}

/// Who is asking, as the guard found them.
#[derive(Clone, Debug)]
pub struct Principal {
    pub user_id: String,
    pub name: String,
    pub role: WsRole,
    /// The public id of the session the request came with.
    pub session_id: Option<String>,
}

/// A request refused for its role: 403 with a plain reason.
#[derive(Debug)]
pub struct Denied(pub String);

impl axum::response::IntoResponse for Denied {
    fn into_response(self) -> axum::response::Response {
        (axum::http::StatusCode::FORBIDDEN, axum::Json(serde_json::json!({ "error": self.0 }))).into_response()
    }
}

impl From<Error> for Denied {
    fn from(e: Error) -> Self {
        match e {
            Error::NotFound(what) => Denied(format!("That {what} was not found.")),
            other => Denied(other.to_string()),
        }
    }
}

/// The person's role in a project, or None when they may not see it.
pub fn project_role(c: &Connection, who: &Principal, project_id: &str) -> Result<Option<ProjectRole>> {
    if who.role >= WsRole::Admin {
        return Ok(Some(ProjectRole::Lead));
    }
    let row: Option<String> = c
        .query_row(
            "SELECT role FROM membership WHERE project_id = ?1 AND user_id = ?2 AND deleted_at IS NULL",
            [project_id, &who.user_id],
            |r| r.get(0),
        )
        .optional()?;
    let row = row.as_deref().and_then(ProjectRole::parse);
    if row.is_some() || who.role != WsRole::Member {
        // A row an admin set wins. A guest has only their rows: being named
        // lead never shows them a project `visible_projects` leaves out.
        return Ok(row);
    }
    let leads = c
        .query_row("SELECT 1 FROM project WHERE id = ?1 AND lead_id = ?2", [project_id, &who.user_id], |_| Ok(()))
        .optional()?
        .is_some();
    Ok(Some(if leads { ProjectRole::Lead } else { ProjectRole::Editor }))
}

/// The project ids a guest may see; None for everyone else (all projects).
pub fn visible_projects(c: &Connection, who: &Principal) -> Result<Option<Vec<String>>> {
    if who.role != WsRole::Guest {
        return Ok(None);
    }
    let mut stmt = c.prepare("SELECT project_id FROM membership WHERE user_id = ?1 AND deleted_at IS NULL")?;
    let ids = stmt.query_map([&who.user_id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(Some(ids))
}

/// The principal behind a command's actor, for slices that check roles in
/// their handlers (`CurrentActor` gives them an `Actor`). The desktop's
/// owner is the workspace owner, so desktop requests pass every check. None
/// for the system or an unknown or disabled person.
pub fn principal_for(c: &Connection, actor: &crate::service::Actor) -> Result<Option<Principal>> {
    let Some(id) = actor.user_id.as_deref() else { return Ok(None) };
    let row: Option<(String, String, i64)> = c
        .query_row("SELECT name, role, disabled FROM user WHERE id = ?1 AND deleted_at IS NULL", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    Ok(row.and_then(|(name, role, disabled)| {
        let role = WsRole::parse(&role)?;
        (disabled == 0).then(|| Principal { user_id: id.to_string(), name, role, session_id: None })
    }))
}

/// [`require_project`] for an `Actor`: the check other slices call
/// (docs/dev/SLICES.md, rule 5).
pub fn require_project_role(
    c: &Connection,
    actor: &crate::service::Actor,
    project_id: &str,
    need: ProjectRole,
) -> Result<(), Denied> {
    match principal_for(c, actor)? {
        Some(p) => require_project(c, &p, project_id, need),
        None => Err(Denied("Sign in first.".into())),
    }
}

/// [`require_workspace`] for an `Actor`.
pub fn require_workspace_role(c: &Connection, actor: &crate::service::Actor, need: WsRole) -> Result<(), Denied> {
    match principal_for(c, actor)? {
        Some(p) => require_workspace(&p, need),
        None => Err(Denied("Sign in first.".into())),
    }
}

/// Refuses unless `who` has at least `need` in the project. A project they
/// may not see answers as one that does not exist.
pub fn require_project(c: &Connection, who: &Principal, project_id: &str, need: ProjectRole) -> Result<(), Denied> {
    require_in(c, who, project_id, need, "project")
}

/// [`require_project`], answering "That {what} was not found." when the
/// project is one `who` may not see, so a task or label in it can't be told
/// from one that does not exist.
fn require_in(c: &Connection, who: &Principal, project_id: &str, need: ProjectRole, what: &str) -> Result<(), Denied> {
    match project_role(c, who, project_id)? {
        None => Err(Denied(format!("That {what} was not found."))),
        Some(r) if r < need => Err(Denied(format!(
            "Your role in this project is {}. Only {} and above can do that.",
            r.as_str(),
            need.says()
        ))),
        Some(_) => Ok(()),
    }
}

pub fn require_workspace(who: &Principal, need: WsRole) -> Result<(), Denied> {
    if who.role < need {
        let what = match need {
            WsRole::Owner => "Only the owner can do that.",
            WsRole::Admin => "Only owners and admins can do that.",
            _ => "Guests can't do that.",
        };
        return Err(Denied(what.into()));
    }
    Ok(())
}

fn project_of(c: &Connection, id_or_key: &str) -> Result<String> {
    // The same lookup as service::query::project, so the guard checks the
    // project the handler will act on.
    c.query_row("SELECT id FROM project WHERE id = ?1 OR key = ?1 LIMIT 1", [id_or_key], |r| r.get(0))
        .optional()?
        .ok_or(Error::NotFound("project"))
}

fn project_of_task(c: &Connection, id_or_key: &str) -> Result<String> {
    // The same lookup as service::query::task: a key such as WEB-12 first,
    // then an id.
    let by_key = id_or_key
        .rsplit_once('-')
        .and_then(|(k, n)| n.parse::<i64>().ok().map(|n| (k.to_string(), n)))
        .filter(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    if let Some((key, n)) = by_key
        && let Some(pid) = c
            .query_row(
                "SELECT t.project_id FROM task t JOIN project p ON p.id = t.project_id WHERE p.key = ?1 AND t.number = ?2",
                rusqlite::params![key, n],
                |r| r.get(0),
            )
            .optional()?
    {
        return Ok(pid);
    }
    c.query_row("SELECT project_id FROM task WHERE id = ?1", [id_or_key], |r| r.get(0))
        .optional()?
        .ok_or(Error::NotFound("task"))
}

fn project_of_label(c: &Connection, id: &str) -> Result<String> {
    c.query_row("SELECT project_id FROM label WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .ok_or(Error::NotFound("label"))
}

fn is_write(m: &Method) -> bool {
    !matches!(*m, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Is this request a task move, whose destination is in the body? The
/// guard reads the body exactly when this says so.
pub fn is_move(method: &Method, path: &str) -> bool {
    let seg: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    is_write(method) && seg.get(1) == Some(&"api") && seg.get(2) == Some(&"tasks") && seg.get(4) == Some(&"move")
}

/// Paths a signed-in person uses for their own account and inbox. Anyone
/// signed in may write to them; the handlers act only on the caller.
pub fn is_personal(path: &str) -> bool {
    path.starts_with("/api/auth/") || path.starts_with("/api/notifications")
}

/// Decides one request from its method and path. `body_project` is the
/// destination project of a task move ([`is_move`]), read by the guard from
/// the body; a move without one is refused.
pub fn authorize(
    c: &Connection,
    who: &Principal,
    method: &Method,
    path: &str,
    body_project: Option<&str>,
) -> Result<(), Denied> {
    let write = is_write(method);
    let seg: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    // seg[0] is "" (the leading slash); seg[1] is "api".
    if seg.get(1) != Some(&"api") {
        return Ok(()); // the UI's files, and other slices' own non-API routes
    }
    if is_personal(path) {
        return Ok(());
    }
    match (seg.get(2).copied(), seg.get(3).copied(), seg.get(4).copied()) {
        // The desktop's own first launch and recovery never run on a server.
        (Some("setup"), None, _) | (Some("recovery"), _, _) if write => {
            Err(Denied("That is for the desktop app, not a team server.".into()))
        }
        (Some("admin"), _, _) => require_workspace(who, WsRole::Admin),
        (Some("server"), _, _) => {
            // Only the owner runs setup; the rest is admin.
            if seg.get(3) == Some(&"setup") {
                require_workspace(who, WsRole::Owner)
            } else {
                require_workspace(who, WsRole::Admin)
            }
        }
        (Some("projects"), None, _) => {
            if write {
                require_workspace(who, WsRole::Member)
            } else {
                Ok(())
            }
        }
        (Some("projects"), Some(p), sub) => {
            let pid = project_of(c, p)?;
            let need = if !write {
                ProjectRole::Viewer
            } else if sub.is_none() || sub == Some("restore") {
                ProjectRole::Lead
            } else {
                ProjectRole::Editor
            };
            require_project(c, who, &pid, need)
        }
        (Some("tasks"), Some(t), sub) => {
            let pid = project_of_task(c, t)?;
            let need = if !write {
                ProjectRole::Viewer
            } else if sub == Some("comments") {
                ProjectRole::Commenter
            } else {
                ProjectRole::Editor
            };
            require_in(c, who, &pid, need, "task")?;
            // A move needs editor on the destination too, and a move whose
            // destination the guard could not read is refused here, never
            // left to the handler.
            if is_move(method, path) {
                let Some(to) = body_project else {
                    return Err(Denied("Say which project to move the task to.".into()));
                };
                let to = project_of(c, to)?;
                require_project(c, who, &to, ProjectRole::Editor)?;
            }
            Ok(())
        }
        (Some("labels"), Some(l), _) => {
            let pid = project_of_label(c, l)?;
            require_in(c, who, &pid, if write { ProjectRole::Editor } else { ProjectRole::Viewer }, "label")
        }
        // Other slices' routes: guests write only where a slice lets them
        // through its own checks; members pass here and the slice checks
        // the project itself (docs/dev/SLICES.md, rule 5).
        _ if write => require_workspace(who, WsRole::Member),
        _ => Ok(()),
    }
}
