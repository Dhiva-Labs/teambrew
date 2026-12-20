//! The import, its undo and the people step. Everything that writes here
//! runs inside one `Service::command`, so an import, an undo or a
//! confirmation is one batch that commits whole or not at all.
//!
//! An import writes, in this order:
//! 1. a person without sign-in (a placeholder) for each new person in the
//!    bundle, and the people mapping (`import_person`)
//! 2. the bundle's events, each copied with a new id, its original id in
//!    `origin_event_id`, its original time, author, via and agent, and
//!    `imported_at` and `import_batch_id` naming this import; an event
//!    whose original id is already here is skipped
//! 3. the rows, each with one `imported` event in the import's batch that
//!    describes exactly what it wrote, so the completeness rule holds for
//!    the import like any other command
//! 4. the record of the import (`import_batch`), whose id is the batch id

pub mod export;

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::bundle::{Bundle, BundleEvent, PERSON_FIELDS, Row, ok_email, refuse};
use crate::clock;
use crate::error::{Error, Result, invalid};
use crate::service::fields::{self, Col};
use crate::service::{ACTIONS, Change, ENTITY_TYPES, SERVER_ADMIN, W, project, require_workspace, sortkey};

/// What the importer chose on the preview screen.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImportChoices {
    /// A key for a project, by its id in the bundle. Without one, a key that
    /// is taken here is renamed (WEB becomes WEB2).
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// An email for a person in the bundle who has none, by their id there.
    #[serde(default)]
    pub emails: BTreeMap<String, String>,
    /// Leave people who still have no email as people without sign-in.
    #[serde(default)]
    pub confirm_placeholders: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Preview {
    pub source_workspace: String,
    pub source_mode: String,
    pub exported_at: String,
    pub exported_by: Option<String>,
    pub projects: Vec<ImportedProject>,
    /// People with no email: give one, or confirm them as placeholders.
    pub people_without_email: Vec<PersonRef>,
    /// People whose email matches a member here: each waits for that member.
    pub email_matches: Vec<EmailMatch>,
    pub people_known: usize,
    pub holidays_merged: usize,
    pub holidays_new: usize,
    pub labels_merged: usize,
    pub events: usize,
    pub events_dropped: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PersonRef {
    pub source_user_id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EmailMatch {
    pub source_user_id: String,
    pub name: String,
    pub email: String,
    pub member_id: String,
    pub member_name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImportedProject {
    pub id: String,
    pub name: String,
    pub original_key: String,
    pub key: String,
    pub renamed: bool,
    /// Already here from an earlier import of these projects.
    pub repeat: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImportedPerson {
    pub source_user_id: String,
    pub name: String,
    /// Who they are here now: their placeholder, or the member who confirmed.
    pub user_id: String,
    /// placeholder | pending | confirmed | declined
    pub status: String,
    pub mapping_id: String,
    pub match_user_id: Option<String>,
}

/// What an import did.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImportReport {
    /// The batch to undo. None when the bundle held nothing new.
    pub import_batch_id: Option<String>,
    pub projects: Vec<ImportedProject>,
    /// Rows written, by entity type.
    pub created: BTreeMap<String, usize>,
    /// Rows brought up to date by a repeat import, by entity type.
    pub updated: BTreeMap<String, usize>,
    pub events_imported: usize,
    /// Events whose original id is already here (a repeat import).
    pub events_already_here: usize,
    /// Events whose entity type does not travel (credential, access,
    /// membership, people, holidays).
    pub events_dropped: usize,
    /// History of labels and dependencies merged into ones already here.
    pub events_merged: usize,
    pub labels_merged: usize,
    pub dependencies_merged: usize,
    pub holidays_merged: usize,
    pub people: Vec<ImportedPerson>,
    /// Fields someone changed here since the last import, kept as they are:
    /// `{entity_type, entity_id, field, here, incoming}`.
    pub conflicts: Vec<Value>,
    pub nothing_new: bool,
}

/// Content tables that keep their ids on import.
const ROW_TABLES: &[&str] = &["project", "label", "task", "dependency", "comment", "baseline"];

struct Planned {
    projects: Vec<ImportedProject>,
    people: Vec<PlannedPerson>,
    /// A new bundle label -> the label here (or earlier in the bundle) with
    /// the same name in the same project.
    labels: HashMap<String, String>,
    /// New bundle dependencies between two tasks that already have one.
    deps_merged: HashSet<String>,
    holidays_merged: usize,
    /// What happens to each of the bundle's events, in the bundle's order.
    events: Vec<EventPlan>,
}

enum EventPlan {
    /// History of a label or dependency merged into one here: not copied.
    Merged,
    /// Already here. When its copy came with an import that was undone, the
    /// undone import and the project: this import brings that history back.
    Here(Option<(String, String)>),
    /// Copied.
    Copy,
}

struct PlannedPerson {
    source_user_id: String,
    name: String,
    deleted: bool,
    email: Option<String>,
    given_email: Option<String>,
    known: Option<Known>,
    /// A member here with the same email, or the member a confirmed match
    /// names when it is asked again: (id, name).
    matched: Option<(String, String)>,
    /// The match was confirmed, and this bundle brings comments or history
    /// the person wrote that are not here yet. The bundle's ids prove
    /// nothing, so they go to a new placeholder that waits for the member.
    reconfirm: bool,
    /// The member an earlier match of this person was confirmed as. What
    /// they took on stays theirs whatever later matches say.
    member: Option<String>,
    /// From the bundle's row, for a new placeholder.
    colour: Value,
    timezone: Value,
    deleted_at: Value,
    source_email: Option<String>,
    /// The source's server admin, who has no row in the bundle.
    admin: bool,
}

impl PlannedPerson {
    fn needs_email(&self) -> bool {
        self.known.is_none() && !self.deleted && self.email.is_none() && !self.admin
    }
}

/// The colour of the person standing for the source's server admin.
const ADMIN_COLOUR: &str = "#9AA0A6";

struct Known {
    mapping_id: String,
    status: String,
    placeholder_id: Option<String>,
    match_user_id: Option<String>,
}

fn local_instance(c: &Connection) -> Result<String> {
    c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))
        .optional()?
        .ok_or(Error::NotFound("workspace"))
}

fn exists(c: &Connection, table: &str, id: &str) -> Result<bool> {
    Ok(c.query_row(&format!("SELECT 1 FROM {table} WHERE id = ?1"), [id], |_| Ok(())).optional()?.is_some())
}

/// Was this row written by an earlier import from `source`?
fn imported_from(c: &Connection, entity_type: &str, id: &str, source: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT 1 FROM activity_event e JOIN import_batch b ON b.id = e.batch_id
         WHERE e.entity_type = ?1 AND e.entity_id = ?2 AND e.origin_event_id IS NULL AND e.action = 'imported'
           AND b.source_instance_id = ?3
         LIMIT 1",
        params![entity_type, id, source],
        |_| Ok(()),
    )
    .optional()?
    .is_some())
}

/// Is this project, or the project of this task or label, one an import
/// from `source` wrote? (Labels merged into one here, and tasks added here,
/// live in those projects too.)
fn of_these_projects(c: &Connection, table: &str, id: &str, source: &str) -> Result<bool> {
    let project: Option<String> = if table == "project" {
        Some(id.to_string())
    } else {
        c.query_row(&format!("SELECT project_id FROM {table} WHERE id = ?1"), [id], |r| r.get(0)).optional()?
    };
    match project {
        Some(p) => imported_from(c, "project", &p, source),
        None => Ok(false),
    }
}

/// A free key near `base`: WEB2, WEB3 ... within six characters.
fn free_key(base: &str, taken: &HashSet<String>) -> Option<String> {
    (2..=99).map(|n: u32| n.to_string()).find_map(|n| {
        let stem = &base[..base.len().min(6 - n.len())];
        let k = format!("{stem}{n}");
        (project::check_key(&k).is_ok() && !taken.contains(&k)).then_some(k)
    })
}

