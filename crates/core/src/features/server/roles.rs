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

// --- For other slices' handlers (docs/dev/SLICES.md, rule 5) ---
//
// The guard decides what the path alone says. A handler whose project is in
// the body, or whose answer lists things from many projects, asks here.
// They take the request's actor: on the desktop that is the owner, who
// passes every check; an actor with no person (the desktop before setup,
// the system) is not limited. A refusal is `Error::Forbidden` (403).

/// The projects `actor` may see: None for every project, or the ids a
/// guest may see (none for an unknown or disabled person).
pub fn scope_for(c: &Connection, actor: &crate::service::Actor) -> Result<Option<Vec<String>>> {
    if actor.user_id.is_none() {
        return Ok(None);
    }
    match principal_for(c, actor)? {
        Some(p) => visible_projects(c, &p),
        None => Ok(Some(Vec::new())),
    }
}

/// Whether `scope` (from [`scope_for`]) takes in `project_id`.
pub fn in_scope(scope: &Option<Vec<String>>, project_id: Option<&str>) -> bool {
    match (scope, project_id) {
        (None, _) => true,
        (Some(ids), Some(p)) => ids.iter().any(|i| i == p),
        (Some(_), None) => false,
    }
}

fn denied(d: Denied) -> Error {
    Error::Forbidden(d.0)
}

/// Refuses unless `actor` has at least `need` in the project; a project
/// they may not see is not found (as `require_project` answers).
pub fn check_project(c: &Connection, actor: &crate::service::Actor, project_id: &str, need: ProjectRole) -> Result<()> {
    if actor.user_id.is_none() {
        return Ok(());
    }
    require_project_role(c, actor, project_id, need).map_err(denied)
}

/// [`check_project`] for the project a task is in (by key or id); a task in
/// a project they may not see is not found.
pub fn check_task(c: &Connection, actor: &crate::service::Actor, task: &str, need: ProjectRole) -> Result<()> {
    if actor.user_id.is_none() {
        return Ok(());
    }
    let pid = project_of_task(c, task).map_err(|e| denied(Denied::from(e)))?;
    match principal_for(c, actor)? {
        Some(p) => require_in(c, &p, &pid, need, "task").map_err(denied),
        None => Err(Error::Forbidden("Sign in first.".into())),
    }
}

