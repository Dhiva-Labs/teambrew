//! One team's editable copy (docs/dev/SYNC.md, 12.5): where a command goes
//! (straight to the authority, or the outbox and the working copy), pushing
//! the outbox in order, and recovery. S1's engine owns the worker loop; it
//! calls [`TeamCopy::sync`] at its step 4 (push) and 5 (pull).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use super::outbox::{NewRow, Outbox};
use super::transport::{CallError, PushTransport};
use super::undo::Stack;
use super::working::Working;
use super::{ConfirmedCopy, Paths, commands};
use crate::clock;
use crate::error::{Error, Result};
use crate::features::sync_s2::error::SyncError;
use crate::features::sync_s2::hooks::{DeviceIdentity, Hooks};
use crate::features::sync_s2::protocol::{
    self, Command, EventRef, Hold, PreviewRequest, PushRequest, PushResult, ResolveRequest, ResolveResponse, Status,
};

/// What happened to one submitted command.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Submitted {
    /// Online: the authority applied it; the confirmed copy has it now.
    Applied { client_op_id: String, events: Vec<EventRef>, keys: std::collections::BTreeMap<String, i64> },
    /// Online: the authority held it for the person.
    Held { client_op_id: String, hold: Box<Hold> },
    /// Online: the authority refused it; the form shows why.
    Rejected { client_op_id: String, reason: String },
    /// Offline, or behind a backlog: in the outbox and the working copy.
    Queued { client_op_id: String },
}

impl Submitted {
    pub fn client_op_id(&self) -> &str {
        match self {
            Submitted::Applied { client_op_id, .. }
            | Submitted::Held { client_op_id, .. }
            | Submitted::Rejected { client_op_id, .. }
            | Submitted::Queued { client_op_id } => client_op_id,
        }
    }
}

/// What one push of the outbox did.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PushReport {
    pub sent: usize,
    pub applied: usize,
    pub held: usize,
    pub rejected: usize,
    pub retry: usize,
    pub reachable: bool,
    /// Set when the authority is locked or sealed (409 `locked`).
    pub locked: Option<String>,
    /// Any other error the authority answered the push with; nothing in
    /// that push ran and the outbox is as it was. S1's step acts on the
    /// code: `epoch_changed` resets, `revoked` and `copy_not_allowed` wipe,
    /// `update_needed` stops with the update message.
    #[serde(skip)]
    pub error: Option<SyncError>,
}

pub struct TeamCopy {
    pub paths: Paths,
    /// The team's name, for messages.
    pub team: String,
    pub device: DeviceIdentity,
    pub outbox: Outbox,
    confirmed: Arc<dyn ConfirmedCopy>,
    transport: Arc<dyn PushTransport>,
    hooks: Hooks,
    working: Working,
    reachable: AtomicBool,
    /// `read_edit` or `read_only`: what the authority allows now (5.1).
    level: Mutex<String>,
    locked: Mutex<Option<String>>,
    undo: Mutex<Stack>,
    last_try: Mutex<Option<Instant>>,
    /// One push at a time.
    pushing: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn open_read(path: &Path) -> Result<Connection> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    c.busy_timeout(std::time::Duration::from_secs(15))?;
    Ok(c)
}

impl TeamCopy {
    /// Opens one team's editable copy and recovers its working copy (12.4:
    /// at start). The confirmed copy must exist (S1 built it).
    pub fn open(
        paths: Paths,
        team: &str,
        device: DeviceIdentity,
        confirmed: Arc<dyn ConfirmedCopy>,
        transport: Arc<dyn PushTransport>,
        hooks: Hooks,
    ) -> Result<TeamCopy> {
        let outbox = Outbox::open(&paths.outbox(), &paths.instance_id, &device.user_id, &device.device_id)?;
        let level = device.level.clone();
        let copy = TeamCopy {
            working: Working::new(paths.clone()),
            paths,
            team: team.to_string(),
            device,
            outbox,
            confirmed,
            transport,
            hooks,
            reachable: AtomicBool::new(true),
            level: Mutex::new(level),
            locked: Mutex::new(None),
            undo: Mutex::new(Stack::default()),
            last_try: Mutex::new(None),
            pushing: Mutex::new(()),
        };
        copy.recover()?;
        Ok(copy)
    }

    pub fn hooks(&self) -> &Hooks {
        &self.hooks
    }

    pub fn reachable(&self) -> bool {
        self.reachable.load(Ordering::SeqCst)
    }

    /// S1's engine reports reachability here (hello, pull or poke).
    pub fn set_reachable(&self, yes: bool) {
        self.reachable.store(yes, Ordering::SeqCst);
        if !yes {
            *lock(&self.last_try) = None;
        }
    }