/// Everything the import decides before it writes. Reads only.
fn plan(c: &Connection, b: &Bundle, choices: &ImportChoices) -> Result<Planned> {
    if local_instance(c)? == b.source_instance_id {
        return Err(Error::Refused("These projects were exported from this workspace; they are already here.".into()));
    }
    let source = b.source_instance_id.as_str();

    // A row already here must have come from an earlier import of this
    // source; anything else is someone else's row, and is refused.
    let mut existing: HashSet<(&str, &str)> = HashSet::new();
    for t in ROW_TABLES {
        for r in b.rows(t) {
            if exists(c, t, &r.id)? {
                if !imported_from(c, t, &r.id, source)? {
                    return Err(match *t {
                        "project" => Error::Refused(format!(
                            "Project {} is already in this workspace, and not from an earlier import of these projects.",
                            r.text("key").unwrap_or_default()
                        )),
                        _ => refuse(format!("a {t} in it is already in this workspace under another origin")),
                    });
                }
                existing.insert((t, r.id.as_str()));
            }
        }
    }

    // Keys: a repeat keeps its key here; a new project keeps its own unless
    // it is taken (deleted projects still hold theirs), then gets WEB2.
    for k in choices.keys.keys() {
        if !b.projects.iter().any(|p| &p.id == k) {
            return Err(invalid("a chosen key names a project that is not in the bundle"));
        }
    }
    let mut taken: HashSet<String> = {
        let mut stmt = c.prepare("SELECT key FROM project")?;
        stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let mut projects = Vec::new();
    for p in &b.projects {
        let original_key = p.text("key").unwrap_or_default().to_string();
        let name = p.text("name").unwrap_or_default().to_string();
        let repeat = existing.contains(&("project", p.id.as_str()));
        let key = if repeat {
            c.query_row("SELECT key FROM project WHERE id = ?1", [&p.id], |r| r.get(0))?
        } else {
            String::new()
        };
        projects.push(ImportedProject { id: p.id.clone(), name, original_key, key, renamed: false, repeat });
    }
    for pp in projects.iter_mut().filter(|p| !p.repeat) {
        let key = match choices.keys.get(&pp.id) {
            Some(k) => {
                let k = k.trim().to_ascii_uppercase();
                project::check_key(&k)?;
                if taken.contains(&k) {
                    return Err(Error::Conflict(format!("The key {k} is already used by another project")));
                }
                k
            }
            None if !taken.contains(&pp.original_key) => pp.original_key.clone(),
            None => free_key(&pp.original_key, &taken).ok_or_else(|| {
                Error::Conflict(format!(
                    "Choose a key for {}: {} and the keys near it are taken",
                    pp.name, pp.original_key
                ))
            })?,
        };
        taken.insert(key.clone());
        pp.renamed = key != pp.original_key;
        pp.key = key;
    }

    // Labels merge by name within their project: a new label takes the
    // place of a live one with the same name, here or earlier in the bundle.
    let mut labels = HashMap::new();
    for p in &projects {
        let mut names: HashMap<String, String> = HashMap::new();
        if p.repeat {
            let mut stmt = c.prepare("SELECT id, name FROM label WHERE project_id = ?1 AND deleted_at IS NULL")?;
            for row in stmt.query_map([&p.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                let (id, name) = row?;
                names.insert(name.trim().to_lowercase(), id);
            }
        }
        for l in b.labels.iter().filter(|l| l.text("project_id") == Some(p.id.as_str())) {
            let live = l.fields.get("deleted_at").is_none_or(Value::is_null);
            if existing.contains(&("label", l.id.as_str())) || !live {
                continue;
            }
            let key = l.text("name").unwrap_or_default().trim().to_lowercase();
            match names.get(&key) {
                Some(other) if other != &l.id => {
                    labels.insert(l.id.clone(), other.clone());
                }
                _ => {
                    names.insert(key, l.id.clone());
                }
            }
        }
    }
    // A new dependency between two tasks that already have one merges.
    let mut deps_merged = HashSet::new();
    for d in &b.dependencies {
        if existing.contains(&("dependency", d.id.as_str())) {
            continue;
        }
        let other: Option<String> = c
            .query_row(
                "SELECT id FROM dependency WHERE predecessor_id = ?1 AND successor_id = ?2",
                [d.text("predecessor_id").unwrap_or_default(), d.text("successor_id").unwrap_or_default()],
                |r| r.get(0),
            )
            .optional()?;
        if other.is_some_and(|o| o != d.id) {
            deps_merged.insert(d.id.clone());
        }
    }
    let mut holidays_merged = 0;
    let mut seen = HashSet::new();
    for h in &b.holidays {
        let (date, name) = (h.text("date").unwrap_or_default(), h.text("name").unwrap_or_default());
        if !seen.insert((date.to_string(), name.trim().to_lowercase())) || find_holiday(c, date, name)?.is_some() {
            holidays_merged += 1;
        }
    }

    // History: merged, already here (perhaps from an import that was
    // undone), or copied.
    let mut events = Vec::with_capacity(b.events.len());
    let mut live: HashMap<(String, String), bool> = HashMap::new();
    for e in &b.events {
        let merged = match e.entity_type.as_str() {
            "label" => labels.contains_key(&e.entity_id),
            "dependency" => deps_merged.contains(&e.entity_id),
            _ => false,
        };
        if merged {
            events.push(EventPlan::Merged);
            continue;
        }
        let found: Option<(Option<String>, Option<String>)> = c
            .query_row(
                "SELECT import_batch_id, project_id FROM activity_event WHERE id = ?1
                 UNION ALL SELECT import_batch_id, project_id FROM activity_event WHERE origin_event_id = ?1 LIMIT 1",
                [&e.origin_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        events.push(match found {
            None => EventPlan::Copy,
            Some((Some(batch), Some(project))) => {
                let key = (batch, project);
                let is_live = match live.get(&key) {
                    Some(v) => *v,
                    None => {
                        let v = import_live(c, &key.0, &key.1)?;
                        live.insert(key.clone(), v);
                        v
                    }
                };
                EventPlan::Here((!is_live).then_some(key))
            }
            Some(_) => EventPlan::Here(None),
        });
    }

    // People.
    for k in choices.emails.keys() {
        if !b.people.iter().any(|p| &p.id == k) {
            return Err(invalid("an email was given for someone who is not in the bundle"));
        }
    }
    // Who wrote the history this import copies.
    let authors: HashSet<&str> = b
        .events
        .iter()
        .zip(&events)
        .filter(|(_, plan)| matches!(plan, EventPlan::Copy))
        .filter_map(|(e, _)| e.actor_id.as_deref())
        .collect();
    let mut people = Vec::new();
    for p in &b.people {
        let known = known_person(c, source, &p.id)?;
        let given_email = choices.emails.get(&p.id).map(|e| e.trim().to_string()).filter(|e| !e.is_empty());
        if let Some(g) = &given_email
            && !ok_email(g)
        {
            return Err(invalid(format!("{g} is not an email address")));
        }
        let email = given_email.clone().or_else(|| p.text("email").map(str::to_string));
        let deleted = !p.fields.get("deleted_at").is_none_or(Value::is_null);
        // Only someone who can answer is matched: a member who signs in, or
        // the owner (on a desktop the owner has no sign-in; the launch secret
        // stands for them). Placeholders from earlier imports never match.
        let mut matched = match (&known, deleted, &email) {
            (None, false, Some(e)) => c
                .query_row(
                    "SELECT id, name FROM user
                     WHERE lower(email) = lower(?1) AND deleted_at IS NULL AND disabled = 0
                       AND (can_sign_in = 1 OR role = 'owner')
                       AND id NOT IN (SELECT placeholder_id FROM import_person WHERE placeholder_id IS NOT NULL)
                     ORDER BY created_at LIMIT 1",
                    [e],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?,
            _ => None,
        };
        // A confirmed match covers what the member has seen. New words or
        // history in their name wait for them again.
        let mut reconfirm = false;
        if let Some(Known { status, match_user_id: Some(m), .. }) = &known
            && status == "confirmed"
            && (authors.contains(p.id.as_str()) || comments_as(c, b, &p.id)?)
        {
            reconfirm = true;
            matched = c
                .query_row(
                    "SELECT id, name FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0",
                    [m],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
        }
        let member = confirmed_member(c, source, &p.id)?;
        people.push(PlannedPerson {
            source_user_id: p.id.clone(),
            name: p.text("name").unwrap_or_default().to_string(),
            deleted,
            email,
            given_email,
            known,
            matched,
            reconfirm,
            member,
            colour: p.fields.get("colour").cloned().unwrap_or(Value::Null),
            timezone: p.fields.get("timezone").cloned().unwrap_or(Value::Null),
            deleted_at: p.fields.get("deleted_at").cloned().unwrap_or(Value::Null),
            source_email: p.text("email").map(str::to_string),
            admin: false,
        });
    }
    // The source's server admin is nobody here: they become a person
    // without sign-in like everyone else, never this workspace's admin.
    if authors.contains(SERVER_ADMIN) {
        let name: String = format!("Server admin of {}", b.source_workspace_name.trim()).chars().take(200).collect();
        people.push(PlannedPerson {
            source_user_id: SERVER_ADMIN.to_string(),
            name,
            deleted: false,
            email: None,
            given_email: None,
            known: known_person(c, source, SERVER_ADMIN)?,
            matched: None,
            reconfirm: false,
            member: None,
            colour: Value::String(ADMIN_COLOUR.into()),
            timezone: Value::Null,
            deleted_at: Value::Null,
            source_email: None,
            admin: true,
        });
    }
    Ok(Planned { projects, people, labels, deps_merged, holidays_merged, events })
}

/// The newest mapping for a person of `source`.
fn known_person(c: &Connection, source: &str, source_user_id: &str) -> Result<Option<Known>> {
    Ok(c.query_row(
        "SELECT id, status, placeholder_id, match_user_id FROM import_person
         WHERE source_instance_id = ?1 AND source_user_id = ?2
         ORDER BY created_at DESC, rowid DESC LIMIT 1",
        [source, source_user_id],
        |r| Ok(Known { mapping_id: r.get(0)?, status: r.get(1)?, placeholder_id: r.get(2)?, match_user_id: r.get(3)? }),
    )
    .optional()?)
}

/// The member the newest confirmed match for a person of `source` names.
fn confirmed_member(c: &Connection, source: &str, source_user_id: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT match_user_id FROM import_person
         WHERE source_instance_id = ?1 AND source_user_id = ?2 AND status = 'confirmed' AND match_user_id IS NOT NULL
         ORDER BY created_at DESC, rowid DESC LIMIT 1",
        [source, source_user_id],
        |r| r.get(0),
    )
    .optional()?)
}

/// Does the bundle bring a comment by this person that is new here, or
/// whose text or task changed? (With history copied in their name, these are what
/// a bundle says they wrote.)
fn comments_as(c: &Connection, b: &Bundle, person: &str) -> Result<bool> {
    for cm in b.comments.iter().filter(|cm| cm.text("author_id") == Some(person)) {
        let here: Option<(String, String)> = c
            .query_row("SELECT body, task_id FROM comment WHERE id = ?1", [&cm.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let same = here.is_some_and(|(body, task)| {
            Some(body.as_str()) == cm.text("body") && Some(task.as_str()) == cm.text("task_id")
        });
        if !same {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Is the import an imported event came with still here: not undone, or its
/// history in `project_id` brought back by a later import that is not undone?
pub(crate) fn import_live(c: &Connection, import_batch_id: &str, project_id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM import_batch WHERE id = ?1 AND undone_at IS NULL)
             OR EXISTS (SELECT 1 FROM import_restore r JOIN import_batch b ON b.id = r.import_batch_id
                        WHERE r.undone_batch_id = ?1 AND r.project_id = ?2 AND b.undone_at IS NULL)",
        [import_batch_id, project_id],
        |r| r.get(0),
    )?)
}

/// A live holiday with this name on this date.
fn find_holiday(c: &Connection, date: &str, name: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT id FROM holiday WHERE deleted_at IS NULL AND date = ?1 AND lower(trim(name)) = lower(trim(?2))
         ORDER BY created_at LIMIT 1",
        [date, name],
        |r| r.get(0),
    )
    .optional()?)
}

/// What importing `b` would do, for the preview screen. Reads only; any
/// refusal the import would give, the preview gives too.
pub fn preview(c: &Connection, b: &Bundle, choices: &ImportChoices) -> Result<Preview> {
    let planned = plan(c, b, choices)?;
    let m = &b.manifest;
    Ok(Preview {
        source_workspace: b.source_workspace_name.clone(),
        source_mode: m.source.mode.clone(),
        exported_at: m.created_at.clone(),
        exported_by: m.exported_by.clone(),
        people_without_email: planned
            .people
            .iter()
            .filter(|p| p.needs_email())
            .map(|p| PersonRef { source_user_id: p.source_user_id.clone(), name: p.name.clone() })
            .collect(),
        email_matches: planned
            .people
            .iter()
            .filter_map(|p| {
                let (id, name) = p.matched.clone()?;
                Some(EmailMatch {
                    source_user_id: p.source_user_id.clone(),
                    name: p.name.clone(),
                    email: p.email.clone().unwrap_or_default(),
                    member_id: id,
                    member_name: name,
                })
            })
            .collect(),
        people_known: planned.people.iter().filter(|p| p.known.is_some()).count(),
        holidays_merged: planned.holidays_merged,
        holidays_new: b.holidays.len() - planned.holidays_merged,
        labels_merged: planned.labels.len(),
        events: b.events.len(),
        events_dropped: b.dropped_events,
        projects: planned.projects,
    })
}

fn dedupe(v: Value) -> Value {
    match v {
        Value::Array(a) => {
            let mut out: Vec<Value> = Vec::new();
            for x in a {
                if !out.contains(&x) {
                    out.push(x);
                }
            }
            Value::Array(out)
        }
        other => other,
    }
}

fn map_ids(v: &Value, map: &HashMap<String, String>) -> Value {
    match v {
        Value::String(s) => Value::String(map.get(s).cloned().unwrap_or_else(|| s.clone())),
        Value::Array(a) => dedupe(Value::Array(a.iter().map(|x| map_ids(x, map)).collect())),
        other => other.clone(),
    }
}

/// People and merged labels, as they are here.
struct Maps {
    persons: HashMap<String, String>,
    labels: HashMap<String, String>,
    /// The placeholder a person is here now -> the member an earlier match
    /// of theirs was confirmed as (when a later match was asked again, or
    /// declined). A row here that names the member and an incoming one that
    /// names the placeholder say the same.
    members: HashMap<String, String>,
}

impl Maps {
    /// Do two values of a person field name the same people, counting a
    /// placeholder as the member an earlier match confirmed?
    fn same_people(&self, a: &Value, b: &Value) -> bool {
        a == b || (!self.members.is_empty() && map_ids(a, &self.members) == map_ids(b, &self.members))
    }

    fn value(&self, entity_type: &str, field: &str, v: &Value) -> Value {
        if PERSON_FIELDS.contains(&(entity_type, field)) {
            map_ids(v, &self.persons)
        } else if (entity_type, field) == ("task", "labels") {
            map_ids(v, &self.labels)
        } else {
            v.clone()
        }
    }

    fn row(&self, entity_type: &str, fields: &Map<String, Value>) -> Map<String, Value> {
        fields.iter().map(|(k, v)| (k.clone(), self.value(entity_type, k, v))).collect()
    }
}

/// Imports a checked bundle into this workspace, as one batch. Run it as
/// the person importing:
/// `svc.command(&actor, op, |w| import(w, &bundle, &choices))`.
pub fn import(w: &mut W<'_>, b: &Bundle, choices: &ImportChoices) -> Result<ImportReport> {
    require_workspace(w)?;
    let planned = plan(w.tx, b, choices)?;
    let missing: Vec<&str> = planned.people.iter().filter(|p| p.needs_email()).map(|p| p.name.as_str()).collect();
    if !missing.is_empty() && !choices.confirm_placeholders {
        return Err(invalid(format!(
            "Give an email for {}, or confirm leaving them as people without sign-in",
            missing.join(", ")
        )));
    }
    let mut r = ImportReport {
        projects: planned.projects.clone(),
        events_dropped: b.dropped_events,
        labels_merged: planned.labels.len(),
        dependencies_merged: planned.deps_merged.len(),
        ..ImportReport::default()
    };

    // 1. People.
    let mut persons = HashMap::new();
    let mut members = HashMap::new();
    for p in &planned.people {
        let here = place_person(w, b, p, &mut r)?;
        if let Some(m) = &p.member
            && m != &here
        {
            members.insert(here.clone(), m.clone());
        }
        persons.insert(p.source_user_id.clone(), here);
    }
    let maps = Maps { persons, labels: planned.labels.clone(), members };

    // 2. History.
    let restores = copy_history(w, b, &planned, &maps, &mut r)?;

    // 3. Holidays: merged by name and date, else new here.
    for h in &b.holidays {
        let (date, name) = (h.text("date").unwrap_or_default(), h.text("name").unwrap_or_default());
        if !h.fields.get("deleted_at").is_none_or(Value::is_null) || find_holiday(w.tx, date, name)?.is_some() {
            r.holidays_merged += 1;
            continue;
        }
        let row: Map<String, Value> = json!({"date": date, "name": name.trim()}).as_object().cloned().expect("object");
        let (id, at) = (clock::new_id(), w.at.clone());
        insert_row(w, "holiday", fields::HOLIDAY, &id, &at, &row, None)?;
        *r.created.entry("holiday".into()).or_default() += 1;
    }

    // 4. Rows, parents first.
    let mut last_project: Option<String> = w.tx.query_row("SELECT max(sort_key) FROM project", [], |row| row.get(0))?;
    for (p, pp) in b.projects.iter().zip(&planned.projects) {
        let mut f = maps.row("project", &p.fields);
        if !pp.repeat {
            f.insert("key".into(), Value::String(pp.key.clone()));
            let k = sortkey::between(last_project.as_deref(), None);
            f.insert("sort_key".into(), Value::String(k.clone()));
            last_project = Some(k);
        }
        upsert(w, "project", fields::PROJECT, p, f, &["key", "sort_key"], &maps, &mut r)?;
    }
    for l in b.labels.iter().filter(|l| !planned.labels.contains_key(&l.id)) {
        upsert(w, "label", fields::LABEL, l, maps.row("label", &l.fields), &[], &maps, &mut r)?;
    }
    // Parents before subtasks. The bundle has no cycles (bundle::validate).
    let parent: HashMap<&str, &str> =
        b.tasks.iter().filter_map(|t| Some((t.id.as_str(), t.text("parent_id")?))).collect();
    let depth = |t: &Row| {
        let mut n = 0;
        let mut cur = parent.get(t.id.as_str()).copied();
        while let Some(p) = cur {
            n += 1;
            cur = parent.get(p).copied();
        }
        n
    };
    let mut tasks: Vec<(usize, &Row)> = b.tasks.iter().map(|t| (depth(t), t)).collect();
    tasks.sort_by_key(|(d, _)| *d);
    for (_, t) in tasks {
        upsert(w, "task", fields::TASK, t, maps.row("task", &t.fields), &["number"], &maps, &mut r)?;
    }
    for d in b.dependencies.iter().filter(|d| !planned.deps_merged.contains(&d.id)) {
        upsert(w, "dependency", fields::DEPENDENCY, d, maps.row("dependency", &d.fields), &[], &maps, &mut r)?;
    }
    for cm in &b.comments {
        upsert(w, "comment", fields::COMMENT, cm, maps.row("comment", &cm.fields), &[], &maps, &mut r)?;
    }
    for bl in &b.baselines {
        upsert(w, "baseline", fields::BASELINE, bl, maps.row("baseline", &bl.fields), &[], &maps, &mut r)?;
    }

    // 5. Each project's task counter stays ahead of its tasks (bookkeeping,
    // not logged). Written only when it must move.
    for p in &b.projects {
        w.tx.execute(
            "UPDATE project SET next_task_number = max(?2, (SELECT coalesce(max(number), 0) + 1 FROM task WHERE project_id = ?1))
             WHERE id = ?1
               AND next_task_number < max(?2, (SELECT coalesce(max(number), 0) + 1 FROM task WHERE project_id = ?1))",
            params![p.id, p.next_task_number.unwrap_or(1)],
        )?;
    }

    // 6. The record. A bundle with nothing new leaves nothing behind; one
    // that only brings back an undone import's history is recorded, so that
    // history is this import's.
    if w.events.is_empty() && restores.is_empty() {
        r.nothing_new = true;
        return Ok(r);
    }
    r.import_batch_id = Some(w.batch_id.clone());
    w.tx.execute(
        "INSERT INTO import_batch (id, workspace_id, source_instance_id, source_workspace_name, source_mode, exported_at,
                                   imported_by, imported_at, report)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            w.batch_id,
            w.workspace_id,
            b.source_instance_id,
            b.source_workspace_name,
            b.manifest.source.mode,
            b.manifest.created_at,
            w.actor_id,
            w.at,
            serde_json::to_string(&r)?
        ],
    )?;
    // History of an undone import that this one brought back is this one's.
    for (undone, project) in &restores {
        w.tx.execute(
            "INSERT OR IGNORE INTO import_restore (undone_batch_id, project_id, import_batch_id) VALUES (?1, ?2, ?3)",
            params![undone, project, w.batch_id],
        )?;
    }
    Ok(r)
}

/// The person `p` is here: the member they were confirmed as, their
/// placeholder from an earlier import (restored if an undo removed it), or
/// a new placeholder. A confirmed match asked again gets a new placeholder
/// and a new mapping that waits for the member; the earlier one stays
/// confirmed, so what the member already took on stays theirs.
fn place_person(w: &mut W<'_>, b: &Bundle, p: &PlannedPerson, r: &mut ImportReport) -> Result<String> {
    let report = |status: &str, user_id: &str, mapping_id: &str, matched: Option<String>| ImportedPerson {
        source_user_id: p.source_user_id.clone(),
        name: p.name.clone(),
        user_id: user_id.to_string(),
        status: status.to_string(),
        mapping_id: mapping_id.to_string(),
        match_user_id: matched,
    };
    if let Some(k) = &p.known
        && !p.reconfirm
    {
        if k.status == "confirmed"
            && let Some(m) = &k.match_user_id
        {
            r.people.push(report("confirmed", m, &k.mapping_id, Some(m.clone())));
            return Ok(m.clone());
        }
        let pid = k.placeholder_id.clone().ok_or(Error::NotFound("person"))?;
        let old = fields::read(w.tx, "user", fields::USER, &pid)?.ok_or(Error::NotFound("person"))?;
        if !old["deleted_at"].is_null() && !p.deleted {
            let changes = vec![Change { field: "deleted_at".into(), old: old["deleted_at"].clone(), new: Value::Null }];
            fields::apply(w.tx, "user", fields::USER, &pid, &changes, &w.at)?;
            w.event("user", &pid, None, "imported", &changes)?;
            *r.updated.entry("user".into()).or_default() += 1;
        }
        r.people.push(report(&k.status, &pid, &k.mapping_id, k.match_user_id.clone()));
        return Ok(pid);
    }
    // A new person without sign-in. When their email matches a member, the
    // placeholder holds no email until the member answers.
    let id = clock::new_id();
    let mut user = Map::new();
    user.insert("name".into(), Value::String(p.name.trim().to_string()));
    user.insert("colour".into(), p.colour.clone());
    for (k, v) in [("timezone", &p.timezone), ("deleted_at", &p.deleted_at)] {
        if !v.is_null() {
            user.insert(k.into(), v.clone());
        }
    }
    if p.matched.is_none()
        && let Some(e) = &p.email
    {
        user.insert("email".into(), Value::String(e.clone()));
    }
    let access: Map<String, Value> =
        json!({"role": "member", "can_sign_in": false, "disabled": false}).as_object().cloned().expect("object");
    let mut all = user.clone();
    all.extend(access.clone());
    let at = w.at.clone();
    insert_row(w, "user", &fields::logged_columns("user"), &id, &at, &all, Some(fields::USER))?;
    w.event("user_access", &id, None, "updated", &fields::created(fields::USER_ACCESS, &access))?;
    *r.created.entry("user".into()).or_default() += 1;
    let status = if p.matched.is_some() { "pending" } else { "placeholder" };
    let mapping_id = clock::new_id();
    let matched = p.matched.as_ref().map(|m| m.0.clone());
    w.tx.execute(
        "INSERT INTO import_person (id, workspace_id, source_instance_id, source_user_id, source_name, source_email,
                                    given_email, placeholder_id, match_user_id, status, first_import_batch_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            mapping_id,
            w.workspace_id,
            b.source_instance_id,
            p.source_user_id,
            p.name,
            p.source_email,
            p.given_email,
            id,
            matched,
            status,
            w.batch_id,
            w.at
        ],
    )?;
    r.people.push(report(status, &id, &mapping_id, matched));
    Ok(id)
}

/// Copies the bundle's events, skipping those already here and those of
/// merged labels and dependencies. Answers the undone imports (by project)
/// whose history this import brings back.
fn copy_history(
    w: &mut W<'_>,
    b: &Bundle,
    planned: &Planned,
    maps: &Maps,
    r: &mut ImportReport,
) -> Result<HashSet<(String, String)>> {
    let mut batches: HashMap<&str, String> = HashMap::new();
    let mut restores = HashSet::new();
    for (e, plan) in b.events.iter().zip(&planned.events) {
        match plan {
            EventPlan::Merged => {
                r.events_merged += 1;
                continue;
            }
            EventPlan::Here(restore) => {
                r.events_already_here += 1;
                restores.extend(restore.clone());
                continue;
            }
            EventPlan::Copy => {}
        }
        // Every author is in the bundle's people or is its server admin
        // (bundle::validate), and each has a person here now.
        let actor = e.actor_id.as_ref().and_then(|a| maps.persons.get(a).cloned());
        let changes: Vec<Change> = e
            .changes
            .iter()
            .map(|c| Change {
                field: c.field.clone(),
                old: maps.value(&e.entity_type, &c.field, &c.old),
                new: maps.value(&e.entity_type, &c.field, &c.new),
            })
            .collect();
        // Each of the source's batches stays a batch here, under a new id.
        let batch = e.batch_id.as_deref().map(|x| batches.entry(x).or_insert_with(clock::new_id).clone());
        insert_copied(w, e, actor.as_deref(), &changes, batch.as_deref())?;
        r.events_imported += 1;
    }
    Ok(restores)
}

/// Appends one copied event. The rules `W::event` asserts are checked here
/// as refusals, so no bundle can stop the process.
fn insert_copied(
    w: &mut W<'_>,
    e: &BundleEvent,
    actor: Option<&str>,
    changes: &[Change],
    batch: Option<&str>,
) -> Result<()> {
    if !ENTITY_TYPES.contains(&e.entity_type.as_str()) || !ACTIONS.contains(&e.action.as_str()) {
        return Err(refuse(format!("event {} has an unknown type or action", e.origin_id)));
    }
    if changes.iter().any(|c| fields::ACCESS_FIELDS.contains(&c.field.as_str())) {
        return Err(refuse(format!("event {} names an access field", e.origin_id)));
    }
    w.tx.execute(
        "INSERT INTO activity_event
           (id, workspace_id, project_id, at, actor_id, via, agent, entity_type, entity_id, action, changes, batch_id,
            imported_at, import_batch_id, origin_event_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            clock::new_id(),
            w.workspace_id,
            e.project_id,
            e.at,
            actor,
            e.via,
            e.agent,
            e.entity_type,
            e.entity_id,
            e.action,
            serde_json::to_string(changes)?,
            batch,
            w.at,
            w.batch_id,
            e.origin_id
        ],
    )?;
    let seq = w.tx.last_insert_rowid();
    w.events.push(seq);
    Ok(())
}

fn columns(entity_type: &str) -> &'static [Col] {
    match entity_type {
        "project" => fields::PROJECT,
        "label" => fields::LABEL,
        "task" => fields::TASK,
        "dependency" => fields::DEPENDENCY,
        "comment" => fields::COMMENT,
        "baseline" => fields::BASELINE,
        "holiday" => fields::HOLIDAY,
        "user" => fields::USER,
        _ => &[],
    }
}

