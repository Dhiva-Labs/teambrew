//! Google Calendar (plan D23 and section 8): a one-way push of a person's
//! tasks into a calendar Crewline makes in their Google account.
//!
//! - `mod.rs`: the install's Google client, the secrets file (the client
//!   secret and the key that encrypts refresh tokens), Google's addresses
//! - `http`: the calls to Google's OAuth and Calendar APIs, with backoff
//! - `oauth`: the connect flow (system browser, PKCE, single-use state,
//!   forced consent, the granted-scope check, the one-time listener)
//! - `push`: the pusher (fence, seq cursor, full check, Disconnect)
//! - `worker`: runs the pusher while the app runs

pub mod http;
pub mod oauth;
pub mod push;
pub mod worker;

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::util;
use crate::error::{Error, Result, invalid};

/// The only scopes Crewline asks for (D23).
pub const SCOPE_CALENDAR: &str = "https://www.googleapis.com/auth/calendar.app.created";
pub const SCOPES: &str = "https://www.googleapis.com/auth/calendar.app.created openid email";

/// Where Google's endpoints are. Tests and the Playwright run point these
/// at a fake with `CREWLINE_GOOGLE_BASE` (the fake's address, which serves
/// `/o/oauth2/v2/auth`, `/token`, `/revoke` and `/calendar/v3`).
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub auth: String,
    pub token: String,
    pub revoke: String,
    pub api: String,
}

impl Endpoints {
    pub fn google() -> Endpoints {
        Endpoints {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            api: "https://www.googleapis.com/calendar/v3".into(),
        }
    }

    pub fn at(base: &str) -> Endpoints {
        let b = base.trim_end_matches('/');
        Endpoints {
            auth: format!("{b}/o/oauth2/v2/auth"),
            token: format!("{b}/token"),
            revoke: format!("{b}/revoke"),
            api: format!("{b}/calendar/v3"),
        }
    }

    /// Google's own endpoints, unless `CREWLINE_GOOGLE_BASE` names a fake on
    /// this computer. Only `http://127.0.0.1:<port>` is taken, so the
    /// variable can never send tokens anywhere else.
    fn from_env() -> Endpoints {
        match std::env::var("CREWLINE_GOOGLE_BASE") {
            Ok(b) if b.starts_with("http://127.0.0.1:") && !b[17..].contains(['@', '/', '?', '#']) => Endpoints::at(&b),
            Ok(b) if !b.trim().is_empty() => {
                eprintln!("crewline: ignoring CREWLINE_GOOGLE_BASE: only http://127.0.0.1:<port> is taken");
                Endpoints::google()
            }
            _ => Endpoints::google(),
        }
    }
}

/// Tunables, so tests never wait: gathering delay, backoff, poll interval.
#[derive(Clone, Debug)]
pub struct Timing {
    /// Changes are gathered this long before a push.
    pub gather: Duration,
    /// The first backoff when Google slows Crewline down; it doubles.
    pub backoff: Duration,
    /// Retries per request before the push stops and tries again later.
    pub retries: u32,
    /// How often the worker looks for changes made by other processes.
    pub poll: Duration,
    /// The full check's interval.
    pub full_check: chrono::Duration,
    /// The one-time listener's port; None picks a free one (the default).
    pub listener_port: Option<u16>,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            gather: Duration::from_secs(3),
            backoff: Duration::from_secs(2),
            retries: 5,
            poll: Duration::from_secs(30),
            full_check: chrono::Duration::hours(24),
            listener_port: None,
        }
    }
}

/// The calendar slice's Google state while the app runs.
pub struct GoogleState {
    pub endpoints: RwLock<Endpoints>,
    pub timing: RwLock<Timing>,
    /// Connect flows in progress, by flow id.
    pub flows: Mutex<HashMap<String, oauth::Flow>>,
    /// Access tokens by link id, with when they expire.
    pub access: Mutex<HashMap<String, (String, Instant)>>,
    /// Wakes the worker (a change, "Check now", a new link).
    pub kick: tokio::sync::Notify,
    pub worker_started: std::sync::atomic::AtomicBool,
    /// The next push first reads the fence of links another copy paused
    /// again: set at start, and whenever this copy's epoch changes
    /// (`features::calendar::after_restore`).
    pub fences_due: std::sync::atomic::AtomicBool,
    /// One push at a time.
    pub pushing: Mutex<()>,
}