    pub fn level(&self) -> String {
        lock(&self.level).clone()
    }

    /// The level S1 learned from the last pull or sign-in.
    pub fn set_level(&self, level: &str) {
        *lock(&self.level) = level.to_string();
    }

    pub fn locked(&self) -> Option<String> {
        lock(&self.locked).clone()
    }

    pub fn has_working_copy(&self) -> bool {
        self.working.exists()
    }

    /// A read connection on the confirmed copy.
    pub fn confirmed_conn(&self) -> Result<Connection> {
        open_read(&self.paths.replica())
    }

    /// Reads the copy the view serves: the working copy while commands are
    /// pending (`pending = true`), else the confirmed copy.
    pub fn read<T>(&self, include_pending: bool, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        if include_pending && self.working.exists() {
            let svc = self.working.ensure(&self.outbox, &self.hooks, &self.device)?;
            return svc.store().read(f);
        }
        f(&self.confirmed_conn()?)
    }

    /// 12.4: the working copy must match the outbox, else it is rebuilt;
    /// with nothing pending it goes.
    pub fn recover(&self) -> Result<()> {
        self.working.recover(&self.outbox, &self.hooks, &self.device, false)
    }

    /// After S1's pull: with commands pending, a pull that changed anything
    /// rebuilds the working copy (12.4); with none, it goes.
    pub fn after_pull(&self, changed: bool) -> Result<()> {
        let pending = !self.outbox.is_empty()?;
        self.working.recover(&self.outbox, &self.hooks, &self.device, changed && pending)
    }

    fn check_level(&self) -> Result<()> {
        if self.level() != "read_edit" {
            return Err(Error::Refused(format!("{}'s admin allows read-only copies", self.team)));
        }
        if let Some(why) = self.locked() {
            return Err(Error::Refused(why));
        }
        Ok(())
    }

    /// 12.5 `submit`: online, straight to the authority; offline or behind
    /// a backlog, into the outbox and the working copy.
    pub fn submit(&self, cmd: Command) -> Result<Submitted> {
        self.submit_with(cmd, false)
    }

    fn submit_with(&self, mut cmd: Command, keep_base: bool) -> Result<Submitted> {
        self.check_level()?;
        if protocol::current_version(&cmd.cmd).is_none() {
            return Err(Error::Invalid(format!("{} is not a command", cmd.cmd)));
        }
        let op = clock::new_id();
        cmd.client_at = Some(clock::now());
        if self.reachable() && self.outbox.is_empty()? && !self.working.exists() {
            if let Some(done) = self.submit_online(&op, &mut cmd, keep_base)? {
                if let Submitted::Applied { events, .. } = &done {
                    let mut undo = lock(&self.undo);
                    undo.push(&op);
                    undo.applied(&op, events);
                }
                return Ok(done);
            }
            // No answer: the row is queued, and the offline path shows it.
            self.working.ensure(&self.outbox, &self.hooks, &self.device)?;
            lock(&self.undo).push(&op);
            return Ok(Submitted::Queued { client_op_id: op });
        }
        let confirmed = self.confirmed_conn()?;
        let env = super::working::Env { outbox: &self.outbox, hooks: &self.hooks, device: &self.device };
        self.working.run_local(&env, &confirmed, &op, cmd, keep_base)?;
        lock(&self.undo).push(&op);
        if self.reachable() {
            // A backlog: send it now, in order.
            let _ = self.sync();
        }
        Ok(Submitted::Queued { client_op_id: op })
    }

    /// The online path. Ok(None) when the authority did not answer and the
    /// command stays queued.
    fn submit_online(&self, op: &str, cmd: &mut Command, keep_base: bool) -> Result<Option<Submitted>> {
        let c = self.confirmed_conn()?;
        if !keep_base {
            cmd.base = commands::base_for(&c, self.hooks.schedule.as_ref(), cmd)?;
        }
        cmd.seen_row_seq = commands::seen_row_seq(&c, &cmd.base)?;
        if protocol::is_bulk(&cmd.cmd) {
            let req = PreviewRequest { cmd: cmd.cmd.clone(), cmd_v: cmd.cmd_v, args: cmd.args.clone() };
            match self.transport.preview(&req) {
                Ok(p) => {
                    cmd.preview_hash = Some(p.preview_hash);
                    cmd.preview_count = Some(p.count);
                }
                Err(CallError::Unreachable(_)) => {
                    self.set_reachable(false);
                    return self.queue_unsent(op, cmd, &c);
                }
                Err(CallError::Sync(e)) => return Err(Error::Invalid(e.message)),
            }
        }
        let summary = commands::summary(&c, cmd);
        drop(c);
        self.outbox.enqueue(&NewRow {
            client_op_id: op,
            command: cmd,
            batch_ref: op,
            summary: &summary,
            state: "sending",
        })?;
        let done = {
            // One push at a time, but never across the pull: S1's worker
            // answers the pull with its own step, whose push_outbox takes
            // this lock.
            let _guard = lock(&self.pushing);
            self.push_online(op)?
        };
        if matches!(done, Some(Submitted::Applied { .. })) {
            self.pull_and_recover();
        }
        Ok(done)
    }

