//! People without sign-in (plan, sections 4 and 8): a user row with
//! can_sign_in false. Public fields are `user` events; role and sign-in go
//! only in `user_access` events, as `service/setup.rs` does for the owner.

use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::clock;
use crate::error::{Error, Result, invalid};
use crate::service::{Change, W, fields, require_workspace};

/// Colours offered for a person (the setup's, then a few more).
pub const COLOURS: &[&str] = &["#E8D9C4", "#CFE0D8", "#DCD3EC", "#F1D4C2", "#CBDDF0", "#FBE3CF", "#D7EBDD", "#E4E1F7"];

#[derive(Debug, Default, Deserialize)]
pub struct NewPerson {
    pub name: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub colour: Option<String>,
    #[serde(default)]
    pub job_title: Option<String>,
    #[serde(default)]
    pub team: Option<String>,
    #[serde(default)]
    pub manager_id: Option<String>,
}

fn clean_name(s: &str) -> Result<String> {
    let t = s.trim();
    if t.is_empty() {
        return Err(invalid("A person needs a name"));
    }
    if t.chars().count() > 80 {
        return Err(invalid("A name is at most 80 characters"));
    }
    if t.chars().any(char::is_control) {
        return Err(invalid("A name has no control characters"));
    }
    Ok(t.to_string())
}

fn check_colour(c: &str) -> Result<()> {
    if c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(invalid("A colour is #RRGGBB"))
    }
}

/// An optional email: empty means none. Checked loosely (one @, a dot after
/// it, no spaces) and unique among people in the workspace.
pub(crate) fn clean_email(w: &W<'_>, v: &Value, except: Option<&str>) -> Result<Value> {
    let s = match v {
        Value::Null => return Ok(Value::Null),
        Value::String(s) => s.trim(),
        _ => return Err(invalid("email must be text")),
    };
    if s.is_empty() {
        return Ok(Value::Null);
    }
    let ok = s.len() <= 254
        && !s.chars().any(|c| c.is_whitespace() || c.is_control() || c == '<' || c == '>')
        && s.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.') && !b.contains('@'));
    if !ok {
        return Err(invalid("That email address does not look right"));
    }
    let other: Option<String> =
        w.tx.query_row(
            "SELECT id FROM user WHERE lower(email) = lower(?1) AND deleted_at IS NULL AND id IS NOT ?2",
            rusqlite::params![s, except],
            |r| r.get(0),
        )
        .optional()?;
    if other.is_some() {
        return Err(Error::Conflict(format!("Someone in this workspace already has the email {s}")));
    }
    Ok(Value::String(s.to_string()))
}

