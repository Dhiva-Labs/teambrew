//! Every wire shape of S2's push, preview and holds (docs/dev/SYNC.md,
//! sections 6.11 to 6.13 and 12.1), shared by the authority and the device.
//! At integration these join S1's `protocol.rs`; `PROTOCOL` then becomes 2
//! there (6.4).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// The sync protocol S2 speaks: 1 plus push, preview, holds and the
/// `client_at` event field (6.4).
pub const PROTOCOL: u32 = 2;

/// At most this many commands in one push (6.11).
pub const MAX_PUSH: usize = 100;

/// Planning fields a command from a copy guards with its base (D21).
pub const GUARDED_TASK_FIELDS: &[&str] =
    &["planned_start", "planned_end", "deadline", "assignee_id", "status", "project_id", "parent_id", "deleted_at"];
pub const GUARDED_DEPENDENCY_FIELDS: &[&str] = &["lag_days", "deleted_at"];

/// Fields where the last write wins, by arrival (D21); an overwritten
/// person gets a notice (12.7, rule 8).
pub const TEXT_FIELDS: &[&str] = &["title", "description", "priority", "estimate_hours", "progress", "sort_key"];

/// The command catalogue (12.1): each name with the versions the authority
/// accepts (the current one and the one before it, 6.4).
pub const COMMANDS: &[(&str, u32, u32)] = &[
    ("create_task", 1, 1),
    ("update_task", 1, 1),
    ("move_task", 1, 1),
    ("move_tasks", 1, 1),
    ("shift_project", 1, 1),
    ("assign_task", 1, 1),
    ("set_status", 1, 1),
    ("add_dependency", 1, 1),
    ("update_dependency", 1, 1),
    ("remove_dependency", 1, 1),
    ("add_comment", 1, 1),
    ("delete_task", 1, 1),
    ("restore_task", 1, 1),
    ("take_baseline", 1, 1),
    ("revert_event", 1, 1),
    ("revert_batch", 1, 1),
    ("undo", 1, 1),
];

/// The current version of `cmd`, or None when this build doesn't know it.
pub fn current_version(cmd: &str) -> Option<u32> {
    COMMANDS.iter().find(|c| c.0 == cmd).map(|c| c.2)
}

pub fn accepts(cmd: &str, cmd_v: u32) -> bool {
    COMMANDS.iter().any(|c| c.0 == cmd && (c.1..=c.2).contains(&cmd_v))
}

/// Commands that move many tasks at once: atomic holds (D21) and a
/// preview before they are sent online (7, rule 5).
pub fn is_bulk(cmd: &str) -> bool {
    matches!(cmd, "move_tasks" | "shift_project" | "revert_batch")
}

/// One command as a device sends it: what to run, and what it saw.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub cmd: String,
    pub cmd_v: u32,
    pub args: Value,
    /// `"<entity>:<id>"` to the values it saw for the guarded fields it touches.
    #[serde(default)]
    pub base: BTreeMap<String, Map<String, Value>>,
    /// The same keys, to the confirmed copy's row_seq; 0 for something made offline.
    #[serde(default)]
    pub seen_row_seq: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_at: Option<String>,
    /// How many tasks the preview the person saw moved, for "This now moves
    /// 7 tasks, not 4" (an addition to 6.11's shape; optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_count: Option<usize>,
}

impl Command {
    pub fn new(cmd: &str, args: Value) -> Command {
        Command { cmd: cmd.into(), cmd_v: current_version(cmd).unwrap_or(1), args, ..Default::default() }
    }
}

