//! The project bundle: the file that carries chosen projects, with their
//! whole history, from a desktop, a desktop host or a server into another
//! workspace (plan, M7).
//!
//! A bundle is a tar archive of two plain files:
//! - `manifest.json`, what is inside and where it came from ([`Manifest`])
//! - `bundle.db`, a Teambrew database at the exporter's schema holding only
//!   the chosen projects' rows (deleted ones too), the people and holidays
//!   they reference, and the projects' events. Its instance row has mode
//!   `bundle`, so it can never be opened as a workspace, and carries the
//!   source's instance_id.
//!
//! Every bundle is hostile (plan, section 10). [`open`] extracts it with size
//! caps, runs `ops::restore::check_hostile` on the database (integrity with
//! trusted_schema off, the whole schema against its version, the version
//! guard, the log's triggers, then the mode), upgrades the scratch copy when
//! it is older, and reads only allow-listed tables and columns, checking
//! every row and event.
//!
//! Credentials never travel. The exporter writes no credential, session,
//! token, invite, reset-link or Google data, and writes every person as a
//! plain member without sign-in. The importer does not trust that: it never
//! reads those tables, never reads a person's role, sign-in or disabled
//! fields, and drops every event outside [`HISTORY_TYPES`] (credential and
//! access events among them).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::clock;
use crate::db::{self, migrate};
use crate::error::{Error, Result};
use crate::ops::restore;
use crate::service::fields::{self, Col};
use crate::service::{ACTIONS, Change, project, task};

pub const FORMAT: u32 = 1;
pub const KIND: &str = "crewline-project-bundle";
pub const MANIFEST: &str = "manifest.json";
pub const BUNDLE_DB: &str = "bundle.db";
/// The instance mode of a bundle's database. No program opens it as a
/// workspace, and restore refuses it.
pub const BUNDLE_MODE: &str = "bundle";

/// The largest bundle archive accepted.
pub const MAX_BUNDLE_BYTES: u64 = 1 << 30;
const MAX_MANIFEST_BYTES: u64 = 1 << 20;
pub const MAX_PROJECTS: usize = 100;
pub const MAX_ROWS: usize = 500_000;
pub const MAX_EVENTS: usize = 1_000_000;
const MAX_CHANGES_BYTES: usize = 1 << 20;
/// The longest JSON field of a row (a baseline of 100,000 tasks is about
/// 14 MB).
const MAX_JSON_FIELD_BYTES: usize = 32 << 20;
/// What the history and the JSON fields may take in memory once parsed,
/// estimated at serde_json's 32 bytes a value. Tiny values amplify: a 1 GiB
/// file of `[0,0,...]` would take 16 GiB.
pub const MAX_JSON_MEMORY: u64 = 2 << 30;

/// The entity types whose history travels with a project. Every other
/// event (memberships, people, holidays, the workspace, and all credential
/// and access events) is dropped.
pub const HISTORY_TYPES: &[&str] = &["project", "task", "label", "dependency", "comment", "baseline"];

/// Fields that hold person ids, by entity type: mapped to people here.
pub const PERSON_FIELDS: &[(&str, &str)] = &[
    ("project", "lead_id"),
    ("task", "assignee_id"),
    ("task", "watchers"),
    ("task", "reviewer_id"),
    ("comment", "author_id"),
    ("comment", "mentions"),
];

const VIAS: &[&str] = &["web", "app", "api", "mcp", "cli", "system"];
const CATEGORIES: &[&str] = &["todo", "active", "done"];
const SORT_DIGITS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub kind: String,
    pub created_at: String,
    pub crewline_version: String,
    /// The schema of `bundle.db`.
    pub schema: i64,
    pub source: SourceInfo,
    /// The name of the person who exported, as the source knows them.
    pub exported_by: Option<String>,
    pub projects: Vec<ManifestProject>,
    pub events: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceInfo {
    pub instance_id: String,
    /// desktop or server (a desktop host is a server-mode file).
    pub mode: String,
    pub workspace_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManifestProject {
    pub id: String,
    pub key: String,
    pub name: String,
    pub tasks: usize,
}

/// One row of a content table: its logged fields plus the bookkeeping the
/// import keeps.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    pub created_at: String,
    /// Projects only.
    pub next_task_number: Option<i64>,
    pub fields: Map<String, Value>,
}

