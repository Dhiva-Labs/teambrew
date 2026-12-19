//! The instance's LAN columns (schema step 10). The instance row is not a
//! content table and these changes are not logged as content; wave 2 logs
//! sharing on, off and paused as access events where section 5 asks.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::net::{ApprovedNetwork, ShareOptions};
use crate::error::{Result, invalid};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sharing {
    Off,
    On,
    Paused,
}

impl Sharing {
    pub fn as_str(self) -> &'static str {
        match self {
            Sharing::Off => "off",
            Sharing::On => "on",
            Sharing::Paused => "paused",
        }
    }

    pub fn parse(s: &str) -> Result<Sharing> {
        Ok(match s {
            "off" => Sharing::Off,
            "on" => Sharing::On,
            "paused" => Sharing::Paused,
            _ => return Err(invalid(format!("unknown sharing state {s}"))),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PausedBy {
    Owner,
    Network,
}

/// The LAN columns of the instance row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanInstance {
    pub sharing: Sharing,
    pub paused_by: Option<PausedBy>,
    pub approved_networks: Vec<ApprovedNetwork>,
    pub port: Option<u16>,
    pub share: ShareOptions,
    pub host_user_id: Option<String>,
    pub sealed_at: Option<String>,
    pub sealed_seq: Option<i64>,
    pub highest_epoch_seen: u64,
    pub lock_proof: Option<String>,
    pub advertise_name: bool,
}

pub fn load(conn: &Connection) -> Result<LanInstance> {
    let row = conn
        .query_row(
            "SELECT sharing, sharing_paused_by, approved_networks, lan_port, lan_share_options, host_user_id,
                    sealed_at, sealed_seq, highest_epoch_seen, lock_proof, advertise_name
             FROM instance WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, i64>(10)?,
                ))
            },
        )
        .optional()?
        .ok_or(crate::error::Error::NotFound("instance"))?;
    let (sharing, paused_by, nets, port, share, host_user_id, sealed_at, sealed_seq, highest, proof, adv) = row;
    Ok(LanInstance {
        sharing: Sharing::parse(&sharing)?,
        paused_by: match paused_by.as_deref() {
            Some("owner") => Some(PausedBy::Owner),
            Some("network") => Some(PausedBy::Network),
            _ => None,
        },
        approved_networks: serde_json::from_str(&nets)?,
        port: port.and_then(|p| u16::try_from(p).ok()),
        share: serde_json::from_str(&share)?,
        host_user_id,
        sealed_at,
        sealed_seq,
        highest_epoch_seen: u64::try_from(highest).unwrap_or(0),
        lock_proof: proof,
        advertise_name: adv != 0,
    })
}

/// Sets sharing on, off or paused (with who paused it).
pub fn set_sharing(conn: &Connection, sharing: Sharing, paused_by: Option<PausedBy>) -> Result<()> {
    let by = match (sharing, paused_by) {
        (Sharing::Paused, Some(PausedBy::Owner)) => Some("owner"),
        (Sharing::Paused, Some(PausedBy::Network)) => Some("network"),
        (Sharing::Paused, None) => return Err(invalid("a pause needs who paused it")),
        _ => None,
    };
    conn.execute(
        "UPDATE instance SET sharing = ?1, sharing_paused_by = ?2 WHERE id = 1",
        params![sharing.as_str(), by],
    )?;
    Ok(())
}

/// Adds a network to the approved list (once).
pub fn approve_network(conn: &Connection, net: &ApprovedNetwork) -> Result<Vec<ApprovedNetwork>> {
    let mut nets = load(conn)?.approved_networks;
    if !nets.iter().any(|n| n.gateway_ip == net.gateway_ip && n.gateway_mac.eq_ignore_ascii_case(&net.gateway_mac)) {
        let mut n = net.clone();
        n.approved_at.get_or_insert_with(crate::clock::now);
        nets.push(n);
    }
    conn.execute("UPDATE instance SET approved_networks = ?1 WHERE id = 1", [serde_json::to_string(&nets)?])?;
    Ok(nets)
}

pub fn set_port(conn: &Connection, port: u16) -> Result<()> {
    conn.execute("UPDATE instance SET lan_port = ?1 WHERE id = 1", [i64::from(port)])?;
    Ok(())
}

pub fn set_share_options(conn: &Connection, opts: &ShareOptions) -> Result<()> {
    conn.execute("UPDATE instance SET lan_share_options = ?1 WHERE id = 1", [serde_json::to_string(opts)?])?;
    Ok(())
}