/// Refuses unless `actor` has at least `need` in the workspace.
pub fn check_workspace(c: &Connection, actor: &crate::service::Actor, need: WsRole) -> Result<()> {
    if actor.user_id.is_none() {
        return Ok(());
    }
    require_workspace_role(c, actor, need).map_err(denied)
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

/// The project of a row another slice keeps (a dependency, a baseline, a
/// comment): the project its events are logged under.
fn project_of_row(c: &Connection, table: &str, what: &'static str, id: &str) -> Result<String> {
    c.query_row(&format!("SELECT project_id FROM {table} WHERE id = ?1"), [id], |r| r.get(0))
        .optional()?
        .ok_or(Error::NotFound(what))
}

/// The project of a logged event, by its id or its seq; None for an event
/// of no project (a person, the workspace).
fn project_of_event(c: &Connection, id: &str) -> Result<Option<String>> {
    let seq = id.parse::<i64>().ok();
    c.query_row(
        "SELECT project_id FROM activity_event WHERE id = ?1 OR (?2 IS NOT NULL AND seq = ?2)",
        rusqlite::params![id, seq],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Error::NotFound("event"))
}

/// The project a comment's task is in now: a comment keeps the project it
/// was made in when its task moves.
fn project_of_comment(c: &Connection, id: &str) -> Result<String> {
    c.query_row("SELECT t.project_id FROM comment m JOIN task t ON t.id = m.task_id WHERE m.id = ?1", [id], |r| {
        r.get(0)
    })
    .optional()?
    .ok_or(Error::NotFound("comment"))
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
/// signed in may write to them; the handlers act only on the caller. Their
/// own reminder and digest switches (release_ops) are among them.
pub fn is_personal(path: &str) -> bool {
    path.starts_with("/api/auth/")
        || path.starts_with("/api/notifications")
        || path.starts_with("/api/imports/people")
        || path == "/api/ops/reminders"
        || path.starts_with("/api/ai/connections")
        || path.starts_with("/api/sync/v1/devices")
        || path == "/api/me/timezone"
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
        // Settings → Workspace: its name and timezone.
        (Some("workspace"), _, _) if write => require_workspace(who, WsRole::Admin),
        // The install's update check (release_ops): owners and admins switch it.
        (Some("ops"), Some("update-check"), _) if write => require_workspace(who, WsRole::Admin),
        (Some("lan"), _, _) => require_workspace(who, WsRole::Owner),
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
        // Deleting or restoring a whole project is a sensitive action.
        (Some("projects"), Some(p), sub)
            if (*method == Method::DELETE && sub.is_none()) || (write && sub == Some("restore")) =>
        {
            let pid = project_of(c, p)?;
            require_project(c, who, &pid, ProjectRole::Viewer)?;
            require_action(c, who, Action::DeleteProject, Some(&pid))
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
        // Other slices' routes whose path names the project, a task or a
        // row of one. Owners and admins lead every project (and a row that
        // does not exist is then the handler's 404).
        (Some("schedule" | "team" | "events" | "calendar"), _, _) if who.role >= WsRole::Admin => Ok(()),
        // Shifting the whole project and its baselines: the lead's, by default.
        (Some("schedule"), Some("projects"), Some(p))
            if write && matches!((seg.get(5).copied(), seg.get(6)), (Some("shift"), None) | (Some("baselines"), _)) =>
        {
            let pid = project_of(c, p)?;
            require_project(c, who, &pid, ProjectRole::Editor)?;
            require_action(c, who, Action::ShiftBaselines, Some(&pid))
        }
        (Some("schedule"), Some("projects"), Some(p)) => {
            let pid = project_of(c, p)?;
            require_project(c, who, &pid, if write { ProjectRole::Editor } else { ProjectRole::Viewer })
        }
        (Some("schedule"), Some("tasks"), Some(t)) => {
            let pid = project_of_task(c, t)?;
            require_in(c, who, &pid, if write { ProjectRole::Editor } else { ProjectRole::Viewer }, "task")
        }
        (Some("schedule"), Some("dependencies"), Some(d)) => {
            let pid = project_of_row(c, "dependency", "dependency", d)?;
            require_in(c, who, &pid, ProjectRole::Editor, "dependency")
        }
        (Some("schedule"), Some("baselines"), Some(b)) => {
            let pid = project_of_row(c, "baseline", "baseline", b)?;
            require_in(c, who, &pid, ProjectRole::Editor, "baseline")?;
            if write { require_action(c, who, Action::ShiftBaselines, Some(&pid)) } else { Ok(()) }
        }
        // Holidays and the working week are the workspace's settings.
        (Some("schedule"), Some("holidays" | "working-days"), _) if write => require_workspace(who, WsRole::Admin),
        // Views of the whole workspace: not for guests.
        (Some("schedule"), Some("portfolio"), _) => require_workspace(who, WsRole::Member),
        // Everyone's workload: leads, managers and admins by default.
        // Someone with their own "What they can see" may open it, narrowed.
        (Some("schedule"), Some("workload"), _) => {
            require_workspace(who, WsRole::Member)?;
            require_area(c, who, Area::Workload)
        }
        // Team roles (team slice): a task's nudges and the like; a project's
        // members, which its lead sets; the workspace's permissions.
        (Some("team"), Some("tasks"), Some(t)) => {
            let pid = project_of_task(c, t)?;
            require_in(c, who, &pid, if write { ProjectRole::Editor } else { ProjectRole::Viewer }, "task")
        }
        (Some("team"), Some("projects"), Some(p)) => {
            let pid = project_of(c, p)?;
            require_project(c, who, &pid, if write { ProjectRole::Lead } else { ProjectRole::Viewer })
        }
        (Some("team"), Some("permissions"), _) if write => require_workspace(who, WsRole::Admin),
        (Some("team"), Some("board"), Some(t)) => {
            let pid = project_of_task(c, t)?;
            require_in(c, who, &pid, ProjectRole::Editor, "task")
        }
        (Some("team"), Some("comments"), Some(cm)) => {
            let pid = project_of_comment(c, cm)?;
            require_in(c, who, &pid, ProjectRole::Commenter, "comment")
        }
        // The audit log as a download.
        (Some("events"), Some("export"), None) => require_area(c, who, Area::Exports),
        // Reverting an event: editor in its project (the handler checks every
        // project the revert touches); an event of no project (a person, the
        // workspace) is the admins'.
        (Some("events"), Some(e), Some("revert")) => match project_of_event(c, e)? {
            Some(pid) => require_in(c, who, &pid, ProjectRole::Editor, "event"),
            None => require_workspace(who, WsRole::Admin),
        },
        // The Google client and the workspace's Google policy, and the whole
        // workspace as JSON: the admins'.
        (Some("calendar"), Some("google"), Some("policy" | "client")) => require_workspace(who, WsRole::Admin),
        (Some("calendar"), Some("export"), Some("workspace.json")) => {
            require_workspace(who, WsRole::Member)?;
            require_action(c, who, Action::ExportImport, None)?;
            require_area(c, who, Area::Exports)
        }
        // Reports and exports across every project: not for guests.
        // Reports across everyone: leads, managers and admins by default,
        // and anyone with their own "What they can see"; its downloads are
        // exports too.
        (Some("calendar"), Some(r @ ("report" | "report.csv")), sub) => {
            require_workspace(who, WsRole::Member)?;
            require_area(c, who, Area::Reports)?;
            if r == "report.csv" || matches!(sub, Some("delivered.csv" | "delivered.html")) {
                require_area(c, who, Area::Exports)?;
            }
            Ok(())
        }
        (Some("calendar"), Some("export"), _) => {
            require_workspace(who, WsRole::Member)?;
            require_area(c, who, Area::Exports)
        }
        (Some("calendar"), Some("people" | "export.ics"), _) => require_workspace(who, WsRole::Member),
        // Reports saved to Google Drive are exports (the handler checks the
        // weekly report's owner too).
        (Some("calendar"), Some("drive"), Some("save")) if write => {
            require_workspace(who, WsRole::Member)?;
            require_area(c, who, Area::Exports)
        }
        // Project export and merge import: owners and admins only.
        // (Personal email-match confirmation under /api/imports/people is in is_personal.)
        (Some("imports"), _, _) => {
            require_workspace(who, WsRole::Member)?;
            require_action(c, who, Action::ExportImport, None)
        }
        // Offline copies policy and one-time move import links: admins only.
        // Local desktop sync routes (`/api/sync/local/...`) fall through to
        // Member-only on writes and return 404 from `require_desktop`.
        (Some("sync"), Some("v1"), Some("policy" | "import-link")) if write => require_workspace(who, WsRole::Admin),
        // Other slices' routes: guests write only where a slice lets them
        // through its own checks; members pass here and the slice checks
        // the project itself (docs/dev/SLICES.md, rule 5).
        _ if write => require_workspace(who, WsRole::Member),
        _ => Ok(()),
    }
}

// --- Sensitive actions (docs/dev/PLAN-reports-roles.md, part A.4) ---
//
// A few actions are narrower than "editor in the project". Each has a
// default list of who may do it, which owners and admins can change per
// workspace (`workspace.permissions`, JSON {action: [who, ...]}). The owner
// may always do everything. On the desktop the actor is the owner, so these
// are recorded and shown there, and bite once the workspace is on a server.

/// One sensitive action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Assign or reassign a task to someone else (anyone who may edit the
    /// task may take it themselves).
    Assign,
    /// Move a task to another project (checked on both projects).
    MoveTask,
    /// Export or import projects, and the full JSON export.
    ExportImport,
    /// Shift a whole project, or take, rename or delete baselines.
    ShiftBaselines,
    /// Delete (or restore) a project.
    DeleteProject,
    /// See Workload and Reports for everyone.
    SeeEveryone,
}

/// Who an action may be given to, in the order the settings show them.
pub const WHO: &[(&str, &str)] = &[
    ("editor", "Editors"),
    ("lead", "Project leads"),
    ("manager", "Managers (for their reports)"),
    ("admin", "Admins"),
];

impl Action {
    pub const ALL: &'static [Action] = &[
        Action::Assign,
        Action::MoveTask,
        Action::ExportImport,
        Action::ShiftBaselines,
        Action::DeleteProject,
        Action::SeeEveryone,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Action::Assign => "assign",
            Action::MoveTask => "move_task",
            Action::ExportImport => "export_import",
            Action::ShiftBaselines => "shift_baselines",
            Action::DeleteProject => "delete_project",
            Action::SeeEveryone => "see_everyone",
        }
    }

    pub fn parse(s: &str) -> Option<Action> {
        Action::ALL.iter().copied().find(|a| a.key() == s)
    }

    /// What the settings call it.
    pub fn label(self) -> &'static str {
        match self {
            Action::Assign => "Assign or reassign someone else's task",
            Action::MoveTask => "Move a task to another project",
            Action::ExportImport => "Export or import projects, and the full JSON export",
            Action::ShiftBaselines => "Shift a whole project, or take or delete baselines",
            Action::DeleteProject => "Delete a project",
            Action::SeeEveryone => "See Workload and Reports for everyone",
        }
    }

    /// Who may, out of the box (the owner always may).
    pub fn default_who(self) -> &'static [&'static str] {
        match self {
            Action::Assign | Action::MoveTask | Action::ShiftBaselines => &["lead", "admin"],
            Action::ExportImport | Action::DeleteProject => &["admin"],
            Action::SeeEveryone => &["lead", "manager", "admin"],
        }
    }

    /// The plain refusal.
    pub fn refusal(self) -> &'static str {
        match self {
            Action::Assign => "Only the project lead can assign or reassign other people's tasks.",
            Action::MoveTask => "Only the lead of both projects can move a task between them.",
            Action::ExportImport => "Only owners and admins can export or import projects.",
            Action::ShiftBaselines => "Only the project lead can shift the whole project or change its baselines.",
            Action::DeleteProject => "Only owners and admins can delete a project.",
            Action::SeeEveryone => "Only leads, managers and admins can see everyone's workload and reports.",
        }
    }
}

