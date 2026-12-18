//! Held changes (docs/dev/SYNC.md, 6.13 and 12.9): listed for their person,
//! and settled from any device or a browser.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};

use super::Authority;
use super::push::dry_run;
use crate::clock;
use crate::error::{Error, Result};
use crate::features::sync_s2::error::SyncError;
use crate::features::sync_s2::protocol::{
    self, Command, EventRef, Hold, HoldItem, HoldKind, Preview, Resolution, ResolveRequest, ResolveResponse, Who,
};
use crate::features::sync_s2::service::catalogue;
use crate::service::{Actor, SyncMeta, Via, fields};

/// A push set bigger than this asks again before a hold applies (6.13).
pub const CONFIRM_ABOVE: usize = 5;

/// Another resolution of the group committed first: this one runs nothing.
const SETTLED: &str = "This change was settled from somewhere else";

const HOLD_SQL: &str = "SELECT id, group_id, kind, created_at, device_id, command, project_id, reason,
    authority_values, preview, resolved_at, resolution, user_id FROM sync_hold";

fn hold_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(Hold, String)> {
    let command: String = r.get(5)?;
    let cmd: Command = serde_json::from_str(&command).unwrap_or_default();
    let values: String = r.get(8)?;
    let values: Value = serde_json::from_str(&values).unwrap_or(Value::Null);
    let items: Vec<HoldItem> = serde_json::from_value(values["items"].clone()).unwrap_or_default();
    let bulk = values["bulk"].as_bool().unwrap_or(false);
    let preview: Option<String> = r.get(9)?;
    let kind_s: String = r.get(2)?;
    let kind = HoldKind::parse(&kind_s).unwrap_or(HoldKind::Field);
    Ok((
        Hold {
            id: r.get(0)?,
            group_id: r.get(1)?,
            kind,
            created_at: r.get(3)?,
            device: Who { id: r.get(4)?, name: values["device_name"].as_str().unwrap_or("This computer").to_string() },
            cmd: cmd.cmd.clone(),
            client_at: cmd.client_at.clone(),
            project_id: r.get(6)?,
            reason: r.get(7)?,
            items,
            preview: preview.and_then(|p| serde_json::from_str::<Preview>(&p).ok()),
            actions: protocol::actions(kind, bulk),
            resolved_at: r.get(10)?,
            resolution: r.get(11)?,
        },
        r.get(12)?,
    ))
}

pub fn load(c: &Connection, id: &str) -> Result<Hold> {
    c.query_row(&format!("{HOLD_SQL} WHERE id = ?1"), [id], hold_row)
        .optional()?
        .map(|h| h.0)
        .ok_or(Error::NotFound("hold"))
}