/// The project an event about this row is filed under.
fn event_project(table: &str, id: &str, row: &Map<String, Value>) -> Option<String> {
    match table {
        "project" => Some(id.to_string()),
        "user" | "holiday" => None,
        _ => row.get("project_id").and_then(Value::as_str).map(str::to_string),
    }
}

/// Inserts a new row and its `imported` event. `described` is the column
/// list the event describes, when it differs from `cols` (people, whose
/// access fields have their own event).
fn insert_row(
    w: &mut W<'_>,
    table: &str,
    cols: &[Col],
    id: &str,
    created_at: &str,
    row: &Map<String, Value>,
    described: Option<&[Col]>,
) -> Result<()> {
    insert_row_with(w, table, cols, id, created_at, row, described, None)
}

#[allow(clippy::too_many_arguments)]
fn insert_row_with(
    w: &mut W<'_>,
    table: &str,
    cols: &[Col],
    id: &str,
    created_at: &str,
    row: &Map<String, Value>,
    described: Option<&[Col]>,
    next_task_number: Option<i64>,
) -> Result<()> {
    let row: Map<String, Value> =
        row.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut book = vec![("id", id.to_string().into()), ("created_at", created_at.to_string().into())];
    if table != "workspace" {
        book.push(("workspace_id", w.workspace_id.clone().into()));
    }
    book.push(("updated_at", w.at.clone().into()));
    if let Some(n) = next_task_number {
        book.push(("next_task_number", n.into()));
    }
    fields::insert(w.tx, table, cols, &row, &book)?;
    let project_id = event_project(table, id, &row);
    w.event(table, id, project_id.as_deref(), "imported", &fields::created(described.unwrap_or(cols), &row))?;
    Ok(())
}