/// The workspace's lists, with the defaults filled in for any action it
/// leaves out.
pub fn permissions(c: &Connection) -> Result<Vec<(Action, Vec<String>)>> {
    let raw: Option<String> =
        c.query_row("SELECT permissions FROM workspace LIMIT 1", [], |r| r.get(0)).optional()?.flatten();
    let set: serde_json::Map<String, serde_json::Value> =
        raw.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    Ok(Action::ALL
        .iter()
        .map(|a| {
            let who = match set.get(a.key()).and_then(|v| v.as_array()) {
                Some(list) => list.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                None => a.default_who().iter().map(|s| s.to_string()).collect(),
            };
            (*a, who)
        })
        .collect())
}

fn who_for(c: &Connection, action: Action) -> Result<Vec<String>> {
    Ok(permissions(c)?.into_iter().find(|(a, _)| *a == action).map(|(_, w)| w).unwrap_or_default())
}

/// Whether `user_id` manages anyone (is someone's manager).
pub fn manages_anyone(c: &Connection, user_id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT 1 FROM user WHERE manager_id = ?1 AND deleted_at IS NULL AND disabled = 0 LIMIT 1",
        [user_id],
        |_| Ok(()),
    )
    .optional()?
    .is_some())
}

/// Whether `user_id` leads any project (by a lead row, or being named its
/// lead as a member with no row).
pub fn leads_any(c: &Connection, user_id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT 1 FROM membership WHERE user_id = ?1 AND role = 'lead' AND deleted_at IS NULL
         UNION ALL SELECT 1 FROM project p WHERE p.lead_id = ?1 AND p.deleted_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM membership m WHERE m.project_id = p.id AND m.user_id = ?1 AND m.deleted_at IS NULL)
         LIMIT 1",
        [user_id],
        |_| Ok(()),
    )
    .optional()?
    .is_some())
}

