//! `crewline mcp --team <instance_id>` when the team can't be reached
//! (plan, 11.3 and D18; SYNC.md, section 11): Claude reads this computer's
//! offline copy, every answer stamped with its age, and every write is
//! refused. Claude still writes only to the authority, online.
//!
//! What the integration wave wires (the ai slice owns `crewline mcp`):
//! - `crewline mcp --team <id>` runs a stdio MCP server whose tool calls go
//!   online first: a verified hello, `GET /api/sync/v1/whoami` with the
//!   person's own `http` API token (`CREWLINE_TOKEN`, never the device
//!   token), then the call forwarded to `<origin>/mcp`. A successful whoami
//!   calls [`record_token_check`].
//! - When the forward can't connect or 10 s pass, the call is answered by
//!   [`call_offline`] here (or by the ai slice's own tool code on
//!   [`OfflineCopy::service`], through its `CrewlineMcp::copy` contract,
//!   with [`CopyInfo`] for the stamp and the refusal).
//!
//! The checks, all here:
//! - no copy: "Can't reach `<team>`"
//! - a copy another build made: "Open Crewline to rebuild the offline copy"
//! - a token whose person differs from the copy's: refused
//! - a token never checked online for this copy: refused until one contact
//!   ("revocation lands at the next contact")
//! - the courtesy lock (`offline_max_days` without contact): refused, as the
//!   copy view refuses its reads
//!
//! Each call opens the replica read-only and closes it, so a swap is never
//! seen half done (SYNC.md, 7.5).

use std::path::Path;
use std::sync::Arc;

use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::Paths;
use super::replica::{self, OpenProblem, ReplicaMeta};
use super::settings::{BridgeCheck, CopySettings};
use crate::clock;
use crate::db::Store;
use crate::error::Result;
use crate::features::sync_s1::authority::device::sha256_hex;
use crate::service::{Service, query};

/// The read tools an offline copy answers (the ai slice's names). Every
/// other tool is a write, and is refused offline.
pub const READ_TOOLS: &[&str] =
    &["list_projects", "get_project", "search_tasks", "get_task", "my_work", "get_activity", "get_timeline"];

/// What the stamp and the refusal say (the `CrewlineMcp::copy` contract).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CopyInfo {
    pub team: String,
    pub instance_id: String,
    /// The authority's host name or address.
    pub kept_on: String,
    /// "Offline copy as of": the copy's last completed pull.
    pub as_of: String,
    /// The copy's person: the API token must be theirs.
    pub user_id: String,
}

impl CopyInfo {
    /// The first text line of every offline answer.
    pub fn stamp_line(&self) -> String {
        let t = chrono::DateTime::parse_from_rfc3339(&self.as_of)
            .map(|d| d.with_timezone(&chrono::Utc).format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_else(|_| self.as_of.clone());
        format!("Offline copy as of {t}")
    }

    /// What every write tool answers offline.
    pub fn write_refusal(&self) -> String {
        format!("Offline: Claude's changes need a connection to {} (kept on {}).", self.team, self.kept_on)
    }
}

/// An offline tool answer: the text Claude reads first, and the JSON.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Ok {
        text: String,
        json: Value,
    },
    /// A refusal, answered as a tool error.
    Refused(String),
}

/// The copy, opened for one call.
pub struct OfflineCopy {
    pub info: CopyInfo,
    pub meta: ReplicaMeta,
    conn: Connection,
}

impl OfflineCopy {
    /// The replica as a read-only service, for the ai slice's tool code.
    pub fn service(&self, replica_path: &Path) -> Result<Arc<Service>> {
        Ok(Arc::new(Service::new(Arc::new(Store::open(replica_path)?))))
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }
}

fn team_of(s: &CopySettings) -> String {
    if s.team_name.is_empty() { "the team".into() } else { s.team_name.clone() }
}

/// Records a successful online token check (whoami), so offline reads may
/// rely on it.
pub fn record_token_check(dir: &Path, instance_id: &str, token: &str, user_id: &str) -> Result<()> {
    let paths = Paths::new(dir, instance_id)?;
    let mut s = CopySettings::load(&paths)?
        .unwrap_or_else(|| CopySettings { instance_id: instance_id.to_string(), ..Default::default() });
    s.bridge =
        Some(BridgeCheck { token_sha256: sha256_hex(token), user_id: user_id.to_string(), checked_at: clock::now() });
    s.save(&paths)
}

