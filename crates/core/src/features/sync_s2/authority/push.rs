//! Push on the authority (docs/dev/SYNC.md, 12.6 and 12.7): each command
//! from a copy runs in its own transaction, in device_seq order, and its
//! effect, its op receipt and the client's last_device_seq commit together.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::Authority;
use crate::clock;
use crate::error::{Error, Result};
use crate::features::sync_s2::error::SyncError;
use crate::features::sync_s2::hooks::{DeviceIdentity, Hooks};
use crate::features::sync_s2::protocol::{
    self, Command, EventRef, Head, Hold, HoldItem, HoldKind, Move, Preview, PushCommand, PushRequest, PushResponse,
    PushResult, Status, Who,
};
use crate::features::sync_s2::service::catalogue;
use crate::service::{Actor, SyncMeta, Via, W, fields};

/// How a temporary failure differs from a permanent one: only these make a
/// command `retry` (12.6, step 4).
pub fn is_temporary(e: &Error) -> bool {
    match e {
        Error::Io(_) => true,
        Error::Db(rusqlite::Error::SqliteFailure(f, _)) => matches!(
            f.code,
            rusqlite::ErrorCode::DatabaseBusy
                | rusqlite::ErrorCode::DatabaseLocked
                | rusqlite::ErrorCode::SystemIoFailure
                | rusqlite::ErrorCode::DiskFull
        ),
        _ => false,
    }
}

/// A busy database, for the `authority_busy` fault.
pub fn busy_error() -> Error {
    Error::Db(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
        Some("database is locked (authority_busy)".into()),
    ))
}

enum Outcome {
    Done(Box<PushResult>),
    OutOfOrder(i64),
    Mismatch(i64, i64),
}

/// The longest `client_at` a push may carry: an RFC 3339 time with
/// nanoseconds and an offset is 35 characters.
pub const MAX_CLIENT_AT: usize = 40;

/// A pushed `client_at` is written on every event of its command, and the
/// feed sends it to every copy, so it must be a short RFC 3339 time.
fn readable_time(at: &str) -> bool {
    at.len() <= MAX_CLIENT_AT && chrono::DateTime::parse_from_rfc3339(at).is_ok()
}

fn check_client_id(id: &str) -> Result<(), SyncError> {
    let ok = !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok { Ok(()) } else { Err(SyncError::invalid("client_id must be 1 to 80 letters, digits, - or _")) }
}