impl Default for GoogleState {
    fn default() -> GoogleState {
        GoogleState {
            endpoints: RwLock::new(Endpoints::from_env()),
            timing: RwLock::new(Timing::default()),
            flows: Mutex::new(HashMap::new()),
            access: Mutex::new(HashMap::new()),
            kick: tokio::sync::Notify::new(),
            worker_started: std::sync::atomic::AtomicBool::new(false),
            fences_due: std::sync::atomic::AtomicBool::new(true),
            pushing: Mutex::new(()),
        }
    }
}

impl GoogleState {
    pub fn endpoints(&self) -> Endpoints {
        self.endpoints.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn timing(&self) -> Timing {
        self.timing.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

// ---- The secrets file ----

/// The secrets file shared with the server slice (`secrets.json`), kept beside
/// the database with mode 0600 and included in every backup and restore.
pub fn secrets_path(dir: &Path) -> PathBuf {
    dir.join("secrets.json")
}

fn legacy_secrets_path(dir: &Path) -> PathBuf {
    dir.join("calendar-secrets.json")
}

#[derive(Default, Serialize, Deserialize)]
struct Secrets {
    #[serde(default)]
    token_key: Option<String>,
    #[serde(default)]
    google_client_secret: Option<String>,
    #[serde(flatten)]
    other: serde_json::Map<String, Value>,
}

fn read_secrets(dir: &Path) -> Result<Secrets> {
    let mut s: Secrets = match fs::read_to_string(secrets_path(dir)) {
        Ok(raw) => {
            serde_json::from_str(&raw).map_err(|e| Error::Refused(format!("the secrets file is damaged: {e}")))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Secrets::default(),
        Err(e) => return Err(e.into()),
    };
    // One-time migration from legacy `calendar-secrets.json`.
    let legacy = legacy_secrets_path(dir);
    if (s.token_key.is_none() || s.google_client_secret.is_none())
        && let Ok(raw) = fs::read_to_string(&legacy)
        && let Ok(old) = serde_json::from_str::<Secrets>(&raw)
    {
        let mut changed = false;
        if s.token_key.is_none() && old.token_key.is_some() {
            s.token_key = old.token_key;
            changed = true;
        }
        if s.google_client_secret.is_none() && old.google_client_secret.is_some() {
            s.google_client_secret = old.google_client_secret;
            changed = true;
        }
        if changed && write_secrets(dir, &s).is_ok() {
            let _ = fs::remove_file(&legacy);
        }
    }
    Ok(s)
}

fn write_secrets(dir: &Path, s: &Secrets) -> Result<()> {
    let path = secrets_path(dir);
    let tmp = dir.join(format!(".secrets.{}.tmp", std::process::id()));
    {
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(serde_json::to_string_pretty(s)?.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &path)?;
    crate::config::tighten_file(&path)?;
    Ok(())
}

static SECRETS_LOCK: Mutex<()> = Mutex::new(());

/// The 256-bit key for refresh tokens, made on first use.
pub fn token_key(dir: &Path) -> Result<[u8; 32]> {
    let _g = SECRETS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = read_secrets(dir)?;
    if let Some(k) = s.token_key.as_deref().and_then(|k| data_encoding::HEXLOWER.decode(k.as_bytes()).ok())
        && k.len() == 32
    {
        let mut out = [0u8; 32];
        out.copy_from_slice(&k);
        return Ok(out);
    }
    let k = util::random_bytes(32)?;
    s.token_key = Some(data_encoding::HEXLOWER.encode(&k));
    write_secrets(dir, &s)?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&k);
    Ok(out)
}

pub fn client_secret(dir: &Path) -> Result<Option<String>> {
    Ok(read_secrets(dir)?.google_client_secret)
}

fn set_client_secret(dir: &Path, secret: Option<&str>) -> Result<()> {
    let _g = SECRETS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = read_secrets(dir)?;
    s.google_client_secret = secret.map(str::to_string);
    write_secrets(dir, &s)
}

/// Encrypts a refresh token for the database: "v1:" and base64url of the
/// 24-byte nonce and the XChaCha20-Poly1305 ciphertext, bound to the link's
/// person so a token can't be moved to another row.
pub fn seal(key: &[u8; 32], plain: &str, aad: &str) -> Result<String> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let nonce_bytes = util::random_bytes(24)?;
    let nonce = XNonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(nonce, Payload { msg: plain.as_bytes(), aad: aad.as_bytes() })
        .map_err(|_| Error::Refused("could not encrypt the Google token".into()))?;
    let mut out = nonce_bytes;
    out.extend_from_slice(&ct);
    Ok(format!("v1:{}", util::b64url(&out)))
}

pub fn open(key: &[u8; 32], sealed: &str, aad: &str) -> Result<String> {
    let raw = sealed
        .strip_prefix("v1:")
        .and_then(util::b64url_decode)
        .filter(|b| b.len() > 24)
        .ok_or_else(|| Error::Refused("the stored Google token is damaged".into()))?;
    let cipher = XChaCha20Poly1305::new(key.into());
    let plain = cipher
        .decrypt(XNonce::from_slice(&raw[..24]), Payload { msg: &raw[24..], aad: aad.as_bytes() })
        .map_err(|_| Error::Refused("the stored Google token can't be read with this install's key".into()))?;
    String::from_utf8(plain).map_err(|_| Error::Refused("the stored Google token is damaged".into()))
}

// ---- The install's Google client ----

#[derive(Clone, Debug, Serialize)]
pub struct Client {
    pub client_id: String,
    /// "desktop" (Only me) or "web" (My team).
    pub kind: String,
    /// The server's public address, for a web client's redirect.
    pub public_url: Option<String>,
    #[serde(skip)]
    pub secret: Option<String>,
}

impl Client {
    /// Where Google sends the person back, for a web client.
    pub fn web_redirect(&self) -> Option<String> {
        self.public_url.as_ref().map(|u| format!("{}/api/calendar/google/callback", u.trim_end_matches('/')))
    }
}

pub fn client(c: &Connection, dir: &Path) -> Result<Option<Client>> {
    let row: Option<(String, String, Option<String>)> = c
        .query_row("SELECT client_id, kind, public_url FROM google_client LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    Ok(match row {
        Some((client_id, kind, public_url)) => {
            Some(Client { client_id, kind, public_url, secret: client_secret(dir)? })
        }
        None => None,
    })
}

/// What the setup page sends: a client JSON file as Google gives it, or
/// the id and secret pasted.
#[derive(Debug, Default, Deserialize)]
pub struct ClientInput {
    /// "desktop" (Only me) or "web" (My team).
    pub kind: String,
    #[serde(default)]
    pub json: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret: Option<String>,
    /// For "web": the address people use, https://plan.example.com.
    #[serde(default)]
    pub public_url: Option<String>,
}

/// Checks a web client's public address. Google needs an HTTPS redirect to
/// a public name; plain http is refused except on loopback, as are IP
/// addresses and local names (section 8).
pub fn check_public_url(url: &str) -> Result<String> {
    let u = url.trim().trim_end_matches('/');
    let (scheme, rest) = u
        .split_once("://")
        .ok_or_else(|| invalid("The address starts with https://, like https://plan.example.com"))?;
    let host_port = rest.split('/').next().unwrap_or("");
    if rest.contains('/') {
        return Err(invalid("Give only the address, like https://plan.example.com, with no path"));
    }
    let host = if host_port.starts_with('[') {
        host_port.split(']').next().unwrap_or("").trim_start_matches('[').to_string()
    } else {
        host_port.rsplit_once(':').map(|(h, _)| h).unwrap_or(host_port).to_string()
    };
    let host = host.to_ascii_lowercase();
    let loopback = host == "127.0.0.1" || host == "::1" || host == "localhost";
    match scheme {
        "https" => {}
        "http" if loopback => {}
        "http" => {
            return Err(invalid(
                "Google sends people back only to https addresses. This server is on plain http, so Google Calendar can't be connected here; put it behind HTTPS first.",
            ));
        }
        _ => return Err(invalid("The address starts with https://")),
    }
    if host.is_empty() {
        return Err(invalid("The address has no host name"));
    }
    if !loopback {
        if host.parse::<std::net::IpAddr>().is_ok() {
            return Err(invalid(
                "Google refuses to send people back to an IP address. Give this server a public DNS name first.",
            ));
        }
        if !host.contains('.')
            || [".local", ".lan", ".home", ".internal", ".localdomain", ".home.arpa"].iter().any(|s| host.ends_with(s))
        {
            return Err(invalid(
                "Google refuses to send people back to a local name such as .local or .lan. Give this server a public DNS name first.",
            ));
        }
    }
    Ok(format!("{scheme}://{host_port}"))
}

/// Reads the client from what the page sent.
pub fn parse_client(input: &ClientInput) -> Result<(String, Option<String>, Option<String>)> {
    if !matches!(input.kind.as_str(), "desktop" | "web") {
        return Err(invalid("Choose who will connect: Only me, or My team"));
    }
    let (mut id, mut secret) = (input.client_id.clone(), input.client_secret.clone());
    if let Some(j) = input.json.as_deref().filter(|j| !j.trim().is_empty()) {
        let v: Value = serde_json::from_str(j).map_err(|_| invalid("That is not the JSON file Google gave you"))?;
        let section = match (v.get("installed"), v.get("web")) {
            (Some(s), _) if input.kind == "desktop" => s,
            (_, Some(s)) if input.kind == "web" => s,
            (Some(_), None) => {
                return Err(invalid(
                    "This file is for a Desktop app client. For My team, make a Web application client.",
                ));
            }
            (None, Some(_)) => {
                return Err(invalid(
                    "This file is for a Web application client. For Only me, make a Desktop app client.",
                ));
            }
            _ => return Err(invalid("That is not the JSON file Google gave you")),
        };
        id = section["client_id"].as_str().map(str::to_string);
        secret = section["client_secret"].as_str().map(str::to_string);
    }
    let id = id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("The client ID is missing"))?;
    if id.len() > 300 || !id.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c)) {
        return Err(invalid("That client ID doesn't look like one from Google"));
    }
    let secret = secret.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if input.kind == "web" && secret.is_none() {
        return Err(invalid("A Web application client needs its secret too"));
    }
    if secret.as_ref().is_some_and(|s| s.len() > 300) {
        return Err(invalid("That client secret is too long"));
    }
    let public_url = match input.kind.as_str() {
        "web" => Some(check_public_url(
            input.public_url.as_deref().ok_or_else(|| invalid("Give the address people use for this server"))?,
        )?),
        _ => None,
    };
    Ok((id, secret, public_url))
}

