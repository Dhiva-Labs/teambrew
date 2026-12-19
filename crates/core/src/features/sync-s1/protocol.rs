//! Every wire shape of the sync protocol, shared by the authority and the
//! device (SYNC.md, section 6). A protocol number fixes the feed's tables and
//! columns, the event fields and every body here; changing any of them bumps
//! [`PROTOCOL`].

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The sync protocol this build speaks (S1 ships 1; S2 ships 2, adding push,
/// preview, holds and the `client_at` event field). Kept apart from the app
/// and schema versions (plan, 9.5).
pub const PROTOCOL: u32 = 2;

/// The header every sync call carries.
pub const PROTOCOL_HEADER: &str = "crewline-sync-protocol";

/// A range of protocol numbers, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolRange {
    pub min: u32,
    pub max: u32,
}

impl ProtocolRange {
    /// What an authority of this build serves: N and N-1 (plan, 9.5). There
    /// was never a protocol 0, so S1 serves exactly 1.
    pub const fn served() -> ProtocolRange {
        ProtocolRange { min: if PROTOCOL > 1 { PROTOCOL - 1 } else { 1 }, max: PROTOCOL }
    }

    /// What a device of this build speaks.
    pub const fn device() -> ProtocolRange {
        ProtocolRange::served()
    }

    pub fn contains(&self, p: u32) -> bool {
        (self.min..=self.max).contains(&p)
    }
}

/// Who has to update when a device and an authority share no protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outdated {
    /// "Update this app".
    Device,
    /// "Ask `<owner>` to update Crewline on `<host>`".
    Authority,
}

/// The highest protocol both sides speak, or who must update (SYNC.md, 6.4).
pub fn negotiate(device: ProtocolRange, authority: ProtocolRange) -> Result<u32, Outdated> {
    let hi = device.max.min(authority.max);
    let lo = device.min.max(authority.min);
    if hi >= lo {
        Ok(hi)
    } else if device.max < authority.min {
        Err(Outdated::Device)
    } else {
        Err(Outdated::Authority)
    }
}

/// An epoch (D17): compared by counter first; an equal counter with another
/// nonce is a different history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Epoch {
    pub counter: i64,
    pub nonce: String,
}

impl fmt::Display for Epoch {
    /// `<counter>.<nonce>`, as the SSE id writes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.counter, self.nonce)
    }
}

/// How a newly seen epoch compares with the highest one a device has seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpochOrder {
    Same,
    Higher,
    /// "This address is answering with an older copy of `<team>`."
    Lower,
    /// "Two computers claim `<team>`; the owner picks one."
    Fork,
}

impl Epoch {
    pub fn compare(&self, highest_seen: &Epoch) -> EpochOrder {
        use std::cmp::Ordering::*;
        match self.counter.cmp(&highest_seen.counter) {
            Greater => EpochOrder::Higher,
            Less => EpochOrder::Lower,
            Equal if self.nonce == highest_seen.nonce => EpochOrder::Same,
            Equal => EpochOrder::Fork,
        }
    }
}

/// How far a copy has read the authority's log. `event_id` is the id of the
/// event at `seq` in the whole log, even one the device may not read; null
/// only when `seq` is 0.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub instance_id: String,
    pub epoch: Epoch,
    pub seq: i64,
    pub event_id: Option<String>,
}

/// A point in the log: a seq and the id of the event there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct At {
    pub seq: i64,
    pub event_id: Option<String>,
}

/// What a person may keep: the authority's answer, capped by their choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    ReadOnly,
    ReadEdit,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::ReadOnly => "read_only",
            Level::ReadEdit => "read_edit",
        }
    }

    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "read_only" => Some(Level::ReadOnly),
            "read_edit" => Some(Level::ReadEdit),
            _ => None,
        }
    }
}

/// Why a person may not keep a copy (SYNC.md, 5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoCopy {
    Guest,
    Disabled,
    NoSignIn,
    Policy,
}

impl NoCopy {
    pub fn as_str(self) -> &'static str {
        match self {
            NoCopy::Guest => "guest",
            NoCopy::Disabled => "disabled",
            NoCopy::NoSignIn => "no_sign_in",
            NoCopy::Policy => "policy",
        }
    }

    /// The sentence a greyed-out switch shows.
    pub fn sentence(self, team: &str) -> String {
        match self {
            NoCopy::Guest => "Guests can't keep offline copies.".into(),
            NoCopy::Disabled => format!("Your account on {team} is disabled."),
            NoCopy::NoSignIn => format!("You don't sign in to {team}, so this computer can't keep a copy."),
            NoCopy::Policy => format!("Offline copies are turned off for {team}."),
        }
    }
}

// ---------------------------------------------------------------- hello

/// What sync adds to L1's signed hello (SYNC.md, 1.1). L1 registers
/// `POST /api/sync/v1/hello`, signs it and verifies it on the device; the
/// copy engine reads these fields from a verified hello.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub instance_id: String,
    pub epoch: Epoch,
    #[serde(default)]
    pub public_url: Option<String>,
    #[serde(default)]
    pub moved_to: Option<String>,
    pub app_version: String,
    pub sync_protocols: ProtocolRange,
}