/// The changes made here to this row after `after_seq`, by anything but an
/// import, an undo of one, or a member confirming an import's match (which
/// only swaps the placeholder for them): (seq, fields).
fn local_changes(c: &Connection, entity_type: &str, id: &str, after_seq: i64) -> Result<Vec<(i64, Vec<String>)>> {
    let mut stmt = c.prepare(
        "SELECT seq, changes FROM activity_event
         WHERE entity_type = ?1 AND entity_id = ?2 AND seq > ?3 AND import_batch_id IS NULL
           AND (batch_id IS NULL OR (batch_id NOT IN (SELECT id FROM import_batch)
                AND batch_id NOT IN (SELECT undo_batch_id FROM import_batch WHERE undo_batch_id IS NOT NULL)
                AND batch_id NOT IN (SELECT decided_batch_id FROM import_person WHERE decided_batch_id IS NOT NULL)))
         ORDER BY seq",
    )?;
    let mut out = Vec::new();
    for row in
        stmt.query_map(params![entity_type, id, after_seq], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
    {
        let (seq, changes) = row?;
        let changes: Vec<Change> = serde_json::from_str(&changes).unwrap_or_default();
        out.push((seq, changes.into_iter().map(|c| c.field).collect()));
    }
    Ok(out)
}

/// The fields changed here, on this row, after `after_seq` (see
/// [`local_changes`]).
fn changed_here(c: &Connection, entity_type: &str, id: &str, after_seq: i64) -> Result<HashSet<String>> {
    Ok(local_changes(c, entity_type, id, after_seq)?.into_iter().flat_map(|(_, f)| f).collect())
}

/// The fields of this row someone changed here since an import last wrote
/// that field (since the start, for a field no import wrote). Field by
/// field: a later import that writes other fields of the row does not make
/// an edit here count as seen.
fn changed_since_import(c: &Connection, entity_type: &str, id: &str) -> Result<HashSet<String>> {
    let mut written: HashMap<String, i64> = HashMap::new();
    let mut stmt = c.prepare(
        "SELECT seq, changes FROM activity_event
         WHERE entity_type = ?1 AND entity_id = ?2 AND origin_event_id IS NULL AND action = 'imported'
           AND batch_id IN (SELECT id FROM import_batch)",
    )?;
    for row in stmt.query_map([entity_type, id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (seq, changes) = row?;
        for ch in serde_json::from_str::<Vec<Change>>(&changes).unwrap_or_default() {
            let at = written.entry(ch.field).or_default();
            *at = (*at).max(seq);
        }
    }
    let mut out = HashSet::new();
    for (seq, fields) in local_changes(c, entity_type, id, 0)? {
        for f in fields {
            if seq > written.get(&f).copied().unwrap_or(0) {
                out.insert(f);
            }
        }
    }
    Ok(out)
}

fn next_number(w: &W<'_>, project_id: &str) -> Result<i64> {
    loop {
        let n: i64 = w.tx.query_row(
            "UPDATE project SET next_task_number = next_task_number + 1 WHERE id = ?1 RETURNING next_task_number - 1",
            [project_id],
            |r| r.get(0),
        )?;
        let used = w
            .tx
            .query_row("SELECT 1 FROM task WHERE project_id = ?1 AND number = ?2", params![project_id, n], |_| Ok(()))
            .optional()?;
        if used.is_none() {
            return Ok(n);
        }
    }
}

/// Why `parent` cannot be the parent of task `id` in `project_id` here, if
/// it cannot: it must be a task here, in the same project, and not `id`
/// itself or one of its subtasks.
fn bad_parent(c: &Connection, id: &str, parent: &str, project_id: &Value) -> Result<Option<&'static str>> {
    let found: Option<String> =
        c.query_row("SELECT project_id FROM task WHERE id = ?1", [parent], |r| r.get(0)).optional()?;
    match found {
        None => return Ok(Some("its parent is not here")),
        Some(p) if project_id.as_str() != Some(p.as_str()) => return Ok(Some("its parent is in another project here")),
        Some(_) => {}
    }
    let mut cur = Some(parent.to_string());
    let mut steps = 0;
    while let Some(p) = cur {
        if p == id {
            return Ok(Some("it would become a subtask of its own subtask"));
        }
        steps += 1;
        if steps > 10_000 {
            return Ok(Some("its subtasks are nested too deeply"));
        }
        cur = c.query_row("SELECT parent_id FROM task WHERE id = ?1", [&p], |r| r.get(0)).optional()?.flatten();
    }
    Ok(None)
}

fn conflict(
    r: &mut ImportReport,
    table: &str,
    id: &str,
    field: &str,
    here: &Value,
    incoming: &Value,
    reason: Option<&str>,
) {
    let mut c = json!({"entity_type": table, "entity_id": id, "field": field, "here": here, "incoming": incoming});
    if let Some(reason) = reason {
        c["reason"] = Value::String(reason.into());
    }
    r.conflicts.push(c);
}

/// A task's project, parent and labels go together, and the tree has no
/// cycles. When the field-by-field merge would break that (an edit here
/// kept one of them, or the incoming parent does not fit here), the task
/// keeps all three as they are here, and the import says why.
fn settle_task(
    c: &Connection,
    id: &str,
    here: &Map<String, Value>,
    incoming: &Map<String, Value>,
    merged: &mut Map<String, Value>,
    r: &mut ImportReport,
) -> Result<()> {
    const PLACE: [&str; 3] = ["project_id", "parent_id", "labels"];
    let null = Value::Null;
    let took = |m: &Map<String, Value>, f: &str| m[f] != here[f];
    let kept = |m: &Map<String, Value>, f: &str| m[f] == here[f] && incoming.get(f).unwrap_or(&null) != &here[f];
    let reason = if took(merged, "project_id") && (kept(merged, "parent_id") || kept(merged, "labels")) {
        Some("its parent or labels were changed here, so it stays in its project here")
    } else if kept(merged, "project_id") && (took(merged, "parent_id") || took(merged, "labels")) {
        Some("it was moved here, so its parent and labels stay as they are here")
    } else if let Some(parent) = merged["parent_id"].as_str()
        && (took(merged, "parent_id") || took(merged, "project_id"))
    {
        bad_parent(c, id, parent, &merged["project_id"])?
    } else {
        None
    };
    if let Some(reason) = reason {
        for f in PLACE {
            if merged[f] != here[f] {
                conflict(r, "task", id, f, &here[f], &merged[f], Some(reason));
                merged.insert(f.to_string(), here[f].clone());
            }
        }
    }
    Ok(())
}

/// Writes one bundle row: new rows are inserted; a row already here (a
/// repeat import) takes each incoming field that nobody changed here since
/// an import last wrote it, and keeps the others, reporting them as
/// conflicts.
#[allow(clippy::too_many_arguments)]
fn upsert(
    w: &mut W<'_>,
    table: &'static str,
    cols: &[Col],
    src: &Row,
    mut incoming: Map<String, Value>,
    keep_here: &[&str],
    maps: &Maps,
    r: &mut ImportReport,
) -> Result<()> {
    let Some(here) = fields::read(w.tx, table, cols, &src.id)? else {
        if table == "task" {
            let pid = incoming["project_id"].as_str().unwrap_or_default().to_string();
            if let Some(parent) = incoming.get("parent_id").and_then(Value::as_str).map(str::to_string)
                && let Some(reason) = bad_parent(w.tx, &src.id, &parent, &incoming["project_id"])?
            {
                // Its parent was moved elsewhere here: it starts at the top.
                conflict(r, table, &src.id, "parent_id", &Value::Null, &Value::String(parent), Some(reason));
                incoming.insert("parent_id".into(), Value::Null);
            }
            let n = incoming["number"].as_i64().unwrap_or(0);
            let used =
                w.tx.query_row("SELECT 1 FROM task WHERE project_id = ?1 AND number = ?2", params![pid, n], |_| Ok(()))
                    .optional()?;
            if used.is_some() {
                incoming.insert("number".into(), Value::from(next_number(w, &pid)?));
            }
        }
        let next = if table == "project" { src.next_task_number } else { None };
        insert_row_with(w, table, cols, &src.id, &src.created_at, &incoming, None, next)?;
        *r.created.entry(table.into()).or_default() += 1;
        return Ok(());
    };
    let changed = changed_since_import(w.tx, table, &src.id)?;
    let mut merged = here.clone();
    // A comment's author is settled last: see below.
    let author_last = table == "comment";
    for col in cols.iter().filter(|c| !(author_last && c.name == "author_id")) {
        merge_field(table, &src.id, col.name, &here, &incoming, &mut merged, keep_here, &changed, maps, false, r);
    }
    if author_last {
        // New words in a comment are not the member's until they confirm:
        // when its text (or the task it is on) changes, its author is taken
        // as it comes.
        let strict = merged["body"] != here["body"] || merged["task_id"] != here["task_id"];
        merge_field(table, &src.id, "author_id", &here, &incoming, &mut merged, keep_here, &changed, maps, strict, r);
    }
    if table == "task" {
        settle_task(w.tx, &src.id, &here, &incoming, &mut merged, r)?;
    }
    // A task that changed project takes the next key there.
    if table == "task" && merged["project_id"] != here["project_id"] {
        let pid = merged["project_id"].as_str().unwrap_or_default().to_string();
        merged.insert("number".into(), Value::from(next_number(w, &pid)?));
    }
    let changes = fields::diff(cols, &here, &merged);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, table, cols, &src.id, &changes, &w.at)?;
    let project_id = event_project(table, &src.id, &merged);
    w.event(table, &src.id, project_id.as_deref(), "imported", &changes)?;
    *r.updated.entry(table.into()).or_default() += 1;
    Ok(())
}