/// Whether `who` may do `action`, in `project_id` when it is about one
/// project (None: anywhere, as for Workload).
pub fn may(c: &Connection, who: &Principal, action: Action, project_id: Option<&str>) -> Result<bool> {
    if who.role == WsRole::Owner {
        return Ok(true);
    }
    let list = who_for(c, action)?;
    let has = |k: &str| list.iter().any(|x| x == k);
    if who.role >= WsRole::Admin && (has("admin") || has("lead")) {
        return Ok(true);
    }
    // Admins taken off an action keep only what an editor or manager has.
    match project_id {
        Some(pid) => {
            let role = project_role(c, who, pid)?;
            if has("lead") && role == Some(ProjectRole::Lead) && who.role < WsRole::Admin {
                return Ok(true);
            }
            if has("editor") && role.is_some_and(|r| r >= ProjectRole::Editor) {
                return Ok(true);
            }
        }
        None => {
            if has("lead") && leads_any(c, &who.user_id)? {
                return Ok(true);
            }
            if has("editor") && who.role >= WsRole::Member {
                return Ok(true);
            }
        }
    }
    if has("manager") && manages_anyone(c, &who.user_id)? {
        // A manager's reach is their reports; for a project-scoped action
        // that is a project one of their reports works in.
        return match project_id {
            None => Ok(true),
            Some(pid) => Ok(c
                .query_row(
                    "SELECT 1 FROM user u WHERE u.manager_id = ?1 AND u.deleted_at IS NULL AND (
                       EXISTS (SELECT 1 FROM membership m WHERE m.user_id = u.id AND m.project_id = ?2 AND m.deleted_at IS NULL)
                       OR EXISTS (SELECT 1 FROM task t WHERE t.assignee_id = u.id AND t.project_id = ?2 AND t.deleted_at IS NULL))
                     LIMIT 1",
                    [&who.user_id, pid],
                    |_| Ok(()),
                )
                .optional()?
                .is_some()),
        };
    }
    Ok(false)
}

