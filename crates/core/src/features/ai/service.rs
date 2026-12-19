//! Every write the ai slice makes, inside `Service::command` (the one write
//! path, docs/dev/SLICES.md): tokens made and revoked (logged as api_token
//! events, never with the hash), confirm ids, and comments added by Claude.
//!
//! OAuth connections (M6, docs/OAUTH.md) are api_token rows too, with
//! source `oauth`: [`ApiTokenRows`] makes and revokes them for the OAuth
//! engine, which logs both itself. Every revoke here that could reach one
//! goes through the engine's own revoke, so the grant ends with its row.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::tokens::{self, Access, Channel};
use crate::clock;
use crate::error::{Error, Result, invalid};
use crate::features::oauth;
use crate::service::{Actor, Change, Service, Via, W};

/// What a person asks for when making a token.
#[derive(Clone, Debug, Deserialize)]
pub struct NewToken {
    pub name: String,
    /// "read_only" (the default) or "read_write".
    #[serde(default)]
    pub access: Option<String>,
    /// "stdio" or "http"; the default depends on where it is made.
    #[serde(default)]
    pub channel: Option<String>,
    /// Project ids or keys it is limited to; none or empty for every project.
    #[serde(default)]
    pub projects: Option<Vec<String>>,
    /// Days until it expires; none for never (the default, plan 11.4).
    #[serde(default)]
    pub expires_in_days: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Made {
    pub id: String,
}

/// Makes a token for `user_id`. The secret is made by the caller and only
/// its hash comes in here, so no secret is ever in a command's answer (which
/// an op receipt would keep).
pub fn create_token(
    w: &mut W<'_>,
    user_id: &str,
    input: &NewToken,
    token_hash: &str,
    default_channel: Channel,
    allowed: &[Channel],
) -> Result<Made> {
    crate::service::require_workspace(w)?;
    let name = input.name.trim();
    if name.is_empty() {
        return Err(invalid("Give the token a name, such as \"Claude on laptop\"."));
    }
    if name.chars().count() > 80 {
        return Err(invalid("A token name is at most 80 characters."));
    }
    let access = match input.access.as_deref() {
        None | Some("") => Access::ReadOnly,
        Some(a) => Access::parse(a).ok_or_else(|| invalid("access is read_only or read_write"))?,
    };
    let channel = match input.channel.as_deref() {
        None | Some("") => default_channel,
        Some(c) => Channel::parse(c).ok_or_else(|| invalid("channel is stdio or http"))?,
    };
    if !allowed.contains(&channel) {
        return Err(invalid(match channel {
            Channel::Stdio => "A team server has no stdio route: make an http token here.",
            Channel::Http => "Only stdio tokens can be made here.",
        }));
    }
    let active: Option<i64> = w
        .tx
        .query_row("SELECT 1 FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0", [user_id], |r| r.get(0))
        .optional()?;
    if active.is_none() {
        return Err(Error::Refused("Only an active person can make tokens.".into()));
    }
    let projects = match &input.projects {
        None => Value::Null,
        Some(list) if list.is_empty() => Value::Null,
        Some(list) => {
            let mut ids: Vec<Value> = Vec::new();
            for p in list {
                let id: Option<String> =
                    w.tx.query_row(
                        "SELECT id FROM project WHERE (id = ?1 OR key = ?1) AND deleted_at IS NULL",
                        [p.trim()],
                        |r| r.get(0),
                    )
                    .optional()?;
                let id = id.ok_or_else(|| invalid(format!("There is no project {p}.")))?;
                if !ids.contains(&Value::String(id.clone())) {
                    ids.push(Value::String(id));
                }
            }
            Value::Array(ids)
        }
    };
    let expires_at = match input.expires_in_days {
        None | Some(0) => Value::Null,
        Some(d) if (1..=3650).contains(&d) => Value::String(
            (chrono::Utc::now() + chrono::Duration::days(d)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        ),
        Some(_) => return Err(invalid("expires_in_days is from 1 to 3650, or none for never")),
    };
    let id = clock::new_id();
    w.tx.execute(
        "INSERT INTO api_token (id, workspace_id, user_id, name, access, channel, projects, token_hash, source,
                                created_at, updated_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'manual', ?9, ?9, ?10)",
        rusqlite::params![
            id,
            w.workspace_id,
            user_id,
            name,
            access.as_str(),
            channel.as_str(),
            if projects.is_null() { None } else { Some(projects.to_string()) },
            token_hash,
            w.at,
            expires_at.as_str(),
        ],
    )?;
    let ch = |field: &str, new: Value| Change { field: field.into(), old: Value::Null, new };
    w.event(
        "api_token",
        &id,
        None,
        "created",
        &[
            ch("user_id", json!(user_id)),
            ch("name", json!(name)),
            ch("access", json!(access.as_str())),
            ch("channel", json!(channel.as_str())),
            ch("projects", projects),
            ch("expires_at", expires_at),
            ch("source", json!("manual")),
        ],
    )?;
    Ok(Made { id })
}

fn revoke_row(w: &mut W<'_>, id: &str, reason: &str) -> Result<bool> {
    let n = w.tx.execute(
        "UPDATE api_token SET revoked_at = ?1, revoked_reason = ?2, updated_at = ?1 WHERE id = ?3 AND revoked_at IS NULL",
        rusqlite::params![w.at, reason, id],
    )?;
    if n == 0 {
        return Ok(false);
    }
    let at = w.at.clone();
    w.event(
        "api_token",
        id,
        None,
        "updated",
        &[
            Change { field: "revoked_at".into(), old: Value::Null, new: json!(at) },
            Change { field: "revoked_reason".into(), old: Value::Null, new: json!(reason) },
        ],
    )?;
    Ok(true)
}

/// Revokes one token. With `owner`, only that person's own token. An OAuth
/// connection's row (source `oauth`) is revoked through the engine, which
/// ends the grant and its access and refresh tokens and logs it once.
pub fn revoke_token(w: &mut W<'_>, id: &str, owner: Option<&str>, reason: &str) -> Result<()> {
    let row: Option<(String, Option<String>, String)> =
        w.tx.query_row("SELECT user_id, revoked_at, source FROM api_token WHERE id = ?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let Some((user_id, revoked_at, source)) = row else {
        return Err(Error::NotFound("token"));
    };
    if owner.is_some_and(|o| o != user_id) {
        return Err(Error::NotFound("token"));
    }
    if source == OAUTH_SOURCE {
        oauth::service::revoke_by_api_token(w, &ApiTokenRows, id, reason)?;
        return Ok(());
    }
    if revoked_at.is_some() {
        return Ok(());
    }
    revoke_row(w, id, reason)?;
    Ok(())
}

/// Revokes every live token of one person, OAuth connections first, for
/// example when they are disabled or removed (hook for the team and server
/// slices: call it inside the same command). Tokens and connections of a
/// disabled person already fail their checks; this makes the lists say so
/// too.
pub fn revoke_for_user(w: &mut W<'_>, user_id: &str, reason: &str) -> Result<usize> {
    // The engine marks each connection's row as it ends the grant, so the
    // walk below finds only personal tokens and logs nothing twice.
    let mut n = oauth::service::revoke_for_user(w, &ApiTokenRows, user_id, reason)?;
    for id in live_ids(w, Some(user_id))? {
        n += revoke_row(w, &id, reason)? as usize;
    }
    Ok(n)
}

/// Revokes every live token and OAuth connection in the workspace ("Revoke
/// every API token and calendar link" after a restore, D19; hook for the
/// server slice).
pub fn revoke_all(w: &mut W<'_>, reason: &str) -> Result<usize> {
    let mut n = oauth::service::revoke_all(w, &ApiTokenRows, reason)?;
    for id in live_ids(w, None)? {
        n += revoke_row(w, &id, reason)? as usize;
    }
    Ok(n)
}

/// The source of an OAuth connection's api_token row.
pub const OAUTH_SOURCE: &str = "oauth";

/// The api_token rows of OAuth connections (the engine's
/// [`oauth::ApiTokenLink`]). A row has the grant's id as its own, so the
/// grant's events are its history; source `oauth` and channel `http`; and a
/// token_hash no bearer token can ever match (`oauth:` and the grant id: a
/// bearer's hash is 64 hex characters), since the engine checks access
/// tokens itself, with their expiry and audience. Both calls run inside the
/// engine's command and log nothing: the engine logs the grant and its end.
pub struct ApiTokenRows;

impl oauth::ApiTokenLink for ApiTokenRows {
    fn grant_made(&self, w: &mut W<'_>, grant: &oauth::LinkedGrant) -> Result<Option<String>> {
        let access = Access::parse(&grant.access).unwrap_or(Access::ReadOnly);
        w.tx.execute(
            "INSERT INTO api_token (id, workspace_id, user_id, name, access, channel, projects, token_hash, source,
                                    created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?9)",
            rusqlite::params![
                grant.grant_id,
                w.workspace_id,
                grant.user_id,
                grant.name,
                access.as_str(),
                Channel::Http.as_str(),
                format!("oauth:{}", grant.grant_id),
                OAUTH_SOURCE,
                w.at,
            ],
        )?;
        Ok(Some(grant.grant_id.clone()))
    }

