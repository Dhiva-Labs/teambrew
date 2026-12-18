//! The moves slice's commands: the only code here that writes content
//! tables (tests/one_write_path.rs). Each runs inside `Service::command`
//! and logs its events with old and new values.

pub mod import;
pub mod sample;

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{LOCK_MOVED, Lock, lock_state};
use crate::error::{Error, Result, invalid};
use crate::service::setup::{self, SetupInput, SetupResult};
use crate::service::{Change, W, fields, require_workspace};

fn instance_id(w: &W<'_>) -> Result<String> {
    Ok(w.tx.query_row("SELECT instance_id FROM instance ORDER BY id LIMIT 1", [], |r| r.get(0))?)
}

/// Locks the file after "Move to a server" (plan, 2.4, step 3). Logged as
/// an `instance` event: lock none → moved, and the address.
pub fn lock(w: &mut W<'_>, moved_to: Option<&str>) -> Result<Lock> {
    require_workspace(w)?;
    if let Some(l) = lock_state(w.tx)? {
        return Err(Error::Conflict(format!(
            "This workspace is already locked (moved to {}).",
            super::moved_to_name(l.moved_to.as_deref())
        )));
    }
    let iid = instance_id(w)?;
    let changes = vec![
        Change { field: "lock".into(), old: Value::Null, new: json!(LOCK_MOVED) },
        Change { field: "moved_to".into(), old: Value::Null, new: json!(moved_to) },
    ];
    let changes: Vec<Change> = changes.into_iter().filter(|c| c.old != c.new).collect();
    w.event("instance", &iid, None, "updated", &changes)?;
    w.tx.execute(
        "UPDATE instance SET lock = ?1, moved_to = ?2, locked_at = ?3",
        rusqlite::params![LOCK_MOVED, moved_to, w.at],
    )?;
    Ok(Lock { reason: LOCK_MOVED.into(), moved_to: moved_to.map(str::to_string), locked_at: Some(w.at.clone()) })
}

/// "Unlock and keep editing here" (plan, 2.4): the file takes edits again,
/// as a separate fork whose changes never reach the server.
pub fn unlock(w: &mut W<'_>) -> Result<()> {
    let Some(l) = lock_state(w.tx)? else {
        return Err(Error::Conflict("This workspace is not locked.".into()));
    };
    let iid = instance_id(w)?;
    let changes: Vec<Change> = [
        Change { field: "lock".into(), old: json!(l.reason), new: Value::Null },
        Change { field: "moved_to".into(), old: json!(l.moved_to), new: Value::Null },
    ]
    .into_iter()
    .filter(|c| c.old != c.new)
    .collect();
    w.tx.execute("UPDATE instance SET lock = NULL, moved_to = NULL, locked_at = NULL", [])?;
    w.event("instance", &iid, None, "updated", &changes)?;
    Ok(())
}

/// A person who has no email yet and cannot sign in: the Move screen asks
/// for their email, so the server can invite them (plan, 2.4, step 1).
#[derive(Debug, Serialize, Deserialize)]
pub struct NeedsEmail {
    pub id: String,
    pub name: String,
}