/// One person's holds, newest first: the open ones, or all.
pub fn list(c: &Connection, user_id: &str, open_only: bool) -> Result<Vec<Hold>> {
    let sql = format!(
        "{HOLD_SQL} WHERE user_id = ?1 {} ORDER BY created_at DESC, device_seq DESC",
        if open_only { "AND resolved_at IS NULL" } else { "" }
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map([user_id], hold_row)?;
    Ok(rows.map(|r| r.map(|h| h.0)).collect::<rusqlite::Result<_>>()?)
}

/// `fields::read` on a plain connection.
pub(crate) fn read_row(
    c: &Connection,
    table: &str,
    cols: &[fields::Col],
    id: &str,
) -> Result<Option<Map<String, Value>>> {
    let names: Vec<&str> = cols.iter().map(|c| c.name).collect();
    let sql = format!("SELECT {} FROM {table} WHERE id = ?1", names.join(", "));
    Ok(c.query_row(&sql, [id], |r| {
        let mut m = Map::new();
        for (i, col) in cols.iter().enumerate() {
            m.insert(col.name.to_string(), fields::to_json(col.kind, r.get_ref(i)?));
        }
        Ok(m)
    })
    .optional()?)
}

/// The held command with `base` replaced by the authority's current values,
/// so it applies over what is there now.
fn fresh(c: &Connection, cmd: &Command) -> Result<Command> {
    let mut out = cmd.clone();
    for (entity, seen) in out.base.iter_mut() {
        let now = match protocol::split_entity(entity) {
            Some(("task", id)) => read_row(c, "task", fields::TASK, id)?,
            Some(("dependency", id)) => read_row(c, "dependency", fields::DEPENDENCY, id)?,
            _ => None,
        };
        if let Some(now) = now {
            for (f, v) in seen.iter_mut() {
                *v = now.get(f).cloned().unwrap_or(Value::Null);
            }
        }
    }
    out.preview_hash = None;
    Ok(out)
}

/// The commands a resolution runs, for one held command of a group. The
/// group's first hold decided that the resolution is offered (`allowed`);
/// `joined` is a later hold of the group (12.7, rule 2).
fn steps(cmd: &Command, how: Resolution, items: &[HoldItem], joined: bool) -> Result<Vec<(String, Value)>> {
    let mut out = Vec::new();
    if how == Resolution::RestoreAndApply {
        // Restoring a task that is not deleted does nothing, so a joined
        // hold on the same task restores nothing twice.
        for i in items.iter().filter(|i| i.field == "deleted_at") {
            if let Some(("task", id)) = protocol::split_entity(&i.entity) {
                out.push(("restore_task".to_string(), serde_json::json!({"id": id})));
            }
        }
    }
    if how == Resolution::ApplyWithoutConflicts {
        let conflicting: Vec<&str> =
            items.iter().filter_map(|i| protocol::split_entity(&i.entity).map(|(_, id)| id)).collect();
        let ids: Vec<String> = match cmd.cmd.as_str() {
            "move_tasks" => cmd.args["ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|id| !conflicting.contains(id))
                .map(str::to_string)
                .collect(),
            "shift_project" => cmd
                .base
                .keys()
                .filter_map(|e| protocol::split_entity(e).map(|(_, id)| id))
                .filter(|id| !conflicting.contains(id))
                .map(str::to_string)
                .collect(),
            // A later change held with the batch touches one of its
            // conflicting tasks, so it stays as theirs too.
            _ if joined => return Ok(out),
            _ => return Err(Error::Invalid("Only a bulk move can apply the ones without conflicts".into())),
        };
        if !ids.is_empty() {
            out.push(("move_tasks".to_string(), serde_json::json!({"ids": ids, "days": cmd.args["days"]})));
        }
        return Ok(out);
    }
    out.push((cmd.cmd.clone(), cmd.args.clone()));
    Ok(out)
}

fn allowed(kind: HoldKind, bulk: bool, how: Resolution) -> bool {
    match how {
        Resolution::Discard => true,
        Resolution::KeepTheirs | Resolution::ApplyMine => !bulk && kind != HoldKind::DeletedTarget,
        Resolution::RestoreAndApply => kind == HoldKind::DeletedTarget,
        Resolution::ApplyAll => bulk && kind != HoldKind::DeletedTarget,
        Resolution::ApplyWithoutConflicts => bulk && kind == HoldKind::Field,
    }
}

impl Authority {
    /// `GET /api/sync/v1/holds?state=open|all`, by device token or session.
    pub fn holds(&self, user_id: &str, open_only: bool) -> Result<Vec<Hold>, SyncError> {
        let user_id = user_id.to_string();
        self.svc.store().read(move |c| list(c, &user_id, open_only)).map_err(SyncError::from)
    }

    /// `POST /api/sync/v1/holds/{id}/resolve` for the hold's person.
    pub fn resolve(&self, user_id: &str, id: &str, req: &ResolveRequest) -> Result<ResolveResponse, SyncError> {
        let found = self
            .svc
            .store()
            .read(|c| Ok(c.query_row(&format!("{HOLD_SQL} WHERE id = ?1"), [id], hold_row).optional()?))
            .map_err(SyncError::from)?;
        let Some((hold, owner)) = found else { return Err(SyncError::not_found()) };
        if owner != user_id {
            return Err(SyncError::not_found());
        }
        if hold.resolved_at.is_some() {
            return Ok(ResolveResponse { hold, events: Vec::new(), keys: BTreeMap::new() });
        }
        let actor = Actor { user_id: Some(user_id.to_string()), via: Via::App, agent: None };
        let how = req.resolution;
        let group = hold.group_id.clone();
        // Every open hold of the group, in the order the device made them.
        let group_holds: Vec<(Hold, Command)> = self
            .svc
            .store()
            .read(|c| {
                let mut stmt = c.prepare(
                    "SELECT id, command FROM sync_hold WHERE group_id = ?1 AND resolved_at IS NULL
                     ORDER BY client_id, device_seq",
                )?;
                let rows: Vec<(String, String)> =
                    stmt.query_map([&group], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                let mut out = Vec::new();
                for (hid, cmd) in rows {
                    let cmd: Command = serde_json::from_str(&cmd)?;
                    out.push((load(c, &hid)?, fresh(c, &cmd)?));
                }
                Ok(out)
            })
            .map_err(SyncError::from)?;
        // The panel shows a group as one entry, and one resolution settles
        // all of it: its first hold decides what is offered.
        let Some((lead, _)) = group_holds.first() else {
            let hold = self.svc.store().read(|c| load(c, id)).map_err(SyncError::from)?;
            return Ok(ResolveResponse { hold, events: Vec::new(), keys: BTreeMap::new() });
        };
        let bulk = lead.actions.iter().any(|a| a == "apply_all");
        if !allowed(lead.kind, bulk, how) {
            return Err(SyncError::invalid(format!("{} is not offered for this change", how.as_str())));
        }
        if matches!(how, Resolution::KeepTheirs | Resolution::Discard) {
            let uid = user_id.to_string();
            self.svc
                .store()
                .write(|tx| {
                    tx.execute(
                        "UPDATE sync_hold SET resolved_at = ?1, resolved_by = ?2, resolution = ?3
                         WHERE group_id = ?4 AND resolved_at IS NULL",
                        rusqlite::params![clock::now(), uid, how.as_str(), group],
                    )?;
                    Ok(())
                })
                .map_err(SyncError::from)?;
            let hold = self.svc.store().read(|c| load(c, id)).map_err(SyncError::from)?;
            return Ok(ResolveResponse { hold, events: Vec::new(), keys: BTreeMap::new() });
        }
        let mut plan: Vec<(String, Value)> = Vec::new();
        for (i, (h, cmd)) in group_holds.iter().enumerate() {
            plan.extend(steps(cmd, how, &h.items, i > 0).map_err(SyncError::from)?);
        }
        // Preview first: ask again if the pushes differ from what the hold
        // showed, or move many tasks.
        let hooks = self.hooks.clone();
        let preview = self
            .svc
            .sync_command(&actor, &SyncMeta::default(), |w| dry_run(w, &hooks, &plan))
            .map_err(|e| SyncError::new(409, "conflict", e.to_string()))?;
        // What the person saw: the group's preview, less the conflicting
        // tasks when they chose the ones without conflicts.
        let seen = lead.preview.as_ref().map(|p| {
            if how == Resolution::ApplyWithoutConflicts {
                let conflicting: Vec<String> = lead.items.iter().map(|i| i.entity.clone()).collect();
                let moves = p.moves.iter().filter(|m| !conflicting.contains(&format!("task:{}", m.task_id))).cloned();
                Preview::of(moves.collect()).preview_hash
            } else {
                p.preview_hash.clone()
            }
        });
        let changed = seen.is_some_and(|h| h != preview.preview_hash);
        if (changed || preview.count > CONFIRM_ABOVE) && req.confirm.as_deref() != Some(preview.preview_hash.as_str()) {
            return Err(SyncError::needs_confirmation(
                serde_json::to_value(&preview).unwrap_or(Value::Null),
                &preview.preview_hash,
            ));
        }
        let op = format!("hold-{id}-apply");
        let uid = user_id.to_string();
        let planned: Vec<&str> = group_holds.iter().map(|(h, _)| h.id.as_str()).collect();
        let out = self
            .svc
            .command_outcome(&actor, Some(&op), |w| {
                // Claim the holds read above, in this transaction: if another
                // resolution (another device, a browser, another hold of the
                // group) settled any of them since, nothing runs.
                let mut claimed = 0;
                for hid in &planned {
                    claimed += w.tx.execute(
                        "UPDATE sync_hold SET resolved_at = ?1, resolved_by = ?2, resolution = ?3, resolution_op_id = ?4
                         WHERE id = ?5 AND resolved_at IS NULL",
                        rusqlite::params![w.at, uid, how.as_str(), op, hid],
                    )?;
                }
                if claimed != planned.len() {
                    return Err(Error::Conflict(SETTLED.into()));
                }
                let from = w.events.len();
                let mut keys = BTreeMap::new();
                for (cmd, args) in &plan {
                    keys.extend(catalogue::run(w, &hooks, cmd, args)?.keys);
                }
                let mut events = Vec::new();
                for seq in &w.events[from..] {
                    let eid: String =
                        w.tx.query_row("SELECT id FROM activity_event WHERE seq = ?1", [seq], |r| r.get(0))?;
                    events.push(EventRef { seq: *seq, id: eid });
                }
                Ok((events, keys))
            });
        let out = match out {
            Ok(out) => out,
            // Answered as an already resolved hold: with what settled it.
            Err(Error::Conflict(m)) if m == SETTLED => {
                let hold = self.svc.store().read(|c| load(c, id)).map_err(SyncError::from)?;
                return Ok(ResolveResponse { hold, events: Vec::new(), keys: BTreeMap::new() });
            }
            Err(Error::Invalid(m) | Error::Conflict(m) | Error::Refused(m)) => {
                return Err(SyncError::new(409, "conflict", m));
            }
            Err(other) => return Err(SyncError::from(other)),
        };
        let (events, keys) = out.value;
        let hold = self.svc.store().read(|c| load(c, id)).map_err(SyncError::from)?;
        Ok(ResolveResponse { hold, events, keys })
    }

    /// `POST /api/sync/v1/preview`: the command run as the person in a
    /// transaction that is always rolled back (6.12).
    pub fn preview(&self, user_id: &str, cmd: &str, cmd_v: u32, args: &Value) -> Result<Preview, SyncError> {
        if !protocol::accepts(cmd, cmd_v) {
            return Err(SyncError::invalid(
                "This change was made by an older Crewline that this team no longer accepts",
            ));
        }
        let actor = Actor { user_id: Some(user_id.to_string()), via: Via::App, agent: None };
        let plan = vec![(cmd.to_string(), args.clone())];
        self.svc.sync_command(&actor, &SyncMeta::default(), |w| dry_run(w, &self.hooks, &plan)).map_err(|e| match e {
            Error::Invalid(m) => SyncError::invalid(m),
            other => SyncError::from(other),
        })
    }
}
