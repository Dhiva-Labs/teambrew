//! Reads of the server's own tables, and the two non-content values the
//! server keeps on the instance row: the epoch and the setup step.

use rusqlite::{Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Result;

// --- Settings (server_setting) ---

pub fn setting(c: &Connection, key: &str) -> Result<Option<Value>> {
    let v: Option<String> =
        c.query_row("SELECT value FROM server_setting WHERE key = ?1", [key], |r| r.get(0)).optional()?;
    Ok(v.and_then(|s| serde_json::from_str(&s).ok()))
}

/// Writes a setting. Callers inside a command log the change themselves;
/// bookkeeping values (the last request seen, the last backup run) are
/// written directly.
pub fn set_setting(c: &Connection, key: &str, value: &Value) -> Result<()> {
    c.execute(
        "INSERT INTO server_setting (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        rusqlite::params![key, value.to_string(), crate::clock::now()],
    )?;
    Ok(())
}

pub fn delete_setting(c: &Connection, key: &str) -> Result<()> {
    c.execute("DELETE FROM server_setting WHERE key = ?1", [key])?;
    Ok(())
}

// --- Epoch (D17) ---

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Epoch {
    pub counter: i64,
    pub nonce: String,
}

impl std::fmt::Display for Epoch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.counter, self.nonce)
    }
}

pub fn epoch(c: &Connection) -> Result<Epoch> {
    Ok(c.query_row("SELECT epoch_counter, coalesce(epoch_nonce, '') FROM instance LIMIT 1", [], |r| {
        Ok(Epoch { counter: r.get(0)?, nonce: r.get(1)? })
    })?)
}

/// The epoch's random part: 8 random bytes in hex.
pub fn new_nonce() -> String {
    super::crypto::hex(&super::crypto::random_bytes(8))
}

// --- Setup ---

#[derive(Clone, Debug, Serialize)]
pub struct SetupState {
    /// An owner with a password exists (plan, 9.3: "An owner exists").
    pub owner_ready: bool,
    /// 1 to 4; 5 once finished.
    pub step: i64,
    pub completed_at: Option<String>,
}

pub fn setup_state(c: &Connection) -> Result<SetupState> {
    let (step, completed_at): (i64, Option<String>) =
        c.query_row("SELECT setup_step, setup_completed_at FROM instance LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(SetupState {
        owner_ready: owner_ready(c)?,
        step: if completed_at.is_some() { 5 } else { step },
        completed_at,
    })
}