pub fn people_without_email(c: &rusqlite::Connection) -> Result<Vec<NeedsEmail>> {
    let mut stmt = c.prepare(
        "SELECT id, name FROM user WHERE deleted_at IS NULL AND role <> 'owner' AND can_sign_in = 0
           AND (email IS NULL OR trim(email) = '') ORDER BY name",
    )?;
    let rows = stmt.query_map([], |r| Ok(NeedsEmail { id: r.get(0)?, name: r.get(1)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A plain check, not a full RFC 5322 parse: one @, a dot after it, no spaces.
pub fn check_email(s: &str) -> Result<String> {
    let t = s.trim();
    let ok = t.len() <= 254
        && !t.chars().any(|c| c.is_whitespace() || c.is_control() || "<>,;\"".contains(c))
        && t.split_once('@').is_some_and(|(a, d)| {
            !a.is_empty() && !d.contains('@') && d.contains('.') && !d.starts_with('.') && !d.ends_with('.')
        });
    if !ok {
        return Err(invalid(format!("{t} is not an email address")));
    }
    Ok(t.to_string())
}

#[derive(Debug, Deserialize)]
pub struct EmailFor {
    pub id: String,
    pub email: String,
}

/// Sets the emails typed on the Move screen, one `user updated` event each.
/// Blank entries are skipped: those people get a copyable invite link.
pub fn set_emails(w: &mut W<'_>, list: &[EmailFor]) -> Result<usize> {
    require_workspace(w)?;
    let mut n = 0;
    for e in list {
        if e.email.trim().is_empty() {
            continue;
        }
        let email = check_email(&e.email)?;
        let old = fields::read(w.tx, "user", fields::USER, &e.id)?.ok_or(Error::NotFound("person"))?;
        let taken: Option<String> =
            w.tx.query_row(
                "SELECT name FROM user WHERE lower(email) = lower(?1) AND id <> ?2 AND deleted_at IS NULL",
                [&email, &e.id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(name) = taken {
            return Err(Error::Conflict(format!("{email} is already {name}'s email")));
        }
        let mut new = old.clone();
        new.insert("email".into(), Value::String(email));
        let changes = fields::diff(fields::USER, &old, &new);
        if changes.is_empty() {
            continue;
        }
        fields::apply(w.tx, "user", fields::USER, &e.id, &changes, &w.at.clone())?;
        w.event("user", &e.id, None, "updated", &changes)?;
        n += 1;
    }
    Ok(n)
}

/// First launch, "Just me, on this computer" (plan, 9.1): the workspace and
/// its owner, then "Start empty" or "Open a sample project", in one command.
#[derive(Debug, Deserialize)]
pub struct StartInput {
    pub your_name: String,
    pub workspace_name: String,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub sample: bool,
    /// ISO weekdays (1 = Monday .. 7 = Sunday), from this computer's region;
    /// absent keeps Monday to Friday.
    #[serde(default)]
    pub working_days: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Started {
    #[serde(flatten)]
    pub setup: SetupResult,
    /// The sample project's key, when one was made.
    pub sample_key: Option<String>,
}

pub fn start(w: &mut W<'_>, input: &StartInput) -> Result<Started> {
    let setup = setup::setup(
        w,
        &SetupInput {
            your_name: input.your_name.clone(),
            workspace_name: input.workspace_name.clone(),
            timezone: input.timezone.clone(),
        },
    )?;
    if let Some(days) = input.working_days.as_deref() {
        set_working_days(w, days)?;
    }
    let sample_key = if input.sample { Some(sample::create(w, chrono::Local::now().date_naive())?) } else { None };
    Ok(Started { setup, sample_key })
}

/// "1,2,3,4,5" from any list of ISO weekdays: each 1 to 7, once, in order.
pub fn check_working_days(days: &str) -> Result<String> {
    let mut list: Vec<u8> = Vec::new();
    for d in days.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let n: u8 = d
            .parse()
            .ok()
            .filter(|n| (1..=7).contains(n))
            .ok_or_else(|| invalid("Working days are 1 (Monday) to 7 (Sunday)"))?;
        if !list.contains(&n) {
            list.push(n);
        }
    }
    if list.is_empty() {
        return Err(invalid("Choose at least one working day"));
    }
    list.sort_unstable();
    Ok(list.iter().map(u8::to_string).collect::<Vec<_>>().join(","))
}

/// First launch's working days, when this computer's region has another
/// week than Monday to Friday: a `workspace updated` event in the same batch.
fn set_working_days(w: &mut W<'_>, days: &str) -> Result<()> {
    let days = check_working_days(days)?;
    let id = w.workspace_id.clone();
    let old = fields::read(w.tx, "workspace", fields::WORKSPACE, &id)?.ok_or(Error::NotFound("workspace"))?;
    let mut new = old.clone();
    new.insert("working_days".into(), Value::String(days));
    let changes = fields::diff(fields::WORKSPACE, &old, &new);
    if !changes.is_empty() {
        fields::apply(w.tx, "workspace", fields::WORKSPACE, &id, &changes, &w.at.clone())?;
        w.event("workspace", &id, None, "updated", &changes)?;
    }
    Ok(())
}

/// Adds a person without sign-in (name, colour, optional email): a `user
/// created` event and its `user_access` event, as setup writes the owner.
pub(crate) fn add_person(w: &mut W<'_>, name: &str, colour: &str, email: Option<&str>) -> Result<String> {
    let id = crate::clock::new_id();
    let mut user: Map<String, Value> = json!({ "name": name, "colour": colour }).as_object().cloned().expect("object");
    if let Some(e) = email {
        user.insert("email".into(), json!(e));
    }
    let access: Map<String, Value> =
        json!({ "role": "member", "can_sign_in": false, "disabled": false }).as_object().cloned().expect("object");
    let mut row = user.clone();
    row.extend(access.clone());
    fields::insert(
        w.tx,
        "user",
        &fields::logged_columns("user"),
        &row,
        &[
            ("id", id.clone().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("user", &id, None, "created", &fields::created(fields::USER, &user))?;
    w.event("user_access", &id, None, "updated", &fields::created(fields::USER_ACCESS, &access))?;
    Ok(id)
}