impl Row {
    pub fn text(&self, k: &str) -> Option<&str> {
        self.fields.get(k).and_then(Value::as_str)
    }
}

/// One event of the bundle's log.
#[derive(Clone, Debug)]
pub struct BundleEvent {
    /// The id the first authority gave it.
    pub origin_id: String,
    pub at: String,
    pub project_id: String,
    pub actor_id: Option<String>,
    pub via: String,
    pub agent: Option<String>,
    pub entity_type: String,
    pub entity_id: String,
    pub action: String,
    pub changes: Vec<Change>,
    pub batch_id: Option<String>,
}

/// A checked bundle, read into memory. Nothing in it has touched the
/// workspace.
#[derive(Clone, Debug)]
pub struct Bundle {
    pub manifest: Manifest,
    pub source_instance_id: String,
    pub source_workspace_name: String,
    pub people: Vec<Row>,
    pub projects: Vec<Row>,
    pub labels: Vec<Row>,
    pub tasks: Vec<Row>,
    pub dependencies: Vec<Row>,
    pub comments: Vec<Row>,
    pub baselines: Vec<Row>,
    pub holidays: Vec<Row>,
    /// In the source's commit order.
    pub events: Vec<BundleEvent>,
    /// Events left out because their entity type does not travel
    /// (credential, access, membership, people, holidays, workspace).
    pub dropped_events: usize,
}

impl Bundle {
    /// The rows of one entity type.
    pub fn rows(&self, entity_type: &str) -> &[Row] {
        match entity_type {
            "user" => &self.people,
            "project" => &self.projects,
            "label" => &self.labels,
            "task" => &self.tasks,
            "dependency" => &self.dependencies,
            "comment" => &self.comments,
            "baseline" => &self.baselines,
            "holiday" => &self.holidays,
            _ => &[],
        }
    }
}

pub(crate) fn refuse(msg: impl std::fmt::Display) -> Error {
    Error::Refused(format!("The bundle was refused: {msg}"))
}

/// Extracts, checks and reads a bundle. `scratch_parent` is a folder the
/// caller owns (the data folder, or a temporary one); the scratch copy made
/// inside it is always removed.
pub fn open(path: &Path, scratch_parent: &Path) -> Result<Bundle> {
    open_within(path, scratch_parent, MAX_JSON_MEMORY)
}

/// [`open`], with a memory budget for the bundle's JSON other than
/// [`MAX_JSON_MEMORY`] (for tests).
#[doc(hidden)]
pub fn open_within(path: &Path, scratch_parent: &Path, json_memory: u64) -> Result<Bundle> {
    let len = fs::metadata(path)?.len();
    if len > MAX_BUNDLE_BYTES {
        return Err(refuse(format!("it is larger than {} MB", MAX_BUNDLE_BYTES >> 20)));
    }
    let scratch = scratch_parent.join(format!(".import-{}-{}", clock::stamp(), &clock::new_id()[24..]));
    fs::create_dir_all(&scratch)?;
    let result = (|| {
        let dbfile = scratch.join(BUNDLE_DB);
        let manifest = extract(path, &dbfile)?;
        let info = restore::check_hostile(&dbfile, BUNDLE_MODE).map_err(|e| match e {
            Error::Refused(m) => refuse(m),
            other => other,
        })?;
        if info.schema != manifest.schema {
            return Err(refuse("the manifest does not match the database"));
        }
        if info.schema < migrate::LATEST {
            // Bring the scratch copy up to this build's schema, as an upgrade
            // would. The schema was just checked against its version.
            let mut c = Connection::open(&dbfile)?;
            c.pragma_update(None, "trusted_schema", "OFF")?;
            migrate::apply(&mut c, migrate::LATEST)?;
            migrate::check_schema(&c)?;
        }
        let c = db::connect_untrusted(&dbfile)?;
        let b = read(&c, manifest, &mut Budget(json_memory))?;
        b.validate()?;
        Ok(b)
    })();
    let _ = fs::remove_dir_all(&scratch);
    // Whatever went wrong reading a hostile file is a refusal, never an
    // internal error.
    result.map_err(|e| match e {
        Error::Refused(m) if m.starts_with("The bundle was refused") => Error::Refused(m),
        Error::Refused(m) => refuse(m),
        other => refuse(format!("it could not be read ({other})")),
    })
}