pub fn owner_ready(c: &Connection) -> Result<bool> {
    Ok(c
        .query_row(
            "SELECT 1 FROM user u JOIN credential k ON k.user_id = u.id
             WHERE u.role = 'owner' AND u.deleted_at IS NULL AND k.password_hash IS NOT NULL LIMIT 1",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

// --- People ---

#[derive(Clone, Debug, Serialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub colour: String,
    pub email: Option<String>,
    pub role: String,
    pub can_sign_in: bool,
    pub disabled: bool,
    pub deleted: bool,
    #[serde(skip)]
    pub password_hash: Option<String>,
    pub two_factor: bool,
}

const ACCOUNT_SQL: &str = "SELECT u.id, u.name, u.colour, u.email, u.role, u.can_sign_in, u.disabled,
    u.deleted_at IS NOT NULL, k.password_hash, k.totp_enabled_at IS NOT NULL
  FROM user u LEFT JOIN credential k ON k.user_id = u.id";

fn account_row(r: &Row<'_>) -> rusqlite::Result<Account> {
    Ok(Account {
        id: r.get(0)?,
        name: r.get(1)?,
        colour: r.get(2)?,
        email: r.get(3)?,
        role: r.get(4)?,
        can_sign_in: r.get::<_, i64>(5)? != 0,
        disabled: r.get::<_, i64>(6)? != 0,
        deleted: r.get(7)?,
        password_hash: r.get(8)?,
        two_factor: r.get::<_, Option<bool>>(9)?.unwrap_or(false),
    })
}

pub fn account(c: &Connection, id: &str) -> Result<Option<Account>> {
    Ok(c.query_row(&format!("{ACCOUNT_SQL} WHERE u.id = ?1"), [id], account_row).optional()?)
}

/// The person who signs in with `email` (compared without case).
pub fn account_by_email(c: &Connection, email: &str) -> Result<Option<Account>> {
    Ok(c
        .query_row(
            &format!("{ACCOUNT_SQL} WHERE lower(u.email) = lower(?1) AND u.can_sign_in = 1 AND u.deleted_at IS NULL"),
            [email.trim()],
            account_row,
        )
        .optional()?)
}

/// Is `email` taken by someone who signs in (other than `except`)?
pub fn email_taken(c: &Connection, email: &str, except: Option<&str>) -> Result<bool> {
    Ok(c
        .query_row(
            "SELECT 1 FROM user WHERE lower(email) = lower(?1) AND can_sign_in = 1 AND deleted_at IS NULL
               AND id IS NOT ?2 LIMIT 1",
            rusqlite::params![email.trim(), except],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

#[derive(Clone, Debug, Serialize)]
pub struct Member {
    pub project_id: String,
    pub project_key: String,
    pub project_name: String,
    pub role: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct UserListing {
    #[serde(flatten)]
    pub account: Account,
    pub sessions: i64,
    pub last_seen_at: Option<String>,
    pub projects: Vec<Member>,
}

pub fn users(c: &Connection) -> Result<Vec<UserListing>> {
    let mut stmt =
        c.prepare(&format!("{ACCOUNT_SQL} WHERE u.deleted_at IS NULL ORDER BY u.role = 'owner' DESC, lower(u.name)"))?;
    let accounts = stmt.query_map([], account_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for a in accounts {
        let (sessions, last_seen_at): (i64, Option<String>) = c.query_row(
            "SELECT count(*), max(last_seen_at) FROM session WHERE user_id = ?1 AND stage = 'full'",
            [&a.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        out.push(UserListing { projects: memberships(c, &a.id)?, account: a, sessions, last_seen_at });
    }
    Ok(out)
}

pub fn memberships(c: &Connection, user_id: &str) -> Result<Vec<Member>> {
    let mut stmt = c.prepare(
        "SELECT m.project_id, p.key, p.name, m.role FROM membership m JOIN project p ON p.id = m.project_id
         WHERE m.user_id = ?1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL ORDER BY p.key",
    )?;
    let rows = stmt.query_map([user_id], |r| {
        Ok(Member { project_id: r.get(0)?, project_key: r.get(1)?, project_name: r.get(2)?, role: r.get(3)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The membership row of a person in a project, deleted or not.
pub fn membership_row(c: &Connection, project_id: &str, user_id: &str) -> Result<Option<(String, String, bool)>> {
    Ok(c
        .query_row(
            "SELECT id, role, deleted_at IS NOT NULL FROM membership WHERE project_id = ?1 AND user_id = ?2",
            [project_id, user_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

/// Owners and admins who are not disabled.
pub fn active_admins(c: &Connection) -> Result<i64> {
    Ok(c.query_row(
        "SELECT count(*) FROM user WHERE role IN ('owner', 'admin') AND disabled = 0 AND can_sign_in = 1 AND deleted_at IS NULL",
        [],
        |r| r.get(0),
    )?)
}

// --- Sessions ---

#[derive(Clone, Debug, Serialize)]
pub struct SessionRow {
    pub id: String,
    pub user_id: String,
    pub user_name: String,
    pub stage: String,
    pub device: String,
    pub ip: Option<String>,
    pub created_at: String,
    pub last_seen_at: String,
    pub expires_at: String,
}

const SESSION_SQL: &str = "SELECT s.id, s.user_id, u.name, s.stage, s.device, s.ip, s.created_at, s.last_seen_at, s.expires_at
  FROM session s JOIN user u ON u.id = s.user_id";

fn session_row(r: &Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: r.get(0)?,
        user_id: r.get(1)?,
        user_name: r.get(2)?,
        stage: r.get(3)?,
        device: r.get(4)?,
        ip: r.get(5)?,
        created_at: r.get(6)?,
        last_seen_at: r.get(7)?,
        expires_at: r.get(8)?,
    })
}

pub fn session_by_hash(c: &Connection, token_hash: &str) -> Result<Option<SessionRow>> {
    Ok(c.query_row(&format!("{SESSION_SQL} WHERE s.token_hash = ?1"), [token_hash], session_row).optional()?)
}

pub fn sessions(c: &Connection, user_id: Option<&str>) -> Result<Vec<SessionRow>> {
    let mut stmt = c.prepare(&format!(
        "{SESSION_SQL} WHERE s.stage = 'full' AND (?1 IS NULL OR s.user_id = ?1) ORDER BY s.last_seen_at DESC"
    ))?;
    let rows = stmt.query_map([user_id], session_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// --- Invites and reset links ---

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProjectGrant {
    pub project_id: String,
    pub role: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct InviteRow {
    pub id: String,
    pub role: String,
    pub projects: Vec<ProjectGrant>,
    pub claims_user_id: Option<String>,
    pub claims_name: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
    pub created_by: Option<String>,
    pub created_by_name: Option<String>,
    pub created_at: String,
    pub expires_at: String,
    pub emailed_at: Option<String>,
    pub used_at: Option<String>,
    pub used_by: Option<String>,
    pub revoked_at: Option<String>,
}

const INVITE_SQL: &str = "SELECT i.id, i.role, i.projects, i.claims_user_id, cu.name, i.email, i.name, i.created_by, cb.name,
    i.created_at, i.expires_at, i.emailed_at, i.used_at, i.used_by, i.revoked_at
  FROM invite i LEFT JOIN user cu ON cu.id = i.claims_user_id LEFT JOIN user cb ON cb.id = i.created_by";

fn invite_row(r: &Row<'_>) -> rusqlite::Result<InviteRow> {
    let projects: String = r.get(2)?;
    Ok(InviteRow {
        id: r.get(0)?,
        role: r.get(1)?,
        projects: serde_json::from_str(&projects).unwrap_or_default(),
        claims_user_id: r.get(3)?,
        claims_name: r.get(4)?,
        email: r.get(5)?,
        name: r.get(6)?,
        created_by: r.get(7)?,
        created_by_name: r.get(8)?,
        created_at: r.get(9)?,
        expires_at: r.get(10)?,
        emailed_at: r.get(11)?,
        used_at: r.get(12)?,
        used_by: r.get(13)?,
        revoked_at: r.get(14)?,
    })
}

pub fn invites(c: &Connection) -> Result<Vec<InviteRow>> {
    let mut stmt = c.prepare(&format!("{INVITE_SQL} ORDER BY i.created_at DESC LIMIT 200"))?;
    let rows = stmt.query_map([], invite_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn invite(c: &Connection, id: &str) -> Result<Option<InviteRow>> {
    Ok(c.query_row(&format!("{INVITE_SQL} WHERE i.id = ?1"), [id], invite_row).optional()?)
}

pub fn invite_by_hash(c: &Connection, token_hash: &str) -> Result<Option<InviteRow>> {
    Ok(c.query_row(&format!("{INVITE_SQL} WHERE i.token_hash = ?1"), [token_hash], invite_row).optional()?)
}

#[derive(Clone, Debug, Serialize)]
pub struct ResetRow {
    pub id: String,
    pub user_id: String,
    pub clears_two_factor: bool,
    pub created_by: Option<String>,
    pub created_at: String,
    pub expires_at: String,
    pub used_at: Option<String>,
}

pub fn reset_by_hash(c: &Connection, token_hash: &str) -> Result<Option<ResetRow>> {
    Ok(c
        .query_row(
            "SELECT id, user_id, clears_two_factor, created_by, created_at, expires_at, used_at FROM reset_link WHERE token_hash = ?1",
            [token_hash],
            |r| {
                Ok(ResetRow {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    clears_two_factor: r.get::<_, i64>(2)? != 0,
                    created_by: r.get(3)?,
                    created_at: r.get(4)?,
                    expires_at: r.get(5)?,
                    used_at: r.get(6)?,
                })
            },
        )
        .optional()?)
}

/// A credential row's two-factor parts.
pub struct TwoFactor {
    pub secret: Option<String>,
    pub pending: Option<String>,
    pub last_step: Option<i64>,
    pub recovery: Vec<String>,
}

pub fn two_factor(c: &Connection, user_id: &str) -> Result<TwoFactor> {
    let row: Option<(Option<String>, Option<String>, Option<i64>, String)> = c
        .query_row(
            "SELECT CASE WHEN totp_enabled_at IS NOT NULL THEN totp_secret END, totp_pending, totp_last_step, recovery_codes
             FROM credential WHERE user_id = ?1",
            [user_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    Ok(match row {
        Some((secret, pending, last_step, rec)) => {
            TwoFactor { secret, pending, last_step, recovery: serde_json::from_str(&rec).unwrap_or_default() }
        }
        None => TwoFactor { secret: None, pending: None, last_step: None, recovery: Vec::new() },
    })
}