/// One field of a repeat import: the incoming value, unless it says the
/// same (a placeholder stands for the member an earlier match confirmed,
/// unless `strict`),
/// or the field was changed here (kept, and reported).
#[allow(clippy::too_many_arguments)]
fn merge_field(
    table: &str,
    id: &str,
    field: &str,
    here: &Map<String, Value>,
    incoming: &Map<String, Value>,
    merged: &mut Map<String, Value>,
    keep_here: &[&str],
    changed: &HashSet<String>,
    maps: &Maps,
    strict: bool,
    r: &mut ImportReport,
) {
    if keep_here.contains(&field) {
        return;
    }
    let inc = incoming.get(field).cloned().unwrap_or(Value::Null);
    if inc == here[field]
        || (!strict && PERSON_FIELDS.contains(&(table, field)) && maps.same_people(&inc, &here[field]))
    {
        return;
    }
    if changed.contains(field) {
        conflict(r, table, id, field, &here[field], &inc, None);
    } else {
        merged.insert(field.to_string(), inc);
    }
}

/// What undoing an import did, or why it waits.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UndoOutcome {
    /// True when the undo was written.
    pub undone: bool,
    /// Changes made here since the import, as
    /// `{entity_type, entity_id, field?, reason}`. With confirm false and
    /// any of these, nothing is written.
    pub conflicts: Vec<Value>,
    /// Rows removed (soft-deleted), by entity type.
    pub removed: BTreeMap<String, usize>,
    /// Rows a repeat import had updated, set back.
    pub restored: usize,
    /// Placeholders kept because rows made here since still name them.
    pub kept_people: Vec<String>,
}

