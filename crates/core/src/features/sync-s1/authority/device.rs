//! Devices: one row per computer that keeps an offline copy (plan, section 8;
//! SYNC.md, 6.1, 6.6 and 6.10).
//!
//! - A device token is `crwd_` and 43 base64url characters (32 random
//!   bytes). Only its SHA-256 is stored; events never hold it or its hash.
//! - It is bound to the epoch it was issued in (D17, D19): a restore ends it.
//! - It expires after 30 days unused, and never rotates.
//! - Sign-in, re-sign-in and revocation are commands with `device` events.
//!   `last_seen_at` touches are not logged (plan, section 5).

use std::net::IpAddr;

use base64::Engine;
use rand::RngCore;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use sha2::Digest;

use super::{epoch, level};
use crate::clock;
use crate::error::{Error, Result};
use crate::features::sync_s1::error::{SyncError, SyncResult};
use crate::features::sync_s1::protocol::{
    DeviceInfo, DeviceUser, Epoch, Level, NoCopy, Person, SignInRequest, SignInResponse,
};
use crate::service::{Actor, Change, Service, Via, W};

pub const TOKEN_PREFIX: &str = "crwd_";
/// A token unused this long is expired (plan, section 8; a judgment).
pub const IDLE_DAYS: i64 = 30;
/// `last_seen_at` is written at most this often.
const TOUCH_EVERY_SECS: i64 = 60;

