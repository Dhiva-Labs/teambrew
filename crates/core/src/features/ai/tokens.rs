//! API tokens (plan, section 10 and 11.6): random 256-bit, shown once, kept
//! only as a SHA-256 hash. Each has an access level, a channel and an
//! optional project limit. Reads only; writes are in `service`.

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::service::{Actor, Via};

/// Every token starts with this, so secret scanners can spot one.
pub const PREFIX: &str = "crw_";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Access::ReadOnly => "read_only",
            Access::ReadWrite => "read_write",
        }
    }
    pub fn parse(s: &str) -> Option<Access> {
        match s {
            "read_only" => Some(Access::ReadOnly),
            "read_write" => Some(Access::ReadWrite),
            _ => None,
        }
    }
}

/// Where a token works (D9): `stdio` only through `crewline mcp` on this
/// computer, `http` only over HTTP (the REST API and /mcp).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stdio,
    Http,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stdio => "stdio",
            Channel::Http => "http",
        }
    }
    pub fn parse(s: &str) -> Option<Channel> {
        match s {
            "stdio" => Some(Channel::Stdio),
            "http" => Some(Channel::Http),
            _ => None,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 256 random bits from the OS, as hex.
pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).expect("the OS random source failed");
    hex(&b)
}

/// A new token: `crw_` and 64 hex characters.
pub fn new_secret() -> String {
    format!("{PREFIX}{}", random_hex(32))
}

/// What the database keeps: the SHA-256 of the whole token, as hex.
pub fn hash(secret: &str) -> String {
    hex(&Sha256::digest(secret.as_bytes()))
}

/// Shaped like one of our tokens (checked before any lookup).
pub fn well_formed(s: &str) -> bool {
    s.len() == PREFIX.len() + 64
        && s.starts_with(PREFIX)
        && s[PREFIX.len()..].chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// A token that passed its checks, and whose it is.
#[derive(Clone, Debug, Serialize)]
pub struct TokenInfo {
    pub id: String,
    pub user_id: String,
    pub user_name: String,
    pub name: String,
    pub access: Access,
    pub channel: Channel,
    /// Project ids it is limited to; None for every project.
    pub projects: Option<Vec<String>>,
    /// Project ids its person may see (a guest's projects); None for every
    /// project. A token never reaches more than its person (`rights`).
    pub person_projects: Option<Vec<String>>,
}

impl TokenInfo {
    /// The actor its changes are logged as: the person, with the token's
    /// name as the agent, so History shows the AI badge.
    pub fn actor(&self, via: Via) -> Actor {
        Actor { user_id: Some(self.user_id.clone()), via, agent: Some(self.name.clone()) }
    }

    /// Whether both the token's limit and its person's rights reach the project.
    pub fn can_see(&self, project_id: &str) -> bool {
        let within = |l: &Option<Vec<String>>| l.as_ref().is_none_or(|p| p.iter().any(|x| x == project_id));
        within(&self.projects) && within(&self.person_projects)
    }

    /// The projects it reaches: its own limit within its person's; None for
    /// every project.
    pub fn scope(&self) -> Option<Vec<String>> {
        super::rights::intersect(self.projects.as_deref(), self.person_projects.as_deref())
    }

    pub fn can_write(&self) -> bool {
        self.access == Access::ReadWrite
    }
}

/// Why a token was refused. The messages are shown to Claude and to people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Missing,
    Malformed,
    Unknown,
    Revoked,
    Expired(String),
    PersonDisabled,
    WrongChannel(Channel),
}

impl Refusal {
    pub fn message(&self) -> String {
        match self {
            Refusal::Missing => {
                "No Crewline token was given. Make one in Crewline under Settings, Connect Claude, and pass it as CREWLINE_TOKEN (stdio) or an Authorization: Bearer header (HTTP).".into()
            }
            Refusal::Malformed | Refusal::Unknown => "This Crewline token is not valid.".into(),
            Refusal::Revoked => {
                "This Crewline token was revoked. Make a new one on the Connect Claude screen.".into()
            }
            Refusal::Expired(at) => format!("This Crewline token expired on {}.", &at[..at.len().min(10)]),
            Refusal::PersonDisabled => {
                "The person this Crewline token belongs to is disabled, so the token no longer works.".into()
            }
            Refusal::WrongChannel(Channel::Stdio) => {
                "This is a stdio token: it works only through `crewline mcp` on its own computer, never over the network. Make an http token for HTTP.".into()
            }
            Refusal::WrongChannel(Channel::Http) => {
                "This is an http token: it works only over HTTP (the REST API and /mcp). Make a stdio token for `crewline mcp`.".into()
            }
        }
    }
}