pub fn set_host_user(conn: &Connection, user_id: &str) -> Result<()> {
    conn.execute("UPDATE instance SET host_user_id = ?1 WHERE id = 1", [user_id])?;
    Ok(())
}

/// Seals the instance for "Move this team to a server": no write after
/// `seq` belongs to this copy.
pub fn seal(conn: &Connection, seq: i64) -> Result<()> {
    conn.execute(
        "UPDATE instance SET sealed_at = ?1, sealed_seq = ?2 WHERE id = 1 AND sealed_at IS NULL",
        params![crate::clock::now(), seq],
    )?;
    Ok(())
}

/// Records an epoch counter seen or shown, keeping the highest.
pub fn saw_epoch(conn: &Connection, counter: u64) -> Result<u64> {
    let c = i64::try_from(counter).map_err(|_| invalid("epoch counter out of range"))?;
    conn.execute("UPDATE instance SET highest_epoch_seen = max(highest_epoch_seen, ?1) WHERE id = 1", [c])?;
    Ok(load(conn)?.highest_epoch_seen)
}

/// Keeps the proof that superseded this host. Wave 2 sets the moves
/// slice's `instance.lock = 'superseded'` in the same transaction.
pub fn record_proof(conn: &Connection, proof_json: &str) -> Result<()> {
    conn.execute(
        "UPDATE instance SET lock_proof = ?1, sharing = 'off', sharing_paused_by = NULL WHERE id = 1",
        [proof_json],
    )?;
    Ok(())
}

pub fn set_advertise_name(conn: &Connection, on: bool) -> Result<()> {
    conn.execute("UPDATE instance SET advertise_name = ?1 WHERE id = 1", [on as i64])?;
    Ok(())
}

/// Removes a network from the approved list.
pub fn remove_approved_network(
    conn: &Connection,
    gateway_ip: std::net::Ipv4Addr,
    gateway_mac: &str,
) -> Result<Vec<ApprovedNetwork>> {
    let mut nets = load(conn)?.approved_networks;
    nets.retain(|n| !(n.gateway_ip == gateway_ip && n.gateway_mac.eq_ignore_ascii_case(gateway_mac)));
    conn.execute("UPDATE instance SET approved_networks = ?1 WHERE id = 1", [serde_json::to_string(&nets)?])?;
    Ok(nets)
}

// ---------------------------------------------------------------------------
// Command-logged mutations (every user/host state transition goes through
// Service::command and logs old/new values under entity_type = "instance").

use serde_json::{Value, json};

use crate::error::Error;
use crate::service::{Change, W};

fn instance_id(w: &W<'_>) -> Result<String> {
    Ok(w.tx.query_row("SELECT instance_id FROM instance ORDER BY id LIMIT 1", [], |r| r.get(0))?)
}

/// Sets sharing state (on / off / paused) and logs the change on `instance`.
pub fn cmd_set_sharing(w: &mut W<'_>, sharing: Sharing, paused_by: Option<PausedBy>) -> Result<LanInstance> {
    let before = load(w.tx)?;
    set_sharing(w.tx, sharing, paused_by)?;
    let after = load(w.tx)?;
    let mut changes = Vec::new();
    if before.sharing != after.sharing {
        changes.push(Change {
            field: "sharing".into(),
            old: json!(before.sharing.as_str()),
            new: json!(after.sharing.as_str()),
        });
    }
    if before.paused_by != after.paused_by {
        changes.push(Change {
            field: "sharing_paused_by".into(),
            old: json!(before.paused_by),
            new: json!(after.paused_by),
        });
    }
    if !changes.is_empty() {
        let iid = instance_id(w)?;
        w.event("instance", &iid, None, "updated", &changes)?;
    }
    Ok(after)
}

pub fn cmd_approve_network(w: &mut W<'_>, net: &ApprovedNetwork) -> Result<Vec<ApprovedNetwork>> {
    let before = load(w.tx)?.approved_networks;
    let after = approve_network(w.tx, net)?;
    if before != after {
        let iid = instance_id(w)?;
        w.event(
            "instance",
            &iid,
            None,
            "updated",
            &[Change { field: "approved_networks".into(), old: json!(before.len()), new: json!(after.len()) }],
        )?;
    }
    Ok(after)
}

