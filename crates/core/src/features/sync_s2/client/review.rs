//! The data behind "Changes to review" (docs/dev/SYNC.md, 12.9): "Needs
//! your decision" (open holds, one entry per group, from the hold cache) and
//! "Couldn't be applied" (the outbox's failed rows on this device).

use serde::Serialize;

use super::engine::TeamCopy;
use super::outbox::Failed;
use crate::error::Result;
use crate::features::sync_s2::protocol::Hold;

#[derive(Clone, Debug, Serialize)]
pub struct Review {
    pub team: String,
    /// Resolving needs a connection; offline the buttons are disabled.
    pub reachable: bool,
    pub needs_decision: Vec<Hold>,
    pub couldnt_apply: Vec<Failed>,
    /// Commands still waiting to send.
    pub pending: i64,
    /// The header badge: held plus failed.
    pub badge: i64,
}

pub fn changes_to_review(team: &TeamCopy) -> Result<Review> {
    let mut needs_decision: Vec<Hold> = Vec::new();
    for h in team.outbox.cached_holds()? {
        if h.resolved_at.is_none() && !needs_decision.iter().any(|x| x.group_id == h.group_id) {
            needs_decision.push(h);
        }
    }
    let couldnt_apply = team.outbox.failed(false)?;
    let (pending, _, _) = team.counts()?;
    Ok(Review {
        team: team.team.clone(),
        reachable: team.reachable(),
        badge: (needs_decision.len() + couldnt_apply.len()) as i64,
        needs_decision,
        couldnt_apply,
        pending,
    })
}