/// Refuses `who` the action with its plain message.
pub fn require_action(c: &Connection, who: &Principal, action: Action, project_id: Option<&str>) -> Result<(), Denied> {
    if may(c, who, action, project_id)? { Ok(()) } else { Err(Denied(action.refusal().into())) }
}

/// [`require_action`] for an actor, as `Error::Forbidden`: the check the
/// service and other slices' handlers call. The system and the desktop
/// before setup are not limited.
pub fn check_action(c: &Connection, actor_id: Option<&str>, action: Action, project_id: Option<&str>) -> Result<()> {
    let Some(id) = actor_id else { return Ok(()) };
    let actor = crate::service::Actor { user_id: Some(id.to_string()), via: crate::service::Via::System, agent: None };
    match principal_for(c, &actor)? {
        Some(p) => require_action(c, &p, action, project_id).map_err(denied),
        None if id == crate::service::SERVER_ADMIN => Ok(()),
        None => Err(Error::Forbidden("Sign in first.".into())),
    }
}

/// [`may`] for an actor id, without refusing.
pub fn actor_may(c: &Connection, actor_id: Option<&str>, action: Action, project_id: Option<&str>) -> Result<bool> {
    Ok(check_action(c, actor_id, action, project_id).is_ok())
}

// --- What reports and workload show (docs/dev/PLAN-reports-roles.md, A.5) ---

/// Which tasks a person's Reports, charts and saved reports may count.
/// Owners and admins see everything, and so does everyone when the
/// workspace gives "See Workload and Reports for everyone" to editors. A
/// lead sees the projects they lead; a manager sees the tasks of the people
/// who report to them (and of their reports' reports); everyone sees their
/// own tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    All,
    Some { projects: std::collections::HashSet<String>, people: std::collections::HashSet<String> },
}

impl Reach {
    /// Whether a task in `project_id`, assigned to `assignee`, is counted.
    pub fn sees(&self, project_id: &str, assignee: Option<&str>) -> bool {
        match self {
            Reach::All => true,
            Reach::Some { projects, people } => {
                projects.contains(project_id) || assignee.is_some_and(|a| people.contains(a))
            }
        }
    }

    /// Whether a whole project's own figures (its plan, its baseline) are shown.
    pub fn sees_project(&self, project_id: &str) -> bool {
        match self {
            Reach::All => true,
            Reach::Some { projects, .. } => projects.contains(project_id),
        }
    }

