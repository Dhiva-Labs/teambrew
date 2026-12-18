//! Ctrl+Z in a copy (D22; docs/dev/SYNC.md, 12.10): the newest batch made
//! in this window, undone by one `undo` command whose steps are the
//! inverse of its events and whose base is the values that batch set, text
//! included. So it is held if anyone changed those values since.

use std::collections::{BTreeMap, VecDeque};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};

use crate::error::Result;
use crate::features::sync_s2::protocol::{EventRef, entity};
use crate::features::sync_s2::service::catalogue::Step;
use crate::service::task::EDITABLE;

/// At most this many batches per view.
pub const MAX: usize = 50;

/// One event of a batch: (entity_type, entity_id, action, changes).
pub type Ev = (String, String, String, Value);

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub client_op_id: String,
    /// The authority's event ids once the command applied; empty while it
    /// is pending (its events are then the working copy's).
    pub event_ids: Vec<String>,
}

/// The batches made in this window, newest last. In memory only.
#[derive(Debug, Default)]
pub struct Stack {
    entries: VecDeque<Entry>,
}

impl Stack {
    pub fn push(&mut self, client_op_id: &str) {
        self.entries.push_back(Entry { client_op_id: client_op_id.to_string(), event_ids: Vec::new() });
        while self.entries.len() > MAX {
            self.entries.pop_front();
        }
    }

    /// A command of this window applied: its events are the authority's now.
    pub fn applied(&mut self, client_op_id: &str, events: &[EventRef]) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.client_op_id == client_op_id) {
            e.event_ids = events.iter().map(|x| x.id.clone()).collect();
        }
    }

    pub fn pop(&mut self) -> Option<Entry> {
        self.entries.pop_back()
    }

    /// Drops one batch: an undo's own, so the next Ctrl+Z doesn't undo it.
    pub fn forget(&mut self, client_op_id: &str) {
        self.entries.retain(|e| e.client_op_id != client_op_id);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

pub fn events_by_id(c: &Connection, ids: &[String]) -> Result<Vec<Ev>> {
    let mut out = Vec::new();
    for id in ids {
        let e: Option<(String, String, String, String)> = c
            .query_row("SELECT entity_type, entity_id, action, changes FROM activity_event WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        if let Some((t, i, a, ch)) = e {
            out.push((t, i, a, serde_json::from_str(&ch).unwrap_or(Value::Null)));
        }
    }
    Ok(out)
}

/// Fields an undo of a created task does not guard: the number is the
/// authority's to give, and the list place moves freely.
const NOT_GUARDED: &[&str] = &["number", "sort_key"];

/// The inverse of a batch (12.10's table).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inverse {
    /// Newest event first.
    pub steps: Vec<Step>,
    /// Each field at the value the batch left.
    pub base: BTreeMap<String, Map<String, Value>>,
    /// What Ctrl+Z leaves alone (comments, baselines).
    pub skipped: Vec<String>,
}

pub fn inverse(events: &[Ev]) -> Inverse {
    let mut base: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut steps = Vec::new();
    let mut skipped = Vec::new();
    for (et, id, action, changes) in events {
        let list: Vec<&Value> = changes.as_array().map(|a| a.iter().collect()).unwrap_or_default();
        if et == "task" || et == "dependency" {
            let m = base.entry(entity(et, id)).or_default();
            for c in &list {
                if let Some(f) = c["field"].as_str()
                    && !(action == "created" && NOT_GUARDED.contains(&f))
                {
                    m.insert(f.to_string(), c["new"].clone());
                }
            }
            if action == "created" || action == "restored" {
                m.insert("deleted_at".into(), Value::Null);
            }
        }
    }
    for (et, id, action, changes) in events.iter().rev() {
        let list: Vec<&Value> = changes.as_array().map(|a| a.iter().collect()).unwrap_or_default();
        let step = |cmd: &str, args: Value| Step { cmd: cmd.to_string(), args };
        match (et.as_str(), action.as_str()) {
            ("task", "updated") => {
                let mut patch = Map::new();
                for c in &list {
                    if let Some(f) = c["field"].as_str()
                        && (EDITABLE.contains(&f) || f == "sort_key")
                    {
                        patch.insert(f.to_string(), c["old"].clone());
                    }
                }
                if !patch.is_empty() {
                    steps.push(step("update_task", json!({"id": id, "patch": patch})));
                }
            }
            ("task", "created") | ("task", "restored") => steps.push(step("delete_task", json!({"id": id}))),
            ("task", "deleted") => steps.push(step("restore_task", json!({"id": id}))),
            ("task", "moved") => {
                if let Some(c) = list.iter().find(|c| c["field"] == "project_id") {
                    steps.push(step("update_task", json!({"id": id, "patch": {"project_id": c["old"]}})));
                }
            }
            ("task", "left_project") => {}
            ("dependency", "created") => steps.push(step("remove_dependency", json!({"id": id}))),
            ("dependency", "updated") => {
                if let Some(c) = list.iter().find(|c| c["field"] == "lag_days") {
                    steps.push(step("update_dependency", json!({"id": id, "lag_days": c["old"]})));
                }
            }
            ("dependency", "deleted") => skipped.push("Removing a link".to_string()),
            ("comment", _) => skipped.push("Comments".to_string()),
            ("baseline", _) => skipped.push("Baselines".to_string()),
            _ => {}
        }
    }
    skipped.dedup();
    Inverse { steps, base, skipped }
}