/// Opens the copy for an offline call, with every check. `Err` is the
/// sentence every call answers.
pub fn open(dir: &Path, instance_id: &str, token: Option<&str>) -> std::result::Result<OfflineCopy, String> {
    let paths = Paths::new(dir, instance_id).map_err(|e| e.to_string())?;
    let settings = CopySettings::load(&paths).ok().flatten().unwrap_or_default();
    let team = team_of(&settings);
    let (conn, meta) = match replica::open_read_retry(&paths.replica()) {
        Ok(x) => x,
        Err(OpenProblem::Rebuild(_)) => return Err("Open Crewline to rebuild the offline copy.".into()),
        Err(OpenProblem::Missing | OpenProblem::Bad(_)) => return Err(format!("Can't reach {team}.")),
    };
    let token = token.filter(|t| !t.is_empty()).ok_or("Set CREWLINE_TOKEN to your own API token for this team.")?;
    match &settings.bridge {
        Some(b) if b.user_id != meta.user_id => {
            return Err("This token belongs to another person than this computer's offline copy.".into());
        }
        Some(b) if b.token_sha256 == sha256_hex(token) => {}
        _ => {
            return Err(format!(
                "Can't reach {team}, and this token has not been checked with {team} yet. Connect once, then try again."
            ));
        }
    }
    // The courtesy lock covers this reader too (SYNC.md, 7.6).
    if super::view::courtesy_locked(&conn, &settings) {
        return Err(super::view::locked_sentence(&team));
    }
    let info = CopyInfo {
        team,
        instance_id: instance_id.to_string(),
        kept_on: settings.kept_on.clone(),
        as_of: meta.synced_at.clone(),
        user_id: meta.user_id.clone(),
    };
    Ok(OfflineCopy { info, meta, conn })
}

fn arg<'a>(args: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    args.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Answers one tool call from the copy: read tools stamped with the copy's
/// age, write tools refused.
pub fn call_offline(
    dir: &Path,
    instance_id: &str,
    token: Option<&str>,
    tool: &str,
    args: &Map<String, Value>,
) -> Answer {
    let copy = match open(dir, instance_id, token) {
        Ok(c) => c,
        Err(msg) => return Answer::Refused(msg),
    };
    if !READ_TOOLS.contains(&tool) {
        return Answer::Refused(copy.info.write_refusal());
    }
    match read(&copy, tool, args) {
        Ok(v) => {
            let json = stamp(v, &copy.info);
            Answer::Ok { text: format!("{}\n{}", copy.info.stamp_line(), json), json }
        }
        Err(e) => Answer::Refused(format!("{}: {e}", copy.info.stamp_line())),
    }
}

/// Adds `offline_copy_as_of` to an answer (wrapping a list in `results`).
pub fn stamp(v: Value, info: &CopyInfo) -> Value {
    match v {
        Value::Object(mut m) => {
            m.insert("offline_copy_as_of".into(), json!(info.as_of));
            Value::Object(m)
        }
        other => json!({ "results": other, "offline_copy_as_of": info.as_of }),
    }
}

/// The read tools, answered from the replica with the core's queries.
/// (The ai slice's full tool code replaces this at integration, through
/// `CrewlineMcp::copy`; the answers keep the core's read shapes.)
pub fn read(copy: &OfflineCopy, tool: &str, args: &Map<String, Value>) -> Result<Value> {
    let c = copy.conn();
    let v = match tool {
        "list_projects" => serde_json::to_value(query::projects(c, false)?)?,
        "get_project" => {
            let id = arg(args, "project").or_else(|| arg(args, "id")).unwrap_or_default();
            serde_json::to_value(query::project(c, id)?)?
        }
        "get_task" => {
            let id = arg(args, "task").or_else(|| arg(args, "key")).or_else(|| arg(args, "id")).unwrap_or_default();
            let task = query::task(c, id)?;
            let history = query::task_history(c, &task.id)?;
            json!({ "task": task, "history": history })
        }
        "search_tasks" => serde_json::to_value(search(c, arg(args, "query").unwrap_or_default(), 50)?)?,
        "my_work" => serde_json::to_value(my_work(c, &copy.meta.user_id)?)?,
        "get_activity" => {
            let id = arg(args, "project").unwrap_or_default();
            let p = query::project(c, id)?;
            serde_json::to_value(query::project_activity(c, &p.id, None, 50)?)?
        }
        "get_timeline" => {
            let id = arg(args, "project").unwrap_or_default();
            let p = query::project(c, id)?;
            let tasks: Vec<_> = query::tasks(c, &p.id, false)?
                .into_iter()
                .filter(|t| t.planned_start.is_some() || t.planned_end.is_some() || t.deadline.is_some())
                .collect();
            json!({ "project": p, "tasks": tasks })
        }
        _ => return Err(crate::error::invalid(format!("{tool} is not a read tool"))),
    };
    Ok(v)
}

/// Text search over task keys, titles and descriptions. The ai slice's
/// full-text search (`task_fts`, kept in the replica) replaces it at
/// integration.
pub fn search(c: &Connection, text: &str, limit: i64) -> Result<Vec<query::Task>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(t) = query::task(c, &text.to_ascii_uppercase()) {
        return Ok(vec![t]);
    }
    let like = format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let ids: Vec<String> = c
        .prepare(
            "SELECT id FROM task WHERE deleted_at IS NULL
               AND (title LIKE ?1 ESCAPE '\\' OR description LIKE ?1 ESCAPE '\\')
             ORDER BY updated_at DESC LIMIT ?2",
        )?
        .query_map(rusqlite::params![like, limit], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    ids.iter().map(|id| query::task(c, id)).collect()
}

/// Open tasks assigned to the copy's person.
pub fn my_work(c: &Connection, user_id: &str) -> Result<Vec<query::Task>> {
    let ids: Vec<String> = c
        .prepare(
            "SELECT id FROM task WHERE assignee_id = ?1 AND deleted_at IS NULL AND completed_at IS NULL
             ORDER BY coalesce(deadline, planned_end, '9999') LIMIT 200",
        )?
        .query_map([user_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    ids.iter().map(|id| query::task(c, id)).collect()
}