enum Undo {
    Remove,
    Revert(Vec<Change>),
}

/// Undoes a whole import as one new batch; nothing is erased. Rows the
/// import created are soft-deleted (so the projects leave cleanly), rows a
/// repeat import updated get their old values back, and its placeholders
/// go unless rows made here since name them. With `confirm` false, any
/// change made here since the import stops it and is returned.
pub fn undo_import(w: &mut W<'_>, import_batch_id: &str, confirm: bool) -> Result<UndoOutcome> {
    require_workspace(w)?;
    let found: Option<Option<String>> =
        w.tx.query_row("SELECT undone_at FROM import_batch WHERE id = ?1", [import_batch_id], |r| r.get(0))
            .optional()?;
    match found {
        None => return Err(Error::NotFound("import")),
        Some(Some(_)) => return Err(Error::Refused("That import was already undone.".into())),
        Some(None) => {}
    }
    let (first, last): (i64, i64) = w.tx.query_row(
        "SELECT coalesce(min(seq), 0), coalesce(max(seq), 0) FROM activity_event WHERE batch_id = ?1 OR import_batch_id = ?1",
        [import_batch_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let written: Vec<(String, String, Vec<Change>)> = {
        let mut stmt = w.tx.prepare(
            "SELECT entity_type, entity_id, changes FROM activity_event
             WHERE batch_id = ?1 AND origin_event_id IS NULL AND action = 'imported' ORDER BY seq",
        )?;
        let rows = stmt.query_map([import_batch_id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (t, id, ch) = row?;
            out.push((t, id, serde_json::from_str(&ch)?));
        }
        out
    };
    let written_ids: HashSet<&str> = written.iter().map(|(_, id, _)| id.as_str()).collect();
    // Undo goes newest first: a later import that is still here built on
    // these rows (or added rows to these projects), so it is undone first.
    let ids = Value::Array(written_ids.iter().map(|s| Value::String(s.to_string())).collect()).to_string();
    let later: Option<(String, String)> = w
        .tx
        .query_row(
            "SELECT b.source_workspace_name, b.imported_at FROM import_batch b
             WHERE b.undone_at IS NULL AND b.id <> ?1
               AND EXISTS (SELECT 1 FROM activity_event e
                           WHERE e.batch_id = b.id AND e.seq > ?2 AND e.origin_event_id IS NULL AND e.action = 'imported'
                             AND (e.entity_id IN (SELECT value FROM json_each(?3))
                                  OR e.project_id IN (SELECT project_id FROM activity_event
                                                      WHERE batch_id = ?1 AND project_id IS NOT NULL)))
             ORDER BY b.imported_at DESC LIMIT 1",
            params![import_batch_id, last, ids],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((source, at)) = later {
        return Err(Error::Refused(format!(
            "A later import from {source} ({at}) changed the same projects. Undo that import first."
        )));
    }
    // A member who confirmed a match since stands where their placeholder was.
    let confirmed: HashMap<String, String> = {
        let mut stmt = w.tx.prepare(
            "SELECT placeholder_id, match_user_id FROM import_person
             WHERE status = 'confirmed' AND placeholder_id IS NOT NULL AND match_user_id IS NOT NULL",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let mut out = UndoOutcome::default();
    let mut plans: Vec<(String, String, Map<String, Value>, Undo)> = Vec::new();
    for (t, id, changes) in &written {
        let cols = columns(t);
        let now = fields::read(w.tx, t, cols, id)?.ok_or(Error::NotFound("row"))?;
        let created =
            w.tx.query_row(
                "SELECT 1 FROM activity_event WHERE entity_type = ?1 AND entity_id = ?2 AND seq < ?3 LIMIT 1",
                params![t, id, first],
                |_| Ok(()),
            )
            .optional()?
            .is_none();
        let later = changed_here(w.tx, t, id, last)?;
        if created {
            if !later.is_empty() {
                let mut fields_changed: Vec<String> = later.into_iter().collect();
                fields_changed.sort();
                out.conflicts.push(json!({
                    "entity_type": t, "entity_id": id, "fields": fields_changed,
                    "reason": "changed here since the import",
                }));
            }
            plans.push((t.clone(), id.clone(), now, Undo::Remove));
        } else {
            let mut back = Vec::new();
            for c in changes {
                let current = now.get(&c.field).cloned().unwrap_or(Value::Null);
                let person = PERSON_FIELDS.contains(&(t.as_str(), c.field.as_str()));
                let through = |v: &Value| if person { map_ids(v, &confirmed) } else { v.clone() };
                if current == c.new || (person && current == through(&c.new)) {
                    let to = through(&c.old);
                    if to != current {
                        back.push(Change { field: c.field.clone(), old: current, new: to });
                    }
                } else {
                    out.conflicts.push(json!({
                        "entity_type": t, "entity_id": id, "field": c.field,
                        "expected": c.new, "current": now.get(&c.field),
                        "reason": "changed here since the import",
                    }));
                }
            }
            if t == "task"
                && let Some(why) = keep_tree(w.tx, id, &now, &mut back)?
            {
                out.conflicts.push(why);
            }
            plans.push((t.clone(), id.clone(), now, Undo::Revert(back)));
        }
    }
    // Rows made here since, inside projects the import created: they stay,
    // hidden with their project, and the undo says so.
    let created_projects: Vec<String> =
        plans.iter().filter(|p| p.0 == "project" && matches!(p.3, Undo::Remove)).map(|p| p.1.clone()).collect();
    if !created_projects.is_empty() {
        let ids = Value::Array(created_projects.iter().cloned().map(Value::String).collect()).to_string();
        let imported = Value::Array(written_ids.iter().map(|s| Value::String(s.to_string())).collect()).to_string();
        for t in ["task", "label", "dependency", "comment", "baseline"] {
            let n: i64 = w.tx.query_row(
                &format!(
                    "SELECT count(*) FROM {t} WHERE deleted_at IS NULL
                       AND project_id IN (SELECT value FROM json_each(?1))
                       AND id NOT IN (SELECT value FROM json_each(?2))"
                ),
                [&ids, &imported],
                |r| r.get(0),
            )?;
            if n > 0 {
                out.conflicts.push(json!({
                    "entity_type": t, "added_since": n,
                    "reason": "added here since the import; it stays with the removed project",
                }));
            }
        }
    }
    if !confirm && !out.conflicts.is_empty() {
        return Ok(out);
    }

    let rank = |t: &str| {
        ["dependency", "comment", "baseline", "task", "label", "project", "holiday", "user"]
            .iter()
            .position(|x| *x == t)
            .unwrap_or(99)
    };
    plans.sort_by_key(|p| rank(&p.0));
    for (t, id, now, plan) in plans {
        let cols = columns(&t);
        let changes = match plan {
            Undo::Remove => {
                if !now["deleted_at"].is_null() {
                    continue;
                }
                if t == "user" && referenced(w.tx, &id)? {
                    out.kept_people.push(now["name"].as_str().unwrap_or_default().to_string());
                    continue;
                }
                *out.removed.entry(t.clone()).or_default() += 1;
                vec![Change { field: "deleted_at".into(), old: Value::Null, new: Value::String(w.at.clone()) }]
            }
            Undo::Revert(mut back) => {
                // Earlier reverts in this undo may have moved the tree.
                if t == "task"
                    && let Some(why) = keep_tree(w.tx, &id, &now, &mut back)?
                {
                    out.conflicts.push(why);
                }
                if back.is_empty() {
                    continue;
                }
                out.restored += 1;
                back
            }
        };
        fields::apply(w.tx, &t, cols, &id, &changes, &w.at)?;
        let mut after = now.clone();
        for c in &changes {
            after.insert(c.field.clone(), c.new.clone());
        }
        let project_id = event_project(&t, &id, &after);
        w.event(&t, &id, project_id.as_deref(), "reverted", &changes)?;
    }
    w.tx.execute(
        "UPDATE import_batch SET undone_at = ?2, undone_by = ?3, undo_batch_id = ?4 WHERE id = ?1",
        params![import_batch_id, w.at, w.actor_id, w.batch_id],
    )?;
    out.undone = true;
    Ok(out)
}

/// Putting a task's parent back must not make a cycle, or give it a parent
/// in another project, in the tree as it is now. When it would, the task
/// keeps its place (its parent, and its project, labels and key when those
/// were going back too), and the conflict says why.
fn keep_tree(c: &Connection, id: &str, now: &Map<String, Value>, back: &mut Vec<Change>) -> Result<Option<Value>> {
    let moves = back.iter().any(|ch| ch.field == "project_id");
    if !moves && !back.iter().any(|ch| ch.field == "parent_id") {
        return Ok(None);
    }
    let mut after = now.clone();
    for ch in back.iter() {
        after.insert(ch.field.clone(), ch.new.clone());
    }
    let Some(parent) = after["parent_id"].as_str() else {
        return Ok(None);
    };
    let Some(reason) = bad_parent(c, id, parent, &after["project_id"])? else {
        return Ok(None);
    };
    back.retain(|ch| {
        ch.field != "parent_id" && !(moves && matches!(ch.field.as_str(), "project_id" | "labels" | "number"))
    });
    Ok(Some(json!({
        "entity_type": "task", "entity_id": id, "field": "parent_id",
        "expected": parent, "current": now["parent_id"],
        "reason": format!("it stays where it is: putting it back, {reason}"),
    })))
}

/// Does a live row name this person?
fn referenced(c: &Connection, user_id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM task WHERE deleted_at IS NULL
                          AND (assignee_id = ?1 OR EXISTS (SELECT 1 FROM json_each(task.watchers) WHERE value = ?1)))
             OR EXISTS (SELECT 1 FROM comment WHERE deleted_at IS NULL
                          AND (author_id = ?1 OR EXISTS (SELECT 1 FROM json_each(comment.mentions) WHERE value = ?1)))
             OR EXISTS (SELECT 1 FROM project WHERE deleted_at IS NULL AND lead_id = ?1)
             OR EXISTS (SELECT 1 FROM membership WHERE deleted_at IS NULL AND user_id = ?1)",
        [user_id],
        |r| r.get(0),
    )?)
}

/// A match waiting for the member it names.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PendingPerson {
    pub mapping_id: String,
    /// The name the source recorded.
    pub source_name: String,
    pub source_workspace: String,
    pub email: Option<String>,
    pub placeholder_id: String,
    /// Live tasks assigned to the placeholder now.
    pub tasks: i64,
}

/// The matches waiting for `user_id` to confirm or decline.
pub fn pending_for(c: &Connection, user_id: &str) -> Result<Vec<PendingPerson>> {
    let mut stmt = c.prepare(
        "SELECT ip.id, ip.source_name,
                coalesce((SELECT source_workspace_name FROM import_batch WHERE id = ip.first_import_batch_id), ''),
                coalesce(ip.given_email, ip.source_email), ip.placeholder_id,
                (SELECT count(*) FROM task WHERE deleted_at IS NULL AND assignee_id = ip.placeholder_id)
         FROM import_person ip JOIN user u ON u.id = ip.placeholder_id
         WHERE ip.match_user_id = ?1 AND ip.status = 'pending' AND u.deleted_at IS NULL
         ORDER BY ip.created_at",
    )?;
    let rows = stmt.query_map([user_id], |r| {
        Ok(PendingPerson {
            mapping_id: r.get(0)?,
            source_name: r.get(1)?,
            source_workspace: r.get(2)?,
            email: r.get(3)?,
            placeholder_id: r.get(4)?,
            tasks: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Everyone an import named, and where each stands, for the importer.
pub fn people_of_import(c: &Connection, import_batch_id: &str) -> Result<Vec<ImportedPerson>> {
    let report: Option<String> =
        c.query_row("SELECT report FROM import_batch WHERE id = ?1", [import_batch_id], |r| r.get(0)).optional()?;
    let report: ImportReport = serde_json::from_str(&report.ok_or(Error::NotFound("import"))?)?;
    let mut out = Vec::new();
    for p in report.people {
        let now: Option<(String, Option<String>, Option<String>)> = c
            .query_row(
                "SELECT status, placeholder_id, match_user_id FROM import_person WHERE id = ?1",
                [&p.mapping_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((status, placeholder, matched)) = now else { continue };
        let user_id = match (status.as_str(), &matched) {
            ("confirmed", Some(m)) => m.clone(),
            _ => placeholder.unwrap_or_default(),
        };
        out.push(ImportedPerson { status, user_id, match_user_id: matched, ..p });
    }
    Ok(out)
}

/// The member a match names answers it. Accepting moves the placeholder's
/// tasks, watches, comments, mentions and project leads to the member, each
/// as a logged change in this batch, and removes the placeholder; History
/// then shows the member for the imported events too. Declining leaves the
/// placeholder as a person without sign-in. Only that member may answer.
pub fn confirm_person(w: &mut W<'_>, mapping_id: &str, accept: bool) -> Result<ImportedPerson> {
    require_workspace(w)?;
    type Mapping = (String, String, Option<String>, Option<String>, String);
    let found: Option<Mapping> = w
        .tx
        .query_row(
            "SELECT source_user_id, source_name, placeholder_id, match_user_id, status FROM import_person WHERE id = ?1",
            [mapping_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let (source_user_id, name, placeholder, matched, status) = found.ok_or(Error::NotFound("match"))?;
    let (Some(placeholder), Some(member)) = (placeholder, matched) else {
        return Err(Error::Refused("Nobody here was matched to this person.".into()));
    };
    if status != "pending" {
        return Err(Error::Refused(format!("This match was already {status}.")));
    }
    if w.actor_id.as_deref() != Some(member.as_str()) {
        return Err(Error::Refused("Only the person this match names can confirm it.".into()));
    }
    let placeholder_gone: Option<String> =
        w.tx.query_row("SELECT deleted_at FROM user WHERE id = ?1", [&placeholder], |r| r.get(0)).optional()?.flatten();
    if placeholder_gone.is_some() {
        return Err(Error::Refused("The import that named this person was undone.".into()));
    }
    let new_status = if accept { "confirmed" } else { "declined" };
    if accept {
        reassign(w, &placeholder, &member)?;
        let old = fields::read(w.tx, "user", fields::USER, &placeholder)?.ok_or(Error::NotFound("person"))?;
        if old["deleted_at"].is_null() {
            let changes =
                vec![Change { field: "deleted_at".into(), old: Value::Null, new: Value::String(w.at.clone()) }];
            fields::apply(w.tx, "user", fields::USER, &placeholder, &changes, &w.at)?;
            w.event("user", &placeholder, None, "deleted", &changes)?;
        }
    }
    w.tx.execute(
        "UPDATE import_person SET status = ?2, decided_by = ?3, decided_at = ?4, decided_batch_id = ?5 WHERE id = ?1",
        params![mapping_id, new_status, w.actor_id, w.at, w.batch_id],
    )?;
    Ok(ImportedPerson {
        source_user_id,
        name,
        user_id: if accept { member.clone() } else { placeholder },
        status: new_status.into(),
        mapping_id: mapping_id.into(),
        match_user_id: Some(member),
    })
}

/// Moves every reference from one person to another, as logged updates.
fn reassign(w: &mut W<'_>, from: &str, to: &str) -> Result<()> {
    let swap = |v: &Value| -> Value {
        match v {
            Value::String(s) if s == from => Value::String(to.to_string()),
            Value::Array(a) => dedupe(Value::Array(
                a.iter()
                    .map(|x| if x.as_str() == Some(from) { Value::String(to.to_string()) } else { x.clone() })
                    .collect(),
            )),
            other => other.clone(),
        }
    };
    for (table, cols, person_fields, sql) in [
        (
            "task",
            fields::TASK,
            &["assignee_id", "watchers", "reviewer_id"][..],
            "SELECT id FROM task WHERE assignee_id = ?1 OR reviewer_id = ?1
               OR EXISTS (SELECT 1 FROM json_each(task.watchers) WHERE value = ?1)",
        ),
        (
            "comment",
            fields::COMMENT,
            &["author_id", "mentions"][..],
            "SELECT id FROM comment WHERE author_id = ?1 OR EXISTS (SELECT 1 FROM json_each(comment.mentions) WHERE value = ?1)",
        ),
        ("project", fields::PROJECT, &["lead_id"][..], "SELECT id FROM project WHERE lead_id = ?1"),
    ] {
        let ids: Vec<String> = {
            let mut stmt = w.tx.prepare(sql)?;
            stmt.query_map([from], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for id in ids {
            let old = fields::read(w.tx, table, cols, &id)?.ok_or(Error::NotFound("row"))?;
            let mut new = old.clone();
            for f in person_fields {
                new.insert(f.to_string(), swap(&old[*f]));
            }
            let changes = fields::diff(cols, &old, &new);
            if changes.is_empty() {
                continue;
            }
            fields::apply(w.tx, table, cols, &id, &changes, &w.at)?;
            let project_id = event_project(table, &id, &new);
            w.event(table, &id, project_id.as_deref(), "updated", &changes)?;
        }
    }
    Ok(())
}

/// One recorded import, newest first, for the imports page.
#[derive(Clone, Debug, Serialize)]
pub struct ImportRecord {
    pub id: String,
    pub source_workspace_name: String,
    pub source_mode: String,
    pub exported_at: String,
    pub imported_by: Option<String>,
    pub imported_by_name: Option<String>,
    pub imported_at: String,
    pub undone_at: Option<String>,
    pub undone_by: Option<String>,
    pub report: ImportReport,
    pub people: Vec<ImportedPerson>,
}

/// Every merge import this workspace has run, newest first, with each
/// person's current confirmation status.
pub fn list_imports(c: &Connection) -> Result<Vec<ImportRecord>> {
    type RawRow = (
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        String,
    );
    let mut stmt = c.prepare(
        "SELECT b.id, b.source_workspace_name, b.source_mode, b.exported_at, b.imported_by, u.name,
                b.imported_at, b.undone_at, b.undone_by, b.report
         FROM import_batch b
         LEFT JOIN user u ON u.id = b.imported_by
         ORDER BY b.imported_at DESC, b.rowid DESC",
    )?;
    let rows: Vec<RawRow> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (id, ws, mode, exported_at, by, by_name, imported_at, undone_at, undone_by, report_json) in rows {
        let by_name = match by.as_deref() {
            Some(SERVER_ADMIN) => Some("Server admin".to_string()),
            _ => by_name,
        };
        let report: ImportReport = serde_json::from_str(&report_json)?;
        let people = people_of_import(c, &id)?;
        out.push(ImportRecord {
            id,
            source_workspace_name: ws,
            source_mode: mode,
            exported_at,
            imported_by: by,
            imported_by_name: by_name,
            imported_at,
            undone_at,
            undone_by,
            report,
            people,
        });
    }
    Ok(out)
}

/// The import a batch id names, when it is one: the hook for the team
/// slice's batch revert, which hands such a batch to [`undo_import`].
pub fn import_batch_of(c: &Connection, batch_id: &str) -> Result<Option<String>> {
    Ok(c.query_row("SELECT id FROM import_batch WHERE id = ?1 AND undone_at IS NULL", [batch_id], |r| r.get(0))
        .optional()?)
}

/// Whether `batch_id` is a merge-import batch (live or already undone).
pub(crate) fn is_import_batch(c: &Connection, batch_id: &str) -> Result<bool> {
    Ok(c.query_row("SELECT 1 FROM import_batch WHERE id = ?1", [batch_id], |_| Ok(())).optional()?.is_some())
}

/// Fields of imported history that name other rows, and the table each
/// names. The bundle checks only their shape: a genuine move between
/// projects names a project that did not travel.
const REFERENCES: &[(&str, &str, &str)] = &[
    ("task", "project_id", "project"),
    ("task", "parent_id", "task"),
    ("task", "labels", "label"),
    ("label", "project_id", "project"),
    ("dependency", "project_id", "project"),
    ("dependency", "predecessor_id", "task"),
    ("dependency", "successor_id", "task"),
    ("comment", "project_id", "project"),
    ("comment", "task_id", "task"),
    ("baseline", "project_id", "project"),
];

/// Checks whether a copied imported event (`origin_event_id` set) may be
/// reverted: its import must still be live (not undone) and every row its
/// changes name must have come from the same source's imported projects.
pub(crate) fn check_imported_event(c: &Connection, event_id: &str) -> Result<()> {
    type Found = (Option<String>, Option<String>, Option<String>, String, String);
    let found: Option<Found> = c
        .query_row(
            "SELECT origin_event_id, import_batch_id, project_id, entity_type, changes FROM activity_event WHERE id = ?1",
            [event_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let (origin, batch, project, entity_type, changes) = found.ok_or(Error::NotFound("event"))?;
    let (Some(_), Some(batch)) = (origin, batch) else {
        return Err(invalid("That event was not imported."));
    };
    if !import_live(c, &batch, project.as_deref().unwrap_or_default())? {
        return Err(Error::Refused("That import was undone.".into()));
    }
    let source: String =
        c.query_row("SELECT source_instance_id FROM import_batch WHERE id = ?1", [&batch], |r| r.get(0))?;
    let changes: Vec<Change> = serde_json::from_str(&changes)?;
    for ch in &changes {
        let Some((_, _, table)) = REFERENCES.iter().find(|(t, f, _)| *t == entity_type && *f == ch.field) else {
            continue;
        };
        let mut ids = Vec::new();
        for v in [&ch.old, &ch.new] {
            match v {
                Value::String(s) => ids.push(s.clone()),
                Value::Array(a) => ids.extend(a.iter().filter_map(Value::as_str).map(str::to_string)),
                _ => {}
            }
        }
        for id in ids {
            if !of_these_projects(c, table, &id, &source)? {
                return Err(Error::Refused(format!(
                    "That imported change names a {table} that did not come with these projects, so it cannot be reverted."
                )));
            }
        }
    }
    Ok(())
}

/// Reverts one imported event like a native one, through the team slice's
/// revert (with its later-change warning). Refused for an event that was
/// not imported, whose import was undone (and not brought back), or whose
/// changes name rows that did not come here from the same source: reverting
/// it could move an imported task into one of this workspace's own
/// projects, or point it at something that is not here.
pub fn revert_imported_event(
    w: &mut W<'_>,
    event_id: &str,
    confirm: bool,
) -> Result<crate::features::team::RevertOutcome> {
    check_imported_event(w.tx, event_id)?;
    crate::features::team::revert(w, event_id, false, confirm)
}