/// These routes are for people without sign-in. An account that signs in
/// (or the owner) is changed only by its own holder, in Settings.
pub(crate) fn check_may_change(w: &W<'_>, id: &str) -> Result<()> {
    let found: Option<(bool, String)> =
        w.tx.query_row("SELECT can_sign_in, role FROM user WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
    let Some((signs_in, role)) = found else { return Err(Error::NotFound("person")) };
    if (signs_in || role == "owner") && w.actor_id.as_deref() != Some(id) {
        return Err(Error::Refused("This person signs in; only they can change their own details".into()));
    }
    Ok(())
}

pub(crate) fn load(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    fields::read(w.tx, "user", fields::USER, id)?.ok_or(Error::NotFound("person"))
}

/// Adds a person without sign-in.
pub fn create(w: &mut W<'_>, input: &NewPerson) -> Result<String> {
    require_workspace(w)?;
    let name = clean_name(&input.name)?;
    let email = clean_email(w, &input.email.clone().map(Value::String).unwrap_or(Value::Null), None)?;
    let colour = match &input.colour {
        Some(c) => {
            check_colour(c)?;
            c.clone()
        }
        None => {
            let n: i64 = w.tx.query_row("SELECT count(*) FROM user", [], |r| r.get(0))?;
            COLOURS[n as usize % COLOURS.len()].to_string()
        }
    };
    let mut user: Map<String, Value> = json!({ "name": name, "colour": colour }).as_object().cloned().expect("object");
    if !email.is_null() {
        user.insert("email".into(), email);
    }
    let id = clock::new_id();
    for (k, v) in [
        ("job_title", short_text(&input.job_title.clone().map(Value::String).unwrap_or(Value::Null), "job title", 80)?),
        ("team", short_text(&input.team.clone().map(Value::String).unwrap_or(Value::Null), "team name", 80)?),
        ("manager_id", check_manager(w, &id, &input.manager_id.clone().map(Value::String).unwrap_or(Value::Null))?),
    ] {
        if !v.is_null() {
            user.insert(k.into(), v);
        }
    }
    let access: Map<String, Value> =
        json!({ "role": "member", "can_sign_in": false, "disabled": false }).as_object().cloned().expect("object");
    let mut row = user.clone();
    row.extend(access.clone());
    let all = fields::logged_columns("user");
    fields::insert(
        w.tx,
        "user",
        &all,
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

/// Job titles offered as suggestions; any text is allowed.
pub const JOB_TITLES: &[&str] =
    &["Developer", "Designer", "QA", "Product manager", "Engineering manager", "Lead", "Analyst", "Support"];

/// The fields that place someone in the team. Owners and admins set them
/// for anyone, people who sign in included.
const PLACEMENT: &[&str] = &["job_title", "team", "manager_id"];

fn short_text(v: &Value, what: &str, max: usize) -> Result<Value> {
    match v {
        Value::Null => Ok(Value::Null),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Ok(Value::Null);
            }
            if t.chars().count() > max {
                return Err(invalid(format!("A {what} is at most {max} characters")));
            }
            if t.chars().any(char::is_control) {
                return Err(invalid(format!("A {what} has no control characters")));
            }
            Ok(Value::String(t.to_string()))
        }
        _ => Err(invalid(format!("{what} must be text"))),
    }
}

/// A manager must be a live person, not the person themselves, and not
/// someone who (through their own managers) reports to them.
fn check_manager(w: &W<'_>, id: &str, v: &Value) -> Result<Value> {
    let Some(mid) = v.as_str().filter(|s| !s.is_empty()) else { return Ok(Value::Null) };
    if mid == id {
        return Err(invalid("Someone can't be their own manager"));
    }
    let live: Option<i64> =
        w.tx.query_row("SELECT 1 FROM user WHERE id = ?1 AND deleted_at IS NULL", [mid], |r| r.get(0)).optional()?;
    if live.is_none() {
        return Err(invalid("The manager must be a person in this workspace"));
    }
    let mut cur = Some(mid.to_string());
    let mut steps = 0;
    while let Some(m) = cur {
        if m == id {
            return Err(invalid("That would make a loop: they already report to this person"));
        }
        steps += 1;
        if steps > 200 {
            break;
        }
        cur = w.tx.query_row("SELECT manager_id FROM user WHERE id = ?1", [&m], |r| r.get(0)).optional()?.flatten();
    }
    Ok(Value::String(mid.to_string()))
}

/// "What they can see": null for the workspace default, or {scope, reports,
/// workload, audit, exports}, every key given. It is for members: owners
/// and admins always see the whole workspace, and guests only the projects
/// they are in.
fn check_visibility(w: &W<'_>, id: &str, v: &Value) -> Result<Value> {
    use crate::features::server::roles::{Scope, Visibility};
    if v.is_null() {
        return Ok(Value::Null);
    }
    let o = v.as_object().ok_or_else(|| invalid("visibility is null or {scope, reports, workload, audit, exports}"))?;
    if let Some(k) = o.keys().find(|k| !["scope", "reports", "workload", "audit", "exports"].contains(&k.as_str())) {
        return Err(invalid(format!("visibility has no {k}")));
    }
    let scope = o
        .get("scope")
        .and_then(Value::as_str)
        .and_then(Scope::parse)
        .ok_or_else(|| invalid("scope is own, led, reports, both or all"))?;
    let on = |k: &str| o.get(k).and_then(Value::as_bool).ok_or_else(|| invalid(format!("{k} is true or false")));
    let vis = Visibility {
        scope,
        reports: on("reports")?,
        workload: on("workload")?,
        audit: on("audit")?,
        exports: on("exports")?,
    };
    let role: String = w.tx.query_row("SELECT role FROM user WHERE id = ?1", [id], |r| r.get(0))?;
    match role.as_str() {
        "owner" | "admin" => Err(Error::Refused("Owners and admins always see the whole workspace.".into())),
        "guest" => Err(Error::Refused("Guests see only the projects they are in.".into())),
        _ => Ok(vis.to_json()),
    }
}

fn actor_is_admin(w: &W<'_>) -> Result<bool> {
    let Some(me) = w.actor_id.as_deref() else { return Ok(true) };
    let role: Option<String> =
        w.tx.query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL", [me], |r| r.get(0)).optional()?;
    Ok(me == crate::service::SERVER_ADMIN || matches!(role.as_deref(), Some("owner" | "admin")))
}

/// Edits a person's public fields: name, email and colour, and their job
/// title, team and manager.
pub fn update(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("Restore this person before editing them".into()));
    }
    // "What they can see" is the owners' and admins' to set, for anyone,
    // themselves included: nobody widens their own.
    if patch.contains_key("visibility") && !actor_is_admin(w)? {
        return Err(Error::Forbidden("Only owners and admins can change what someone can see.".into()));
    }
    let placement_only = patch.keys().all(|k| PLACEMENT.contains(&k.as_str()) || k == "visibility");
    if !(placement_only && actor_is_admin(w)?) {
        check_may_change(w, id)?;
    }
    let mut new = old.clone();
    for (k, v) in patch {
        let value = match k.as_str() {
            "name" => Value::String(clean_name(v.as_str().ok_or_else(|| invalid("name must be text"))?)?),
            "email" => clean_email(w, v, Some(id))?,
            "colour" => {
                let c = v.as_str().ok_or_else(|| invalid("colour must be text"))?;
                check_colour(c)?;
                v.clone()
            }
            "job_title" => short_text(v, "job title", 80)?,
            "team" => short_text(v, "team name", 80)?,
            "manager_id" => check_manager(w, id, v)?,
            "visibility" => check_visibility(w, id, v)?,
            other => return Err(invalid(format!("{other} cannot be changed here"))),
        };
        new.insert(k.clone(), value);
    }
    let changes = fields::diff(fields::USER, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "user", fields::USER, id, &changes, &w.at)?;
    w.event("user", id, None, "updated", &changes)?;
    Ok(())
}