/// Saves the install's client: its id in the database (with a credential
/// event, never the secret), its secret in the secrets file. A different
/// client ID or kind is refused while anyone is connected: refresh tokens
/// work only with the client that issued them, so every link would turn to
/// "Reconnect Google" and Crewline could no longer revoke them. The secret
/// (rotated) and the server's address may change at any time.
pub fn set_client(
    svc: &crate::service::Service,
    actor: &crate::service::Actor,
    dir: &Path,
    input: &ClientInput,
) -> Result<()> {
    let (id, secret, public_url) = parse_client(input)?;
    let old_secret = client_secret(dir)?;
    let kind = input.kind.clone();
    svc.command(actor, None, move |w| {
        let old: Option<(String, String, String, Option<String>)> = w
            .tx
            .query_row("SELECT id, client_id, kind, public_url FROM google_client LIMIT 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        // Never the secret itself: only whether there is one, and if it changed.
        let secret_change = match (&old_secret, &secret) {
            (a, b) if a == b => None,
            (None, _) => Some(change("google_client_secret", Value::Null, json!("set"))),
            (Some(_), None) => Some(change("google_client_secret", json!("set"), Value::Null)),
            (Some(_), Some(_)) => Some(change("google_client_secret", json!("set"), json!("replaced"))),
        };
        let (row_id, mut changes) = match old {
            Some((row_id, old_id, old_kind, old_url)) => {
                if old_id != id || old_kind != kind {
                    let links: i64 = w.tx.query_row("SELECT count(*) FROM google_link", [], |r| r.get(0))?;
                    if links > 0 {
                        return Err(Error::Refused(
                            "People are connected through this Google client, and their access works only with it. Everyone must disconnect Google Calendar before the client changes.".into(),
                        ));
                    }
                }
                w.tx.execute(
                    "UPDATE google_client SET client_id = ?1, kind = ?2, public_url = ?3, updated_at = ?4 WHERE id = ?5",
                    rusqlite::params![id, kind, public_url, w.at, row_id],
                )?;
                let mut changes = Vec::new();
                if old_id != id {
                    changes.push(change("google_client_id", json!(old_id), json!(id)));
                }
                if old_kind != kind {
                    changes.push(change("google_client_kind", json!(old_kind), json!(kind)));
                }
                if old_url != public_url {
                    changes.push(change("google_public_url", json!(old_url), json!(public_url)));
                }
                (row_id, changes)
            }
            None => {
                let row_id = crate::clock::new_id();
                w.tx.execute(
                    "INSERT INTO google_client (id, client_id, kind, public_url, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    rusqlite::params![row_id, id, kind, public_url, w.at],
                )?;
                (
                    row_id,
                    vec![
                        change("google_client_id", Value::Null, json!(id)),
                        change("google_client_kind", Value::Null, json!(kind)),
                        change("google_public_url", Value::Null, json!(public_url)),
                    ],
                )
            }
        };
        changes.extend(secret_change);
        if !changes.is_empty() {
            w.event("credential", &row_id, None, "updated", &changes)?;
        }
        // Last, so a refusal or a failed write leaves the old secret, and a
        // secret that can't be written rolls the command back.
        set_client_secret(dir, secret.as_deref())?;
        Ok(())
    })
}

/// Forgets the install's client. Refused while anyone is connected.
pub fn forget_client(svc: &crate::service::Service, actor: &crate::service::Actor, dir: &Path) -> Result<()> {
    svc.command(actor, None, |w| {
        let links: i64 = w.tx.query_row("SELECT count(*) FROM google_link", [], |r| r.get(0))?;
        if links > 0 {
            return Err(Error::Refused("Disconnect everyone's Google Calendar first".into()));
        }
        let old: Option<(String, String)> =
            w.tx.query_row("SELECT id, client_id FROM google_client LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
        if let Some((row_id, old_id)) = old {
            w.tx.execute("DELETE FROM google_client WHERE id = ?1", [&row_id])?;
            w.event("credential", &row_id, None, "deleted", &[change("google_client_id", json!(old_id), Value::Null)])?;
        }
        Ok(())
    })?;
    set_client_secret(dir, None)
}

fn change(field: &str, old: Value, new: Value) -> crate::service::Change {
    crate::service::Change { field: field.into(), old, new }
}

/// The workspace's policy: "off", "my_tasks" (the default) or "members_choose",
/// and the optional domain.
pub fn policy(c: &Connection) -> Result<(String, Option<String>)> {
    let row: Option<(Option<String>, Option<String>)> = c
        .query_row("SELECT google_calendar, google_domain FROM workspace LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let (p, d) = row.unwrap_or((None, None));
    Ok((p.unwrap_or_else(|| "my_tasks".into()), d))
}

/// Does `email` (or the ID token's hd claim) belong to `domain`?
pub fn domain_ok(domain: Option<&str>, email: &str, hd: Option<&str>) -> bool {
    match domain {
        None => true,
        Some(d) => {
            let d = d.to_ascii_lowercase();
            hd.is_some_and(|h| h.eq_ignore_ascii_case(&d))
                || email.rsplit_once('@').is_some_and(|(_, e)| e.eq_ignore_ascii_case(&d))
        }
    }
}

/// The address people open this workspace at, for the "Open in Crewline"
/// link in event bodies: on a server, the public address its Web
/// application client was set up with. A workspace kept on just this
/// computer has no address, so its events carry no link (section 8).
pub fn workspace_url(c: &Connection, kind: crate::api::AppKind) -> Result<Option<String>> {
    if kind != crate::api::AppKind::Server {
        return Ok(None);
    }
    // The server's own public address first (the server slice keeps it in
    // server_setting at every start), then the Web client's.
    if let Some(u) =
        crate::features::server::store::setting(c, "public_url")?.and_then(|v| v.as_str().map(str::to_string))
        && !u.is_empty()
    {
        return Ok(Some(u.trim_end_matches('/').to_string()));
    }
    Ok(c.query_row("SELECT public_url FROM google_client WHERE kind = 'web' LIMIT 1", [], |r| r.get(0))
        .optional()?
        .flatten())
}

/// The data folder of a store: the database's folder.
pub fn data_dir(store: &crate::db::Store) -> PathBuf {
    store.path().parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_ips_and_local_names_are_refused() {
        assert!(check_public_url("https://plan.example.com").is_ok());
        assert!(check_public_url("http://127.0.0.1:8080").is_ok());
        assert!(check_public_url("http://plan.example.com").is_err());
        assert!(check_public_url("https://192.168.1.20:8443").is_err());
        assert!(check_public_url("https://crewline.local").is_err());
        assert!(check_public_url("https://plan.example.com/x").is_err());
        assert!(check_public_url("ftp://plan.example.com").is_err());
    }

    #[test]
    fn tokens_round_trip_and_are_bound() {
        let key = [7u8; 32];
        let s = seal(&key, "1//refresh-token", "user-a").unwrap();
        assert!(!s.contains("refresh"));
        assert_eq!(open(&key, &s, "user-a").unwrap(), "1//refresh-token");
        assert!(open(&key, &s, "user-b").is_err());
        assert!(open(&[8u8; 32], &s, "user-a").is_err());
    }

    #[test]
    fn domains() {
        assert!(domain_ok(None, "a@b.com", None));
        assert!(domain_ok(Some("example.com"), "a@Example.com", None));
        assert!(domain_ok(Some("example.com"), "a@gmail.com", Some("example.com")));
        assert!(!domain_ok(Some("example.com"), "a@gmail.com", None));
    }
}
