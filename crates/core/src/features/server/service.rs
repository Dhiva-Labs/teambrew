//! The server slice's writes (the one write path, docs/dev/SLICES.md). Each
//! function runs inside one `Service::command` and logs what it changes:
//! content rows (workspace, user, membership) with their exact field diff,
//! and credential and access changes under their own entity types
//! (credential, session, invite, reset_link, two_factor, user_access).
//!
//! No secret ever enters an event or a command's return value: callers hash
//! tokens and passwords before the command, and pass in only the hashes.

use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::roles::{ProjectRole, WsRole};
use super::store::{self, ProjectGrant};
use crate::clock;
use crate::error::{Error, Result, invalid};
use crate::service::setup::PERSON_COLOURS;
use crate::service::{Change, W, fields};

fn ch(field: &str, old: Value, new: Value) -> Change {
    Change { field: field.into(), old, new }
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().expect("object")
}

pub fn clean_name(s: &str) -> Result<String> {
    let t = s.trim();
    if t.is_empty() {
        return Err(invalid("Your name is required."));
    }
    if t.chars().count() > 80 || t.chars().any(char::is_control) {
        return Err(invalid("Use a name of at most 80 characters, without control characters."));
    }
    Ok(t.to_string())
}

pub fn clean_email(s: &str) -> Result<String> {
    let t = s.trim().to_ascii_lowercase();
    let ok = t.len() <= 254
        && t.split_once('@').is_some_and(|(a, d)| !a.is_empty() && d.contains('.') && !d.starts_with('.'))
        && !t.chars().any(|c| c.is_whitespace() || c.is_control() || "<>\"(),;:[]\\".contains(c));
    if !ok {
        return Err(invalid("That doesn't look like an email address."));
    }
    Ok(t)
}

fn check_timezone(tz: &str) -> Result<()> {
    if tz.is_empty() || tz.len() > 64 || !tz.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c)) {
        return Err(invalid("The timezone is not an IANA name, like Europe/London."));
    }
    Ok(())
}

// --- Sessions ---

/// A session about to be made. The token itself never comes in here.
pub struct NewSession {
    pub token_hash: String,
    pub device: String,
    pub ip: Option<String>,
    /// `full`, or `two_factor` while waiting for the code.
    pub stage: &'static str,
    pub expires_at: String,
}

fn insert_session(w: &mut W<'_>, user_id: &str, s: &NewSession) -> Result<String> {
    let id = clock::new_id();
    w.tx.execute(
        "INSERT INTO session (id, token_hash, user_id, stage, device, ip, created_at, last_seen_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8)",
        params![id, s.token_hash, user_id, s.stage, s.device, s.ip, w.at, s.expires_at],
    )?;
    w.event(
        "session",
        &id,
        None,
        "created",
        &[
            ch("user_id", Value::Null, json!(user_id)),
            ch("stage", Value::Null, json!(s.stage)),
            ch("device", Value::Null, json!(s.device)),
            ch("ip", Value::Null, json!(s.ip)),
        ],
    )?;
    Ok(id)
}

/// Signs a person in on one device.
pub fn sign_in(w: &mut W<'_>, user_id: &str, s: &NewSession) -> Result<String> {
    insert_session(w, user_id, s)
}

/// The second factor was right: the session becomes a full one, and the
/// code (or recovery code) is used up.
pub fn complete_two_factor(
    w: &mut W<'_>,
    session_id: &str,
    user_id: &str,
    totp_step: Option<i64>,
    recovery_left: Option<Vec<String>>,
    expires_at: &str,
) -> Result<()> {
    let n = w.tx.execute(
        "UPDATE session SET stage = 'full', expires_at = ?2, last_seen_at = ?3 WHERE id = ?1 AND stage = 'two_factor'",
        params![session_id, expires_at, w.at],
    )?;
    if n != 1 {
        return Err(Error::Refused("That sign-in has expired. Start again.".into()));
    }
    w.event("session", session_id, None, "updated", &[ch("stage", json!("two_factor"), json!("full"))])?;
    if let Some(step) = totp_step {
        w.tx.execute("UPDATE credential SET totp_last_step = ?2 WHERE user_id = ?1", params![user_id, step])?;
    }
    if let Some(left) = recovery_left {
        w.tx.execute(
            "UPDATE credential SET recovery_codes = ?2, updated_at = ?3 WHERE user_id = ?1",
            params![user_id, serde_json::to_string(&left)?, w.at],
        )?;
        w.event(
            "two_factor",
            user_id,
            None,
            "updated",
            &[ch("recovery_codes_left", json!(left.len() + 1), json!(left.len()))],
        )?;
    }
    Ok(())
}

