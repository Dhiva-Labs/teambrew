//! Every write the OAuth engine makes, each inside `Service::command` (the
//! one write path, docs/dev/SLICES.md). The callers make secrets outside the
//! command and pass only their hashes in, so no secret is ever in a
//! command's answer, the log, or an op receipt.
//!
//! Logged (entity type api_token, entity id the grant's id; plan, section 5,
//! credential events): a grant made, and a grant revoked. Never logged:
//! consent requests, codes, and token rotation, which are sign-in churn.
//!
//! The token endpoint's outcomes are values ([`Exchange`]), not errors,
//! because a refused exchange can still have to commit: a code is burnt on
//! its first use, and a replayed code or refresh token revokes its grant.
//! `Store::write` rolls back on `Err`, so those paths must return `Ok`.

use std::time::Duration;

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::config::{Level, OAuthConfig, parse_scope};
use super::hooks::{ApiTokenLink, LinkedGrant};
use super::secrets;
use super::url::WebUrl;
use crate::clock;
use crate::error::{Error, Result};
use crate::service::{Change, W, require_workspace};

/// An ISO time `d` from now, in the log's format.
fn later(d: Duration) -> String {
    let d = chrono::Duration::from_std(d).unwrap_or(chrono::Duration::days(365));
    (chrono::Utc::now() + d).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn ago(d: chrono::Duration) -> String {
    (chrono::Utc::now() - d).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Is this person an active member (not disabled, not deleted)?
pub fn is_active(w: &W<'_>, user_id: &str) -> Result<bool> {
    Ok(w.tx
        .query_row("SELECT 1 FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0", [user_id], |_| Ok(()))
        .optional()?
        .is_some())
}

/// A consent page about to be shown.
#[derive(Clone, Debug)]
pub struct NewRequest {
    pub user_id: String,
    pub client_id: String,
    /// The client's display name, "Claude (claude.ai)".
    pub client_name: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    /// What was asked for.
    pub level: Level,
    pub resource: String,
    pub state: Option<String>,
}

/// Keeps a consent request under the hash of its id. Not logged.
pub fn save_request(w: &mut W<'_>, r: &NewRequest, id_hash: &str, ttl: Duration) -> Result<()> {
    require_workspace(w)?;
    if !is_active(w, &r.user_id)? {
        return Err(Error::Refused("Only an active member can connect an app.".into()));
    }
    prune(w)?;
    w.tx.execute(
        "INSERT INTO oauth_request (id, id_hash, user_id, client_id, client_name, redirect_uri, code_challenge, scope,
                                    resource, state, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        rusqlite::params![
            clock::new_id(),
            id_hash,
            r.user_id,
            r.client_id,
            r.client_name,
            r.redirect_uri,
            r.code_challenge,
            r.level.scope(),
            r.resource,
            r.state,
            w.at,
            later(ttl),
        ],
    )?;
    Ok(())
}

/// A consent request that was answered.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TakenRequest {
    pub user_id: String,
    pub client_id: String,
    pub client_name: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub scope: String,
    pub resource: String,
    pub state: Option<String>,
}

/// Uses up a consent request: returns it when it is live and belongs to
/// `user_id`, and marks it used either way, so an answer is single-use.
pub fn take_request(w: &mut W<'_>, id_hash: &str, user_id: &str) -> Result<Option<TakenRequest>> {
    type Row = (String, Option<String>, String, TakenRequest);
    let row: Option<Row> = w
        .tx
        .query_row(
            "SELECT id, used_at, expires_at, user_id, client_id, client_name, redirect_uri, code_challenge, scope, resource, state
             FROM oauth_request WHERE id_hash = ?1",
            [id_hash],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    TakenRequest {
                        user_id: r.get(3)?,
                        client_id: r.get(4)?,
                        client_name: r.get(5)?,
                        redirect_uri: r.get(6)?,
                        code_challenge: r.get(7)?,
                        scope: r.get(8)?,
                        resource: r.get(9)?,
                        state: r.get(10)?,
                    },
                ))
            },
        )
        .optional()?;
    let Some((id, used_at, expires_at, req)) = row else {
        return Ok(None);
    };
    if req.user_id != user_id {
        // Someone else's page: leave it alone, and say nothing about it.
        return Ok(None);
    }
    w.tx.execute(
        "UPDATE oauth_request SET used_at = ?1 WHERE id = ?2 AND used_at IS NULL",
        rusqlite::params![w.at, id],
    )?;
    if used_at.is_some() || expires_at.as_str() <= w.at.as_str() {
        return Ok(None);
    }
    Ok(Some(req))
}