/// Reads the manifest and writes the database to `dest`. Only the two
/// expected plain files are accepted, each once, within the size caps.
fn extract(archive: &Path, dest: &Path) -> Result<Manifest> {
    let mut tar = tar::Archive::new(File::open(archive)?);
    let mut manifest: Option<Manifest> = None;
    let mut got_db = false;
    let entries = tar.entries().map_err(|_| refuse("it is not a Teambrew project bundle"))?;
    for entry in entries {
        let mut entry = entry.map_err(|_| refuse("it is not a Teambrew project bundle"))?;
        if !entry.header().entry_type().is_file() {
            return Err(refuse("the archive holds something other than plain files"));
        }
        let name = entry.path()?.to_string_lossy().to_string();
        match name.as_str() {
            MANIFEST if manifest.is_none() => {
                let mut s = String::new();
                entry.by_ref().take(MAX_MANIFEST_BYTES).read_to_string(&mut s)?;
                // serde's message can quote the file: say only where.
                let m: Manifest = serde_json::from_str(&s)
                    .map_err(|e| refuse(format!("bad manifest at line {}, column {}", e.line(), e.column())))?;
                if m.kind != KIND {
                    return Err(refuse("it is not a Teambrew project bundle"));
                }
                if m.format != FORMAT {
                    return Err(refuse(format!("bundle format {} is not one this build reads", m.format)));
                }
                manifest = Some(m);
            }
            BUNDLE_DB if !got_db => {
                let mut f = File::create(dest)?;
                crate::config::tighten_file(dest)?;
                let n = std::io::copy(&mut entry.by_ref().take(MAX_BUNDLE_BYTES + 1), &mut f)?;
                if n > MAX_BUNDLE_BYTES {
                    return Err(refuse("its database is too large"));
                }
                f.sync_all()?;
                got_db = true;
            }
            other => return Err(refuse(format!("unexpected entry in the archive: {}", shown(other)))),
        }
    }
    match (manifest, got_db) {
        (Some(m), true) => Ok(m),
        _ => Err(refuse("it is not a Teambrew project bundle")),
    }
}