pub fn end_session(w: &mut W<'_>, session_id: &str) -> Result<bool> {
    let row: Option<(String, String)> = w
        .tx
        .query_row("SELECT user_id, stage FROM session WHERE id = ?1", [session_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((user_id, stage)) = row else { return Ok(false) };
    w.tx.execute("DELETE FROM session WHERE id = ?1", [session_id])?;
    w.event(
        "session",
        session_id,
        None,
        "deleted",
        &[ch("user_id", json!(user_id), Value::Null), ch("stage", json!(stage), Value::Null)],
    )?;
    Ok(true)
}

/// Ends every session of one person, or of everyone (`user_id` None),
/// except `keep`. Returns how many ended.
pub fn end_sessions(w: &mut W<'_>, user_id: Option<&str>, keep: Option<&str>) -> Result<usize> {
    let ids: Vec<String> = {
        let mut stmt = w.tx.prepare("SELECT id FROM session WHERE (?1 IS NULL OR user_id = ?1) AND id IS NOT ?2")?;
        stmt.query_map(params![user_id, keep], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for id in &ids {
        end_session(w, id)?;
    }
    Ok(ids.len())
}

// --- Passwords and two-factor ---

fn ensure_credential(w: &mut W<'_>, user_id: &str) -> Result<bool> {
    let n = w.tx.execute(
        "INSERT INTO credential (user_id, created_at, updated_at) VALUES (?1, ?2, ?2) ON CONFLICT(user_id) DO NOTHING",
        params![user_id, w.at],
    )?;
    Ok(n == 1)
}

/// Sets a password (already hashed). Logged without any trace of it.
pub fn set_password(w: &mut W<'_>, user_id: &str, password_hash: &str) -> Result<()> {
    let created = ensure_credential(w, user_id)?;
    let had: Option<String> =
        w.tx.query_row("SELECT password_hash FROM credential WHERE user_id = ?1", [user_id], |r| r.get(0))?;
    w.tx.execute(
        "UPDATE credential SET password_hash = ?2, password_set_at = ?3, updated_at = ?3 WHERE user_id = ?1",
        params![user_id, password_hash, w.at],
    )?;
    let old = if had.is_some() { json!("set") } else { Value::Null };
    w.event(
        "credential",
        user_id,
        None,
        if created { "created" } else { "updated" },
        &[ch("password", old, json!(if had.is_some() { "changed" } else { "set" }))],
    )?;
    Ok(())
}

/// Starts enrolling an authenticator: the sealed secret waits until a code
/// from it is confirmed.
pub fn start_two_factor(w: &mut W<'_>, user_id: &str, sealed: &str) -> Result<()> {
    ensure_credential(w, user_id)?;
    w.tx.execute(
        "UPDATE credential SET totp_pending = ?2, updated_at = ?3 WHERE user_id = ?1",
        params![user_id, sealed, w.at],
    )?;
    w.event("two_factor", user_id, None, "updated", &[ch("enrolment", Value::Null, json!("started"))])?;
    Ok(())
}

pub fn enable_two_factor(w: &mut W<'_>, user_id: &str, step: i64, recovery_hashes: &[String]) -> Result<()> {
    let n = w.tx.execute(
        "UPDATE credential SET totp_secret = totp_pending, totp_pending = NULL, totp_enabled_at = ?2,
           totp_last_step = ?3, recovery_codes = ?4, updated_at = ?2
         WHERE user_id = ?1 AND totp_pending IS NOT NULL AND totp_enabled_at IS NULL",
        params![user_id, w.at, step, serde_json::to_string(recovery_hashes)?],
    )?;
    if n != 1 {
        return Err(Error::Refused("Start setting up two-factor sign-in again.".into()));
    }
    w.event(
        "two_factor",
        user_id,
        None,
        "created",
        &[
            ch("enabled", json!(false), json!(true)),
            ch("recovery_codes_left", Value::Null, json!(recovery_hashes.len())),
        ],
    )?;
    Ok(())
}

pub fn set_recovery_codes(w: &mut W<'_>, user_id: &str, recovery_hashes: &[String]) -> Result<()> {
    let old: String =
        w.tx.query_row("SELECT recovery_codes FROM credential WHERE user_id = ?1", [user_id], |r| r.get(0))?;
    let old: Vec<String> = serde_json::from_str(&old).unwrap_or_default();
    w.tx.execute(
        "UPDATE credential SET recovery_codes = ?2, updated_at = ?3 WHERE user_id = ?1",
        params![user_id, serde_json::to_string(recovery_hashes)?, w.at],
    )?;
    w.event(
        "two_factor",
        user_id,
        None,
        "updated",
        &[ch("recovery_codes_left", json!(old.len()), json!(recovery_hashes.len()))],
    )?;
    Ok(())
}

/// Clears the authenticator and recovery codes; the person re-enrols.
pub fn clear_two_factor(w: &mut W<'_>, user_id: &str) -> Result<bool> {
    let on: Option<Option<String>> =
        w.tx.query_row("SELECT totp_enabled_at FROM credential WHERE user_id = ?1", [user_id], |r| r.get(0))
            .optional()?;
    let was_on = matches!(on, Some(Some(_)));
    w.tx.execute(
        "UPDATE credential SET totp_secret = NULL, totp_pending = NULL, totp_enabled_at = NULL, totp_last_step = NULL,
           recovery_codes = '[]', updated_at = ?2 WHERE user_id = ?1",
        params![user_id, w.at],
    )?;
    if was_on {
        w.event("two_factor", user_id, None, "deleted", &[ch("enabled", json!(true), json!(false))])?;
    }
    Ok(was_on)
}

// --- People (content rows) ---

fn next_colour(w: &W<'_>) -> Result<&'static str> {
    let n: i64 = w.tx.query_row("SELECT count(*) FROM user", [], |r| r.get(0))?;
    Ok(PERSON_COLOURS[n as usize % PERSON_COLOURS.len()])
}

/// Changes a person's public fields, logged as their exact diff.
fn update_user(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<()> {
    let old = fields::read(w.tx, "user", fields::USER, id)?.ok_or(Error::NotFound("person"))?;
    let mut new = old.clone();
    new.extend(patch.clone());
    let changes = fields::diff(fields::USER, &old, &new);
    if !changes.is_empty() {
        fields::apply(w.tx, "user", fields::USER, id, &changes, &w.at)?;
        w.event("user", id, None, "updated", &changes)?;
    }
    Ok(())
}

/// Changes access fields (role, can_sign_in, disabled): a user_access event.
fn update_access(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<Vec<Change>> {
    let old = fields::read(w.tx, "user", fields::USER_ACCESS, id)?.ok_or(Error::NotFound("person"))?;
    let mut new = old.clone();
    new.extend(patch.clone());
    let changes = fields::diff(fields::USER_ACCESS, &old, &new);
    if !changes.is_empty() {
        fields::apply(w.tx, "user", fields::USER_ACCESS, id, &changes, &w.at)?;
        w.event("user_access", id, None, "updated", &changes)?;
    }
    Ok(changes)
}

pub struct OwnerInput {
    pub name: String,
    pub email: String,
    pub password_hash: String,
    pub timezone: Option<String>,
    pub session: Option<NewSession>,
}

pub struct OwnerCreated {
    pub user_id: String,
    pub session_id: Option<String>,
}

/// Creates the owner (setup Step 1, unattended installs, `teambrew admin
/// create-owner`). Exactly one: the check and the insert share the write
/// transaction, so twenty submissions at once make one owner. An owner row
/// without a password (an imported desktop workspace) is claimed instead.
pub fn create_owner(w: &mut W<'_>, input: &OwnerInput) -> Result<OwnerCreated> {
    if store::owner_ready(w.tx)? {
        return Err(Error::Conflict("This server already has an owner.".into()));
    }
    let name = clean_name(&input.name)?;
    let email = clean_email(&input.email)?;
    let tz = input.timezone.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(tz) = tz {
        check_timezone(tz)?;
    }
    let existing: Option<String> =
        w.tx.query_row(
            "SELECT id FROM user WHERE role = 'owner' AND deleted_at IS NULL ORDER BY created_at LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    // The person setting up is the actor of their own creation.
    let user_id = existing.clone().unwrap_or_else(clock::new_id);
    w.actor_id = Some(user_id.clone());
    if w.workspace_id.is_empty() {
        // Step 2 names the workspace; until then it has a placeholder.
        let id = clock::new_id();
        w.workspace_id = id.clone();
        let ws = obj(
            json!({ "name": "My team", "timezone": tz.unwrap_or("UTC"), "working_days": "1,2,3,4,5", "offline_copies": "members_choose" }),
        );
        fields::insert(
            w.tx,
            "workspace",
            fields::WORKSPACE,
            &ws,
            &[("id", id.clone().into()), ("created_at", w.at.clone().into()), ("updated_at", w.at.clone().into())],
        )?;
        w.event("workspace", &id, None, "created", &fields::created(fields::WORKSPACE, &ws))?;
    }
    if store::email_taken(w.tx, &email, existing.as_deref())? {
        return Err(Error::Conflict("Someone here already signs in with that email.".into()));
    }
    if existing.is_some() {
        update_user(w, &user_id, &obj(json!({ "name": name, "email": email })))?;
        update_access(w, &user_id, &obj(json!({ "can_sign_in": true, "disabled": false })))?;
    } else {
        insert_user_with_id(w, &user_id, &name, &email, WsRole::Owner, tz)?;
    }
    set_password(w, &user_id, &input.password_hash)?;
    // An imported workspace brought its name, timezone and working days, so
    // its setup skips Step 2 (plan, 9.3).
    let next_step = if existing.is_some() { 3 } else { 2 };
    w.tx.execute("UPDATE instance SET setup_step = max(setup_step, ?1)", [next_step])?;
    let session_id = match &input.session {
        Some(s) => Some(sign_in(w, &user_id, s)?),
        None => None,
    };
    Ok(OwnerCreated { user_id, session_id })
}

fn insert_user_with_id(
    w: &mut W<'_>,
    id: &str,
    name: &str,
    email: &str,
    role: WsRole,
    tz: Option<&str>,
) -> Result<String> {
    let mut user = obj(json!({ "name": name, "colour": next_colour(w)?, "email": email }));
    if let Some(tz) = tz {
        user.insert("timezone".into(), json!(tz));
    }
    let access = obj(json!({ "role": role.as_str(), "can_sign_in": true, "disabled": false }));
    let mut row = user.clone();
    row.extend(access.clone());
    fields::insert(
        w.tx,
        "user",
        &fields::logged_columns("user"),
        &row,
        &[
            ("id", id.to_string().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("user", id, None, "created", &fields::created(fields::USER, &user))?;
    w.event("user_access", id, None, "updated", &fields::created(fields::USER_ACCESS, &access))?;
    Ok(id.to_string())
}

/// Step 2: the workspace's name, timezone and working days.
pub fn update_workspace(w: &mut W<'_>, name: &str, timezone: &str, working_days: &str) -> Result<()> {
    crate::service::require_workspace(w)?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(invalid("Give the workspace a name of at most 80 characters."));
    }
    check_timezone(timezone.trim())?;
    let mut days: Vec<u8> = Vec::new();
    for d in working_days.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let n: u8 = d.parse().ok().filter(|n| (1..=7).contains(n)).ok_or_else(|| invalid("Working days are 1 to 7"))?;
        if !days.contains(&n) {
            days.push(n);
        }
    }
    if days.is_empty() {
        return Err(invalid("Choose at least one working day."));
    }
    days.sort();
    let days = days.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    let id = w.workspace_id.clone();
    let old = fields::read(w.tx, "workspace", fields::WORKSPACE, &id)?.ok_or(Error::NotFound("workspace"))?;
    let mut new = old.clone();
    new.extend(obj(json!({ "name": name, "timezone": timezone.trim(), "working_days": days })));
    let changes = fields::diff(fields::WORKSPACE, &old, &new);
    if !changes.is_empty() {
        fields::apply(w.tx, "workspace", fields::WORKSPACE, &id, &changes, &w.at)?;
        w.event("workspace", &id, None, "updated", &changes)?;
    }
    Ok(())
}

/// Moves setup on; it never goes back.
pub fn set_setup_step(w: &mut W<'_>, step: i64) -> Result<()> {
    w.tx.execute("UPDATE instance SET setup_step = max(setup_step, ?1)", [step])?;
    Ok(())
}

pub fn finish_setup(w: &mut W<'_>) -> Result<()> {
    w.tx.execute("UPDATE instance SET setup_step = 5, setup_completed_at = coalesce(setup_completed_at, ?1)", [&w.at])?;
    Ok(())
}

// --- Roles and access ---

/// A person's workspace role. The owner's role never changes here.
pub fn set_role(w: &mut W<'_>, user_id: &str, role: WsRole) -> Result<()> {
    if role == WsRole::Owner {
        return Err(Error::Refused("There is one owner; that role can't be given here.".into()));
    }
    let cur: String =
        w.tx.query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL", [user_id], |r| r.get(0))
            .optional()?
            .ok_or(Error::NotFound("person"))?;
    if cur == "owner" {
        return Err(Error::Refused("The owner's role can't be changed.".into()));
    }
    update_access(w, user_id, &obj(json!({ "role": role.as_str() })))?;
    if role == WsRole::Guest {
        // Guests may not keep offline copies (D20 / S1), and any project feeds
        // for projects they aren't members of are revoked at once.
        crate::features::sync_s1::authority::device::revoke_for_user(w, user_id, "made_guest")?;
        crate::features::calendar::revoke_inaccessible_feeds(w, user_id)?;
    }
    Ok(())
}

/// Disables or re-enables a person. Disabling ends their sessions at once.
pub fn set_disabled(w: &mut W<'_>, user_id: &str, disabled: bool) -> Result<usize> {
    let cur: String =
        w.tx.query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL", [user_id], |r| r.get(0))
            .optional()?
            .ok_or(Error::NotFound("person"))?;
    if cur == "owner" && disabled {
        return Err(Error::Refused("The owner can't be disabled.".into()));
    }
    update_access(w, user_id, &obj(json!({ "disabled": disabled })))?;
    if disabled {
        // Offboarding in the same command: their API tokens and calendar
        // subscribe links end with their sessions. Their Google link ends
        // after the command (`features::calendar::disconnect_person`), and
        // the pusher ends it on its own at its next run.
        crate::features::ai::revoke_for_user(w, user_id, "person disabled")?;
        crate::features::calendar::revoke_person_feeds(w, user_id)?;
        crate::features::sync_s1::authority::device::revoke_for_user(w, user_id, "disabled")?;
        return end_sessions(w, Some(user_id), None);
    }
    Ok(0)
}

/// Sets a person's role in one project, or removes them (None).
pub fn set_membership(w: &mut W<'_>, project_id: &str, user_id: &str, role: Option<ProjectRole>) -> Result<()> {
    write_membership(w, project_id, user_id, role)?;
    // The project's named lead follows its Members: someone just made lead
    // may become it, and someone who just stopped leading never stays it.
    let demoted = (role != Some(ProjectRole::Lead)).then_some(user_id);
    sync_lead(w, project_id, demoted)
}

// --- The project's lead (project.lead_id), kept to its Members ---
//
// A project may have several lead rows; `project.lead_id` names the one its
// header and Portfolio show. It is kept to the Members tab: when it names
// someone who doesn't lead the project (their row says otherwise, or they
// just stopped leading), it moves to the first lead row, or to nobody. An
// owner or admin named lead with no row (whoever made the project) gives way
// to a lead row. A member named lead with no row is given a lead row first,
// so moving the name never takes their role away.

/// Who `project.lead_id` should name, and whether a member named lead with
/// no row needs a lead row to keep leading.
fn lead_for(w: &W<'_>, project_id: &str, demoted: Option<&str>) -> Result<(Option<String>, Option<String>, bool)> {
    let cur: Option<String> =
        w.tx.query_row("SELECT lead_id FROM project WHERE id = ?1", [project_id], |r| r.get(0)).optional()?.flatten();
    let rows: Vec<String> = {
        let mut st = w.tx.prepare(
            "SELECT m.user_id FROM membership m JOIN user u ON u.id = m.user_id
              WHERE m.project_id = ?1 AND m.role = 'lead' AND m.deleted_at IS NULL AND u.deleted_at IS NULL
              ORDER BY m.created_at, m.id",
        )?;
        st.query_map([project_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let Some(cur_id) = cur.clone() else { return Ok((cur, rows.first().cloned(), false)) };
    if rows.contains(&cur_id) {
        return Ok((cur, Some(cur_id), false));
    }
    // (role, has a live row) of the person named.
    let named: Option<(String, bool)> = w
        .tx
        .query_row(
            "SELECT u.role, EXISTS (SELECT 1 FROM membership m WHERE m.project_id = ?1 AND m.user_id = u.id AND m.deleted_at IS NULL)
               FROM user u WHERE u.id = ?2 AND u.deleted_at IS NULL",
            [project_id, &cur_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let leads_unnamed = |n: &Option<(String, bool)>| match n {
        Some((role, has_row)) => match role.as_str() {
            "owner" | "admin" => true,
            "member" => !has_row && demoted != Some(cur_id.as_str()),
            _ => false,
        },
        None => false,
    };
    let still = leads_unnamed(&named);
    let is_member = named.as_ref().is_some_and(|(r, _)| r == "member");
    Ok(match rows.first() {
        // A member named lead with no row keeps the name, with a row now.
        Some(_) if still && is_member => (cur, Some(cur_id), true),
        Some(first) => (cur, Some(first.clone()), false),
        None if still => (cur, Some(cur_id), false),
        None => (cur, None, false),
    })
}

/// Keeps `project.lead_id` to the project's Members, logging what moves.
pub fn sync_lead(w: &mut W<'_>, project_id: &str, demoted: Option<&str>) -> Result<()> {
    let (cur, want, needs_row) = lead_for(w, project_id, demoted)?;
    if needs_row && let Some(uid) = want.as_deref() {
        write_membership(w, project_id, uid, Some(ProjectRole::Lead))?;
    }
    if cur == want {
        return Ok(());
    }
    let old = fields::read(w.tx, "project", fields::PROJECT, project_id)?.ok_or(Error::NotFound("project"))?;
    let mut new = old.clone();
    new.insert("lead_id".into(), want.map(Value::String).unwrap_or(Value::Null));
    let changes = fields::diff(fields::PROJECT, &old, &new);
    if !changes.is_empty() {
        fields::apply(w.tx, "project", fields::PROJECT, project_id, &changes, &w.at)?;
        w.event("project", project_id, Some(project_id), "updated", &changes)?;
    }
    Ok(())
}

/// Puts every live project's named lead right (schema step 19's data
/// change): a logged system command, run when the workspace's own program
/// opens it. Writes nothing when every project is already right.
pub fn fix_project_leads(w: &mut W<'_>) -> Result<usize> {
    let ids: Vec<String> = {
        let mut st = w.tx.prepare("SELECT id FROM project WHERE deleted_at IS NULL ORDER BY created_at, id")?;
        st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let before = w.events.len();
    for id in ids {
        sync_lead(w, &id, None)?;
    }
    Ok(w.events.len() - before)
}

/// [`fix_project_leads`] as the workspace's own program opens it: on its
/// desktop or its server, never on a copy that moved away (read-only).
pub fn fix_leads_at_open(store: &crate::db::Store) -> Result<()> {
    let needed = store.read(|c| {
        if crate::features::moves::lock_state(c)?.is_some() {
            return Ok(false);
        }
        Ok(c.query_row(DRIFTED_LEADS, [], |r| r.get::<_, i64>(0))? > 0)
    })?;
    if needed {
        crate::service::system_command(store, fix_project_leads)?;
    }
    Ok(())
}

/// How many live projects' named lead is not one of their lead rows while
/// they have lead rows, or names someone with a row that isn't lead: the
/// projects [`fix_project_leads`] would change. A quick check, so opening a
/// workspace with nothing to fix writes nothing.
const DRIFTED_LEADS: &str = "SELECT count(*) FROM project p WHERE p.deleted_at IS NULL AND (
    (EXISTS (SELECT 1 FROM membership m WHERE m.project_id = p.id AND m.role = 'lead' AND m.deleted_at IS NULL)
     AND NOT EXISTS (SELECT 1 FROM membership m WHERE m.project_id = p.id AND m.role = 'lead'
                       AND m.deleted_at IS NULL AND m.user_id IS p.lead_id))
    OR EXISTS (SELECT 1 FROM membership m WHERE m.project_id = p.id AND m.user_id = p.lead_id
                 AND m.deleted_at IS NULL AND m.role != 'lead'))";

/// Writes one membership row (made, changed, removed or brought back).
fn write_membership(w: &mut W<'_>, project_id: &str, user_id: &str, role: Option<ProjectRole>) -> Result<()> {
    let exists: Option<i64> =
        w.tx.query_row("SELECT 1 FROM project WHERE id = ?1 AND deleted_at IS NULL", [project_id], |r| r.get(0))
            .optional()?;
    if exists.is_none() {
        return Err(Error::NotFound("project"));
    }
    match (store::membership_row(w.tx, project_id, user_id)?, role) {
        (None, None) => Ok(()),
        (None, Some(r)) => {
            let id = clock::new_id();
            let row = obj(json!({ "project_id": project_id, "user_id": user_id, "role": r.as_str() }));
            fields::insert(
                w.tx,
                "membership",
                fields::MEMBERSHIP,
                &row,
                &[
                    ("id", id.clone().into()),
                    ("workspace_id", w.workspace_id.clone().into()),
                    ("created_at", w.at.clone().into()),
                    ("updated_at", w.at.clone().into()),
                ],
            )?;
            w.event("membership", &id, Some(project_id), "created", &fields::created(fields::MEMBERSHIP, &row))?;
            Ok(())
        }
        (Some((id, _, _)), r) => {
            let old =
                fields::read(w.tx, "membership", fields::MEMBERSHIP, &id)?.ok_or(Error::NotFound("membership"))?;
            let mut new = old.clone();
            match r {
                Some(r) => {
                    new.insert("role".into(), json!(r.as_str()));
                    new.insert("deleted_at".into(), Value::Null);
                }
                None => {
                    new.insert("deleted_at".into(), json!(w.at));
                }
            }
            let changes = fields::diff(fields::MEMBERSHIP, &old, &new);
            if changes.is_empty() {
                return Ok(());
            }
            let was_deleted = !old.get("deleted_at").unwrap_or(&Value::Null).is_null();
            let action = match (was_deleted, r.is_some()) {
                (_, false) => "deleted",
                (true, true) => "restored",
                (false, true) => "updated",
            };
            fields::apply(w.tx, "membership", fields::MEMBERSHIP, &id, &changes, &w.at)?;
            w.event("membership", &id, Some(project_id), action, &changes)?;
            if r.is_none() {
                crate::features::calendar::revoke_inaccessible_feeds(w, user_id)?;
            }
            Ok(())
        }
    }
}

// --- Invites ---

pub struct NewInvite {
    pub token_hash: String,
    pub role: WsRole,
    pub projects: Vec<ProjectGrant>,
    pub claims_user_id: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
    pub expires_at: String,
}

pub fn create_invite(w: &mut W<'_>, inv: &NewInvite) -> Result<String> {
    crate::service::require_workspace(w)?;
    if inv.role == WsRole::Owner {
        return Err(invalid("An invite can't make an owner."));
    }
    for g in &inv.projects {
        if ProjectRole::parse(&g.role).is_none() {
            return Err(invalid(format!("{:?} is not a project role", g.role)));
        }
        let ok: Option<i64> =
            w.tx.query_row("SELECT 1 FROM project WHERE id = ?1 AND deleted_at IS NULL", [&g.project_id], |r| r.get(0))
                .optional()?;
        if ok.is_none() {
            return Err(Error::NotFound("project"));
        }
    }
    let email = match inv.email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(e) => Some(clean_email(e)?),
        None => None,
    };
    let name = match inv.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => Some(clean_name(n)?),
        None => None,
    };
    if let Some(e) = &email
        && store::email_taken(w.tx, e, inv.claims_user_id.as_deref())?
    {
        return Err(Error::Conflict("Someone here already signs in with that email.".into()));
    }
    if let Some(claim) = &inv.claims_user_id {
        claimable(w, claim)?;
    }
    let id = clock::new_id();
    w.tx.execute(
        "INSERT INTO invite (id, token_hash, role, projects, claims_user_id, email, name, created_by, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            id,
            inv.token_hash,
            inv.role.as_str(),
            serde_json::to_string(&inv.projects)?,
            inv.claims_user_id,
            email,
            name,
            w.actor_id,
            w.at,
            inv.expires_at
        ],
    )?;
    w.event(
        "invite",
        &id,
        None,
        "created",
        &[
            ch("role", Value::Null, json!(inv.role.as_str())),
            ch("projects", Value::Null, serde_json::to_value(&inv.projects)?),
            ch("claims_user_id", Value::Null, json!(inv.claims_user_id)),
            ch("email", Value::Null, json!(email)),
            ch("expires_at", Value::Null, json!(inv.expires_at)),
        ],
    )?;
    Ok(id)
}

/// May an invite claim this person's row? Only a person without sign-in,
/// never the owner, and not someone disabled. Checked when the invite is
/// made and again when it is accepted, so a second invite for the same row
/// can never take over the account the first one made.
fn claimable(w: &W<'_>, user_id: &str) -> Result<()> {
    let row: Option<(bool, String, bool)> =
        w.tx.query_row(
            "SELECT can_sign_in, role, disabled FROM user WHERE id = ?1 AND deleted_at IS NULL",
            [user_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match row {
        None => Err(Error::NotFound("person")),
        Some((true, _, _)) => Err(Error::Conflict("That person already signs in.".into())),
        Some((_, r, _)) if r == "owner" => Err(Error::Refused("The owner can't be claimed by invite.".into())),
        Some((_, _, true)) => Err(Error::Refused("That person is disabled; re-enable them first.".into())),
        _ => Ok(()),
    }
}

pub fn revoke_invite(w: &mut W<'_>, id: &str) -> Result<()> {
    let inv = store::invite(w.tx, id)?.ok_or(Error::NotFound("invite"))?;
    if inv.used_at.is_some() {
        return Err(Error::Conflict("That invite was already used.".into()));
    }
    if inv.revoked_at.is_some() {
        return Ok(());
    }
    w.tx.execute("UPDATE invite SET revoked_at = ?2 WHERE id = ?1", params![id, w.at])?;
    w.event("invite", id, None, "updated", &[ch("revoked_at", Value::Null, json!(w.at))])?;
    Ok(())
}

pub fn mark_invite_emailed(w: &mut W<'_>, id: &str) -> Result<()> {
    w.tx.execute("UPDATE invite SET emailed_at = ?2 WHERE id = ?1", params![id, w.at])?;
    w.event("invite", id, None, "updated", &[ch("emailed_at", Value::Null, json!(w.at))])?;
    Ok(())
}

/// Why an invite or reset link no longer works, if it doesn't.
pub fn link_problem(used: bool, revoked: bool, expires_at: &str, now: &str) -> Option<&'static str> {
    if used {
        Some("This link was already used. Ask your admin for a new one.")
    } else if revoked {
        Some("This invite was withdrawn. Ask your admin for a new one.")
    } else if expires_at <= now {
        Some("This link has expired. Ask your admin for a new one.")
    } else {
        None
    }
}

pub struct Acceptance {
    pub name: String,
    pub email: String,
    pub password_hash: String,
    pub session: NewSession,
}

/// Accepts an invite: makes the person (or claims their row), their project
/// roles and their first session, and uses the link up. One command, so a
/// link raced from two browsers works once.
pub fn accept_invite(w: &mut W<'_>, token_hash: &str, a: &Acceptance) -> Result<(String, String)> {
    let inv = store::invite_by_hash(w.tx, token_hash)?.ok_or(Error::NotFound("invite"))?;
    if let Some(why) = link_problem(inv.used_at.is_some(), inv.revoked_at.is_some(), &inv.expires_at, &w.at) {
        return Err(Error::Refused(why.into()));
    }
    let name = clean_name(&a.name)?;
    let email = clean_email(&a.email)?;
    if store::email_taken(w.tx, &email, inv.claims_user_id.as_deref())? {
        return Err(Error::Conflict("Someone here already signs in with that email.".into()));
    }
    let role = WsRole::parse(&inv.role).filter(|r| *r != WsRole::Owner).ok_or_else(|| invalid("bad invite role"))?;
    let user_id = match &inv.claims_user_id {
        Some(id) => {
            claimable(w, id).map_err(|e| match e {
                Error::NotFound(_) => Error::Refused(
                    "The person this invite was for is no longer here. Ask your admin for a new one.".into(),
                ),
                other => other,
            })?;
            w.actor_id = Some(id.clone());
            update_user(w, id, &obj(json!({ "name": name, "email": email })))?;
            update_access(w, id, &obj(json!({ "role": role.as_str(), "can_sign_in": true, "disabled": false })))?;
            id.clone()
        }
        None => {
            let id = clock::new_id();
            w.actor_id = Some(id.clone());
            insert_user_with_id(w, &id, &name, &email, role, None)?;
            id
        }
    };
    for g in &inv.projects {
        if let Some(r) = ProjectRole::parse(&g.role) {
            // A project deleted since the invite was made is skipped.
            match set_membership(w, &g.project_id, &user_id, Some(r)) {
                Err(Error::NotFound(_)) => {}
                other => other?,
            }
        }
    }
    set_password(w, &user_id, &a.password_hash)?;
    w.tx.execute("UPDATE invite SET used_at = ?2, used_by = ?3 WHERE id = ?1", params![inv.id, w.at, user_id])?;
    w.event(
        "invite",
        &inv.id,
        None,
        "updated",
        &[ch("used_at", Value::Null, json!(w.at)), ch("used_by", Value::Null, json!(user_id))],
    )?;
    let session_id = sign_in(w, &user_id, &a.session)?;
    Ok((user_id, session_id))
}

// --- Reset links ---

pub fn create_reset_link(
    w: &mut W<'_>,
    user_id: &str,
    token_hash: &str,
    clears_two_factor: bool,
    expires_at: &str,
    created_by: Option<&str>,
) -> Result<String> {
    let ok: Option<i64> =
        w.tx.query_row("SELECT can_sign_in FROM user WHERE id = ?1 AND deleted_at IS NULL", [user_id], |r| r.get(0))
            .optional()?;
    match ok {
        None => return Err(Error::NotFound("person")),
        Some(0) => return Err(Error::Refused("That person doesn't sign in; send them an invite instead.".into())),
        _ => {}
    }
    let id = clock::new_id();
    let by = created_by.map(str::to_string).or_else(|| w.actor_id.clone());
    w.tx.execute(
        "INSERT INTO reset_link (id, token_hash, user_id, clears_two_factor, created_by, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, token_hash, user_id, clears_two_factor as i64, by, w.at, expires_at],
    )?;
    w.event(
        "reset_link",
        &id,
        None,
        "created",
        &[
            ch("user_id", Value::Null, json!(user_id)),
            ch("clears_two_factor", Value::Null, json!(clears_two_factor)),
            ch("created_by", Value::Null, json!(by)),
            ch("expires_at", Value::Null, json!(expires_at)),
        ],
    )?;
    Ok(id)
}

/// Uses a reset link: the new password, two-factor cleared if the link
/// says so, every session of that person ended. Returns the user id.
pub fn use_reset_link(w: &mut W<'_>, token_hash: &str, password_hash: &str) -> Result<String> {
    let link = store::reset_by_hash(w.tx, token_hash)?.ok_or(Error::NotFound("reset link"))?;
    if let Some(why) = link_problem(link.used_at.is_some(), false, &link.expires_at, &w.at) {
        return Err(Error::Refused(why.into()));
    }
    let acct = store::account(w.tx, &link.user_id)?.ok_or(Error::NotFound("person"))?;
    if acct.disabled || acct.deleted || !acct.can_sign_in {
        return Err(Error::Refused("This account is disabled. Ask your admin.".into()));
    }
    w.actor_id = Some(link.user_id.clone());
    w.tx.execute("UPDATE reset_link SET used_at = ?2 WHERE id = ?1", params![link.id, w.at])?;
    w.event("reset_link", &link.id, None, "updated", &[ch("used_at", Value::Null, json!(w.at))])?;
    set_password(w, &link.user_id, password_hash)?;
    if link.clears_two_factor {
        clear_two_factor(w, &link.user_id)?;
    }
    end_sessions(w, Some(&link.user_id), None)?;
    Ok(link.user_id)
}

// --- Settings ---

/// Changes a server setting that is not content (the email settings),
/// logged as a credential change named by the setting.
pub fn set_server_setting(w: &mut W<'_>, key: &str, value: &Value, shown: Vec<Change>) -> Result<()> {
    store::set_setting(w.tx, key, value)?;
    if !shown.is_empty() {
        w.event("credential", key, None, "updated", &shown)?;
    }
    Ok(())
}

/// After a restore with `--sign-out-everyone`: ends every session, logged.
pub fn sign_out_everyone(w: &mut W<'_>) -> Result<usize> {
    end_sessions(w, None, None)
}

/// "Revoke every API token and calendar link" (D19, after a restore, and
/// `teambrew restore --revoke-tokens`): ends every API token (the ai slice)
/// and every calendar subscribe link (the calendar slice) in one command.
/// Google links end after it, with `features::calendar::disconnect_all`.
pub fn revoke_tokens_and_feeds(w: &mut W<'_>) -> Result<(usize, usize)> {
    let tokens = crate::features::ai::revoke_all(w, "revoked after a restore")?;
    let feeds = crate::features::calendar::revoke_all_feeds(w)?;
    Ok((tokens, feeds))
}

// --- Keys and ownership (routes_keys; docs/OFFICE-SERVER.md) ---

/// The server setting that names the owner's live recovery link (the admin
/// key after setup), so a new one revokes it.
pub const RECOVERY_LINK_SETTING: &str = "owner_recovery_link";

/// Hands the owner role to `to`; `from` (the owner) becomes an admin. One
/// write, so there is an owner at every moment and never two.
pub fn transfer_ownership(w: &mut W<'_>, from: &str, to: &str) -> Result<()> {
    if from == to {
        return Err(Error::Refused("You are already the owner.".into()));
    }
    let cur: Option<(String, i64, i64)> = w
        .tx
        .query_row("SELECT role, can_sign_in, disabled FROM user WHERE id = ?1 AND deleted_at IS NULL", [to], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let Some((role, can_sign_in, disabled)) = cur else { return Err(Error::NotFound("person")) };
    if can_sign_in == 0 || disabled != 0 {
        return Err(Error::Refused("Ownership goes only to someone who signs in and is not disabled.".into()));
    }
    if role == "guest" {
        return Err(Error::Refused("Make them a member or admin first: a guest can't become the owner.".into()));
    }
    let from_role: Option<String> =
        w.tx.query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL", [from], |r| r.get(0))
            .optional()?;
    if from_role.as_deref() != Some("owner") {
        return Err(Error::Refused("Only the owner can hand over ownership.".into()));
    }
    update_access(w, from, &obj(json!({ "role": "admin" })))?;
    update_access(w, to, &obj(json!({ "role": "owner" })))?;
    Ok(())
}

/// A new owner recovery link (the admin key after setup): a reset link for
/// the owner that also clears two-factor sign-in. The one before it is
/// deleted, so only the newest works. Answers the new link's id.
pub fn replace_recovery_link(w: &mut W<'_>, owner_id: &str, token_hash: &str, expires_at: &str) -> Result<String> {
    if let Some(old) = store::setting(w.tx, RECOVERY_LINK_SETTING)?.and_then(|v| v.as_str().map(str::to_string)) {
        let n = w.tx.execute("DELETE FROM reset_link WHERE id = ?1", [&old])?;
        if n > 0 {
            w.event("reset_link", &old, None, "deleted", &[])?;
        }
    }
    let id = create_reset_link(w, owner_id, token_hash, true, expires_at, Some(owner_id))?;
    store::set_setting(w.tx, RECOVERY_LINK_SETTING, &json!(id))?;
    Ok(id)
}

/// Logs a key rotation (the team CA, the instance key): what changed, by
/// its public fingerprint, never a secret.
pub fn log_key_rotation(w: &mut W<'_>, field: &str, old: &str, new: &str) -> Result<()> {
    let id: String = w.tx.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
    w.event("instance", &id, None, "updated", &[ch(field, json!(old), json!(new))])?;
    Ok(())
}

/// An authenticator code used to confirm a key or ownership change: the
/// same code can't confirm another (as at sign-in).
pub fn use_totp_step(w: &mut W<'_>, user_id: &str, step: i64) -> Result<()> {
    w.tx.execute("UPDATE credential SET totp_last_step = ?2 WHERE user_id = ?1", params![user_id, step])?;
    Ok(())
}