/// A new device token: 32 random bytes, base64url without padding.
pub fn new_token() -> String {
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    format!("{TOKEN_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

pub fn token_shape_ok(t: &str) -> bool {
    t.strip_prefix(TOKEN_PREFIX)
        .is_some_and(|rest| rest.len() == 43 && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

pub fn sha256_hex(s: &str) -> String {
    let d = sha2::Sha256::digest(s.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn iso(t: chrono::DateTime<chrono::Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Who a device call is from, after every check passed.
#[derive(Clone, Debug)]
pub struct Caller {
    pub device_id: String,
    pub user_id: String,
    /// The device's level: the person's choice, capped by what they may keep.
    pub level: Level,
    pub access_version: i64,
    pub epoch: Epoch,
    pub instance_id: String,
    pub team: String,
    /// The protocol this call speaks.
    pub protocol: u32,
}

struct DeviceRow {
    id: String,
    user_id: String,
    name: String,
    epoch: Epoch,
    app_version: String,
    offline_level: String,
    last_seen_at: String,
    revoked_at: Option<String>,
    revoked_reason: Option<String>,
}

const DEVICE_SQL: &str = "SELECT id, user_id, name, epoch_counter, epoch_nonce, app_version, offline_level, \
    last_seen_at, revoked_at, revoked_reason FROM device";

fn device_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRow> {
    Ok(DeviceRow {
        id: r.get(0)?,
        user_id: r.get(1)?,
        name: r.get(2)?,
        epoch: Epoch { counter: r.get(3)?, nonce: r.get(4)? },
        app_version: r.get(5)?,
        offline_level: r.get(6)?,
        last_seen_at: r.get(7)?,
        revoked_at: r.get(8)?,
        revoked_reason: r.get(9)?,
    })
}

fn clean_name(s: &str) -> SyncResult<String> {
    let t = s.trim();
    if t.is_empty() || t.chars().count() > 80 || t.chars().any(char::is_control) {
        return Err(SyncError::invalid("A device name is 1 to 80 characters.").with("field", json!("name")));
    }
    Ok(t.to_string())
}

/// Issues a device token to `user_id`, whose credentials the caller has
/// checked (SYNC.md, 6.6). A re-sign-in that names its own live row keeps the
/// row, with a new token bound to the current epoch.
pub fn sign_in(
    svc: &Service,
    user_id: &str,
    form: &SignInRequest,
    protocol: u32,
    peer: Option<IpAddr>,
) -> SyncResult<SignInResponse> {
    let name = clean_name(&form.name)?;
    if form.app_version.is_empty() || form.app_version.len() > 40 {
        return Err(SyncError::invalid("app_version is required.").with("field", json!("app_version")));
    }
    let (allowed, team, person, instance_id, epoch) = svc.store().read(|c| {
        let person: Person = c.query_row("SELECT id, name, role FROM user WHERE id = ?1", [user_id], |r| {
            Ok(Person { id: r.get(0)?, name: r.get(1)?, role: r.get(2)? })
        })?;
        Ok((level::copy_level(c, user_id)?, epoch::team_name(c), person, epoch::instance_id(c)?, epoch::current(c)?))
    })?;
    let allowed = match allowed {
        Ok(l) => l,
        Err(no) => {
            // A re-sign-in after `expired` or `epoch_changed` never reached
            // the check's copy_level step, so its row is still live: it is
            // revoked here, as the check would have (SYNC.md, 6.1 and 9.4).
            if let Some(id) = &form.device_id {
                let live: Option<String> = svc.store().read(|c| {
                    Ok(c.query_row(
                        "SELECT id FROM device WHERE id = ?1 AND user_id = ?2 AND revoked_at IS NULL",
                        [id, user_id],
                        |r| r.get(0),
                    )
                    .optional()?)
                })?;
                if let Some(id) = live {
                    let system = Actor { user_id: None, via: Via::System, agent: None };
                    svc.command(&system, None, |w| revoke(w, &id, Some("system"), no_copy_reason(no)))?;
                }
            }
            // Whose sign-in was refused, so a device keeping another
            // person's copy leaves that copy alone. The credentials checked,
            // so the id is the caller's own.
            return Err(SyncError::copy_not_allowed(no, &team).with("user_id", json!(user_id)));
        }
    };
    let level = form.offline_level.min(allowed);
    let token = new_token();
    let hash = sha256_hex(&token);
    let actor = Actor { user_id: Some(user_id.to_string()), via: Via::App, agent: None };
    let ip = peer.map(|p| p.to_string());
    let epoch2 = epoch.clone();
    let device_id = svc.command(&actor, None, |w| {
        let existing = match &form.device_id {
            Some(id) => w
                .tx
                .query_row(&format!("{DEVICE_SQL} WHERE id = ?1"), [id], device_row)
                .optional()?
                .filter(|d| d.user_id == user_id && d.revoked_at.is_none()),
            None => None,
        };
        let now = w.at.clone();
        match existing {
            Some(d) => {
                w.tx.execute(
                    "UPDATE device SET name = ?1, token_hash = ?2, epoch_counter = ?3, epoch_nonce = ?4, app_version = ?5,
                       sync_protocol = ?6, offline_level = ?7, signed_in_at = ?8, last_seen_at = ?8, last_seen_ip = ?9
                     WHERE id = ?10",
                    rusqlite::params![
                        name,
                        hash,
                        epoch2.counter,
                        epoch2.nonce,
                        form.app_version,
                        protocol,
                        level.as_str(),
                        now,
                        ip,
                        d.id
                    ],
                )?;
                let mut changes = Vec::new();
                let mut ch = |field: &str, old: Value, new: Value| {
                    if old != new {
                        changes.push(Change { field: field.into(), old, new });
                    }
                };
                ch("name", json!(d.name), json!(name));
                ch("offline_level", json!(d.offline_level), json!(level.as_str()));
                ch("app_version", json!(d.app_version), json!(form.app_version));
                ch("epoch", json!(d.epoch.to_string()), json!(epoch2.to_string()));
                w.event("device", &d.id, None, "updated", &changes)?;
                Ok(d.id)
            }
            None => {
                let id = clock::new_id();
                w.tx.execute(
                    "INSERT INTO device (id, user_id, name, token_hash, epoch_counter, epoch_nonce, app_version,
                       sync_protocol, offline_level, created_at, signed_in_at, last_seen_at, last_seen_ip)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?10, ?11)",
                    rusqlite::params![
                        id,
                        user_id,
                        name,
                        hash,
                        epoch2.counter,
                        epoch2.nonce,
                        form.app_version,
                        protocol,
                        level.as_str(),
                        now,
                        ip
                    ],
                )?;
                let changes = vec![
                    Change { field: "name".into(), old: Value::Null, new: json!(name) },
                    Change { field: "offline_level".into(), old: Value::Null, new: json!(level.as_str()) },
                    Change { field: "app_version".into(), old: Value::Null, new: json!(form.app_version) },
                    Change { field: "epoch".into(), old: Value::Null, new: json!(epoch2.to_string()) },
                ];
                w.event("device", &id, None, "created", &changes)?;
                Ok(id)
            }
        }
    })?;
    let access_version = svc.store().read(|c| level::access_version(c, user_id))?;
    Ok(SignInResponse {
        device_id,
        token,
        user: person,
        level,
        instance_id,
        epoch,
        access_version,
        expires_after_idle_days: IDLE_DAYS,
    })
}

/// Every device call's checks, in order (SYNC.md, 6.1): token shape, row,
/// revoked, epoch, idle expiry, then whether the person may still keep a
/// copy. A person who may not is revoked here (by the system) and answered
/// `copy_not_allowed`. Then `last_seen_at` is touched, at most once a minute.
pub fn check(svc: &Service, token: Option<&str>, protocol: u32, peer: Option<IpAddr>) -> SyncResult<Caller> {
    let token = token.filter(|t| token_shape_ok(t)).ok_or_else(SyncError::unauthorized)?;
    let hash = sha256_hex(token);
    let now = chrono::Utc::now();
    let (row, current, allowed, access_version, instance_id, team) = svc
        .store()
        .read(|c| {
            let row = c.query_row(&format!("{DEVICE_SQL} WHERE token_hash = ?1"), [&hash], device_row).optional()?;
            let Some(row) = row else { return Ok(None) };
            let allowed = level::copy_level(c, &row.user_id)?;
            let av = level::access_version(c, &row.user_id)?;
            Ok(Some((row, epoch::current(c)?, allowed, av, epoch::instance_id(c)?, epoch::team_name(c))))
        })?
        .ok_or_else(SyncError::unauthorized)?;
    if row.revoked_at.is_some() {
        let mut e = SyncError::revoked();
        if let Some(r) = &row.revoked_reason {
            e = e.with("reason", json!(r));
        }
        return Err(e);
    }
    if row.epoch != current {
        return Err(SyncError::epoch_changed(&current));
    }
    if row.last_seen_at < iso(now - chrono::Duration::days(IDLE_DAYS)) {
        return Err(SyncError::expired());
    }
    let allowed = match allowed {
        Ok(l) => l,
        Err(no) => {
            let system = Actor { user_id: None, via: Via::System, agent: None };
            svc.command(&system, None, |w| revoke(w, &row.id, Some("system"), no_copy_reason(no)))?;
            return Err(SyncError::copy_not_allowed(no, &team));
        }
    };
    if row.last_seen_at < iso(now - chrono::Duration::seconds(TOUCH_EVERY_SECS)) {
        let ip = peer.map(|p| p.to_string());
        let at = iso(now);
        svc.store().write(|tx| {
            tx.execute(
                "UPDATE device SET last_seen_at = ?1, last_seen_ip = coalesce(?2, last_seen_ip) WHERE id = ?3",
                rusqlite::params![at, ip, row.id],
            )?;
            Ok(())
        })?;
    }
    let level = Level::parse(&row.offline_level).unwrap_or(Level::ReadOnly).min(allowed);
    Ok(Caller {
        device_id: row.id,
        user_id: row.user_id,
        level,
        access_version,
        epoch: current,
        instance_id,
        team,
        protocol,
    })
}

/// `revoked_reason` for a device revoked because its person may no longer
/// keep a copy.
fn no_copy_reason(no: NoCopy) -> &'static str {
    match no {
        NoCopy::Guest => "made_guest",
        NoCopy::Disabled | NoCopy::NoSignIn => "disabled",
        NoCopy::Policy => "policy",
    }
}

/// Revokes one device, in the caller's command: `revoked_at`, `revoked_by`
/// and `revoked_reason`, and a `device` `deleted` event. The only way a
/// device is revoked. False when it already was.
pub fn revoke(w: &mut W<'_>, id: &str, by: Option<&str>, reason: &str) -> Result<bool> {
    let row = w.tx.query_row(&format!("{DEVICE_SQL} WHERE id = ?1"), [id], device_row).optional()?;
    let row = row.ok_or(Error::NotFound("device"))?;
    if row.revoked_at.is_some() {
        return Ok(false);
    }
    let by = by.map(str::to_string).or_else(|| w.actor_id.clone());
    w.tx.execute(
        "UPDATE device SET revoked_at = ?1, revoked_by = ?2, revoked_reason = ?3 WHERE id = ?4",
        rusqlite::params![w.at, by, reason, id],
    )?;
    crate::features::sync_s2::authority::on_device_revoked(w.tx, id)?;
    let changes = vec![
        Change { field: "revoked_at".into(), old: Value::Null, new: json!(w.at) },
        Change { field: "revoked_reason".into(), old: Value::Null, new: json!(reason) },
    ];
    w.event("device", id, None, "deleted", &changes)?;
    Ok(true)
}

/// Revokes every live device of one person (the server's disable-user calls
/// this; SYNC.md, 6.10). Answers how many.
pub fn revoke_for_user(w: &mut W<'_>, user_id: &str, reason: &str) -> Result<usize> {
    let ids: Vec<String> = {
        let mut stmt = w.tx.prepare("SELECT id FROM device WHERE user_id = ?1 AND revoked_at IS NULL")?;
        stmt.query_map([user_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let mut n = 0;
    for id in ids {
        if revoke(w, &id, None, reason)? {
            n += 1;
        }
    }
    Ok(n)
}

/// The device list: one person's, or everyone's (`user` None).
pub fn list(c: &Connection, user: Option<&str>) -> Result<Vec<DeviceInfo>> {
    let mut stmt = c.prepare(
        "SELECT d.id, d.user_id, u.name, d.name, d.created_at, d.last_seen_at, d.app_version, d.sync_protocol,
                d.offline_level, d.revoked_at, d.revoked_reason
         FROM device d JOIN user u ON u.id = d.user_id
         WHERE ?1 IS NULL OR d.user_id = ?1 ORDER BY d.created_at",
    )?;
    let rows = stmt.query_map([user], |r| {
        Ok(DeviceInfo {
            id: r.get(0)?,
            user: DeviceUser { id: r.get(1)?, name: r.get(2)? },
            name: r.get(3)?,
            created_at: r.get(4)?,
            last_seen_at: r.get(5)?,
            app_version: r.get(6)?,
            sync_protocol: r.get(7)?,
            offline_level: r.get(8)?,
            revoked_at: r.get(9)?,
            revoked_reason: r.get(10)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_have_their_shape_and_hash() {
        let t = new_token();
        assert!(token_shape_ok(&t), "{t}");
        assert_ne!(new_token(), t);
        assert!(!token_shape_ok("crwd_short"));
        assert!(!token_shape_ok(&t.replace("crwd_", "crwx_")));
        assert_eq!(sha256_hex("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
