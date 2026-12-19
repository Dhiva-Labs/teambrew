//! The teams this desktop has joined (plan, 2.3 and D1): connections, not
//! workspaces. Kept by the desktop app in `<data>/teams.json`, never in the
//! workspace file, so they are in no backup, bundle or export. The desktop
//! window opens each in its own "Join a team" window with its own session
//! partition (desktop/src/teams.js).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::address;
use crate::clock;
use crate::error::{Error, Result, invalid};

pub const FILE: &str = "teams.json";
const MAX_TEAMS: usize = 50;

static WRITE: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Team {
    /// Lower-case letters, digits and dashes: it names the window's session
    /// partition.
    pub id: String,
    pub name: String,
    /// https://host[:port]: the only origin the team's window may load.
    pub origin: String,
    /// Where the next open goes: an invite link once, then the origin.
    pub url: String,
    pub added_at: String,
    #[serde(default)]
    pub opened_at: Option<String>,
    /// Pinned team CA SPKI SHA-256 (base64url) for LAN teams (L2).
    /// None for public HTTPS servers (which use system roots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_pin: Option<String>,
    /// Human-readable CA fingerprint (`ABCD 1234 ...`) for LAN teams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_fingerprint: Option<String>,
    /// Verified workspace instance_id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Verified Ed25519 instance public key (base64url).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_key_b64: Option<String>,
    /// Alternative LAN addresses (`host:port` or IPs) tried when primary fails.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alt_addresses: Vec<String>,
    /// `<hostname>.local` if advertised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_name: Option<String>,
    /// Last known reachability from desktop probes (`Some(false)` -> "Can't reach").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reachable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reachable_at: Option<String>,
    /// If the host reported a verified move to a new URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
}

/// Input for adding or updating a pinned LAN team.
#[derive(Clone, Debug)]
pub struct LanTeamInput {
    pub origin: String,
    pub url: String,
    pub name: Option<String>,
    pub ca_pin: String,
    pub ca_fingerprint: String,
    pub instance_id: Option<String>,
    pub instance_key_b64: Option<String>,
    pub alt_addresses: Vec<String>,
    pub local_name: Option<String>,
}

impl Team {
    /// The Electron session partition for this team.
    pub fn partition(&self) -> String {
        format!("persist:team-{}", self.id)
    }
}

fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