    /// Sends the one online command and reads its answer. The caller holds
    /// `pushing`.
    fn push_online(&self, op: &str) -> Result<Option<Submitted>> {
        let mut renumbered = false;
        loop {
            let row = self.outbox.row(op)?.ok_or(Error::NotFound("command"))?;
            let req = PushRequest { client_id: row.client_id.clone(), commands: vec![row.to_push()] };
            let e = match self.transport.push(&req) {
                Ok(resp) => {
                    self.answered();
                    let Some(r) = resp.results.into_iter().find(|r| r.client_op_id == op) else {
                        self.outbox.set_state(op, "queued")?;
                        return Ok(None);
                    };
                    return match r.status {
                        Status::Applied => {
                            self.outbox.remove(op)?;
                            Ok(Some(Submitted::Applied { client_op_id: op.into(), events: r.events, keys: r.keys }))
                        }
                        Status::Held => {
                            self.outbox.remove(op)?;
                            let hold = r.hold.ok_or_else(|| Error::Invalid("a held answer without its hold".into()))?;
                            self.outbox.cache_hold(&hold)?;
                            Ok(Some(Submitted::Held { client_op_id: op.into(), hold: Box::new(hold) }))
                        }
                        Status::Rejected => {
                            self.outbox.remove(op)?;
                            Ok(Some(Submitted::Rejected {
                                client_op_id: op.into(),
                                reason: r.reason.unwrap_or_else(|| "Rejected".into()),
                            }))
                        }
                        Status::Retry => {
                            self.outbox.record(&[r], 0)?;
                            Ok(None)
                        }
                    };
                }
                Err(CallError::Unreachable(_)) => {
                    self.set_reachable(false);
                    self.outbox.set_state(op, "queued")?;
                    return Ok(None);
                }
                Err(CallError::Sync(e)) => e,
            };
            // A lineage the authority can't continue: a new client_id, then
            // the same command once more (client_op_id dedupes it).
            if !renumbered && matches!(e.code.as_str(), "client_state_mismatch" | "out_of_order") {
                renumbered = true;
                self.outbox.renumber(&clock::new_id())?;
                continue;
            }
            // A busy authority is no answer: the command stays queued.
            if e.status >= 500 {
                self.outbox.set_state(op, "queued")?;
                return Ok(None);
            }
            // Nothing in the request ran (6.11): the form shows why, and
            // nothing stays queued.
            self.outbox.withdraw(op)?;
            if e.code == "locked" {
                return Err(Error::Refused(self.set_locked(&e)));
            }
            return Err(Error::Refused(e.message));
        }
    }

    /// The preview could not be asked: queue the command as it is, offline.
    fn queue_unsent(&self, op: &str, cmd: &Command, c: &Connection) -> Result<Option<Submitted>> {
        let summary = commands::summary(c, cmd);
        self.outbox.enqueue(&NewRow {
            client_op_id: op,
            command: cmd,
            batch_ref: op,
            summary: &summary,
            state: "queued",
        })?;
        Ok(None)
    }

    fn pull_quietly(&self) -> bool {
        match self.confirmed.pull() {
            Ok(changed) => changed,
            Err(_) => {
                self.set_reachable(false);
                false
            }
        }
    }

    /// A pull outside S1's step (after an online apply, a resolution or an
    /// undo's lookup). With commands pending, what it brought is rebuilt
    /// into the working copy before the view reads it again (12.4): S1's
    /// next step may pull nothing new and keep the copy as it is.
    fn pull_and_recover(&self) -> bool {
        let changed = self.pull_quietly();
        if changed && self.after_pull(true).is_err() {
            // The next read rebuilds it instead, and shows the error there.
            let _ = self.working.mark_stale();
        }
        changed
    }

    /// The authority answered a push: it is reachable, and not locked.
    fn answered(&self) {
        self.set_reachable(true);
        *lock(&self.locked) = None;
    }