// ---------------------------------------------------------------- device sign-in

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignInRequest {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub code: Option<String>,
    /// Sent only when this device already has a row on this authority.
    #[serde(default)]
    pub device_id: Option<String>,
    pub name: String,
    pub app_version: String,
    pub offline_level: Level,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignInResponse {
    pub device_id: String,
    pub token: String,
    pub user: Person,
    pub level: Level,
    pub instance_id: String,
    pub epoch: Epoch,
    pub access_version: i64,
    pub expires_after_idle_days: i64,
}

// ---------------------------------------------------------------- snapshot

/// One line of a snapshot (`application/x-ndjson`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SnapshotLine {
    Header(SnapshotHeader),
    Row { table: String, row: Map<String, Value> },
    Event { event: Map<String, Value> },
    End { rows: u64, events: u64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotHeader {
    pub protocol: u32,
    pub instance_id: String,
    pub workspace_id: String,
    pub epoch: Epoch,
    pub user_id: String,
    pub access_version: i64,
    pub level: Level,
    pub head_seq: i64,
    pub head_event_id: Option<String>,
    /// The authority's time when the snapshot's read transaction began.
    pub at: String,
    /// The columns of each table, for this protocol.
    pub tables: BTreeMap<String, Vec<String>>,
}

// ---------------------------------------------------------------- pull

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PullRequest {
    pub cursor: Cursor,
    /// Equals the cursor on the first page; later, the previous page's end.
    pub after: At,
    pub access_version: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetWhy {
    /// Another instance answers at this address.
    Instance,
    /// A restore raised the epoch.
    Epoch,
    /// The cursor is past the end of the log (rolled back).
    PastHead,
    /// The event at the cursor has another id (rolled back).
    EventMismatch,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PullResponse {
    Rows(Page),
    Reset { why: ResetWhy, epoch: Epoch, head_seq: i64 },
    Rebuild { access_version: i64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub from_seq: i64,
    pub to_seq: i64,
    pub to_event_id: Option<String>,
    pub head_seq: i64,
    pub more: bool,
    pub level: Level,
    pub access_version: i64,
    pub rows: BTreeMap<String, Vec<Map<String, Value>>>,
    pub events: Vec<Map<String, Value>>,
    /// Protocol 2: the person's open holds changed since `after`.
    #[serde(default)]
    pub holds_changed: bool,
}

// ---------------------------------------------------------------- poke

/// The data of a poke stream's `head` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PokeHead {
    pub epoch: Epoch,
    pub seq: i64,
    pub event_id: Option<String>,
}

// ---------------------------------------------------------------- devices

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub user: DeviceUser,
    pub name: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub app_version: String,
    pub sync_protocol: i64,
    pub offline_level: String,
    pub revoked_at: Option<String>,
    pub revoked_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceUser {
    pub id: String,
    pub name: String,
}

// ---------------------------------------------------------------- errors

/// A failed sync call's body: the core's `{"error": msg}` plus a machine
/// code and, for some codes, extra fields (SYNC.md, 6.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
    pub code: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiation_picks_the_highest_shared_protocol() {
        let r = |min, max| ProtocolRange { min, max };
        assert_eq!(negotiate(r(1, 1), r(1, 2)), Ok(1));
        assert_eq!(negotiate(r(1, 2), r(1, 2)), Ok(2));
        assert_eq!(negotiate(r(2, 3), r(1, 2)), Ok(2));
        assert_eq!(negotiate(r(1, 1), r(2, 3)), Err(Outdated::Device));
        assert_eq!(negotiate(r(3, 3), r(1, 2)), Err(Outdated::Authority));
        assert_eq!(ProtocolRange::served(), r(1, 2));
    }

    #[test]
    fn epochs_compare_by_counter_then_nonce() {
        let e = |c, n: &str| Epoch { counter: c, nonce: n.into() };
        assert_eq!(e(3, "a").compare(&e(2, "z")), EpochOrder::Higher);
        assert_eq!(e(1, "a").compare(&e(2, "a")), EpochOrder::Lower);
        assert_eq!(e(2, "a").compare(&e(2, "a")), EpochOrder::Same);
        assert_eq!(e(2, "b").compare(&e(2, "a")), EpochOrder::Fork);
        assert_eq!(e(3, "b5c1").to_string(), "3.b5c1");
    }

    #[test]
    fn spec_examples_parse() {
        let page: PullResponse = serde_json::from_str(
            r#"{"kind": "rows", "from_seq": 1234, "to_seq": 6233, "to_event_id": "x", "head_seq": 9000,
                "more": true, "level": "read_edit", "access_version": 7,
                "rows": {"task": [{"id": "t", "row_seq": 1301}], "comment": []},
                "events": [{"seq": 1235, "id": "e"}], "holds_changed": false}"#,
        )
        .unwrap();
        assert!(matches!(page, PullResponse::Rows(ref p) if p.more && p.rows["task"].len() == 1));
        let reset: PullResponse = serde_json::from_str(
            r#"{"kind": "reset", "why": "epoch", "epoch": {"counter": 4, "nonce": "n"}, "head_seq": 8800}"#,
        )
        .unwrap();
        assert!(matches!(reset, PullResponse::Reset { why: ResetWhy::Epoch, .. }));
        let line: SnapshotLine = serde_json::from_str(r#"{"type": "end", "rows": 12345, "events": 67890}"#).unwrap();
        assert_eq!(line, SnapshotLine::End { rows: 12345, events: 67890 });
        let err: ErrorBody =
            serde_json::from_str(r#"{"error": "No.", "code": "copy_not_allowed", "reason": "guest"}"#).unwrap();
        assert_eq!(err.extra["reason"], "guest");
    }
}
