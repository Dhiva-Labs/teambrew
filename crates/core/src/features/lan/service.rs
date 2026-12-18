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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