    /// Whether a person's own figures (their planned hours) are shown.
    pub fn sees_person(&self, user_id: Option<&str>) -> bool {
        match self {
            Reach::All => true,
            Reach::Some { people, .. } => user_id.is_some_and(|u| people.contains(u)),
        }
    }
}

/// The people who report to `user_id`, directly or through others.
pub fn reports_of(c: &Connection, user_id: &str) -> Result<std::collections::HashSet<String>> {
    let mut stmt = c.prepare(
        "WITH RECURSIVE r(id) AS (
           SELECT id FROM user WHERE manager_id = ?1 AND deleted_at IS NULL
           UNION SELECT u.id FROM user u JOIN r ON u.manager_id = r.id WHERE u.deleted_at IS NULL)
         SELECT id FROM r",
    )?;
    let ids = stmt.query_map([user_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// The projects `user_id` leads: by a lead row, or named its lead as a
/// member with no row.
pub fn led_projects(c: &Connection, user_id: &str) -> Result<std::collections::HashSet<String>> {
    let mut stmt = c.prepare(
        "SELECT m.project_id FROM membership m JOIN project p ON p.id = m.project_id
          WHERE m.user_id = ?1 AND m.role = 'lead' AND m.deleted_at IS NULL AND p.deleted_at IS NULL
         UNION SELECT p.id FROM project p WHERE p.lead_id = ?1 AND p.deleted_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM membership m WHERE m.project_id = p.id AND m.user_id = ?1 AND m.deleted_at IS NULL)",
    )?;
    let ids = stmt.query_map([user_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// What `who`'s Reports and charts may count.
pub fn reach(c: &Connection, who: &Principal) -> Result<Reach> {
    reach_in(c, who, Area::Reports)
}

/// What `who` may see in `area`: their own "What they can see" when they
/// have one, else the workspace's default.
pub fn reach_in(c: &Connection, who: &Principal, area: Area) -> Result<Reach> {
    if who.role == WsRole::Owner {
        return Ok(Reach::All);
    }
    if let Some(v) = visibility_for(c, who)? {
        return v.reach(c, who, area);
    }
    if area == Area::Audit {
        // The audit log, by default, shows a member every project they see.
        return Ok(Reach::All);
    }
    default_reach(c, who)
}

/// The workspace's default reach (today's rules, from the permission list).
fn default_reach(c: &Connection, who: &Principal) -> Result<Reach> {
    let list = who_for(c, Action::SeeEveryone)?;
    let has = |k: &str| list.iter().any(|x| x == k);
    if (who.role >= WsRole::Admin && (has("admin") || has("lead"))) || (has("editor") && who.role >= WsRole::Member) {
        return Ok(Reach::All);
    }
    let projects =
        if has("lead") && who.role >= WsRole::Member { led_projects(c, &who.user_id)? } else { Default::default() };
    let mut people = if has("manager") { reports_of(c, &who.user_id)? } else { Default::default() };
    people.insert(who.user_id.clone());
    Ok(Reach::Some { projects, people })
}

/// [`reach`] for an actor id. The system, the desktop before setup and the
/// server's own admin see everything; an unknown person sees nothing.
pub fn actor_reach(c: &Connection, actor_id: Option<&str>) -> Result<Reach> {
    actor_reach_in(c, actor_id, Area::Reports)
}

/// [`reach_in`] for an actor id, as [`actor_reach`].
pub fn actor_reach_in(c: &Connection, actor_id: Option<&str>, area: Area) -> Result<Reach> {
    let Some(id) = actor_id else { return Ok(Reach::All) };
    if id == crate::service::SERVER_ADMIN {
        return Ok(Reach::All);
    }
    let actor = crate::service::Actor { user_id: Some(id.to_string()), via: crate::service::Via::System, agent: None };
    match principal_for(c, &actor)? {
        Some(p) => reach_in(c, &p, area),
        None => Ok(Reach::Some { projects: Default::default(), people: Default::default() }),
    }
}

// --- What a lead or manager can see (docs/dev/PLAN-reports-roles.md, D) ---
//
// Each person may have their own "What they can see", set by owners and
// admins: a scope, and a switch for each area. A person with none follows
// the workspace's "See Workload and Reports for everyone" (above). It
// applies to members: owners and admins always see the whole workspace,
// and guests only ever see the projects they are in.

/// What a scope takes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Their own work only.
    Own,
    /// The projects they lead.
    Led,
    /// The people who report to them (and their reports' reports).
    Reports,
    /// Both the projects they lead and the people who report to them.
    Both,
    /// The whole workspace.
    All,
}

impl Scope {
    pub const ALL: &'static [Scope] = &[Scope::Own, Scope::Led, Scope::Reports, Scope::Both, Scope::All];

    pub fn key(self) -> &'static str {
        match self {
            Scope::Own => "own",
            Scope::Led => "led",
            Scope::Reports => "reports",
            Scope::Both => "both",
            Scope::All => "all",
        }
    }

    pub fn parse(s: &str) -> Option<Scope> {
        Scope::ALL.iter().copied().find(|x| x.key() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Scope::Own => "Their own work only",
            Scope::Led => "Projects they lead",
            Scope::Reports => "People who report to them",
            Scope::Both => "Both projects they lead and people who report to them",
            Scope::All => "Whole workspace",
        }
    }
}

/// The places a person's scope applies to, each with its own switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    /// Reports, their charts and "What we delivered", and the MCP report tool.
    Reports,
    /// Workload, and the MCP workload tool.
    Workload,
    /// The audit log, its timeline and its batches.
    Audit,
    /// Report and log downloads, task CSV, and reports saved to Drive.
    Exports,
}

impl Area {
    pub const ALL: &'static [Area] = &[Area::Reports, Area::Workload, Area::Audit, Area::Exports];

    pub fn key(self) -> &'static str {
        match self {
            Area::Reports => "reports",
            Area::Workload => "workload",
            Area::Audit => "audit",
            Area::Exports => "exports",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Area::Reports => "Reports & charts",
            Area::Workload => "Workload",
            Area::Audit => "Audit log",
            Area::Exports => "Exports",
        }
    }
}