pub fn cmd_remove_approved_network(
    w: &mut W<'_>,
    gateway_ip: std::net::Ipv4Addr,
    gateway_mac: &str,
) -> Result<Vec<ApprovedNetwork>> {
    let before = load(w.tx)?.approved_networks;
    let after = remove_approved_network(w.tx, gateway_ip, gateway_mac)?;
    if before != after {
        let iid = instance_id(w)?;
        w.event(
            "instance",
            &iid,
            None,
            "updated",
            &[Change { field: "approved_networks".into(), old: json!(before.len()), new: json!(after.len()) }],
        )?;
    }
    Ok(after)
}

pub fn cmd_set_share_options(w: &mut W<'_>, opts: &ShareOptions) -> Result<ShareOptions> {
    let before = load(w.tx)?.share;
    set_share_options(w.tx, opts)?;
    if before != *opts {
        let iid = instance_id(w)?;
        w.event(
            "instance",
            &iid,
            None,
            "updated",
            &[Change { field: "lan_share_options".into(), old: json!(before), new: json!(opts) }],
        )?;
    }
    Ok(opts.clone())
}

pub fn cmd_set_advertise_name(w: &mut W<'_>, on: bool) -> Result<bool> {
    let before = load(w.tx)?.advertise_name;
    set_advertise_name(w.tx, on)?;
    if before != on {
        let iid = instance_id(w)?;
        w.event(
            "instance",
            &iid,
            None,
            "updated",
            &[Change { field: "advertise_name".into(), old: json!(before), new: json!(on) }],
        )?;
    }
    Ok(on)
}

/// Seals the host for "Move this team to a server": locks the instance as
/// `moved`, sets `sealed_at` and `sealed_seq`, stops normal sharing.
pub fn cmd_seal(w: &mut W<'_>, moved_to: Option<&str>) -> Result<(i64, String)> {
    let before = load(w.tx)?;
    if let (Some(at), Some(seq)) = (before.sealed_at.clone(), before.sealed_seq) {
        return Ok((seq, at));
    }
    let last_seq: i64 = w.tx.query_row("SELECT coalesce(max(seq), 0) FROM activity_event", [], |r| r.get(0))?;
    let iid = instance_id(w)?;
    let old_lock: Option<String> = w.tx.query_row("SELECT lock FROM instance WHERE id = 1", [], |r| r.get(0))?;
    w.tx.execute(
        "UPDATE instance SET sealed_at = ?1, sealed_seq = ?2, lock = 'moved', moved_to = ?3, locked_at = ?1,
                             sharing = 'off', sharing_paused_by = NULL WHERE id = 1",
        params![w.at, last_seq, moved_to],
    )?;
    let changes = vec![
        Change { field: "lock".into(), old: json!(old_lock), new: json!("moved") },
        Change { field: "moved_to".into(), old: Value::Null, new: json!(moved_to) },
        Change { field: "sealed_seq".into(), old: Value::Null, new: json!(last_seq) },
        Change { field: "sharing".into(), old: json!(before.sharing.as_str()), new: json!("off") },
    ];
    w.event("instance", &iid, None, "updated", &changes)?;
    Ok((last_seq, w.at.clone()))
}

/// Self-fencing: a verified higher-epoch signed hello supersedes this host.
/// Locks as `superseded`, stops sharing, keeps the proof, and updates
/// `highest_epoch_seen` in one transaction.
pub fn cmd_supersede(w: &mut W<'_>, proof_json: &str, seen_counter: u64) -> Result<()> {
    let before = load(w.tx)?;
    let old_lock: Option<String> = w.tx.query_row("SELECT lock FROM instance WHERE id = 1", [], |r| r.get(0))?;
    let iid = instance_id(w)?;
    saw_epoch(w.tx, seen_counter)?;
    record_proof(w.tx, proof_json)?;
    w.tx.execute(
        "UPDATE instance SET lock = 'superseded', locked_at = ?1, sharing = 'off', sharing_paused_by = NULL WHERE id = 1",
        [&w.at],
    )?;
    let changes = vec![
        Change { field: "lock".into(), old: json!(old_lock), new: json!("superseded") },
        Change { field: "sharing".into(), old: json!(before.sharing.as_str()), new: json!("off") },
        Change {
            field: "highest_epoch_seen".into(),
            old: json!(before.highest_epoch_seen),
            new: json!(seen_counter.max(before.highest_epoch_seen)),
        },
    ];
    w.event("instance", &iid, None, "updated", &changes)?;
    Ok(())
}