    /// 409 `locked`: new edits stop until a push is answered again.
    fn set_locked(&self, e: &SyncError) -> String {
        let why = format!("{} is read-only: {}", self.team, e.message);
        *lock(&self.locked) = Some(why.clone());
        why
    }

    /// 12.5, step 4: what a push error means for the outbox.
    fn on_push_error(&self, e: &SyncError) -> Result<()> {
        match e.code.as_str() {
            // Rows the authority has no trace of can't be resent under this
            // lineage: a new client_id, and client_op_id dedupes the rest.
            "client_state_mismatch" | "out_of_order" => self.outbox.renumber(&clock::new_id()),
            "locked" => {
                self.set_locked(e);
                Ok(())
            }
            _ => Err(Error::Refused(e.message.clone())),
        }
    }

    /// 12.5 `push_outbox`: sends the outbox in local_seq order, records each
    /// result, then pulls and recovers or discards the working copy.
    pub fn sync(&self) -> Result<PushReport> {
        let mut report = self.push_outbox()?;
        if report.reachable && report.error.is_none() {
            let changed = self.pull_quietly();
            report.reachable = self.reachable();
            if report.reachable {
                self.refresh_holds();
            }
            self.working.recover(&self.outbox, &self.hooks, &self.device, changed && !self.outbox.is_empty()?)?;
        }
        Ok(report)
    }

    pub fn push_outbox(&self) -> Result<PushReport> {
        let _guard = lock(&self.pushing);
        let mut report = PushReport { reachable: true, ..Default::default() };
        let mut renumbered = false;
        loop {
            let rows = self.outbox.sendable(protocol::MAX_PUSH)?;
            if rows.is_empty() {
                if self.locked().is_some() && report.sent == 0 {
                    self.probe_lock(&mut report)?;
                }
                break;
            }
            let client_id = self.outbox.client_id()?;
            // After a renumber every row carries the new client_id.
            let rows: Vec<_> = rows.into_iter().take_while(|r| r.client_id == client_id).collect();
            let req = PushRequest { client_id, commands: rows.iter().map(|r| r.to_push()).collect() };
            for r in &rows {
                self.outbox.set_state(&r.client_op_id, "sending")?;
            }
            let connected_ms = {
                let mut last = lock(&self.last_try);
                let ms = last.map(|t| t.elapsed().as_millis() as i64).unwrap_or(0);
                *last = Some(Instant::now());
                ms
            };
            let answer = self.transport.push(&req);
            super::fault::hit("after_push_response");
            match answer {
                Ok(resp) => {
                    self.answered();
                    report.sent += resp.results.len();
                    let mut stop = false;
                    for r in &resp.results {
                        match r.status {
                            Status::Applied => report.applied += 1,
                            Status::Held => report.held += 1,
                            Status::Rejected => report.rejected += 1,
                            Status::Retry => {
                                report.retry += 1;
                                stop = true;
                            }
                        }
                    }
                    // The working copy is disposable: one that can't be
                    // marked goes, and is built again from the outbox.
                    if resp.results.iter().any(|r| matches!(r.status, Status::Held | Status::Rejected))
                        && self.working.mark_stale().is_err()
                    {
                        self.working.discard()?;
                    }
                    self.record(&resp.results, connected_ms)?;
                    for r in &rows {
                        if resp.results.iter().all(|x| x.client_op_id != r.client_op_id) {
                            self.outbox.set_state(&r.client_op_id, "queued")?;
                        }
                    }
                    if stop || resp.results.is_empty() {
                        break;
                    }
                }
                Err(CallError::Unreachable(_)) => {
                    self.set_reachable(false);
                    for r in &rows {
                        self.outbox.set_state(&r.client_op_id, "queued")?;
                    }
                    report.reachable = false;
                    break;
                }
                Err(CallError::Sync(e)) => {
                    for r in &rows {
                        self.outbox.set_state(&r.client_op_id, "queued")?;
                    }
                    if matches!(e.code.as_str(), "client_state_mismatch" | "out_of_order") && !renumbered {
                        renumbered = true;
                        self.on_push_error(&e)?;
                        continue;
                    }
                    if e.code == "locked" {
                        self.on_push_error(&e)?;
                        report.locked = self.locked();
                        break;
                    }
                    report.error = Some(e);
                    break;
                }
            }
        }
        Ok(report)
    }