/// `POST /api/sync/v1/push`
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PushRequest {
    pub client_id: String,
    pub commands: Vec<PushCommand>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PushCommand {
    pub device_seq: i64,
    pub client_op_id: String,
    /// "Given up after retries": record it as processed (12.5).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub abandon: bool,
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Command>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Applied,
    Held,
    Rejected,
    Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRef {
    pub seq: i64,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PushResult {
    pub device_seq: i64,
    pub client_op_id: String,
    pub status: Status,
    #[serde(default)]
    pub replayed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<EventRef>,
    /// Ids of tasks this command created, to their numbers: `{"0193…": 57}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_s: Option<u64>,
}

impl PushResult {
    pub fn new(device_seq: i64, client_op_id: &str, status: Status) -> PushResult {
        PushResult {
            device_seq,
            client_op_id: client_op_id.into(),
            status,
            replayed: false,
            events: Vec::new(),
            keys: BTreeMap::new(),
            hold: None,
            reason: None,
            retry_after_s: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Head {
    pub seq: i64,
    pub event_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PushResponse {
    pub last_device_seq: i64,
    pub results: Vec<PushResult>,
    pub head: Head,
}

/// One task a command moves, with its planned dates before and after.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Move {
    pub task_id: String,
    #[serde(default)]
    pub key: Option<String>,
    pub planned_start: [Option<String>; 2],
    pub planned_end: [Option<String>; 2],
}

/// `POST /api/sync/v1/preview` answers this; a working copy computes the
/// same shape offline, labelled "estimate" (6.12).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preview {
    pub preview_hash: String,
    pub moves: Vec<Move>,
    pub count: usize,
}

impl Preview {
    pub fn of(mut moves: Vec<Move>) -> Preview {
        moves.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        Preview { preview_hash: preview_hash(&moves), count: moves.len(), moves }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewRequest {
    pub cmd: String,
    pub cmd_v: u32,
    pub args: Value,
}

/// `sha256_hex(canonical JSON of [{task_id, planned_start, planned_end}]
/// sorted by task_id)`, over the new dates of every task the command moves,
/// its own targets included (12.1). Both sides call this.
pub fn preview_hash(moves: &[Move]) -> String {
    let mut rows: Vec<(&str, &Option<String>, &Option<String>)> =
        moves.iter().map(|m| (m.task_id.as_str(), &m.planned_start[1], &m.planned_end[1])).collect();
    rows.sort_by(|a, b| a.0.cmp(b.0));
    // serde_json writes object keys in the order given here, with no spaces.
    let canon: Vec<Value> =
        rows.into_iter().map(|(id, s, e)| json!({"task_id": id, "planned_start": s, "planned_end": e})).collect();
    let text = serde_json::to_string(&canon).unwrap_or_default();
    hex(&Sha256::digest(text.as_bytes()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldKind {
    Field,
    PushChanged,
    DeletedTarget,
}

impl HoldKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HoldKind::Field => "field",
            HoldKind::PushChanged => "push_changed",
            HoldKind::DeletedTarget => "deleted_target",
        }
    }

    pub fn parse(s: &str) -> Option<HoldKind> {
        match s {
            "field" => Some(HoldKind::Field),
            "push_changed" => Some(HoldKind::PushChanged),
            "deleted_target" => Some(HoldKind::DeletedTarget),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    pub id: String,
    pub name: String,
}

/// One conflicting field of a held change: what the device saw, what it
/// wanted, and what the authority has, with who changed it when.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoldItem {
    pub entity: String,
    pub key: Option<String>,
    pub field: String,
    pub base: Value,
    pub mine: Value,
    pub theirs: Value,
    pub by: Option<Who>,
    pub at: Option<String>,
    pub event_id: Option<String>,
}

/// The hold object of `GET /holds` and of a `held` push result (6.13).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hold {
    pub id: String,
    pub group_id: String,
    pub kind: HoldKind,
    pub created_at: String,
    pub device: Who,
    pub cmd: String,
    pub client_at: Option<String>,
    pub project_id: Option<String>,
    pub reason: String,
    pub items: Vec<HoldItem>,
    pub preview: Option<Preview>,
    pub actions: Vec<String>,
    pub resolved_at: Option<String>,
    pub resolution: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    ApplyMine,
    KeepTheirs,
    Discard,
    RestoreAndApply,
    ApplyAll,
    ApplyWithoutConflicts,
}

impl Resolution {
    pub fn as_str(self) -> &'static str {
        match self {
            Resolution::ApplyMine => "apply_mine",
            Resolution::KeepTheirs => "keep_theirs",
            Resolution::Discard => "discard",
            Resolution::RestoreAndApply => "restore_and_apply",
            Resolution::ApplyAll => "apply_all",
            Resolution::ApplyWithoutConflicts => "apply_without_conflicts",
        }
    }
}

/// The buttons a hold offers, by kind (6.13, 12.7).
pub fn actions(kind: HoldKind, bulk: bool) -> Vec<String> {
    let a: &[&str] = match (kind, bulk) {
        (HoldKind::DeletedTarget, _) => &["restore_and_apply", "discard"],
        (HoldKind::Field, true) => &["apply_all", "apply_without_conflicts", "discard"],
        (HoldKind::PushChanged, true) => &["apply_all", "discard"],
        (_, false) => &["apply_mine", "keep_theirs", "open_task"],
    };
    a.iter().map(|s| s.to_string()).collect()
}

/// `POST /api/sync/v1/holds/{id}/resolve`
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResolveRequest {
    pub resolution: Resolution,
    /// The preview hash, needed only after `needs_confirmation`.
    #[serde(default)]
    pub confirm: Option<String>,
}

/// A resolved hold, with the events and keys of what its resolution ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResolveResponse {
    pub hold: Hold,
    #[serde(default)]
    pub events: Vec<EventRef>,
    #[serde(default)]
    pub keys: BTreeMap<String, i64>,
}

/// An entity key in `base`: `task:<id>`, `dependency:<id>` or
/// `dependency_pair:<predecessor>:<successor>`.
pub fn entity(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

pub fn split_entity(e: &str) -> Option<(&str, &str)> {
    e.split_once(':')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_hash_ignores_order_and_old_values() {
        let a = Move {
            task_id: "b".into(),
            key: None,
            planned_start: [Some("2027-01-01".into()), Some("2027-01-05".into())],
            planned_end: [None, Some("2027-01-08".into())],
        };
        let b = Move {
            task_id: "a".into(),
            key: Some("WEB-1".into()),
            planned_start: [None, Some("2027-02-01".into())],
            planned_end: [None, None],
        };
        let mut a2 = a.clone();
        a2.planned_start[0] = None;
        assert_eq!(preview_hash(&[a.clone(), b.clone()]), preview_hash(&[b.clone(), a2]));
        let mut c = a.clone();
        c.planned_end[1] = Some("2027-01-09".into());
        assert_ne!(preview_hash(&[a, b.clone()]), preview_hash(&[c, b]));
    }

    #[test]
    fn push_command_round_trips_with_abandon() {
        let c = PushCommand { device_seq: 5, client_op_id: "x".into(), abandon: true, command: None };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v, json!({"device_seq": 5, "client_op_id": "x", "abandon": true}));
        assert_eq!(serde_json::from_value::<PushCommand>(v).unwrap(), c);
        let full = json!({
            "device_seq": 4, "client_op_id": "y", "cmd": "update_task", "cmd_v": 1,
            "args": {"id": "t", "patch": {"planned_start": "2027-01-12"}},
            "base": {"task:t": {"planned_start": "2027-01-05", "deleted_at": null}},
            "seen_row_seq": {"task:t": 8120}, "preview_hash": "9f", "client_at": "2026-12-18T09:14:03.511Z"
        });
        let p: PushCommand = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(p.command.as_ref().unwrap().cmd, "update_task");
        assert_eq!(serde_json::to_value(&p).unwrap(), full);
    }
}
