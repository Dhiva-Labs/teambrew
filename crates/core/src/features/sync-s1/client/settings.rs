//! `sync/<instance_id>.json`: this computer's settings for one team's copy
//! (SYNC.md, 7.2). Written atomically. A few fields beyond the spec's list
//! (`team_name`, `kept_on`, `message`, `why_not`, `pending_reset`, `lost`)
//! carry what the Settings panel and the bridge show.

use serde::{Deserialize, Serialize};

use super::Paths;
use super::keyring::TokenStorage;
use crate::error::Result;
use crate::features::sync_s1::protocol::{Epoch, Level, NoCopy, ResetWhy};

/// What the person picked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    #[default]
    Off,
    ReadOnly,
    ReadEdit,
}

impl Choice {
    pub fn level(self) -> Option<Level> {
        match self {
            Choice::Off => None,
            Choice::ReadOnly => Some(Level::ReadOnly),
            Choice::ReadEdit => Some(Level::ReadEdit),
        }
    }
}

/// Where the copy stands (SYNC.md, 7.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyState {
    #[default]
    Off,
    SigningIn,
    Building,
    Ready,
    SigninNeeded,
    UpdateNeeded,
    Locked,
    RebuildOffline,
    /// The worker stopped: a lower epoch, two claims, or another workspace at
    /// this address. `message` says which.
    Stopped,
}

/// The bridge's last successful token check (SYNC.md, 11).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeCheck {
    pub token_sha256: String,
    pub user_id: String,
    pub checked_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    /// Relative to the data folder.
    pub file: String,
    pub epoch: Epoch,
    pub archived_at: String,
    pub why: ResetWhy,
    /// Not yet compared with the copy that replaced it ("Export what the
    /// server lost", SYNC.md 9.3). Set when the archive is made and cleared
    /// once the new copy is in and compared, so a reset cut short between
    /// the two still offers the export after the next rebuild.
    #[serde(default)]
    pub compare_pending: bool,
}

/// What a reset found missing on the authority (SYNC.md, 9.3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LostSummary {
    pub archive: String,
    pub events: usize,
    pub rows: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopySettings {
    pub instance_id: String,
    #[serde(default)]
    pub team_id: String,
    #[serde(default)]
    pub team_name: String,
    /// The authority's host name or address, for "kept on `<name>`".
    #[serde(default)]
    pub kept_on: String,
    #[serde(default)]
    pub choice: Choice,
    #[serde(default)]
    pub level: Option<Level>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub token_storage: TokenStorage,
    #[serde(default)]
    pub max_epoch: Option<Epoch>,
    #[serde(default)]
    pub last_contact_at: Option<String>,
    #[serde(default)]
    pub state: CopyState,
    /// Whether the last contact reached the authority (None: never tried).
    #[serde(default)]
    pub reachable: Option<bool>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub why_not: Option<NoCopy>,
    #[serde(default)]
    pub pending_reset: Option<ResetWhy>,
    #[serde(default)]
    pub bridge: Option<BridgeCheck>,
    #[serde(default)]
    pub archives: Vec<ArchiveEntry>,
    #[serde(default)]
    pub lost: Option<LostSummary>,
}

impl CopySettings {
    pub fn load(paths: &Paths) -> Result<Option<CopySettings>> {
        match std::fs::read(paths.settings()) {
            Ok(b) => Ok(Some(serde_json::from_slice(&b)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        paths.ensure_dirs()?;
        super::write_atomic(&paths.settings(), &serde_json::to_vec_pretty(self)?)
    }
}