/// "This computer is the host" (2.7): raises the epoch counter above both
/// this host's current counter and `highest_epoch_seen`, draws a new random
/// part, and (when confirmed on a superseded host) ends the lock. Refused on
/// a sealed host.
pub fn cmd_claim_host(w: &mut W<'_>, confirm_unlock: bool) -> Result<super::identity::Epoch> {
    let before = load(w.tx)?;
    if before.sealed_at.is_some() {
        return Err(Error::Refused(
            "This host was sealed for a move to a server and can never resume as the same instance. \
             Take a separate local copy instead."
                .into(),
        ));
    }
    let old_lock: Option<String> = w.tx.query_row("SELECT lock FROM instance WHERE id = 1", [], |r| r.get(0))?;
    if let Some(reason) = &old_lock {
        if reason != "superseded" {
            return Err(Error::Refused(format!("This host is locked ({reason}) and cannot claim hosting.")));
        }
        if !confirm_unlock {
            return Err(Error::Refused(
                "Confirm first: claiming this computer as the host ends the lock and supersedes any other copy.".into(),
            ));
        }
    }
    let cur_counter: i64 = w.tx.query_row("SELECT epoch_counter FROM instance WHERE id = 1", [], |r| r.get(0))?;
    let cur_u64 = u64::try_from(cur_counter).unwrap_or(0);
    let next_counter = cur_u64.max(before.highest_epoch_seen) + 1;
    let next_nonce = super::identity::Epoch::random_nonce();
    let next_i64 = i64::try_from(next_counter).map_err(|_| invalid("epoch counter out of range"))?;
    w.tx.execute(
        "UPDATE instance SET epoch_counter = ?1, epoch_nonce = ?2, highest_epoch_seen = max(highest_epoch_seen, ?1),
                             lock = NULL, locked_at = NULL, lock_proof = NULL,
                             sharing = 'on', sharing_paused_by = NULL
         WHERE id = 1",
        params![next_i64, next_nonce],
    )?;
    let iid = instance_id(w)?;
    let mut changes = vec![Change { field: "epoch_counter".into(), old: json!(cur_u64), new: json!(next_counter) }];
    if let Some(old_l) = old_lock {
        changes.push(Change { field: "lock".into(), old: json!(old_l), new: Value::Null });
    }
    if before.sharing != Sharing::On {
        changes.push(Change { field: "sharing".into(), old: json!(before.sharing.as_str()), new: json!("on") });
    }
    w.event("instance", &iid, None, "updated", &changes)?;
    Ok(super::identity::Epoch { counter: next_counter, nonce: next_nonce })
}

/// Marks a hosted DB as `made_local` after "Make this local only again".
pub fn cmd_mark_made_local(w: &mut W<'_>) -> Result<()> {
    let before = load(w.tx)?;
    let old_lock: Option<String> = w.tx.query_row("SELECT lock FROM instance WHERE id = 1", [], |r| r.get(0))?;
    w.tx.execute(
        "UPDATE instance SET lock = 'made_local', locked_at = ?1, sharing = 'off', sharing_paused_by = NULL WHERE id = 1",
        [&w.at],
    )?;
    let iid = instance_id(w)?;
    w.event(
        "instance",
        &iid,
        None,
        "updated",
        &[
            Change { field: "lock".into(), old: json!(old_lock), new: json!("made_local") },
            Change { field: "sharing".into(), old: json!(before.sharing.as_str()), new: json!("off") },
        ],
    )?;
    Ok(())
}

/// Carried-over API token metadata (hash only, never raw secret).
#[derive(Debug, Clone)]
pub struct CarriedToken {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub token_hash: String,
    pub access: String,
    pub projects: Option<String>,
    pub created_at: String,
    pub expires_at: Option<String>,
}