/// Checks a token by its hash, for use over `channel`: it exists, is not
/// revoked or expired, its person is not disabled or deleted, and its
/// channel matches. Works on any connection, including a write transaction.
pub fn check(conn: &Connection, token_hash: &str, channel: Channel) -> Result<std::result::Result<TokenInfo, Refusal>> {
    let row = conn
        .query_row(
            "SELECT t.id, t.user_id, u.name, t.name, t.access, t.channel, t.projects, t.expires_at, t.revoked_at,
                    u.disabled, u.deleted_at
               FROM api_token t JOIN user u ON u.id = t.user_id
              WHERE t.token_hash = ?1",
            [token_hash],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, Option<String>>(10)?,
                ))
            },
        )
        .optional()?;
    let Some((id, user_id, user_name, name, access, chan, projects, expires_at, revoked_at, disabled, deleted)) = row
    else {
        return Ok(Err(Refusal::Unknown));
    };
    if revoked_at.is_some() {
        return Ok(Err(Refusal::Revoked));
    }
    if disabled != 0 || deleted.is_some() {
        return Ok(Err(Refusal::PersonDisabled));
    }
    if let Some(exp) = expires_at
        && exp <= crate::clock::now()
    {
        return Ok(Err(Refusal::Expired(exp)));
    }
    let chan = Channel::parse(&chan).unwrap_or(Channel::Http);
    if chan != channel {
        return Ok(Err(Refusal::WrongChannel(chan)));
    }
    let person_projects = super::rights::visible_projects(conn, &user_id)?;
    Ok(Ok(TokenInfo {
        id,
        user_id,
        user_name,
        name,
        access: Access::parse(&access).unwrap_or(Access::ReadOnly),
        channel: chan,
        projects: project_limit(projects.as_deref()),
        person_projects,
    }))
}

/// A token's project limit as stored: NULL is every project, a JSON list of
/// ids is those. Anything else (a damaged row, a format this build does not
/// know) fails closed: no project at all.
pub fn project_limit(stored: Option<&str>) -> Option<Vec<String>> {
    stored.map(|p| serde_json::from_str::<Vec<String>>(p).unwrap_or_default())
}

/// Checks a token as given (the secret itself).
pub fn check_secret(
    conn: &Connection,
    secret: Option<&str>,
    channel: Channel,
) -> Result<std::result::Result<TokenInfo, Refusal>> {
    match secret.map(str::trim) {
        None | Some("") => Ok(Err(Refusal::Missing)),
        Some(s) if !well_formed(s) => Ok(Err(Refusal::Malformed)),
        Some(s) => check(conn, &hash(s), channel),
    }
}

/// A token as its owner sees it: never the hash.
#[derive(Clone, Debug, Serialize)]
pub struct TokenView {
    pub id: String,
    pub name: String,
    pub access: Access,
    pub channel: Channel,
    /// The projects it is limited to, as `{id, key, name}`; null for all.
    pub projects: Option<Vec<Value>>,
    pub source: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub revoked_reason: Option<String>,
    /// Not used for 90 days (or never, and made 90 days ago).
    pub stale: bool,
}

/// One person's tokens: live ones first, then the 20 most recently revoked.
pub fn list_for_user(conn: &Connection, user_id: &str) -> Result<Vec<TokenView>> {
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(90)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut stmt = conn.prepare(
        "SELECT id, name, access, channel, projects, source, created_at, last_used_at, expires_at, revoked_at, revoked_reason
           FROM api_token WHERE user_id = ?1
          ORDER BY revoked_at IS NOT NULL, coalesce(revoked_at, created_at) DESC",
    )?;
    let rows = stmt
        .query_map([user_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<String>>(10)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    let mut revoked = 0;
    for (id, name, access, channel, projects, source, created_at, last_used_at, expires_at, revoked_at, reason) in rows
    {
        if revoked_at.is_some() {
            revoked += 1;
            if revoked > 20 {
                continue;
            }
        }
        let projects = match project_limit(projects.as_deref()) {
            None => None,
            Some(ids) => {
                let mut v = Vec::new();
                for pid in ids {
                    let found = conn
                        .query_row("SELECT key, name FROM project WHERE id = ?1", [&pid], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })
                        .optional()?;
                    let (key, pname) = found.unwrap_or_else(|| ("?".into(), "(gone)".into()));
                    v.push(serde_json::json!({ "id": pid, "key": key, "name": pname }));
                }
                Some(v)
            }
        };
        let stale = revoked_at.is_none() && last_used_at.as_deref().unwrap_or(created_at.as_str()) < cutoff.as_str();
        out.push(TokenView {
            id,
            name,
            access: Access::parse(&access).unwrap_or(Access::ReadOnly),
            channel: Channel::parse(&channel).unwrap_or(Channel::Http),
            projects,
            source,
            created_at,
            last_used_at,
            expires_at,
            revoked_at,
            revoked_reason: reason,
            stale,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_limit_that_does_not_parse_reaches_nothing() {
        assert_eq!(project_limit(None), None, "NULL is every project");
        assert_eq!(project_limit(Some(r#"["a","b"]"#)), Some(vec!["a".to_string(), "b".to_string()]));
        for damaged in [r#""WEB""#, "null", "{}", "not json", r#"[1,2]"#, ""] {
            assert_eq!(project_limit(Some(damaged)), Some(vec![]), "{damaged} must fail closed");
        }
    }

    #[test]
    fn a_token_reaches_only_what_both_it_and_its_person_reach() {
        let mut t = TokenInfo {
            id: "t".into(),
            user_id: "u".into(),
            user_name: "U".into(),
            name: "n".into(),
            access: Access::ReadWrite,
            channel: Channel::Stdio,
            projects: None,
            person_projects: None,
        };
        assert!(t.can_see("a") && t.scope().is_none());
        t.person_projects = Some(vec!["a".into()]);
        assert!(t.can_see("a") && !t.can_see("b"));
        assert_eq!(t.scope(), Some(vec!["a".to_string()]));
        t.projects = Some(vec!["b".into()]);
        assert!(!t.can_see("a") && !t.can_see("b"));
        assert_eq!(t.scope(), Some(vec![]));
    }
}