/// Reads the rows of `table`: `id`, `created_at`, the logged columns `cols`
/// and, for projects, `next_task_number`. `filter` follows FROM.
pub(crate) fn select_rows(
    c: &Connection,
    table: &str,
    cols: &[Col],
    filter: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Row>> {
    select_rows_within(c, table, cols, filter, params, None)
}

/// What is left of a bundle's memory budget for JSON.
pub(crate) struct Budget(u64);

impl Budget {
    fn charge(&mut self, n: u64) -> Result<()> {
        self.0 = self.0.checked_sub(n).ok_or_else(|| refuse("it would take too much memory to read"))?;
        Ok(())
    }
}

/// The memory a parsed JSON value takes, roughly.
fn json_cost(v: &Value) -> u64 {
    32 + match v {
        Value::String(s) => s.len() as u64,
        Value::Array(a) => a.iter().map(json_cost).sum(),
        Value::Object(m) => m.iter().map(|(k, v)| 32 + k.len() as u64 + json_cost(v)).sum(),
        _ => 0,
    }
}

/// [`select_rows`], charging each JSON field to `budget`.
fn select_rows_within(
    c: &Connection,
    table: &str,
    cols: &[Col],
    filter: &str,
    params: impl rusqlite::Params,
    mut budget: Option<&mut Budget>,
) -> Result<Vec<Row>> {
    let names: Vec<&str> = cols.iter().map(|c| c.name).collect();
    let extra = if table == "project" { "next_task_number" } else { "NULL" };
    let sql = format!("SELECT id, created_at, {extra}, {} FROM {table} {filter}", names.join(", "));
    let mut stmt = c.prepare(&sql)?;
    let mut q = stmt.query(params)?;
    let mut out = Vec::new();
    while let Some(r) = q.next()? {
        let mut m = Map::new();
        for (i, col) in cols.iter().enumerate() {
            let raw = r.get_ref(i + 3)?;
            if let Some(b) = budget.as_deref_mut()
                && col.kind == fields::Kind::Json
            {
                if raw.as_bytes().map_or(0, <[u8]>::len) > MAX_JSON_FIELD_BYTES {
                    return Err(refuse(format!("a {table} has a field that is too large")));
                }
                let v = fields::to_json(col.kind, raw);
                b.charge(json_cost(&v))?;
                m.insert(col.name.to_string(), v);
            } else {
                m.insert(col.name.to_string(), fields::to_json(col.kind, raw));
            }
        }
        out.push(Row { id: r.get(0)?, created_at: r.get(1)?, next_task_number: r.get(2)?, fields: m });
    }
    Ok(out)
}

/// The allow-list: these tables and columns are the only ones ever read
/// from a bundle.
fn read(c: &Connection, manifest: Manifest, budget: &mut Budget) -> Result<Bundle> {
    let (mode, instance_id): (String, String) = c
        .query_row("SELECT mode, instance_id FROM instance", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|_| refuse("it needs exactly one instance record"))?;
    if mode != BUNDLE_MODE || instance_id != manifest.source.instance_id {
        return Err(refuse("the manifest does not match the database"));
    }
    let workspaces: i64 = c.query_row("SELECT count(*) FROM workspace", [], |r| r.get(0))?;
    if workspaces != 1 {
        return Err(refuse("it needs exactly one workspace"));
    }
    // Count before reading anything into memory.
    let mut rows = 0i64;
    for t in ["user", "project", "label", "task", "dependency", "comment", "baseline", "holiday"] {
        rows += c.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get::<_, i64>(0))?;
    }
    if rows as usize > MAX_ROWS {
        return Err(refuse(format!("it holds more than {MAX_ROWS} rows")));
    }
    let order = "ORDER BY created_at, id";
    // People: public fields only. role, can_sign_in and disabled are never read.
    let mut rows_of = |t: &str, cols: &[Col]| select_rows_within(c, t, cols, order, [], Some(&mut *budget));
    let people = rows_of("user", fields::USER)?;
    let projects = rows_of("project", fields::PROJECT)?;
    let labels = rows_of("label", fields::LABEL)?;
    let tasks = rows_of("task", fields::TASK)?;
    let dependencies = rows_of("dependency", fields::DEPENDENCY)?;
    let comments = rows_of("comment", fields::COMMENT)?;
    let baselines = rows_of("baseline", fields::BASELINE)?;
    let holidays = rows_of("holiday", fields::HOLIDAY)?;

    let total: i64 = c.query_row("SELECT count(*) FROM activity_event", [], |r| r.get(0))?;
    if total as usize > MAX_EVENTS {
        return Err(refuse(format!("it holds more than {MAX_EVENTS} events")));
    }
    let mut events = Vec::new();
    let mut dropped_events = 0;
    let mut stmt = c.prepare(
        "SELECT id, at, project_id, actor_id, via, agent, entity_type, entity_id, action, changes, batch_id
         FROM activity_event ORDER BY seq",
    )?;
    let mut q = stmt.query([])?;
    while let Some(r) = q.next()? {
        let entity_type: String = r.get(6)?;
        if !HISTORY_TYPES.contains(&entity_type.as_str()) {
            dropped_events += 1;
            continue;
        }
        let changes: String = r.get(9)?;
        if changes.len() > MAX_CHANGES_BYTES {
            return Err(refuse("an event's changes are too large"));
        }
        let changes: Vec<Change> =
            serde_json::from_str(&changes).map_err(|_| refuse("an event's changes are not [{field, old, new}]"))?;
        budget.charge(
            changes.iter().map(|ch| 32 + ch.field.len() as u64 + json_cost(&ch.old) + json_cost(&ch.new)).sum(),
        )?;
        let project_id: Option<String> = r.get(2)?;
        events.push(BundleEvent {
            origin_id: r.get(0)?,
            at: r.get(1)?,
            project_id: project_id.ok_or_else(|| refuse("a project event has no project"))?,
            actor_id: r.get(3)?,
            via: r.get(4)?,
            agent: r.get(5)?,
            entity_type,
            entity_id: r.get(7)?,
            action: r.get(8)?,
            changes,
            batch_id: r.get(10)?,
        });
    }
    let source_workspace_name = manifest.source.workspace_name.clone();
    Ok(Bundle {
        manifest,
        source_instance_id: instance_id,
        source_workspace_name,
        people,
        projects,
        labels,
        tasks,
        dependencies,
        comments,
        baselines,
        holidays,
        events,
        dropped_events,
    })
}

