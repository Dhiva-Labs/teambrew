//! How a device reaches its authority for S2's calls (docs/dev/SYNC.md,
//! 6.11 to 6.13).
//!
//! Hook for the integration wave: an adapter over S1's
//! `client::transport::Transport` (`send` with the device token and
//! `Crewline-Sync-Protocol: 2`, L1's pinned client underneath) implements
//! [`PushTransport`] by posting each body to its `/api/sync/v1/` path and
//! reading a 6.2 error body into [`CallError::Sync`]. [`InProcess`] calls
//! the authority directly, for tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::features::sync_s2::authority::Authority;
use crate::features::sync_s2::error::SyncError;
use crate::features::sync_s2::hooks::DeviceIdentity;
use crate::features::sync_s2::protocol::{
    Hold, Preview, PreviewRequest, PushRequest, PushResponse, ResolveRequest, ResolveResponse,
};

#[derive(Clone, Debug, PartialEq)]
pub enum CallError {
    /// No connection, a timeout, or no answer: the team counts as unreachable.
    Unreachable(String),
    /// The authority answered with a 6.2 error body.
    Sync(SyncError),
}

pub trait PushTransport: Send + Sync {
    fn push(&self, req: &PushRequest) -> Result<PushResponse, CallError>;
    fn preview(&self, req: &PreviewRequest) -> Result<Preview, CallError>;
    fn holds(&self, open_only: bool) -> Result<Vec<Hold>, CallError>;
    fn resolve(&self, id: &str, req: &ResolveRequest) -> Result<ResolveResponse, CallError>;
}

/// The authority in this process, as one device sees it.
pub struct InProcess {
    pub authority: Arc<Authority>,
    pub device: DeviceIdentity,
    offline: AtomicBool,
    /// Drop the answers of the next N pushes after they ran.
    lose_answers: AtomicUsize,
    pushes: AtomicUsize,
}

impl InProcess {
    pub fn new(authority: Arc<Authority>, device: DeviceIdentity) -> InProcess {
        InProcess {
            authority,
            device,
            offline: AtomicBool::new(false),
            lose_answers: AtomicUsize::new(0),
            pushes: AtomicUsize::new(0),
        }
    }

    /// Every call fails to connect while this is on (the host sleeps, or
    /// this computer is offline).
    pub fn set_offline(&self, yes: bool) {
        self.offline.store(yes, Ordering::SeqCst);
    }

    /// The next push runs on the authority, but its answer never arrives.
    pub fn lose_next_answer(&self) {
        self.lose_answers.fetch_add(1, Ordering::SeqCst);
    }

    /// How many pushes reached the authority.
    pub fn pushes(&self) -> usize {
        self.pushes.load(Ordering::SeqCst)
    }

    fn reach(&self) -> Result<(), CallError> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(CallError::Unreachable("connection refused".into()));
        }
        Ok(())
    }
}

impl PushTransport for InProcess {
    fn push(&self, req: &PushRequest) -> Result<PushResponse, CallError> {
        self.reach()?;
        self.pushes.fetch_add(1, Ordering::SeqCst);
        let out = self.authority.push(&self.device, req).map_err(CallError::Sync);
        if self.lose_answers.load(Ordering::SeqCst) > 0 {
            self.lose_answers.fetch_sub(1, Ordering::SeqCst);
            return Err(CallError::Unreachable("the answer was lost".into()));
        }
        out
    }

    fn preview(&self, req: &PreviewRequest) -> Result<Preview, CallError> {
        self.reach()?;
        self.authority.preview(&self.device.user_id, &req.cmd, req.cmd_v, &req.args).map_err(CallError::Sync)
    }

    fn holds(&self, open_only: bool) -> Result<Vec<Hold>, CallError> {
        self.reach()?;
        self.authority.holds(&self.device.user_id, open_only).map_err(CallError::Sync)
    }

    fn resolve(&self, id: &str, req: &ResolveRequest) -> Result<ResolveResponse, CallError> {
        self.reach()?;
        self.authority.resolve(&self.device.user_id, id, req).map_err(CallError::Sync)
    }
}