/// Keeps an authorization code under its hash, for the answered request
/// and the level the member granted. Not logged.
pub fn save_code(w: &mut W<'_>, req: &TakenRequest, level: Level, code_hash: &str, ttl: Duration) -> Result<()> {
    w.tx.execute(
        "INSERT INTO oauth_code (id, code_hash, user_id, client_id, client_name, redirect_uri, code_challenge, scope,
                                 resource, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        rusqlite::params![
            clock::new_id(),
            code_hash,
            req.user_id,
            req.client_id,
            req.client_name,
            req.redirect_uri,
            req.code_challenge,
            level.scope(),
            req.resource,
            w.at,
            later(ttl),
        ],
    )?;
    Ok(())
}

/// The hashes of the two tokens an exchange would issue.
#[derive(Clone, Debug)]
pub struct TokenHashes {
    pub access: String,
    pub refresh: String,
}

/// What the token endpoint answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Exchange {
    /// The tokens whose hashes were passed in are now live.
    Issued { grant_id: String, scope: String },
    /// An OAuth error (RFC 6749, 5.2): `invalid_grant`, `invalid_target` ...
    Refused { error: String, description: String },
}

fn refused(error: &str, description: &str) -> Exchange {
    Exchange::Refused { error: error.into(), description: description.into() }
}

/// An authorization_code request.
#[derive(Clone, Debug)]
pub struct CodeExchange {
    pub code_hash: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub code_verifier: String,
    pub resource: Option<String>,
}

fn insert_tokens(
    w: &W<'_>,
    cfg: &OAuthConfig,
    grant_id: &str,
    hashes: &TokenHashes,
    access_scope: &str,
    grant_scope: &str,
) -> Result<()> {
    for (kind, hash, scope, ttl) in [
        ("access", &hashes.access, access_scope, cfg.access_ttl),
        ("refresh", &hashes.refresh, grant_scope, cfg.refresh_ttl),
    ] {
        w.tx.execute(
            "INSERT INTO oauth_token (id, grant_id, kind, token_hash, scope, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![clock::new_id(), grant_id, kind, hash, scope, w.at, later(ttl)],
        )?;
    }
    Ok(())
}

/// Redeems an authorization code: checks it, burns it, and makes the
/// member's grant with its first tokens. A code used a second time revokes
/// the grant its first use made (OAuth 2.1, 4.1.3).
pub fn redeem_code(
    w: &mut W<'_>,
    link: &dyn ApiTokenLink,
    cfg: &OAuthConfig,
    x: &CodeExchange,
    hashes: &TokenHashes,
) -> Result<Exchange> {
    require_workspace(w)?;
    #[allow(clippy::type_complexity)]
    let row: Option<(String, String, String, String, String, String, String, String, String, Option<String>, Option<String>)> = w
        .tx
        .query_row(
            "SELECT id, user_id, client_id, client_name, redirect_uri, code_challenge, scope, resource, expires_at, used_at, grant_id
             FROM oauth_code WHERE code_hash = ?1",
            [&x.code_hash],
            |r| {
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
                    r.get(10)?,
                ))
            },
        )
        .optional()?;
    let Some((
        code_id,
        user_id,
        client_id,
        client_name,
        redirect_uri,
        challenge,
        scope,
        resource,
        expires_at,
        used_at,
        grant_id,
    )) = row
    else {
        return Ok(refused("invalid_grant", "The authorization code is not valid."));
    };
    if used_at.is_some() {
        if let Some(g) = grant_id {
            // A replayed code: whoever holds it may have the tokens too.
            w.actor_id = None;
            revoke_row(w, link, &g, "authorization code used twice")?;
        }
        return Ok(refused("invalid_grant", "The authorization code was already used."));
    }
    // One attempt per code, whatever happens next.
    w.tx.execute("UPDATE oauth_code SET used_at = ?1 WHERE id = ?2", rusqlite::params![w.at, code_id])?;
    if expires_at.as_str() <= w.at.as_str() {
        return Ok(refused("invalid_grant", "The authorization code has expired."));
    }
    if x.client_id != client_id {
        return Ok(refused("invalid_grant", "The authorization code was issued to another client."));
    }
    if x.redirect_uri != redirect_uri {
        return Ok(refused("invalid_grant", "redirect_uri does not match the authorization request."));
    }
    if !secrets::pkce_matches(&x.code_verifier, &challenge) {
        return Ok(refused("invalid_grant", "PKCE verification failed."));
    }
    if let Some(r) = &x.resource
        && !(cfg.is_our_resource(r) && resource == cfg.mcp_url)
    {
        return Ok(refused("invalid_target", "The resource is not this server's /mcp."));
    }
    if !is_active(w, &user_id)? {
        return Ok(refused("invalid_grant", "The member who approved this is no longer active."));
    }
    let level = Level::from_scope(&scope).unwrap_or(Level::Read);
    let client_host = WebUrl::parse(&client_id).map(|u| u.host_text()).unwrap_or_default();
    let grant_id = clock::new_id();
    w.actor_id = Some(user_id.clone());
    w.tx.execute(
        "INSERT INTO oauth_grant (id, workspace_id, user_id, name, client_id, client_host, redirect_uri, scope, access,
                                  resource, channel, source, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'http', 'oauth', ?11, ?11)",
        rusqlite::params![
            grant_id,
            w.workspace_id,
            user_id,
            client_name,
            client_id,
            client_host,
            redirect_uri,
            level.scope(),
            level.access(),
            resource,
            w.at,
        ],
    )?;
    let linked = LinkedGrant {
        grant_id: grant_id.clone(),
        user_id: user_id.clone(),
        name: client_name.clone(),
        access: level.access().into(),
        channel: "http",
        source: "oauth",
        resource: resource.clone(),
    };
    let api_token_id = link.grant_made(w, &linked)?;
    if let Some(t) = &api_token_id {
        w.tx.execute("UPDATE oauth_grant SET api_token_id = ?1 WHERE id = ?2", rusqlite::params![t, grant_id])?;
    }
    insert_tokens(w, cfg, &grant_id, hashes, level.scope(), level.scope())?;
    w.tx.execute("UPDATE oauth_code SET grant_id = ?1 WHERE id = ?2", rusqlite::params![grant_id, code_id])?;
    let ch = |field: &str, new: Value| Change { field: field.into(), old: Value::Null, new };
    let mut changes = vec![
        ch("user_id", json!(user_id)),
        ch("name", json!(client_name)),
        ch("access", json!(level.access())),
        ch("channel", json!("http")),
        ch("source", json!("oauth")),
        ch("client_id", json!(client_id)),
        ch("client_host", json!(client_host)),
        ch("scope", json!(level.scope())),
        ch("resource", json!(resource)),
    ];
    if let Some(t) = &api_token_id {
        changes.push(ch("api_token_id", json!(t)));
    }
    w.event("api_token", &grant_id, None, "created", &changes)?;
    Ok(Exchange::Issued { grant_id, scope: level.scope().into() })
}