pub(crate) fn ok_id(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A name from the file, fit to repeat in a message: short and plain, or
/// not repeated at all.
fn shown(s: &str) -> &str {
    if (1..=80).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || " -_./".contains(c)) {
        s
    } else {
        "(a name that cannot be shown)"
    }
}

/// The value of an event's change, for the fields that name other rows or
/// keys: the shape the service writes. Which rows they name is checked when
/// an imported event is reverted (`service::revert_imported_event`): a
/// genuine move names a project that did not travel.
fn ok_change_value(table: &str, field: &str, v: &Value) -> bool {
    let id = |v: &Value| match v {
        Value::Null => true,
        Value::String(s) => ok_id(s),
        _ => false,
    };
    match (table, field) {
        (_, "project_id" | "parent_id" | "task_id" | "predecessor_id" | "successor_id") => id(v),
        ("task", "labels") => match v {
            Value::Null => true,
            Value::Array(a) => a.len() <= 200 && a.iter().all(|x| x.as_str().is_some_and(ok_id)),
            _ => false,
        },
        ("task", "number") => v.is_null() || v.as_i64().is_some_and(|n| n >= 1),
        ("task", "status") => v.is_null() || v.as_str().is_some_and(|s| ok_name(s, 40)),
        _ => true,
    }
}

fn ok_text(s: &str, max: usize, required: bool) -> bool {
    !(required && s.trim().is_empty()) && s.chars().count() <= max
}

fn ok_name(s: &str, max: usize) -> bool {
    ok_text(s, max, true) && !s.chars().any(char::is_control)
}

fn ok_colour(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|x| x.is_ascii_hexdigit())
}

fn ok_time(s: &str) -> bool {
    s.len() <= 40 && chrono::DateTime::parse_from_rfc3339(s).is_ok()
}

fn ok_sort_key(s: &str) -> bool {
    (1..=1024).contains(&s.len()) && s.chars().all(|c| SORT_DIGITS.contains(c)) && !s.ends_with('0')
}

/// A plausible email: one @ with text on both sides, no spaces.
pub fn ok_email(s: &str) -> bool {
    s.len() <= 254
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && s.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
}

fn opt<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a Value> {
    m.get(k).filter(|v| !v.is_null())
}

/// Checks `pred` on an optional text field: null passes.
fn opt_text(m: &Map<String, Value>, k: &str, pred: impl Fn(&str) -> bool) -> bool {
    match opt(m, k) {
        None => true,
        Some(Value::String(s)) => pred(s),
        Some(_) => false,
    }
}

fn req_text<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    opt(m, k).and_then(Value::as_str)
}

fn id_list(v: Option<&Value>) -> Option<Vec<&str>> {
    match v {
        None => Some(Vec::new()),
        Some(Value::Array(a)) => a.iter().map(Value::as_str).collect(),
        Some(_) => None,
    }
}

