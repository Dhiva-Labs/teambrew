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

#[derive(Debug, Deserialize)]
pub struct NewPerson {
    pub name: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub colour: Option<String>,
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
    let access: Map<String, Value> =
        json!({ "role": "member", "can_sign_in": false, "disabled": false }).as_object().cloned().expect("object");
    let mut row = user.clone();
    row.extend(access.clone());
    let id = clock::new_id();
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

/// Edits a person's public fields: name, email and colour.
pub fn update(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("Restore this person before editing them".into()));
    }
    check_may_change(w, id)?;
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
    }
    Ok(())
}