/// A refresh_token request.
#[derive(Clone, Debug)]
pub struct RefreshExchange {
    pub refresh_hash: String,
    pub client_id: Option<String>,
    pub scope: Option<String>,
    pub resource: Option<String>,
}

/// Exchanges a refresh token for new tokens, rotating it: the old one is
/// used up. Presenting a used one again is reuse, and revokes the grant
/// (OAuth 2.1, 4.3.1), so whoever holds the newer token is cut off too;
/// only the client's own race inside `refresh_reuse_grace` is refused
/// without revoking (`is_own_race`).
pub fn refresh(
    w: &mut W<'_>,
    link: &dyn ApiTokenLink,
    cfg: &OAuthConfig,
    x: &RefreshExchange,
    hashes: &TokenHashes,
) -> Result<Exchange> {
    #[allow(clippy::type_complexity)]
    let row: Option<(String, String, String, Option<String>, String, String, Option<String>, String, String)> = w
        .tx
        .query_row(
            "SELECT t.id, t.grant_id, t.expires_at, t.rotated_at, g.client_id, g.resource, g.revoked_at, g.user_id, g.scope
             FROM oauth_token t JOIN oauth_grant g ON g.id = t.grant_id
             WHERE t.token_hash = ?1 AND t.kind = 'refresh'",
            [&x.refresh_hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
        )
        .optional()?;
    let Some((token_id, grant_id, expires_at, rotated_at, client_id, resource, revoked_at, user_id, grant_scope)) = row
    else {
        return Ok(refused("invalid_grant", "The refresh token is not valid."));
    };
    if revoked_at.is_some() {
        return Ok(refused("invalid_grant", "This connection was revoked."));
    }
    if let Some(rotated) = rotated_at {
        if is_own_race(w, cfg, x, &client_id, &grant_id, &token_id, &rotated)? {
            return Ok(refused("invalid_grant", "The refresh token was already used."));
        }
        w.actor_id = None;
        revoke_row(w, link, &grant_id, "refresh token used twice")?;
        return Ok(refused("invalid_grant", "The refresh token was already used; this connection is now revoked."));
    }
    if x.client_id.as_deref().is_some_and(|c| c != client_id) {
        return Ok(refused("invalid_grant", "The refresh token was issued to another client."));
    }
    if expires_at.as_str() <= w.at.as_str() {
        return Ok(refused("invalid_grant", "The refresh token has expired."));
    }
    if let Some(r) = &x.resource
        && !(cfg.is_our_resource(r) && resource == cfg.mcp_url)
    {
        return Ok(refused("invalid_target", "The resource is not this server's /mcp."));
    }
    // A scope may narrow the new access token, never widen it: asking for
    // more than was granted gets what was granted, and the answer's scope
    // says so (RFC 6749, 5.1 and 6).
    let granted = Level::from_scope(&grant_scope).unwrap_or(Level::Read);
    let level = match x.scope.as_deref() {
        None => granted,
        Some(s) => match parse_scope(Some(s)) {
            Ok(Level::Read) => Level::Read,
            Ok(Level::ReadWrite) => granted,
            Err(e) => return Ok(refused("invalid_scope", &e)),
        },
    };
    if !is_active(w, &user_id)? {
        return Ok(refused("invalid_grant", "The member who approved this is no longer active."));
    }
    w.tx.execute("UPDATE oauth_token SET rotated_at = ?1 WHERE id = ?2", rusqlite::params![w.at, token_id])?;
    insert_tokens(w, cfg, &grant_id, hashes, level.scope(), granted.scope())?;
    Ok(Exchange::Issued { grant_id, scope: level.scope().into() })
}

/// Is a used refresh token, presented again, the client racing itself
/// rather than a copy in someone else's hands? Only when all of these hold
/// (`refresh_reuse_grace`, off at zero):
/// - it was rotated within the grace window;
/// - the request names no other client;
/// - nothing has happened on the grant since: no refresh token of it was
///   rotated at or after this one (a tie counts as reuse), so the token its
///   rotation issued is still unused.
///
/// Then it is refused without revoking: the first request's tokens stay
/// good. A thief who wins the race inside the window is not caught by this
/// check; the window is kept short for that reason.
fn is_own_race(
    w: &W<'_>,
    cfg: &OAuthConfig,
    x: &RefreshExchange,
    client_id: &str,
    grant_id: &str,
    token_id: &str,
    rotated_at: &str,
) -> Result<bool> {
    if cfg.refresh_reuse_grace.is_zero() {
        return Ok(false);
    }
    if x.client_id.as_deref().is_some_and(|c| c != client_id) {
        return Ok(false);
    }
    let grace = chrono::Duration::from_std(cfg.refresh_reuse_grace).unwrap_or(chrono::Duration::zero());
    if rotated_at <= ago(grace).as_str() {
        return Ok(false);
    }
    let moved_on =
        w.tx.query_row(
            "SELECT 1 FROM oauth_token
             WHERE grant_id = ?1 AND kind = 'refresh' AND id <> ?2 AND rotated_at IS NOT NULL AND rotated_at >= ?3
             LIMIT 1",
            rusqlite::params![grant_id, token_id, rotated_at],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok(!moved_on)
}

/// Revokes one grant: marks it, drops its tokens, tells the link, and logs
/// it. False when it was already revoked.
fn revoke_row(w: &mut W<'_>, link: &dyn ApiTokenLink, grant_id: &str, reason: &str) -> Result<bool> {
    let n = w.tx.execute(
        "UPDATE oauth_grant SET revoked_at = ?1, revoked_reason = ?2, updated_at = ?1 WHERE id = ?3 AND revoked_at IS NULL",
        rusqlite::params![w.at, reason, grant_id],
    )?;
    if n == 0 {
        return Ok(false);
    }
    w.tx.execute("DELETE FROM oauth_token WHERE grant_id = ?1", [grant_id])?;
    let api_token_id: Option<String> =
        w.tx.query_row("SELECT api_token_id FROM oauth_grant WHERE id = ?1", [grant_id], |r| r.get(0))?;
    if let Some(t) = &api_token_id {
        link.grant_revoked(w, t, reason)?;
    }
    let at = w.at.clone();
    w.event(
        "api_token",
        grant_id,
        None,
        "updated",
        &[
            Change { field: "revoked_at".into(), old: Value::Null, new: json!(at) },
            Change { field: "revoked_reason".into(), old: Value::Null, new: json!(reason) },
        ],
    )?;
    Ok(true)
}

/// Revokes one grant. With `owner`, only that member's own grant (a
/// member's own "Disconnect"); without, any (an admin). Revoking one
/// member's grant leaves every other member's connection working.
pub fn revoke_grant(
    w: &mut W<'_>,
    link: &dyn ApiTokenLink,
    grant_id: &str,
    owner: Option<&str>,
    reason: &str,
) -> Result<()> {
    let who: Option<String> =
        w.tx.query_row("SELECT user_id FROM oauth_grant WHERE id = ?1", [grant_id], |r| r.get(0)).optional()?;
    match who {
        None => Err(Error::NotFound("connection")),
        Some(u) if owner.is_some_and(|o| o != u) => Err(Error::NotFound("connection")),
        Some(_) => {
            revoke_row(w, link, grant_id, reason)?;
            Ok(())
        }
    }
}

/// Revokes the grant an ApiToken row maps to (the tokens panel's revoke,
/// once linked). Returns whether there was a live one.
pub fn revoke_by_api_token(w: &mut W<'_>, link: &dyn ApiTokenLink, api_token_id: &str, reason: &str) -> Result<bool> {
    let id: Option<String> = w
        .tx
        .query_row("SELECT id FROM oauth_grant WHERE api_token_id = ?1 AND revoked_at IS NULL", [api_token_id], |r| {
            r.get(0)
        })
        .optional()?;
    match id {
        Some(g) => revoke_row(w, link, &g, reason),
        None => Ok(false),
    }
}

fn live_grants(w: &W<'_>, user_id: Option<&str>) -> Result<Vec<String>> {
    let mut stmt = w.tx.prepare(
        "SELECT id FROM oauth_grant WHERE revoked_at IS NULL AND (?1 IS NULL OR user_id = ?1) ORDER BY created_at",
    )?;
    let ids = stmt.query_map([user_id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(ids)
}

/// Revokes every live grant of one member, as when they are disabled or
/// removed. Hook: call it inside the same command.
pub fn revoke_for_user(w: &mut W<'_>, link: &dyn ApiTokenLink, user_id: &str, reason: &str) -> Result<usize> {
    let mut n = 0;
    for id in live_grants(w, Some(user_id))? {
        n += revoke_row(w, link, &id, reason)? as usize;
    }
    Ok(n)
}

/// Revokes every live grant in the workspace ("Revoke every API token and
/// calendar link" after a restore, D19). Hook: call it inside the same
/// command as the ai slice's revoke_all.
pub fn revoke_all(w: &mut W<'_>, link: &dyn ApiTokenLink, reason: &str) -> Result<usize> {
    let mut n = 0;
    for id in live_grants(w, None)? {
        n += revoke_row(w, link, &id, reason)? as usize;
    }
    Ok(n)
}

/// The revocation endpoint (RFC 7009): revokes the grant an access or
/// refresh token belongs to, as its member. A token issued to another
/// client, or an unknown one, changes nothing.
pub fn revoke_by_token(
    w: &mut W<'_>,
    link: &dyn ApiTokenLink,
    token_hash: &str,
    client_id: Option<&str>,
) -> Result<bool> {
    let row: Option<(String, String, String)> =
        w.tx.query_row(
            "SELECT g.id, g.user_id, g.client_id FROM oauth_token t JOIN oauth_grant g ON g.id = t.grant_id
             WHERE t.token_hash = ?1",
            [token_hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((grant_id, user_id, grant_client)) = row else {
        return Ok(false);
    };
    if client_id.is_some_and(|c| c != grant_client) {
        return Ok(false);
    }
    w.actor_id = Some(user_id);
    revoke_row(w, link, &grant_id, "revoked by the app")
}

/// Notes a grant's last use. Not logged (plan, section 5).
pub fn note_used(w: &mut W<'_>, grant_id: &str) -> Result<()> {
    w.tx.execute("UPDATE oauth_grant SET last_used_at = ?1 WHERE id = ?2", rusqlite::params![w.at, grant_id])?;
    Ok(())
}

/// Drops sign-in state nobody can use any more: consent requests and codes
/// a day past their expiry (a replayed code is still caught until then),
/// and tokens a day past theirs. Grants are kept, revoked or not, as the
/// record of who connected what.
pub fn prune(w: &mut W<'_>) -> Result<usize> {
    let cutoff = ago(chrono::Duration::days(1));
    let mut n = w.tx.execute("DELETE FROM oauth_request WHERE expires_at < ?1", [&cutoff])?;
    n += w.tx.execute("DELETE FROM oauth_code WHERE expires_at < ?1", [&cutoff])?;
    n += w.tx.execute("DELETE FROM oauth_token WHERE expires_at < ?1", [&cutoff])?;
    Ok(n)
}

/// A secret's hash, for callers that hold the secret (re-exported so the
/// handlers and the integration need not reach into `secrets`).
pub fn hash(secret: &str) -> String {
    secrets::hash(secret)
}