/// Reads active (non-revoked, non-expired) manual `stdio` API tokens for `user_id`.
/// Never carries over `http` or `oauth` tokens as `stdio`.
pub fn read_active_tokens(conn: &Connection, user_id: &str) -> Result<Vec<CarriedToken>> {
    let now = crate::clock::now();
    let mut stmt = conn.prepare(
        "SELECT id, user_id, name, token_hash, access, projects, created_at, expires_at
           FROM api_token
          WHERE user_id = ?1
            AND channel = 'stdio'
            AND source = 'manual'
            AND revoked_at IS NULL
            AND (expires_at IS NULL OR expires_at > ?2)
          ORDER BY created_at",
    )?;
    let rows = stmt.query_map(params![user_id, now], |r| {
        Ok(CarriedToken {
            id: r.get(0)?,
            user_id: r.get(1)?,
            name: r.get(2)?,
            token_hash: r.get(3)?,
            access: r.get(4)?,
            projects: r.get(5)?,
            created_at: r.get(6)?,
            expires_at: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Re-inserts carried-over owner tokens with channel forced to `stdio`
/// (section 10's named exception for Share on my network and Make this local
/// only again). Logs `api_token` events without any hash or secret.
pub fn cmd_carry_over_stdio_tokens(w: &mut W<'_>, tokens: &[CarriedToken]) -> Result<usize> {
    let mut n = 0;
    for t in tokens {
        let inserted = w.tx.execute(
            "INSERT INTO api_token (id, workspace_id, user_id, name, token_hash, access, channel, projects, created_at, updated_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'stdio', ?7, ?8, ?9, ?10)",
            params![t.id, w.workspace_id, t.user_id, t.name, t.token_hash, t.access, t.projects, t.created_at, w.at, t.expires_at],
        )?;
        if inserted > 0 {
            w.event(
                "api_token",
                &t.id,
                None,
                "created",
                &[
                    Change { field: "name".into(), old: Value::Null, new: json!(t.name) },
                    Change { field: "access".into(), old: Value::Null, new: json!(t.access) },
                    Change { field: "channel".into(), old: Value::Null, new: json!("stdio") },
                ],
            )?;
            n += 1;
        }
    }
    Ok(n)
}

/// On an exported desktop copy (`export --to-desktop` or `separate_local_copy`),
/// resets sign-in flags on every user so accounts become people without
/// sign-in (plan, 2.6 & section 4). Operates on the offline exported copy.
pub fn clear_signin_on_export(conn: &Connection) -> Result<()> {
    conn.execute("UPDATE user SET can_sign_in = 0", [])?;
    Ok(())
}

/// Sets the owner's email and sign-in credential during Share conversion
/// (runs inside `Service::command`, logging `user`, `user_access`, and
/// `credential` events).
pub fn cmd_set_host_owner_credentials(w: &mut W<'_>, owner_id: &str, email: &str, password_hash: &str) -> Result<()> {
    let email = crate::features::moves::service::check_email(email)?;
    let old_user = crate::service::fields::read(w.tx, "user", crate::service::fields::USER, owner_id)?
        .ok_or(Error::NotFound("owner"))?;
    let mut new_user = old_user.clone();
    new_user.insert("email".into(), Value::String(email.clone()));
    let user_changes = crate::service::fields::diff(crate::service::fields::USER, &old_user, &new_user);
    if !user_changes.is_empty() {
        crate::service::fields::apply(
            w.tx,
            "user",
            crate::service::fields::USER,
            owner_id,
            &user_changes,
            &w.at.clone(),
        )?;
        w.event("user", owner_id, None, "updated", &user_changes)?;
    }

    let old_access = crate::service::fields::read(w.tx, "user", crate::service::fields::USER_ACCESS, owner_id)?
        .ok_or(Error::NotFound("owner"))?;
    let mut new_access = old_access.clone();
    new_access.insert("can_sign_in".into(), Value::Bool(true));
    let access_changes = crate::service::fields::diff(crate::service::fields::USER_ACCESS, &old_access, &new_access);
    if !access_changes.is_empty() {
        crate::service::fields::apply(
            w.tx,
            "user",
            crate::service::fields::USER_ACCESS,
            owner_id,
            &access_changes,
            &w.at.clone(),
        )?;
        w.event("user_access", owner_id, None, "updated", &access_changes)?;
    }

    w.tx.execute(
        "INSERT INTO credential (user_id, password_hash, password_set_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?3, ?3)
         ON CONFLICT(user_id) DO UPDATE SET password_hash = excluded.password_hash,
                                            password_set_at = excluded.password_set_at,
                                            updated_at = excluded.updated_at",
        params![owner_id, password_hash, w.at],
    )?;
    w.event(
        "credential",
        owner_id,
        None,
        "created",
        &[Change { field: "password".into(), old: Value::Null, new: json!("set") }],
    )?;
    w.tx.execute("UPDATE instance SET setup_step = 5, setup_completed_at = ?1 WHERE id = 1", [&w.at])?;
    Ok(())
}
