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

/// Adds a team by address or invite link. The same server added again
/// keeps its entry, and takes the new link for its next open.
pub fn add(dir: &Path, input: &str, name: Option<&str>) -> Result<Team> {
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
    };
    teams.push(team.clone());
    save(dir, &teams)?;
    Ok(team)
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