/// One person's "What they can see".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Visibility {
    pub scope: Scope,
    pub reports: bool,
    pub workload: bool,
    pub audit: bool,
    pub exports: bool,
}

impl Visibility {
    /// Reads the stored JSON. Anything it doesn't know reads as the
    /// narrowest choice: their own work, every switch off.
    pub fn from_json(v: &serde_json::Value) -> Option<Visibility> {
        let o = v.as_object()?;
        let on = |k: &str| o.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
        Some(Visibility {
            scope: o.get("scope").and_then(|x| x.as_str()).and_then(Scope::parse).unwrap_or(Scope::Own),
            reports: on("reports"),
            workload: on("workload"),
            audit: on("audit"),
            exports: on("exports"),
        })
    }

    pub fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "scope": self.scope.key(),
            "reports": self.reports,
            "workload": self.workload,
            "audit": self.audit,
            "exports": self.exports,
        })
    }

    pub fn allows(self, area: Area) -> bool {
        match area {
            Area::Reports => self.reports,
            Area::Workload => self.workload,
            Area::Audit => self.audit,
            Area::Exports => self.exports,
        }
    }

    /// What `who` sees in `area`: the scope where its switch is on, and
    /// only their own work where it is off.
    pub fn reach(self, c: &Connection, who: &Principal, area: Area) -> Result<Reach> {
        let scope = if self.allows(area) { self.scope } else { Scope::Own };
        if scope == Scope::All {
            return Ok(Reach::All);
        }
        let projects =
            if matches!(scope, Scope::Led | Scope::Both) { led_projects(c, &who.user_id)? } else { Default::default() };
        let mut people = if matches!(scope, Scope::Reports | Scope::Both) {
            reports_of(c, &who.user_id)?
        } else {
            Default::default()
        };
        people.insert(who.user_id.clone());
        Ok(Reach::Some { projects, people })
    }

    /// "Projects they lead · Reports & charts, Workload", as profiles show it.
    pub fn summary(self) -> String {
        let on: Vec<&str> = Area::ALL.iter().filter(|a| self.allows(**a)).map(|a| a.label()).collect();
        let areas = if on.is_empty() { "nothing beyond their own work".to_string() } else { on.join(", ") };
        format!("{} · {areas}", self.scope.label())
    }
}