/// Removes (soft) or restores a person. Their tasks stay assigned to them,
/// so History and the List still name them.
pub fn set_deleted(w: &mut W<'_>, id: &str, deleted: bool) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if deleted {
        let role: String = w.tx.query_row("SELECT role FROM user WHERE id = ?1", [id], |r| r.get(0))?;
        if role == "owner" {
            return Err(Error::Refused("The workspace owner can't be removed".into()));
        }
        if w.actor_id.as_deref() == Some(id) {
            return Err(Error::Refused("You can't remove yourself".into()));
        }
    }
    let signs_in: bool = w.tx.query_row("SELECT can_sign_in FROM user WHERE id = ?1", [id], |r| r.get(0))?;
    if signs_in {
        return Err(Error::Refused("Someone who signs in is removed or brought back in Settings, not here".into()));
    }
    if old["deleted_at"].is_null() != deleted {
        return Ok(());
    }
    if !deleted && let Some(e) = old["email"].as_str() {
        clean_email(w, &Value::String(e.to_string()), Some(id))?;
    }
    let new = if deleted { Value::String(w.at.clone()) } else { Value::Null };
    let changes = vec![Change { field: "deleted_at".into(), old: old["deleted_at"].clone(), new }];
    fields::apply(w.tx, "user", fields::USER, id, &changes, &w.at)?;
    w.event("user", id, None, if deleted { "deleted" } else { "restored" }, &changes)?;
    if deleted {
        // Offboarding (plan, section 8): anything that still acts or reads
        // as them ends in the same batch, their API tokens and calendar
        // subscribe links (none, usually, for someone who never signs in).
        crate::features::ai::revoke_for_user(w, id, "person removed")?;
        crate::features::calendar::revoke_person_feeds(w, id)?;
        // A project that named them its lead names the next one in Members.
        let named: Vec<String> = {
            let mut st = w.tx.prepare("SELECT id FROM project WHERE lead_id = ?1 AND deleted_at IS NULL")?;
            st.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for pid in named {
            crate::features::server::service::sync_lead(w, &pid, Some(id))?;
        }
    }
    Ok(())
}