impl Bundle {
    /// Every row and event, against the rules the service keeps and against
    /// the bundle itself: references stay inside the bundle, and events name
    /// only the bundle's projects and rows.
    pub(crate) fn validate(&self) -> Result<()> {
        if self.projects.is_empty() {
            return Err(refuse("it holds no projects"));
        }
        if self.projects.len() > MAX_PROJECTS {
            return Err(refuse(format!("it holds more than {MAX_PROJECTS} projects")));
        }
        let listed: HashSet<&str> = self.manifest.projects.iter().map(|p| p.id.as_str()).collect();
        let have: HashSet<&str> = self.projects.iter().map(|p| p.id.as_str()).collect();
        if listed != have {
            return Err(refuse("the manifest does not match the database"));
        }
        if !ok_id(&self.source_instance_id) {
            return Err(refuse("its source has a malformed id"));
        }
        // Copies are never a source (plan, section 10): only a desktop or a
        // server (a desktop host's file is server mode) exports projects.
        if !matches!(self.manifest.source.mode.as_str(), "desktop" | "server") {
            return Err(refuse(format!("projects cannot come from a {} file", shown(&self.manifest.source.mode))));
        }
        let version_ok =
            |s: &str| (1..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c));
        if !ok_time(&self.manifest.created_at) || !version_ok(&self.manifest.crewline_version) {
            return Err(refuse("its manifest has a malformed time or version"));
        }
        if !ok_name(&self.source_workspace_name, 200)
            || self.manifest.exported_by.as_deref().is_some_and(|n| !ok_name(n, 200))
        {
            return Err(refuse("its source workspace name or exporter is malformed"));
        }
        for t in ["user", "project", "label", "task", "dependency", "comment", "baseline", "holiday"] {
            for r in self.rows(t) {
                if !ok_id(&r.id) || !ok_time(&r.created_at) {
                    return Err(refuse(format!("a {t} has a malformed id or time")));
                }
                if !opt_text(&r.fields, "deleted_at", ok_time) {
                    return Err(refuse(format!("a {t} has a malformed deleted_at")));
                }
            }
        }
        let people: HashSet<&str> = self.people.iter().map(|p| p.id.as_str()).collect();
        for p in &self.people {
            let f = &p.fields;
            let ok = req_text(f, "name").is_some_and(|s| ok_name(s, 200))
                && req_text(f, "colour").is_some_and(ok_colour)
                && opt_text(f, "timezone", |s| {
                    s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c))
                })
                && opt_text(f, "email", ok_email);
            if !ok {
                return Err(refuse("a person's name, colour, timezone or email is malformed"));
            }
        }
        let person_ref = |v: Option<&Value>| match v {
            None => true,
            Some(Value::String(s)) => people.contains(s.as_str()),
            Some(_) => false,
        };
        let person_list =
            |v: Option<&Value>| id_list(v).is_some_and(|l| l.len() <= 100 && l.iter().all(|id| people.contains(id)));

        // Projects.
        let mut statuses: HashMap<&str, HashSet<&str>> = HashMap::new();
        let mut keys = HashSet::new();
        for p in &self.projects {
            let f = &p.fields;
            let key = req_text(f, "key").unwrap_or_default();
            if project::check_key(key).is_err() || !keys.insert(key) {
                return Err(refuse("a project key is malformed or repeated"));
            }
            let ok = req_text(f, "name").is_some_and(|s| ok_text(s, 120, true))
                && req_text(f, "colour").is_some_and(ok_colour)
                && req_text(f, "status").is_some_and(|s| project::PROJECT_STATUSES.contains(&s))
                && person_ref(opt(f, "lead_id"))
                && req_text(f, "description").is_some_and(|s| ok_text(s, 20_000, false))
                && opt_text(f, "icon", |s| ok_text(s, 40, false))
                && req_text(f, "sort_key").is_some_and(ok_sort_key)
                && matches!(f.get("auto_schedule"), Some(Value::Bool(_)));
            if !ok {
                return Err(refuse(format!("project {key} has a malformed field")));
            }
            let list = f.get("statuses").and_then(Value::as_array).filter(|a| (1..=20).contains(&a.len()));
            let Some(list) = list else {
                return Err(refuse(format!("project {key} has malformed statuses")));
            };
            let mut ids = HashSet::new();
            for s in list {
                let id = s.get("id").and_then(Value::as_str).filter(|x| ok_name(x, 40));
                let name = s.get("name").and_then(Value::as_str).filter(|x| ok_name(x, 40));
                let cat = s.get("category").and_then(Value::as_str).filter(|x| CATEGORIES.contains(x));
                match (id, name, cat) {
                    (Some(id), Some(_), Some(_)) if ids.insert(id) => {}
                    _ => return Err(refuse(format!("project {key} has malformed statuses"))),
                }
            }
            statuses.insert(p.id.as_str(), ids);
        }

        // Labels.
        let mut label_project: HashMap<&str, &str> = HashMap::new();
        for l in &self.labels {
            let f = &l.fields;
            let pid = req_text(f, "project_id").filter(|p| statuses.contains_key(p));
            let ok = req_text(f, "name").is_some_and(|s| ok_name(s.trim(), 40))
                && req_text(f, "colour").is_some_and(ok_colour);
            match pid {
                Some(pid) if ok => {
                    label_project.insert(l.id.as_str(), pid);
                }
                _ => return Err(refuse("a label is malformed or outside the bundle's projects")),
            }
        }

        // Tasks.
        let mut task_project: HashMap<&str, &str> = HashMap::new();
        for t in &self.tasks {
            let pid = req_text(&t.fields, "project_id").filter(|p| statuses.contains_key(p));
            let Some(pid) = pid else {
                return Err(refuse("a task is outside the bundle's projects"));
            };
            task_project.insert(t.id.as_str(), pid);
        }
        let mut numbers: HashMap<&str, HashSet<i64>> = HashMap::new();
        for t in &self.tasks {
            let f = &t.fields;
            let pid = task_project[t.id.as_str()];
            let number = f.get("number").and_then(Value::as_i64).filter(|n| *n >= 1);
            let Some(number) = number else {
                return Err(refuse("a task has no number"));
            };
            if !numbers.entry(pid).or_default().insert(number) {
                return Err(refuse("two tasks share a key"));
            }
            let parent_ok = match opt(f, "parent_id") {
                None => true,
                Some(Value::String(p)) => task_project.get(p.as_str()) == Some(&pid) && p != &t.id,
                Some(_) => false,
            };
            let date = |k: &str| opt_text(f, k, crate::clock::is_date);
            let labels_ok = id_list(f.get("labels"))
                .is_some_and(|l| l.iter().all(|id| label_project.get(id) == Some(&pid)) && l.len() <= 200);
            let ok = parent_ok
                && req_text(f, "title").is_some_and(|s| ok_text(s, 500, true))
                && req_text(f, "description").is_some_and(|s| ok_text(s, 50_000, false))
                // A live task's status is one of its project's; a deleted
                // one may keep a status the project has since dropped.
                && req_text(f, "status").is_some_and(|s| {
                    statuses[pid].contains(s) || (opt(f, "deleted_at").is_some() && ok_name(s, 40))
                })
                && req_text(f, "priority").is_some_and(|s| task::PRIORITIES.contains(&s))
                && ["planned_start", "planned_end", "deadline", "actual_start", "completed_at"].into_iter().all(date)
                && match opt(f, "estimate_hours") {
                    None => true,
                    Some(v) => v.as_f64().is_some_and(|h| (0.0..=100_000.0).contains(&h)),
                }
                && f.get("progress").and_then(Value::as_i64).is_some_and(|p| (0..=100).contains(&p))
                && matches!(f.get("milestone"), Some(Value::Bool(_)))
                && req_text(f, "sort_key").is_some_and(ok_sort_key)
                && labels_ok
                && person_ref(opt(f, "assignee_id"))
                && person_ref(opt(f, "reviewer_id"))
                && person_list(f.get("watchers"));
            if !ok {
                return Err(refuse(format!("task {} has a malformed field", t.id)));
            }
        }
        for p in &self.projects {
            let max = numbers.get(p.id.as_str()).and_then(|n| n.iter().max().copied()).unwrap_or(0);
            if p.next_task_number.is_none_or(|n| n <= max || n > 1_000_000_000) {
                return Err(refuse("a project's task counter is behind its tasks"));
            }
        }
        // No task is its own ancestor.
        let parent: HashMap<&str, &str> =
            self.tasks.iter().filter_map(|t| Some((t.id.as_str(), t.text("parent_id")?))).collect();
        for t in &self.tasks {
            let mut cur = parent.get(t.id.as_str()).copied();
            let mut steps = 0;
            while let Some(p) = cur {
                steps += 1;
                if p == t.id || steps > 1000 {
                    return Err(refuse("a task is a subtask of itself"));
                }
                cur = parent.get(p).copied();
            }
        }

        // Dependencies, comments, baselines, holidays.
        let mut pairs = HashSet::new();
        for d in &self.dependencies {
            let f = &d.fields;
            let pred = req_text(f, "predecessor_id").unwrap_or_default();
            let succ = req_text(f, "successor_id").unwrap_or_default();
            let ok = task_project.contains_key(pred)
                && task_project.get(succ).is_some_and(|sp| req_text(f, "project_id") == Some(*sp))
                && pred != succ
                && req_text(f, "type") == Some("fs")
                && f.get("lag_days").and_then(Value::as_i64).is_some_and(|l| (-3650..=3650).contains(&l))
                && pairs.insert((pred, succ));
            if !ok {
                return Err(refuse("a dependency is malformed or leaves the bundle"));
            }
        }
        for cm in &self.comments {
            let f = &cm.fields;
            let ok = req_text(f, "task_id").is_some_and(|t| task_project.contains_key(t))
                && req_text(f, "project_id").is_some_and(|p| statuses.contains_key(p))
                && person_ref(opt(f, "author_id"))
                && req_text(f, "body").is_some_and(|s| ok_text(s, 100_000, true))
                && person_list(f.get("mentions"));
            if !ok {
                return Err(refuse("a comment is malformed or leaves the bundle"));
            }
        }
        for b in &self.baselines {
            let f = &b.fields;
            let tasks_ok = f.get("tasks").and_then(Value::as_array).is_some_and(|a| {
                a.len() <= 100_000
                    && a.iter().all(|e| {
                        e.get("task_id").and_then(Value::as_str).is_some_and(ok_id)
                            && ["planned_start", "planned_end", "deadline"].into_iter().all(|k| match e.get(k) {
                                None | Some(Value::Null) => true,
                                Some(Value::String(s)) => crate::clock::is_date(s),
                                Some(_) => false,
                            })
                    })
            });
            let ok = req_text(f, "project_id").is_some_and(|p| statuses.contains_key(p))
                && req_text(f, "name").is_some_and(|s| ok_name(s, 120))
                && req_text(f, "taken_at").is_some_and(ok_time)
                && tasks_ok;
            if !ok {
                return Err(refuse("a baseline is malformed or leaves the bundle"));
            }
        }
        for h in &self.holidays {
            let f = &h.fields;
            if !(req_text(f, "date").is_some_and(crate::clock::is_date)
                && req_text(f, "name").is_some_and(|s| ok_name(s, 120)))
            {
                return Err(refuse("a holiday is malformed"));
            }
        }

        // Events: only the bundle's projects and rows, known actions and
        // fields, never an access field, and people who are in the bundle.
        let ids_of = |t: &str| -> HashSet<&str> { self.rows(t).iter().map(|r| r.id.as_str()).collect() };
        let entity_ids: HashMap<&str, HashSet<&str>> = HISTORY_TYPES.iter().map(|t| (*t, ids_of(t))).collect();
        let latest = chrono::Utc::now() + chrono::Duration::days(1);
        let mut seen = HashSet::new();
        for e in &self.events {
            let at_ok =
                chrono::DateTime::parse_from_rfc3339(&e.at).is_ok_and(|t| t.with_timezone(&chrono::Utc) <= latest);
            let ok = ok_id(&e.origin_id)
                && seen.insert(e.origin_id.as_str())
                && e.at.len() <= 40
                && at_ok
                && statuses.contains_key(e.project_id.as_str())
                && entity_ids[e.entity_type.as_str()].contains(e.entity_id.as_str())
                && (e.entity_type != "project" || e.entity_id == e.project_id)
                && ACTIONS.contains(&e.action.as_str())
                && VIAS.contains(&e.via.as_str())
                && e.agent.as_deref().is_none_or(|a| ok_name(a, 80))
                && e.batch_id.as_deref().is_none_or(ok_id)
                && match e.actor_id.as_deref() {
                    None => true,
                    Some(a) => a == crate::service::SERVER_ADMIN || people.contains(a),
                };
            if !ok {
                // The id is repeated only when it is a well-formed one.
                let which = if ok_id(&e.origin_id) { format!("event {}", e.origin_id) } else { "an event".into() };
                return Err(refuse(format!("{which} is malformed or names something outside the bundle")));
            }
            let table = e.entity_type.as_str();
            let cols = fields::logged_columns(table);
            if e.changes.len() > 64 {
                return Err(refuse(format!("event {} lists too many changes", e.origin_id)));
            }
            for ch in &e.changes {
                if fields::ACCESS_FIELDS.contains(&ch.field.as_str()) || !cols.iter().any(|c| c.name == ch.field) {
                    return Err(refuse(format!("event {} changes a field it may not", e.origin_id)));
                }
                if !ok_change_value(table, &ch.field, &ch.old) || !ok_change_value(table, &ch.field, &ch.new) {
                    return Err(refuse(format!("event {} has a malformed {}", e.origin_id, ch.field)));
                }
                if PERSON_FIELDS.contains(&(table, ch.field.as_str())) {
                    for v in [&ch.old, &ch.new] {
                        let ok = match v {
                            Value::Null => true,
                            Value::String(s) => people.contains(s.as_str()),
                            Value::Array(_) => person_list(Some(v)),
                            _ => false,
                        };
                        if !ok {
                            return Err(refuse(format!("event {} names a person outside the bundle", e.origin_id)));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