    /// Locked, with nothing to send: an empty push asks whether the lock
    /// is still there (a cancelled move lifts it), and sends nothing.
    fn probe_lock(&self, report: &mut PushReport) -> Result<()> {
        let req = PushRequest { client_id: self.outbox.client_id()?, commands: Vec::new() };
        match self.transport.push(&req) {
            Ok(_) => self.answered(),
            Err(CallError::Unreachable(_)) => {
                self.set_reachable(false);
                report.reachable = false;
            }
            Err(CallError::Sync(e)) if e.code == "locked" => {
                self.set_locked(&e);
            }
            Err(CallError::Sync(e)) => report.error = Some(e),
        }
        report.locked = self.locked();
        Ok(())
    }

    fn record(&self, results: &[PushResult], connected_ms: i64) -> Result<()> {
        self.outbox.record(results, connected_ms)?;
        let mut undo = lock(&self.undo);
        for r in results.iter().filter(|r| r.status == Status::Applied) {
            undo.applied(&r.client_op_id, &r.events);
        }
        Ok(())
    }

    /// Fetches the person's holds into the hold cache (12.3), so "Needs
    /// your decision" shows offline too.
    pub fn refresh_holds(&self) {
        if let Ok(h) = self.transport.holds(true) {
            let _ = self.outbox.cache_holds(&h);
        }
    }

    /// Settles a hold. Needs a connection (6.13) and a `read_edit` copy.
    pub fn resolve(&self, hold_id: &str, req: &ResolveRequest) -> std::result::Result<ResolveResponse, CallError> {
        if self.level() != "read_edit" {
            return Err(CallError::Sync(SyncError::new(
                409,
                "read_only_copy",
                format!("{}'s admin allows read-only copies", self.team),
            )));
        }
        let out = self.transport.resolve(hold_id, req)?;
        self.refresh_holds();
        if !out.events.is_empty() {
            self.pull_and_recover();
        }
        Ok(out)
    }

    /// 9.2 steps 2, 4 and 5 for S2: the export of pending changes comes
    /// first; then the working copy goes, the outbox stays, and its commands
    /// are renumbered under a new client_id. S1 archives the confirmed copy
    /// and builds the new one; the outbox is then pushed (step 8).
    pub fn reset(&self) -> Result<super::pending::PendingExport> {
        let export = super::pending::export_pending(self)?;
        self.working.discard()?;
        self.outbox.renumber(&clock::new_id())?;
        lock(&self.undo).clear();
        Ok(export)
    }

    /// Ctrl+Z (12.10): the newest batch made in this window, as one `undo`
    /// command whose base is the values that batch set.
    pub fn undo(&self) -> Result<Submitted> {
        let entry = lock(&self.undo).pop().ok_or_else(|| Error::Refused("Nothing to undo".into()))?;
        let events = self.batch_events(&entry)?;
        let super::undo::Inverse { steps, base, skipped } = super::undo::inverse(&events);
        if steps.is_empty() {
            let what = if skipped.is_empty() { "That change".to_string() } else { skipped.join(" and ") };
            return Err(Error::Refused(format!("{what} can't be undone with Ctrl+Z; use History")));
        }
        let mut cmd = Command::new("undo", serde_json::json!({"of_client_op_id": entry.client_op_id, "steps": steps}));
        cmd.base = base;
        let out = self.submit_with(cmd, true)?;
        // The undo itself is not undone by the next Ctrl+Z. Only an applied
        // or queued undo was put on the stack; a held or rejected one was
        // not, and the batch before it stays next.
        lock(&self.undo).forget(out.client_op_id());
        Ok(out)
    }

    fn batch_events(&self, entry: &super::undo::Entry) -> Result<Vec<super::undo::Ev>> {
        if !entry.event_ids.is_empty() {
            let found = super::undo::events_by_id(&self.confirmed_conn()?, &entry.event_ids)?;
            if found.len() == entry.event_ids.len() {
                return Ok(found);
            }
            self.pull_and_recover();
            return super::undo::events_by_id(&self.confirmed_conn()?, &entry.event_ids);
        }
        Ok(self.working.read(|c| super::working::pending_events(c, &entry.client_op_id))?.unwrap_or_default())
    }

    /// Turning the copy off, or a wipe (7.7, 9.4): the working copy and the
    /// outbox go. Call after the export was offered.
    pub fn delete_files(&self) -> Result<()> {
        self.working.discard()?;
        for ext in ["", "-wal", "-shm"] {
            let f = format!("{}{ext}", self.paths.outbox().display());
            if Path::new(&f).exists() {
                std::fs::remove_file(&f)?;
            }
        }
        Ok(())
    }

    /// Counts for the header badge and `sync.team`: pending, held, failed.
    pub fn counts(&self) -> Result<(i64, i64, i64)> {
        self.outbox.counts()
    }
}
