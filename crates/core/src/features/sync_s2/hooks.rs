//! What S2 needs from other slices, as small traits, so the integration
//! wave joins them with thin adapters (docs/dev/SYNC.md, 12.1 and 15.10).
//!
//! | Hook | Joined at integration to |
//! |---|---|
//! | [`DeviceIdentity`] | S1's `authority::device::check` (the `DeviceCaller` extractor) |
//! | [`Schedule`] | `schedule::service::{set_dates, move_tasks, shift, add_dependency, update_dependency, remove_dependency, take_baseline}` |
//! | [`Team`] | `team::service::comments::add`, `team::revert`, `team::notify` |
//!
//! [`Hooks::default`] uses the stand-ins in `service::fallback` for the
//! schedule and team writes this branch has no slice for, and the real
//! `features::team::revert` contract.

use std::sync::Arc;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::Result;
use crate::features::team::RevertOutcome;
use crate::service::W;

/// The device a push or a hold call comes from: what S1's
/// `device::check` answers for a device token that passed every check
/// (6.1: shape, row, revoked, epoch, expiry, copy level).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub user_id: String,
    pub name: String,
    /// `read_only` or `read_edit`: what the authority allows now.
    pub level: String,
}

/// Who an authority request comes from (hook: S1's extractors in
/// `authority/auth.rs`, and the server slice's session lookup).
pub trait CallerAuth: Send + Sync {
    /// A device token that passed S1's `device::check` (6.1).
    fn device(
        &self,
        app: &crate::api::App,
        headers: &axum::http::HeaderMap,
    ) -> std::result::Result<DeviceIdentity, super::error::SyncError>;
    /// A device token or a session: the person's user id.
    fn person(
        &self,
        app: &crate::api::App,
        headers: &axum::http::HeaderMap,
    ) -> std::result::Result<String, super::error::SyncError>;
}

/// Which of a project's tasks a shift moves (schedule's `ShiftInput`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShiftArgs {
    pub project_id: String,
    /// Working days; negative moves earlier.
    pub days: i64,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub assignee_id: Option<String>,
    #[serde(default)]
    pub label_id: Option<String>,
    #[serde(default)]
    pub include_done: bool,
}

/// The schedule slice's writes that commands from a copy run. Each runs
/// inside the caller's command, with its pushes in the same batch.
pub trait Schedule: Send + Sync {
    /// New planned dates for one task, and the pushes that follow.
    fn set_dates(&self, w: &mut W<'_>, task_id: &str, patch: &Map<String, Value>) -> Result<()>;
    /// Moves tasks by `days` working days, with the pushes that follow.
    fn move_tasks(&self, w: &mut W<'_>, ids: &[String], days: i64) -> Result<()>;
    /// The tasks a shift selects, read on `c` (for the base a device sends).
    fn shift_selection(&self, c: &Connection, input: &ShiftArgs) -> Result<Vec<String>>;
    fn shift(&self, w: &mut W<'_>, input: &ShiftArgs) -> Result<()>;
    /// Links two tasks finish-to-start under the id the device chose.
    /// Refuses a loop.
    fn add_dependency(&self, w: &mut W<'_>, id: &str, predecessor: &str, successor: &str, lag: i64) -> Result<()>;
    fn update_dependency(&self, w: &mut W<'_>, id: &str, lag: i64) -> Result<()>;
    fn remove_dependency(&self, w: &mut W<'_>, id: &str) -> Result<()>;
    fn take_baseline(&self, w: &mut W<'_>, id: &str, project_id: &str, name: &str) -> Result<()>;
}

/// The team slice's parts that commands from a copy use.
pub trait Team: Send + Sync {
    /// Adds a comment under the id the device chose.
    fn add_comment(&self, w: &mut W<'_>, id: &str, task_id: &str, body: &str) -> Result<()>;
    /// `team::revert(w, event_id, batch, confirm = false)`.
    fn revert(&self, w: &mut W<'_>, event_id: &str, batch: bool) -> Result<RevertOutcome>;
    /// An in-app notice: kind `overwritten` when a command from a copy
    /// overwrote someone's text field (12.7, rule 8).
    fn notify(&self, w: &mut W<'_>, user_id: &str, kind: &str, task_id: &str, event_seq: i64) -> Result<()>;
}

#[derive(Clone)]
pub struct Hooks {
    pub schedule: Arc<dyn Schedule>,
    pub team: Arc<dyn Team>,
}

impl Default for Hooks {
    fn default() -> Hooks {
        Hooks {
            schedule: Arc::new(super::service::fallback::FallbackSchedule),
            team: Arc::new(super::service::fallback::FallbackTeam),
        }
    }
}