/// A person's own "What they can see", or None when they follow the
/// workspace default.
pub fn visibility_of(c: &Connection, user_id: &str) -> Result<Option<Visibility>> {
    let raw: Option<String> =
        c.query_row("SELECT visibility FROM user WHERE id = ?1", [user_id], |r| r.get(0)).optional()?.flatten();
    Ok(raw.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).and_then(|v| Visibility::from_json(&v)))
}

/// [`visibility_of`] where it applies: to members only.
pub fn visibility_for(c: &Connection, who: &Principal) -> Result<Option<Visibility>> {
    if who.role != WsRole::Member {
        return Ok(None);
    }
    visibility_of(c, &who.user_id)
}

/// What is suggested when someone is made a lead or a manager: what the
/// workspace default gives them today, written out.
pub fn suggested_scope(c: &Connection, user_id: &str) -> Result<Scope> {
    Ok(match (leads_any(c, user_id)?, manages_anyone(c, user_id)?) {
        (true, true) => Scope::Both,
        (true, false) => Scope::Led,
        (false, true) => Scope::Reports,
        (false, false) => Scope::Own,
    })
}

/// "Can see: …" for a person's profile: what their Reports, Workload and
/// audit log take in.
pub fn can_see(c: &Connection, user_id: &str, role: &str) -> Result<String> {
    let role = WsRole::parse(role).unwrap_or(WsRole::Guest);
    if role >= WsRole::Admin {
        return Ok("Whole workspace (owners and admins see everything)".into());
    }
    if role == WsRole::Guest {
        return Ok("Only the projects they are in".into());
    }
    if let Some(v) = visibility_of(c, user_id)? {
        return Ok(v.summary());
    }
    let list = who_for(c, Action::SeeEveryone)?;
    let has = |k: &str| list.iter().any(|x| x == k);
    if has("editor") {
        return Ok("Whole workspace (workspace default)".into());
    }
    let lead = has("lead") && leads_any(c, user_id)?;
    let manager = has("manager") && manages_anyone(c, user_id)?;
    let what = match (lead, manager) {
        (true, true) => Scope::Both,
        (true, false) => Scope::Led,
        (false, true) => Scope::Reports,
        (false, false) => Scope::Own,
    };
    Ok(format!("{} (workspace default)", what.label()))
}

/// Whether `who` may open `area`'s page at all. Someone with their own
/// "What they can see" always may (it narrows what they see); everyone else
/// as the workspace's "See Workload and Reports for everyone" says.
pub fn may_open(c: &Connection, who: &Principal, area: Area) -> Result<bool> {
    if who.role >= WsRole::Admin {
        return Ok(true);
    }
    match visibility_for(c, who)? {
        Some(v) => Ok(area != Area::Exports || v.exports),
        None if area == Area::Reports || area == Area::Workload => may(c, who, Action::SeeEveryone, None),
        None => Ok(true),
    }
}

/// The refusal for an area someone may not open.
pub fn area_refusal(area: Area) -> &'static str {
    match area {
        Area::Exports => "Your access doesn't include exports. Ask an owner or admin.",
        _ => Action::SeeEveryone.refusal(),
    }
}

/// Refuses `who` an area they may not open.
pub fn require_area(c: &Connection, who: &Principal, area: Area) -> Result<(), Denied> {
    if may_open(c, who, area)? { Ok(()) } else { Err(Denied(area_refusal(area).into())) }
}

/// [`require_area`] for an actor id, as `Error::Forbidden`. The system, the
/// desktop before setup and the server's own admin are not limited.
pub fn check_area(c: &Connection, actor_id: Option<&str>, area: Area) -> Result<()> {
    let Some(id) = actor_id else { return Ok(()) };
    let actor = crate::service::Actor { user_id: Some(id.to_string()), via: crate::service::Via::System, agent: None };
    match principal_for(c, &actor)? {
        Some(p) => require_area(c, &p, area).map_err(denied),
        None if id == crate::service::SERVER_ADMIN => Ok(()),
        None => Err(Error::Forbidden("Sign in first.".into())),
    }
}