/// The authority's lock, if it has one: moves' `instance.lock` (moving,
/// moved, made_local, relocated, superseded) or L1's `sealed_at`. Read by
/// column name, so it works before and after those steps are merged.
pub fn lock_state(c: &rusqlite::Connection) -> Result<Option<(String, Option<String>)>> {
    let cols: Vec<String> = {
        let mut stmt = c.prepare("SELECT name FROM pragma_table_info('instance')")?;
        stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let has = |n: &str| cols.iter().any(|c| c == n);
    let lock = if has("lock") { "lock" } else { "NULL" };
    let sealed = if has("sealed_at") { "sealed_at" } else { "NULL" };
    let moved = if has("moved_to") { "moved_to" } else { "NULL" };
    let row: Option<(Option<String>, Option<String>, Option<String>)> = c
        .query_row(&format!("SELECT {lock}, {sealed}, {moved} FROM instance LIMIT 1"), [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    Ok(match row {
        Some((Some(l), _, moved)) => Some((l, moved)),
        Some((None, Some(_), moved)) => Some(("sealed".into(), moved)),
        _ => None,
    })
}

impl Authority {
    /// `POST /api/sync/v1/push` for a device that passed S1's checks.
    pub fn push(&self, device: &DeviceIdentity, req: &PushRequest) -> Result<PushResponse, SyncError> {
        check_client_id(&req.client_id)?;
        if let Some((lock, moved_to)) = self.svc.store().read(lock_state).map_err(SyncError::from)? {
            let msg = match &moved_to {
                Some(url) => format!("This team moved to {url}"),
                None => "This team is read-only now".to_string(),
            };
            return Err(SyncError::new(409, "locked", msg)
                .with("lock", serde_json::json!(lock))
                .with("moved_to", serde_json::json!(moved_to)));
        }
        if req.commands.len() > protocol::MAX_PUSH {
            return Err(SyncError::invalid(format!("at most {} commands in one push", protocol::MAX_PUSH)));
        }
        for (i, c) in req.commands.iter().enumerate() {
            check_client_id(&c.client_op_id).map_err(|_| SyncError::invalid("a client_op_id is 1 to 80 letters"))?;
            if c.device_seq < 1 || (i > 0 && c.device_seq != req.commands[i - 1].device_seq + 1) {
                return Err(SyncError::invalid("commands go in device_seq order, from 1, with no gaps"));
            }
        }
        let mut results = Vec::new();
        for pc in &req.commands {
            match self.push_one(device, &req.client_id, pc) {
                Ok(Outcome::Done(r)) => results.push(*r),
                Ok(Outcome::OutOfOrder(last)) => return Err(SyncError::out_of_order(last)),
                Ok(Outcome::Mismatch(seq, last)) => return Err(SyncError::client_state_mismatch(seq, last)),
                Err(e) if is_temporary(&e) => {
                    let mut r = PushResult::new(pc.device_seq, &pc.client_op_id, Status::Retry);
                    r.retry_after_s = Some(5);
                    r.reason = Some("The team's host was busy".into());
                    results.push(r);
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let (last, head) = self
            .svc
            .store()
            .read(|c| {
                let last: i64 = c
                    .query_row("SELECT last_device_seq FROM sync_client WHERE client_id = ?1", [&req.client_id], |r| {
                        r.get(0)
                    })
                    .optional()?
                    .unwrap_or(0);
                Ok((last, head(c)?))
            })
            .map_err(SyncError::from)?;
        Ok(PushResponse { last_device_seq: last, results, head })
    }

    fn push_one(&self, device: &DeviceIdentity, client_id: &str, pc: &PushCommand) -> Result<Outcome> {
        let actor = Actor { user_id: Some(device.user_id.clone()), via: Via::App, agent: None };
        let client_at = pc.command.as_ref().and_then(|c| c.client_at.clone());
        // Never written: the command is rejected below.
        let bad_time = client_at.as_deref().is_some_and(|at| !readable_time(at));
        let meta = SyncMeta {
            client_op_id: Some(pc.client_op_id.clone()),
            origin_device_id: Some(device.device_id.clone()),
            client_at: if bad_time { None } else { client_at },
        };
        self.svc.sync_command(&actor, &meta, |w| {
            // 1. Order.
            let client: Option<(String, String, i64)> =
                w.tx.query_row(
                    "SELECT device_id, user_id, last_device_seq FROM sync_client WHERE client_id = ?1",
                    [client_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let last = match client {
                Some((d, u, last)) => {
                    if d != device.device_id || u != device.user_id {
                        return Ok(Outcome::Mismatch(pc.device_seq, last));
                    }
                    last
                }
                None => {
                    w.tx.execute(
                        "INSERT INTO sync_client (client_id, device_id, user_id, last_device_seq, created_at)
                         VALUES (?1, ?2, ?3, 0, ?4)",
                        rusqlite::params![client_id, device.device_id, device.user_id, w.at],
                    )?;
                    0
                }
            };
            if pc.device_seq > last + 1 {
                return Ok(Outcome::OutOfOrder(last));
            }
            if pc.device_seq <= last {
                let at: Option<(String, String)> =
                    w.tx.query_row(
                        "SELECT client_op_id, response FROM op_receipt WHERE client_id = ?1 AND device_seq = ?2",
                        rusqlite::params![client_id, pc.device_seq],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                return Ok(match at {
                    Some((op, response)) if op == pc.client_op_id => {
                        Outcome::Done(Box::new(replayed(stored(&response, pc), true)))
                    }
                    Some(_) => Outcome::Mismatch(pc.device_seq, last),
                    // The receipt was pruned: look the change up; only if
                    // nothing knows it is this a mismatch.
                    None => match decided(w, device, pc)? {
                        Some(r) => Outcome::Done(Box::new(replayed(r, true))),
                        None => Outcome::Mismatch(pc.device_seq, last),
                    },
                });
            }
            // 2. Has this change already been decided?
            if let Some(r) = decided(w, device, pc)? {
                let moved = w.tx.execute(
                    "UPDATE op_receipt SET client_id = ?1, device_seq = ?2 WHERE client_op_id = ?3 AND actor_id IS ?4",
                    rusqlite::params![client_id, pc.device_seq, pc.client_op_id, device.user_id],
                )?;
                let r = replayed(r, true);
                if moved == 0 {
                    record(w, client_id, pc.device_seq, &r)?;
                } else {
                    advance(w, client_id, pc.device_seq)?;
                }
                return Ok(Outcome::Done(Box::new(r)));
            }
            // 3. Abandon.
            let result = if pc.abandon {
                let mut r = PushResult::new(pc.device_seq, &pc.client_op_id, Status::Rejected);
                r.reason = Some("Given up after retries".into());
                r
            } else {
                // 4. Run.
                if self.busy.as_ref().is_some_and(|b| b(&pc.client_op_id)) {
                    return Err(busy_error());
                }
                match &pc.command {
                    None => rejected(pc, "This change could not be read"),
                    Some(_) if bad_time => rejected(pc, "This change's time could not be read"),
                    Some(cmd) => {
                        // A permanent error anywhere in the checks, the run or
                        // the hold is this command's answer (12.6, step 4), so
                        // it never fails the push and stalls the queue.
                        let from = w.events.len();
                        w.tx.execute_batch("SAVEPOINT sync_one")?;
                        match run_one(w, &self.hooks, device, client_id, pc, cmd) {
                            Ok(r) => {
                                w.tx.execute_batch("RELEASE sync_one")?;
                                r
                            }
                            Err(e) if is_temporary(&e) => return Err(e),
                            Err(e) => {
                                w.tx.execute_batch("ROLLBACK TO sync_one; RELEASE sync_one")?;
                                w.events.truncate(from);
                                rejected(pc, &e.to_string())
                            }
                        }
                    }
                }
            };
            // The effect is written, not committed (13.3).
            super::fault::hit("authority_after_effect");
            // 5. Record.
            record(w, client_id, pc.device_seq, &result)?;
            Ok(Outcome::Done(Box::new(result)))
        })
    }
}

fn replayed(mut r: PushResult, yes: bool) -> PushResult {
    r.replayed = yes;
    r
}

fn stored(response: &str, pc: &PushCommand) -> PushResult {
    serde_json::from_str(response)
        .unwrap_or_else(|_| rejected(pc, "That change id was used for another kind of change"))
}

fn rejected(pc: &PushCommand, reason: &str) -> PushResult {
    let mut r = PushResult::new(pc.device_seq, &pc.client_op_id, Status::Rejected);
    r.reason = Some(reason.to_string());
    r
}

fn record(w: &W<'_>, client_id: &str, device_seq: i64, r: &PushResult) -> Result<()> {
    w.tx.execute(
        "INSERT INTO op_receipt (client_op_id, actor_id, batch_id, created_at, response, client_id, device_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            r.client_op_id,
            w.actor_id,
            w.batch_id,
            w.at,
            serde_json::to_string(r)?,
            client_id,
            device_seq
        ],
    )?;
    advance(w, client_id, device_seq)
}

fn advance(w: &W<'_>, client_id: &str, device_seq: i64) -> Result<()> {
    w.tx.execute(
        "UPDATE sync_client SET last_device_seq = ?1, last_push_at = ?2 WHERE client_id = ?3",
        rusqlite::params![device_seq, w.at, client_id],
    )?;
    Ok(())
}

/// 12.6 step 2: a receipt, a hold, or events that already carry this
/// client_op_id. The command is never run again.
fn decided(w: &W<'_>, device: &DeviceIdentity, pc: &PushCommand) -> Result<Option<PushResult>> {
    let receipt: Option<(Option<String>, String)> =
        w.tx.query_row("SELECT actor_id, response FROM op_receipt WHERE client_op_id = ?1", [&pc.client_op_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    if let Some((who, response)) = receipt {
        if who.as_deref() != Some(device.user_id.as_str()) {
            return Ok(Some(rejected(pc, "That change id was used by someone else")));
        }
        let mut r = stored(&response, pc);
        r.device_seq = pc.device_seq;
        return Ok(Some(r));
    }
    let hold: Option<String> =
        w.tx.query_row(
            "SELECT id FROM sync_hold WHERE client_op_id = ?1 AND user_id = ?2",
            [&pc.client_op_id, &device.user_id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = hold {
        let mut r = PushResult::new(pc.device_seq, &pc.client_op_id, Status::Held);
        r.hold = Some(super::holds::load(w.tx, &id)?);
        return Ok(Some(r));
    }
    let mut stmt = w.tx.prepare(
        "SELECT seq, id, entity_type, entity_id, action FROM activity_event
         WHERE client_op_id = ?1 AND actor_id = ?2 ORDER BY seq",
    )?;
    let rows: Vec<(i64, String, String, String, String)> = stmt
        .query_map([&pc.client_op_id, &device.user_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut r = PushResult::new(pc.device_seq, &pc.client_op_id, Status::Applied);
    for (seq, id, et, eid, action) in rows {
        r.events.push(EventRef { seq, id });
        if et == "task" && action == "created" {
            let n: Option<i64> =
                w.tx.query_row("SELECT number FROM task WHERE id = ?1", [&eid], |r| r.get(0)).optional()?;
            if let Some(n) = n.filter(|n| *n > 0) {
                r.keys.insert(eid, n);
            }
        }
    }
    Ok(Some(r))
}

pub fn head(c: &rusqlite::Connection) -> Result<Head> {
    let h: Option<(i64, String)> = c
        .query_row("SELECT seq, id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match h {
        Some((seq, id)) => Head { seq, event_id: Some(id) },
        None => Head { seq: 0, event_id: None },
    })
}

/// What one entity of `base` looks like on the authority now.
fn current(tx: &Transaction<'_>, entity: &str) -> Result<Option<Map<String, Value>>> {
    let Some((kind, id)) = protocol::split_entity(entity) else { return Ok(None) };
    match kind {
        "task" => fields::read(tx, "task", fields::TASK, id),
        "dependency" => fields::read(tx, "dependency", fields::DEPENDENCY, id),
        "dependency_pair" => {
            let Some((p, s)) = id.split_once(':') else { return Ok(None) };
            let n: i64 = tx.query_row(
                "SELECT count(*) FROM dependency WHERE predecessor_id = ?1 AND successor_id = ?2 AND deleted_at IS NULL",
                [p, s],
                |r| r.get(0),
            )?;
            let mut m = Map::new();
            m.insert("exists".into(), Value::Bool(n > 0));
            Ok(Some(m))
        }
        _ => Ok(None),
    }
}

/// `deleted_at` is compared as set or not set (12.1).
fn same(field: &str, a: &Value, b: &Value) -> bool {
    if field == "deleted_at" { a.is_null() == b.is_null() } else { a == b }
}

pub(crate) fn task_key(c: &rusqlite::Connection, id: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT p.key || '-' || t.number FROM task t JOIN project p ON p.id = t.project_id WHERE t.id = ?1 AND t.number > 0",
        [id],
        |r| r.get(0),
    )
    .optional()?)
}

fn person(c: &rusqlite::Connection, id: &str) -> Result<Who> {
    let name: Option<String> = c.query_row("SELECT name FROM user WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    Ok(Who { id: id.to_string(), name: name.unwrap_or_else(|| "Someone".into()) })
}

/// The newest event on `entity` after `after` that changed `field`, and
/// who made it: for "While you were offline, Asha moved WEB-42 …".
fn last_change(
    c: &rusqlite::Connection,
    entity: &str,
    field: &str,
    after: i64,
) -> Result<Option<(Option<Who>, String, String)>> {
    let Some((kind, id)) = protocol::split_entity(entity) else { return Ok(None) };
    let (kind, id) = if kind == "dependency_pair" { ("dependency", "") } else { (kind, id) };
    if id.is_empty() {
        return Ok(None);
    }
    let mut stmt = c.prepare(
        "SELECT actor_id, at, id, changes FROM activity_event
         WHERE entity_type = ?1 AND entity_id = ?2 AND seq > ?3 ORDER BY seq DESC",
    )?;
    let rows: Vec<(Option<String>, String, String, String)> = stmt
        .query_map(rusqlite::params![kind, id, after], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (actor, at, eid, changes) in rows {
        let ch: Value = serde_json::from_str(&changes).unwrap_or(Value::Null);
        let touched = ch.as_array().is_some_and(|a| a.iter().any(|x| x["field"] == field));
        if touched
            || field == "deleted_at" && ch.as_array().is_some_and(|a| a.iter().any(|x| x["field"] == "deleted_at"))
        {
            let who = match actor {
                Some(a) => Some(person(c, &a)?),
                None => None,
            };
            return Ok(Some((who, at, eid)));
        }
    }
    Ok(None)
}

/// What the command wanted for `field` of `entity`, for the panel.
fn mine(cmd: &Command, entity: &str, field: &str, preview: Option<&Preview>) -> Value {
    let a = &cmd.args;
    if field == "deleted_at" {
        return match cmd.cmd.as_str() {
            "delete_task" | "remove_dependency" => Value::String("deleted".into()),
            "restore_task" => Value::Null,
            _ => Value::Null,
        };
    }
    if let Some(v) = a.get("patch").and_then(|p| p.get(field)) {
        return v.clone();
    }
    if let Some(v) = a.get(field) {
        return v.clone();
    }
    if let (Some(p), Some((_, id))) = (preview, protocol::split_entity(entity)) {
        let i = if field == "planned_start" {
            Some(0)
        } else if field == "planned_end" {
            Some(1)
        } else {
            None
        };
        if let (Some(i), Some(m)) = (i, p.moves.iter().find(|m| m.task_id == id)) {
            return Value::from(if i == 0 { m.planned_start[1].clone() } else { m.planned_end[1].clone() });
        }
    }
    Value::Null
}

/// Every base field that differs on the authority now (12.7, rule 4).
pub(crate) fn conflicts(tx: &Transaction<'_>, cmd: &Command, preview: Option<&Preview>) -> Result<Vec<HoldItem>> {
    let mut items = Vec::new();
    for (entity, seen) in &cmd.base {
        let Some(now) = current(tx, entity)? else { continue };
        let after = cmd.seen_row_seq.get(entity).copied().unwrap_or(0);
        for (field, base) in seen {
            let theirs = now.get(field).cloned().unwrap_or(Value::Null);
            if same(field, base, &theirs) {
                continue;
            }
            let (by, at, event_id) = match last_change(tx, entity, field, after)? {
                Some((who, at, id)) => (who, Some(at), Some(id)),
                None => (None, None, None),
            };
            let key = match protocol::split_entity(entity) {
                Some(("task", id)) => task_key(tx, id)?,
                _ => None,
            };
            items.push(HoldItem {
                entity: entity.clone(),
                key,
                field: field.clone(),
                base: base.clone(),
                mine: mine(cmd, entity, field, preview),
                theirs,
                by,
                at,
                event_id,
            });
        }
    }
    Ok(items)
}

/// Every task whose planned dates the events from `from` on changed, with
/// the dates before the first change and after the last.
pub(crate) fn moves_since(w: &W<'_>, from: usize) -> Result<Vec<Move>> {
    type Span = Option<(Option<String>, Option<String>)>;
    let mut by_task: BTreeMap<String, [Span; 2]> = BTreeMap::new();
    for seq in &w.events[from..] {
        let (et, eid, changes): (String, String, String) =
            w.tx.query_row("SELECT entity_type, entity_id, changes FROM activity_event WHERE seq = ?1", [seq], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        if et != "task" {
            continue;
        }
        let ch: Value = serde_json::from_str(&changes)?;
        for c in ch.as_array().into_iter().flatten() {
            let i = match c["field"].as_str() {
                Some("planned_start") => 0,
                Some("planned_end") => 1,
                _ => continue,
            };
            let old = c["old"].as_str().map(str::to_string);
            let new = c["new"].as_str().map(str::to_string);
            let spans = by_task.entry(eid.clone()).or_default();
            match &mut spans[i] {
                Some((_, n)) => *n = new,
                slot => *slot = Some((old, new)),
            }
        }
    }
    let mut out = Vec::new();
    for (id, [s, e]) in by_task {
        let now = fields::read(w.tx, "task", fields::TASK, &id)?.unwrap_or_default();
        let unchanged = |f: &str| {
            let v = now.get(f).and_then(Value::as_str).map(str::to_string);
            (v.clone(), v)
        };
        let s = s.unwrap_or_else(|| unchanged("planned_start"));
        let e = e.unwrap_or_else(|| unchanged("planned_end"));
        if s.0 != s.1 || e.0 != e.1 {
            out.push(Move {
                key: task_key(w.tx, &id)?,
                task_id: id,
                planned_start: [s.0, s.1],
                planned_end: [e.0, e.1],
            });
        }
    }
    Ok(out)
}

/// Runs `cmds` and rolls everything back: the push set they would make.
pub fn dry_run(w: &mut W<'_>, hooks: &Hooks, cmds: &[(String, Value)]) -> Result<Preview> {
    let from = w.events.len();
    w.tx.execute_batch("SAVEPOINT sync_dry")?;
    let mut run = || -> Result<Vec<Move>> {
        for (cmd, args) in cmds {
            catalogue::run(w, hooks, cmd, args)?;
        }
        moves_since(w, from)
    };
    let out = run();
    w.tx.execute_batch("ROLLBACK TO sync_dry; RELEASE sync_dry")?;
    w.events.truncate(from);
    Ok(Preview::of(out?))
}

/// Draft of a hold, written by `run_one` once the savepoint is rolled back.
struct Draft {
    kind: HoldKind,
    reason: String,
    items: Vec<HoldItem>,
    preview: Option<Preview>,
    group_id: Option<String>,
}

fn short_date(v: &Value) -> String {
    match v.as_str().and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()) {
        Some(d) => d.format("%-d %b").to_string(),
        None => match v {
            Value::Null => "none".into(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        },
    }
}

fn short_time(at: &Option<String>) -> String {
    at.as_deref()
        .and_then(|a| chrono::DateTime::parse_from_rfc3339(a).ok())
        .map(|t| t.with_timezone(&chrono::Utc).format("%H:%M UTC").to_string())
        .unwrap_or_else(|| "an unknown time".into())
}

/// The sentence a held change shows (12.7). Times are in UTC until the
/// workspace timezone can be read here.
pub(crate) fn reason(cmd: &Command, kind: HoldKind, items: &[HoldItem], preview: Option<&Preview>) -> String {
    let who = |i: &HoldItem| i.by.as_ref().map(|b| b.name.clone()).unwrap_or_else(|| "Someone".into());
    let key = |i: &HoldItem| i.key.clone().unwrap_or_else(|| "this task".into());
    match kind {
        HoldKind::PushChanged => {
            let n = preview.map(|p| p.count).unwrap_or(0);
            match cmd.preview_count {
                Some(old) => format!("This now moves {n} tasks, not {old}."),
                None => format!("This now moves {n} tasks, not the ones you saw."),
            }
        }
        HoldKind::DeletedTarget => match items.first() {
            Some(i) => format!("{} was deleted by {} at {}.", key(i), who(i), short_time(&i.at)),
            None => "The task was deleted.".into(),
        },
        HoldKind::Field => {
            if cmd.cmd == "undo" || cmd.cmd.starts_with("revert") {
                let verb = if cmd.cmd == "undo" { "undo" } else { "revert" };
                return match items.first() {
                    Some(i) => format!("Can't {verb}: {} changed {}'s {} since.", who(i), key(i), label(&i.field)),
                    None => format!("Can't {verb}: someone changed this since."),
                };
            }
            if protocol::is_bulk(&cmd.cmd) {
                let mut keys: Vec<String> = items.iter().map(key).collect();
                keys.dedup();
                return format!("While you were offline, {} of these tasks changed: {}.", keys.len(), keys.join(", "));
            }
            let Some(i) = items
                .iter()
                .find(|i| i.field == "planned_start")
                .or_else(|| items.iter().find(|i| i.field != "deleted_at"))
                .or(items.first())
            else {
                return "This changed while you were offline.".into();
            };
            if i.field == "planned_start" || i.field == "planned_end" {
                format!(
                    "While you were offline, {} moved {} to {} at {}. You moved it to {}.",
                    who(i),
                    key(i),
                    short_date(&i.theirs),
                    short_time(&i.at),
                    short_date(&i.mine)
                )
            } else if cmd.cmd == "delete_task" {
                format!("{} changed since you deleted it.", key(i))
            } else {
                format!(
                    "While you were offline, {} changed {}'s {} to {} at {}. You changed it to {}.",
                    who(i),
                    key(i),
                    label(&i.field),
                    short_date(&i.theirs),
                    short_time(&i.at),
                    short_date(&i.mine)
                )
            }
        }
    }
}

fn label(field: &str) -> &str {
    match field {
        "planned_start" => "planned start",
        "planned_end" => "planned end",
        "assignee_id" => "assignee",
        "project_id" => "project",
        "parent_id" => "parent",
        "lag_days" => "lag",
        "deleted_at" => "deletion",
        "exists" => "link",
        other => other,
    }
}

/// The group a later command joins (12.7, rule 2), with the kind and bulk
/// flag its hold takes from the group, so it offers the same resolutions.
struct Joined {
    group: String,
    items: Vec<HoldItem>,
    kind: HoldKind,
    bulk: bool,
}

/// 12.7, rule 2: an open hold of this device with an item on the same
/// entity and guarded field. Answers its group.
fn joins_group(tx: &Transaction<'_>, device: &DeviceIdentity, cmd: &Command) -> Result<Option<Joined>> {
    let mut stmt = tx.prepare(
        "SELECT group_id, authority_values, kind FROM sync_hold
         WHERE user_id = ?1 AND device_id = ?2 AND resolved_at IS NULL ORDER BY created_at",
    )?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map([&device.user_id, &device.device_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (group, values, kind) in rows {
        let v: Value = serde_json::from_str(&values).unwrap_or(Value::Null);
        let held: Vec<HoldItem> = serde_json::from_value(v["items"].clone()).unwrap_or_default();
        let mut shared = Vec::new();
        for i in &held {
            if let Some(seen) = cmd.base.get(&i.entity)
                && let Some(base) = seen.get(&i.field)
            {
                let mut item = i.clone();
                item.base = base.clone();
                item.mine = mine(cmd, &i.entity, &i.field, None);
                shared.push(item);
            }
        }
        if !shared.is_empty() {
            return Ok(Some(Joined {
                group,
                items: shared,
                kind: HoldKind::parse(&kind).unwrap_or(HoldKind::Field),
                bulk: v["bulk"].as_bool().unwrap_or(false),
            }));
        }
    }
    Ok(None)
}

/// 12.7, rule 3: a task target deleted on the authority.
fn deleted_targets(tx: &Transaction<'_>, cmd: &Command) -> Result<Vec<HoldItem>> {
    if matches!(cmd.cmd.as_str(), "restore_task" | "delete_task") {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for (entity, seen) in &cmd.base {
        let Some(("task", id)) = protocol::split_entity(entity) else { continue };
        let Some(now) = fields::read(tx, "task", fields::TASK, id)? else { continue };
        let seen_deleted = seen.get("deleted_at").is_some_and(|v| !v.is_null());
        if !now["deleted_at"].is_null() && !seen_deleted {
            let after = cmd.seen_row_seq.get(entity).copied().unwrap_or(0);
            let (by, at, event_id) = match last_change(tx, entity, "deleted_at", after)? {
                Some((w, a, e)) => (w, Some(a), Some(e)),
                None => (None, None, None),
            };
            items.push(HoldItem {
                entity: entity.clone(),
                key: task_key(tx, id)?,
                field: "deleted_at".into(),
                base: Value::Null,
                mine: Value::Null,
                theirs: now["deleted_at"].clone(),
                by,
                at,
                event_id,
            });
        }
    }
    Ok(items)
}

/// 12.7, rule 5: a delete of a task that someone else changed since the
/// row_seq it saw. This device's own earlier commands don't count.
fn changed_since_delete(tx: &Transaction<'_>, device: &DeviceIdentity, cmd: &Command) -> Result<Vec<HoldItem>> {
    if cmd.cmd != "delete_task" {
        return Ok(Vec::new());
    }
    let Some(id) = cmd.args.get("id").and_then(Value::as_str) else { return Ok(Vec::new()) };
    let entity = protocol::entity("task", id);
    let after = cmd.seen_row_seq.get(&entity).copied().unwrap_or(0);
    let found: Option<(Option<String>, String, String)> = tx
        .query_row(
            "SELECT actor_id, at, id FROM activity_event
             WHERE entity_type = 'task' AND entity_id = ?1 AND seq > ?2 AND origin_device_id IS NOT ?3
             ORDER BY seq DESC LIMIT 1",
            rusqlite::params![id, after, device.device_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((actor, at, event_id)) = found else { return Ok(Vec::new()) };
    let by = match actor {
        Some(a) => Some(person(tx, &a)?),
        None => None,
    };
    Ok(vec![HoldItem {
        entity,
        key: task_key(tx, id)?,
        field: "deleted_at".into(),
        base: Value::Null,
        mine: Value::String("deleted".into()),
        theirs: Value::Null,
        by,
        at: Some(at),
        event_id: Some(event_id),
    }])
}

/// 12.7 rule 8: text fields someone else changed after the row_seq the
/// command saw; each of them gets an `overwritten` notice.
fn notify_overwritten(w: &mut W<'_>, hooks: &Hooks, cmd: &Command) -> Result<()> {
    let Some(patch) = cmd.args.get("patch").and_then(Value::as_object) else { return Ok(()) };
    let Some(id) = cmd.args.get("id").and_then(Value::as_str) else { return Ok(()) };
    let texts: Vec<&str> = patch.keys().map(String::as_str).filter(|k| protocol::TEXT_FIELDS.contains(k)).collect();
    if texts.is_empty() {
        return Ok(());
    }
    let after = cmd.seen_row_seq.get(&protocol::entity("task", id)).copied().unwrap_or(0);
    let mut stmt = w.tx.prepare(
        "SELECT seq, actor_id, changes FROM activity_event
         WHERE entity_type = 'task' AND entity_id = ?1 AND seq > ?2 AND actor_id IS NOT NULL AND actor_id IS NOT ?3
",
    )?;
    let rows: Vec<(i64, String, String)> = stmt
        .query_map(rusqlite::params![id, after, w.actor_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut told = Vec::new();
    for (seq, actor, changes) in rows {
        let ch: Value = serde_json::from_str(&changes).unwrap_or(Value::Null);
        let hit = ch.as_array().is_some_and(|a| a.iter().any(|c| texts.iter().any(|t| c["field"] == *t)));
        if hit && !told.contains(&actor) {
            // A notice that can't be written (the person left the workspace)
            // is skipped: the edit still applies, as rule 8 says.
            let from = w.events.len();
            w.tx.execute_batch("SAVEPOINT sync_notify")?;
            match hooks.team.notify(w, &actor, "overwritten", id, seq) {
                Ok(()) => w.tx.execute_batch("RELEASE sync_notify")?,
                Err(e) if is_temporary(&e) => return Err(e),
                Err(_) => {
                    w.tx.execute_batch("ROLLBACK TO sync_notify; RELEASE sync_notify")?;
                    w.events.truncate(from);
                }
            }
            told.push(actor);
        }
    }
    Ok(())
}

fn held(pc: &PushCommand) -> PushResult {
    PushResult::new(pc.device_seq, &pc.client_op_id, Status::Held)
}

/// 12.7: the checks, in order, then the run. The first that fires decides.
/// An error the run itself gives is a rejection here; any other permanent
/// error is made one by the caller, and a temporary one makes it `retry`.
fn run_one(
    w: &mut W<'_>,
    hooks: &Hooks,
    device: &DeviceIdentity,
    client_id: &str,
    pc: &PushCommand,
    cmd: &Command,
) -> Result<PushResult> {
    // 1. Known command and version.
    if !protocol::accepts(&cmd.cmd, cmd.cmd_v) {
        return Ok(rejected(pc, "This change was made by an older Teambrew that this team no longer accepts"));
    }
    let bulk = protocol::is_bulk(&cmd.cmd);
    let mut hold_bulk = bulk;
    let mut draft: Option<Draft> = None;
    // 2. Held with an earlier change of this device. Resolving the group
    // settles every hold of it the same way, so this one takes the group's
    // kind: a change held with a deleted task is restored with it.
    if let Some(g) = joins_group(w.tx, device, cmd)? {
        let key = g.items.first().and_then(|i| i.key.clone()).unwrap_or_else(|| "this task".into());
        hold_bulk = g.bulk;
        draft = Some(Draft {
            kind: g.kind,
            reason: format!("Held with your earlier change to {key}"),
            items: g.items,
            preview: None,
            group_id: Some(g.group),
        });
    }
    // 3. A deleted target.
    if draft.is_none() {
        let items = deleted_targets(w.tx, cmd)?;
        if !items.is_empty() {
            draft = Some(Draft {
                kind: HoldKind::DeletedTarget,
                reason: reason(cmd, HoldKind::DeletedTarget, &items, None),
                items,
                preview: None,
                group_id: None,
            });
        }
    }
    // 4. A base value differs. Bulk commands hold whole, with their preview.
    if draft.is_none() {
        let probe = conflicts(w.tx, cmd, None)?;
        if !probe.is_empty() {
            let preview = if bulk { dry_run(w, hooks, &[(cmd.cmd.clone(), cmd.args.clone())]).ok() } else { None };
            let items = if preview.is_some() { conflicts(w.tx, cmd, preview.as_ref())? } else { probe };
            draft = Some(Draft {
                kind: HoldKind::Field,
                reason: reason(cmd, HoldKind::Field, &items, preview.as_ref()),
                items,
                preview,
                group_id: None,
            });
        }
    }
    // 5. A delete of a task that changed since.
    if draft.is_none() {
        let items = changed_since_delete(w.tx, device, cmd)?;
        if !items.is_empty() {
            draft = Some(Draft {
                kind: HoldKind::Field,
                reason: reason(cmd, HoldKind::Field, &items, None),
                items,
                preview: None,
                group_id: None,
            });
        }
    }
    if draft.is_none() {
        // 6. Run it.
        let from = w.events.len();
        w.tx.execute_batch("SAVEPOINT sync_cmd")?;
        let ran = catalogue::run(w, hooks, &cmd.cmd, &cmd.args);
        let rollback = |w: &mut W<'_>| -> Result<()> {
            w.tx.execute_batch("ROLLBACK TO sync_cmd; RELEASE sync_cmd")?;
            w.events.truncate(from);
            Ok(())
        };
        let ran = match ran {
            Ok(r) => r,
            Err(e) if is_temporary(&e) => return Err(e),
            Err(e) => {
                rollback(w)?;
                return Ok(rejected(pc, &e.to_string()));
            }
        };
        if let Some(rv) = &ran.revert
            && !rv.conflicts.is_empty()
        {
            rollback(w)?;
            let mut items = Vec::new();
            for c in &rv.conflicts {
                let (et, eid) =
                    (c["entity_type"].as_str().unwrap_or("task"), c["entity_id"].as_str().unwrap_or_default());
                items.push(HoldItem {
                    entity: format!("{et}:{eid}"),
                    key: if et == "task" { task_key(w.tx, eid)? } else { None },
                    field: c["field"].as_str().unwrap_or_default().to_string(),
                    base: c["expected"].clone(),
                    mine: Value::Null,
                    theirs: c["current"].clone(),
                    by: None,
                    at: None,
                    event_id: None,
                });
            }
            draft = Some(Draft {
                kind: HoldKind::Field,
                reason: reason(cmd, HoldKind::Field, &items, None),
                items,
                preview: None,
                group_id: None,
            });
        } else {
            // 7. The push set changed since the device's preview.
            let moves = moves_since(w, from)?;
            let now = Preview::of(moves);
            if let Some(seen) = &cmd.preview_hash
                && *seen != now.preview_hash
            {
                rollback(w)?;
                let items = Vec::new();
                draft = Some(Draft {
                    kind: HoldKind::PushChanged,
                    reason: reason(cmd, HoldKind::PushChanged, &items, Some(&now)),
                    items,
                    preview: Some(now),
                    group_id: None,
                });
            } else {
                // 8. Last write wins on text fields; tell whoever it overwrote.
                notify_overwritten(w, hooks, cmd)?;
                w.tx.execute_batch("RELEASE sync_cmd")?;
                let mut r = PushResult::new(pc.device_seq, &pc.client_op_id, Status::Applied);
                for seq in &w.events[from..] {
                    let id: String =
                        w.tx.query_row("SELECT id FROM activity_event WHERE seq = ?1", [seq], |r| r.get(0))?;
                    r.events.push(EventRef { seq: *seq, id });
                }
                r.keys = ran.keys;
                return Ok(r);
            }
        }
    }
    let d = draft.expect("a hold");
    let hold = write_hold(w, device, client_id, pc, cmd, d, hold_bulk)?;
    let mut r = held(pc);
    r.hold = Some(hold);
    Ok(r)
}

fn write_hold(
    w: &mut W<'_>,
    device: &DeviceIdentity,
    client_id: &str,
    pc: &PushCommand,
    cmd: &Command,
    d: Draft,
    bulk: bool,
) -> Result<Hold> {
    let id = clock::new_id();
    let group = d.group_id.unwrap_or_else(|| id.clone());
    let project_id = hold_project(w.tx, cmd)?;
    let values = json!({"items": d.items, "device_name": device.name, "bulk": bulk});
    w.tx.execute(
        "INSERT INTO sync_hold (id, user_id, device_id, client_id, device_seq, client_op_id, group_id, project_id,
           command, kind, reason, authority_values, preview, preview_hash, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        rusqlite::params![
            id,
            device.user_id,
            device.device_id,
            client_id,
            pc.device_seq,
            pc.client_op_id,
            group,
            project_id,
            serde_json::to_string(cmd)?,
            d.kind.as_str(),
            d.reason,
            values.to_string(),
            d.preview.as_ref().map(serde_json::to_string).transpose()?,
            d.preview.as_ref().map(|p| p.preview_hash.clone()),
            w.at,
        ],
    )?;
    super::holds::load(w.tx, &id)
}

/// The project a held command belongs to, for listing.
fn hold_project(tx: &Transaction<'_>, cmd: &Command) -> Result<Option<String>> {
    if let Some(p) = cmd.args.get("project_id").and_then(Value::as_str) {
        return Ok(Some(p.to_string()));
    }
    for entity in cmd.base.keys() {
        if let Some(("task", id)) = protocol::split_entity(entity) {
            let p: Option<String> =
                tx.query_row("SELECT project_id FROM task WHERE id = ?1", [id], |r| r.get(0)).optional()?;
            if p.is_some() {
                return Ok(p);
            }
        }
    }
    if let Some(id) = cmd.args.get("id").or(cmd.args.get("task_id")).and_then(Value::as_str) {
        return Ok(tx.query_row("SELECT project_id FROM task WHERE id = ?1", [id], |r| r.get(0)).optional()?);
    }
    Ok(None)
}
