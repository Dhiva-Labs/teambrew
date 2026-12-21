//! This computer's side of offline edits (docs/dev/SYNC.md, sections 12.2
//! to 12.10):
//!
//! ```text
//! <data>/
//!   replicas/<instance_id>.db           S1's confirmed copy (read here, never written)
//!   replicas/<instance_id>.working.db   the working copy, only while commands are pending offline
//!   outbox/<instance_id>.db             pending, held and failed commands; synchronous = FULL
//! ```
//!
//! - [`engine::TeamCopy`]: one team's editable copy: submit (online or
//!   offline), push the outbox, recover, reset, undo, and what the panel
//!   and `teambrew mcp --team` read.
//! - [`outbox`], [`working`]: the two files and the write order.
//! - [`commands`]: the UI's writes as named commands, with their base.
//! - [`transport`]: how S2's calls reach the authority.
//! - [`undo`], [`pending`], [`review`], [`mcp`]: Ctrl+Z, "Export pending
//!   changes", "Changes to review" and `include_pending`.
//! - [`view`]: the copy view's S2 routes and its write intercept.
//! - [`fault`]: test-only kill points.

pub mod commands;
pub mod engine;
pub mod fault;
pub mod mcp;
pub mod outbox;
pub mod pending;
pub mod review;
pub mod transport;
pub mod undo;
pub mod view;
pub mod working;

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub use engine::{Submitted, TeamCopy};
pub use transport::CallError;

/// The files of one team's copy. The same shape as S1's `client::Paths`.
#[derive(Clone, Debug)]
pub struct Paths {
    pub dir: PathBuf,
    pub instance_id: String,
}

impl Paths {
    /// Checks the instance id's shape, so it can never escape the folders.
    pub fn new(dir: &Path, instance_id: &str) -> Result<Paths> {
        let ok = !instance_id.is_empty()
            && instance_id.len() <= 64
            && instance_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !ok {
            return Err(Error::Invalid("an instance id is letters, digits and dashes".into()));
        }
        Ok(Paths { dir: dir.to_path_buf(), instance_id: instance_id.to_string() })
    }

    /// S1's confirmed copy.
    pub fn replica(&self) -> PathBuf {
        self.dir.join("replicas").join(format!("{}.db", self.instance_id))
    }

    pub fn working(&self) -> PathBuf {
        self.dir.join("replicas").join(format!("{}.working.db", self.instance_id))
    }

    pub fn working_building(&self) -> PathBuf {
        self.dir.join("replicas").join(format!("{}.working.db.building", self.instance_id))
    }

    pub fn outbox(&self) -> PathBuf {
        self.dir.join("outbox").join(format!("{}.db", self.instance_id))
    }
}

/// S1's confirmed copy, as S2 needs it (hook for the integration wave:
/// S1's `client::engine` pull, run until `more` is false).
pub trait ConfirmedCopy: Send + Sync {
    /// Brings `replicas/<instance_id>.db` up to the authority. Ok(true) when
    /// anything changed.
    fn pull(&self) -> std::result::Result<bool, CallError>;
}