pub fn list(dir: &Path) -> Result<Vec<Team>> {
    match fs::read(path(dir)) {
        Ok(bytes) => {
            let teams: Vec<Team> = serde_json::from_slice(&bytes)
                .map_err(|e| Error::Refused(format!("{FILE} in the data folder is damaged: {e}")))?;
            // Only entries that still pass the address rules are used.
            Ok(teams.into_iter().filter(|t| address::parse(&t.origin).is_ok_and(|a| a.origin == t.origin)).collect())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn save(dir: &Path, teams: &[Team]) -> Result<()> {
    let tmp = dir.join(format!("{FILE}.tmp"));
    fs::write(&tmp, serde_json::to_vec_pretty(teams)?)?;
    crate::config::tighten_file(&tmp)?;
    fs::rename(&tmp, path(dir))?;
    Ok(())
}

fn clean_name(name: &str) -> Result<String> {
    let t = name.trim();
    if t.chars().count() > 80 || t.chars().any(char::is_control) {
        return Err(invalid("A team name is at most 80 characters, on one line"));
    }
    Ok(t.to_string())
}

/// Adds a team by address or invite link. If the input is a LAN invite link
/// carrying `#t=...&ca=...&id=...`, its CA pin and instance_id are saved so
/// the team window is pinned to that CA. The same server added again keeps
/// its entry and takes the new link for its next open.
pub fn add(dir: &Path, input: &str, name: Option<&str>) -> Result<Team> {
    if let Ok(inv) = crate::features::lan::join::InviteLink::parse(input) {
        let origin = format!("https://{}:{}", crate::features::lan::join::url_host(&inv.host), inv.port);
        let url = inv.to_url();
        return add_lan(
            dir,
            LanTeamInput {
                origin,
                url,
                name: name.map(str::to_string),
                ca_pin: inv.ca.to_b64url(),
                ca_fingerprint: inv.ca.display(),
                instance_id: Some(inv.instance_id),
                instance_key_b64: None,
                alt_addresses: inv.alt,
                local_name: inv.local_name,
            },
        );
    }
    let a = address::parse(input)?;
    let name = clean_name(name.unwrap_or(""))?;
    let _g = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut teams = list(dir)?;
    if let Some(t) = teams.iter_mut().find(|t| t.origin == a.origin) {
        t.url = a.url;
        if !name.is_empty() {
            t.name = name;
        }
        let out = t.clone();
        save(dir, &teams)?;
        return Ok(out);
    }
    if teams.len() >= MAX_TEAMS {
        return Err(invalid(format!("This computer has joined {MAX_TEAMS} teams; remove one first")));
    }
    let team = Team {
        id: clock::new_id().to_ascii_lowercase(),
        name: if name.is_empty() { address::display_host(&a.origin) } else { name },
        origin: a.origin,
        url: a.url,
        added_at: clock::now(),
        opened_at: None,
        ca_pin: None,
        ca_fingerprint: None,
        instance_id: None,
        instance_key_b64: None,
        alt_addresses: Vec::new(),
        local_name: None,
        reachable: None,
        last_reachable_at: None,
        moved_to: None,
    };
    teams.push(team.clone());
    save(dir, &teams)?;
    Ok(team)
}

/// Adds or updates a pinned LAN team. Matches an existing team by `instance_id`
/// (when known) or `origin`, keeping its partition and pinned CA.
pub fn add_lan(dir: &Path, input: LanTeamInput) -> Result<Team> {
    let a = address::parse(&input.origin)?;
    let url_parsed = address::parse(&input.url)?;
    if url_parsed.origin != a.origin {
        return Err(invalid("The team URL does not match its origin"));
    }
    // Validate the pin format up front.
    let parsed_pin = crate::features::lan::pin::CaPin::from_b64url(&input.ca_pin)?;
    let name = clean_name(input.name.as_deref().unwrap_or(""))?;
    let _g = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut teams = list(dir)?;
    let existing = teams
        .iter_mut()
        .find(|t| (input.instance_id.is_some() && t.instance_id == input.instance_id) || t.origin == a.origin);
    if let Some(t) = existing {
        // Never silently overwrite an existing team's pinned CA (or turn a
        // public HTTPS server entry into a LAN-pinned entry without removing it).
        match &t.ca_pin {
            Some(prev_pin) if prev_pin != &parsed_pin.to_b64url() => {
                return Err(Error::Refused(
                    "This team already has a different pinned certificate. Remove it first if the host rotated its CA."
                        .into(),
                ));
            }
            None => {
                return Err(Error::Refused(
                    "This address is already saved as a public server. Remove it first before joining as a local-network team."
                        .into(),
                ));
            }
            Some(_) => {}
        }
        t.origin = a.origin;
        t.url = url_parsed.url;
        t.ca_pin = Some(parsed_pin.to_b64url());
        t.ca_fingerprint = Some(input.ca_fingerprint);
        if input.instance_id.is_some() {
            t.instance_id = input.instance_id;
        }
        if input.instance_key_b64.is_some() {
            t.instance_key_b64 = input.instance_key_b64;
        }
        if !input.alt_addresses.is_empty() {
            t.alt_addresses = input.alt_addresses;
        }
        if input.local_name.is_some() {
            t.local_name = input.local_name;
        }
        if !name.is_empty() {
            t.name = name;
        }
        let out = t.clone();
        save(dir, &teams)?;
        return Ok(out);
    }
    if teams.len() >= MAX_TEAMS {
        return Err(invalid(format!("This computer has joined {MAX_TEAMS} teams; remove one first")));
    }
    let team = Team {
        id: clock::new_id().to_ascii_lowercase(),
        name: if name.is_empty() { address::display_host(&a.origin) } else { name },
        origin: a.origin,
        url: url_parsed.url,
        added_at: clock::now(),
        opened_at: None,
        ca_pin: Some(parsed_pin.to_b64url()),
        ca_fingerprint: Some(input.ca_fingerprint),
        instance_id: input.instance_id,
        instance_key_b64: input.instance_key_b64,
        alt_addresses: input.alt_addresses,
        local_name: input.local_name,
        reachable: Some(true),
        last_reachable_at: Some(clock::now()),
        moved_to: None,
    };
    teams.push(team.clone());
    save(dir, &teams)?;
    Ok(team)
}

/// Reads a single joined team by id.
pub fn get(dir: &Path, id: &str) -> Result<Team> {
    list(dir)?.into_iter().find(|t| t.id == id).ok_or(Error::NotFound("team"))
}

/// "Reach <team> at a new address…": updates a joined team's origin and URL
/// while keeping its id, session partition, pinned CA, and instance_id.
pub fn update_address(
    dir: &Path,
    id: &str,
    new_origin: &str,
    instance_id: Option<&str>,
    instance_key_b64: Option<&str>,
) -> Result<Team> {
    let a = address::parse(new_origin)?;
    let _g = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut teams = list(dir)?;
    let t = teams.iter_mut().find(|t| t.id == id).ok_or(Error::NotFound("team"))?;
    t.origin = a.origin.clone();
    t.url = format!("{}/", a.origin);
    if let Some(iid) = instance_id
        && t.instance_id.is_none()
    {
        t.instance_id = Some(iid.to_string());
    }
    if let Some(k) = instance_key_b64 {
        t.instance_key_b64 = Some(k.to_string());
    }
    t.reachable = Some(true);
    t.last_reachable_at = Some(clock::now());
    t.moved_to = None;
    let out = t.clone();
    save(dir, &teams)?;
    Ok(out)
}

/// Updates cached reachability (and optional moved-to notice) for one team.
pub fn update_reachability(dir: &Path, id: &str, reachable: bool, moved_to: Option<String>) -> Result<()> {
    let _g = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut teams = list(dir)?;
    if let Some(t) = teams.iter_mut().find(|t| t.id == id) {
        t.reachable = Some(reachable);
        if reachable {
            t.last_reachable_at = Some(clock::now());
        }
        if moved_to.is_some() {
            t.moved_to = moved_to;
        }
        save(dir, &teams)?;
    }
    Ok(())
}

pub fn remove(dir: &Path, id: &str) -> Result<()> {
    let _g = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut teams = list(dir)?;
    let before = teams.len();
    teams.retain(|t| t.id != id);
    if teams.len() == before {
        return Err(Error::NotFound("team"));
    }
    save(dir, &teams)
}

/// The address to open now. An invite link is used once; later opens go
/// to the team's origin.
pub fn open(dir: &Path, id: &str) -> Result<Team> {
    let _g = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut teams = list(dir)?;
    let t = teams.iter_mut().find(|t| t.id == id).ok_or(Error::NotFound("team"))?;
    let out = t.clone();
    t.url = format!("{}/", t.origin);
    t.opened_at = Some(clock::now());
    save(dir, &teams)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_open_and_remove() {
        let d = tempfile::tempdir().unwrap();
        assert!(list(d.path()).unwrap().is_empty());
        let t = add(d.path(), "https://plan.example.com/invite#token=abc", Some("Acme agency")).unwrap();
        assert_eq!(t.origin, "https://plan.example.com");
        assert!(t.partition().starts_with("persist:team-"));
        assert!(t.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        // The same server again keeps one entry.
        let again = add(d.path(), "plan.example.com", None).unwrap();
        assert_eq!(again.id, t.id);
        assert_eq!(again.name, "Acme agency");
        assert_eq!(list(d.path()).unwrap().len(), 1);
        // The invite link is used once.
        let first = open(d.path(), &t.id).unwrap();
        assert_eq!(first.url, "https://plan.example.com/");
        let t2 = add(d.path(), "https://plan.example.com/invite#token=xyz", None).unwrap();
        assert_eq!(open(d.path(), &t2.id).unwrap().url, "https://plan.example.com/invite#token=xyz");
        assert_eq!(open(d.path(), &t2.id).unwrap().url, "https://plan.example.com/");
        remove(d.path(), &t.id).unwrap();
        assert!(list(d.path()).unwrap().is_empty());
        assert!(add(d.path(), "http://plan.example.com", None).is_err());
    }
}