    fn grant_revoked(&self, w: &mut W<'_>, api_token_id: &str, reason: &str) -> Result<()> {
        w.tx.execute(
            "UPDATE api_token SET revoked_at = ?1, revoked_reason = ?2, updated_at = ?1
              WHERE id = ?3 AND source = ?4 AND revoked_at IS NULL",
            rusqlite::params![w.at, reason, api_token_id, OAUTH_SOURCE],
        )?;
        Ok(())
    }
}

/// Ends one OAuth connection. With `owner`, only that person's own (their
/// "Disconnect" on the Connect Claude screen); without, anyone's (an
/// admin's revoke). Every other connection keeps working.
pub fn disconnect(w: &mut W<'_>, grant_id: &str, owner: Option<&str>, reason: &str) -> Result<()> {
    oauth::service::revoke_grant(w, &ApiTokenRows, grant_id, owner, reason)
}

fn live_ids(w: &W<'_>, user_id: Option<&str>) -> Result<Vec<String>> {
    let mut stmt = w.tx.prepare(
        "SELECT id FROM api_token WHERE revoked_at IS NULL AND (?1 IS NULL OR user_id = ?1) ORDER BY created_at",
    )?;
    let ids = stmt.query_map([user_id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(ids)
}

/// Notes that a token was used, at most once a minute per token and process.
/// "Last used" is not logged (plan, section 5).
pub fn touch(svc: &Service, token_id: &str) {
    static SEEN: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let map = seen.get_or_insert_with(HashMap::new);
        if map.get(token_id).is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        map.insert(token_id.to_string(), Instant::now());
    }
    let system = Actor { user_id: None, via: Via::System, agent: None };
    let id = token_id.to_string();
    let r = svc.command(&system, None, |w| {
        w.tx.execute("UPDATE api_token SET last_used_at = ?1 WHERE id = ?2", rusqlite::params![w.at, id])?;
        Ok(())
    });
    if let Err(e) = r {
        eprintln!("crewline: could not note a token's last use: {e}");
    }
}

/// How long a confirm id lives (plan, 11.6).
pub const CONFIRM_MINUTES: i64 = 10;

fn later(minutes: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::minutes(minutes)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Keeps a previewed change for `token_id` and returns its confirm id.
pub fn save_confirmation(w: &W<'_>, token_id: &str, tool: &str, args: &Value, preview: &Value) -> Result<String> {
    let day_ago = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    w.tx.execute("DELETE FROM pending_confirmation WHERE expires_at < ?1", [day_ago])?;
    let id = format!("cf_{}", tokens::random_hex(16));
    w.tx.execute(
        "INSERT INTO pending_confirmation (id, token_id, tool, arguments, preview, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![id, token_id, tool, args.to_string(), preview.to_string(), w.at, later(CONFIRM_MINUTES)],
    )?;
    Ok(id)
}

/// Uses a confirm id: it must be this token's, for this tool, unused and
/// not expired. Returns the arguments that were previewed and the preview as
/// it was saved.
pub fn take_confirmation(w: &W<'_>, id: &str, token_id: &str, tool: &str) -> Result<(Value, Value)> {
    let row: Option<(String, String, String, String, String, Option<String>)> =
        w.tx.query_row(
            "SELECT token_id, tool, arguments, preview, expires_at, used_at FROM pending_confirmation WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?;
    let Some((tok, t, args, preview, expires_at, used_at)) = row else {
        return Err(invalid("That confirm id is not known. Ask again without confirm_id to get a new preview."));
    };
    if tok != token_id {
        return Err(invalid("That confirm id is not known. Ask again without confirm_id to get a new preview."));
    }
    if t != tool {
        return Err(invalid(format!("That confirm id is for {t}, not {tool}.")));
    }
    if used_at.is_some() {
        return Err(invalid("That confirm id was already used."));
    }
    if expires_at <= clock::now() {
        return Err(invalid("That confirm id expired (they last 10 minutes). Ask again without confirm_id."));
    }
    w.tx.execute("UPDATE pending_confirmation SET used_at = ?1 WHERE id = ?2", rusqlite::params![w.at, id])?;
    Ok((serde_json::from_str(&args)?, serde_json::from_str(&preview)?))
}

/// Adds a comment to a task, as the actor, through the team slice's comment
/// service, so mentions notify and watchers hear of it like a comment made
/// in the app. A mention Claude writes as `@Name` (a person's full name)
/// becomes the team slice's `<@id>`, longest names first.
pub fn add_comment(w: &mut W<'_>, task_id: &str, body: &str) -> Result<String> {
    crate::service::require_workspace(w)?;
    let body = body.trim();
    if body.is_empty() {
        return Err(invalid("A comment needs some text."));
    }
    if body.chars().count() > 20_000 {
        return Err(invalid("A comment is at most 20,000 characters."));
    }
    let body = mentions_as_ids(&crate::service::query::people(w.tx)?, body);
    crate::features::team::service::comments::add(w, task_id, &body)
}

/// `@Asha Rao` -> `<@id>` for each person named in full after an `@` (and
/// not followed by more of a word), longest names first, ignoring case.
pub fn mentions_as_ids(people: &[crate::service::query::Person], body: &str) -> String {
    let mut by_len: Vec<&crate::service::query::Person> = people.iter().filter(|p| !p.name.trim().is_empty()).collect();
    by_len.sort_by_key(|p| std::cmp::Reverse(p.name.chars().count()));
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(i) = rest.find('@') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let hit = by_len.iter().find(|p| {
            let n = p.name.len();
            after.get(..n).is_some_and(|s| s.eq_ignore_ascii_case(&p.name))
                && !after[n..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        });
        match hit {
            Some(p) => {
                out.push_str(&format!("<@{}>", p.id));
                rest = &after[p.name.len()..];
            }
            None => {
                out.push('@');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}
