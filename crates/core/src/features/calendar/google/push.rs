//! The pusher (section 8): keeps each active link's calendar matching the
//! event rule.
//! - It makes a calendar named "Crewline: <workspace>" and writes the fence
//!   (this copy's instance_id and epoch) into its description, and reads the
//!   fence before each batch: another copy's fence pauses the link.
//! - It reads the log from the link's last seq, kept with the event id at
//!   that seq; when that id no longer matches (a restore or a power cut
//!   rolled seq back) it runs a full check.
//! - Task events map to their task; changes that are not task events (a
//!   project's key or name, a person's name, a renamed status, an archived
//!   or deleted project) map to the tasks they show on. Each task's
//!   content_hash is recomputed and only what differs is sent.
//! - Event ids come from task ids, so a retry never makes a duplicate.
//! - Before pushing, a link with "Bring date changes back from Google" on
//!   pulls (`pull`): date changes made in Google become task edits, which
//!   this push then sends on as Crewline's own. Links with nothing to push
//!   still pull at each pass of the worker.
//! - A full check (daily, after a reconnect, on "Check now") touches only
//!   Crewline's tagged events: other edits and deletions made in Google are
//!   put back, and events the person added stay.
//!
//! Pushes are not logged (section 5); link status changes are, as
//! google_link events.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;

use super::http::{GErr, Google};
use super::{Client, GoogleState};
use crate::api::AppKind;
use crate::error::{Error, Result};
use crate::features::calendar::events::{self, Set};
use crate::features::calendar::{service as cal, util};
use crate::service::{Actor, Service, Via};

fn system() -> Actor {
    Actor { user_id: None, via: Via::System, agent: None }
}

#[derive(Debug, Clone)]
pub struct Link {
    pub id: String,
    pub user_id: String,
    pub google_email: String,
    pub google_hd: Option<String>,
    pub calendar_id: Option<String>,
    pub selection: String,
    pub projects: Vec<String>,
    pub refresh_token: Option<String>,
    pub status: String,
    pub paused_reason: Option<String>,
    pub last_seq: Option<i64>,
    pub last_event_id: Option<String>,
    pub last_full_check_at: Option<String>,
    pub last_push_at: Option<String>,
    pub last_error: Option<String>,
    pub check_requested: bool,
    /// Google Calendar is on for this link (schema 16; every older link is).
    pub calendar_on: bool,
    /// Google Drive is on for this link.
    pub drive_on: bool,
    /// The scopes Google granted, space separated.
    pub scopes: Option<String>,
    /// "Bring date changes back from Google" (schema 18; on by default).
    pub two_way: bool,
    /// Google's token for the next incremental list of the calendar.
    pub sync_token: Option<String>,
    pub last_pull_at: Option<String>,
}

const LINK_COLS: &str =
    "id, user_id, google_email, calendar_id, selection, projects, refresh_token, status, paused_reason,
    last_seq, last_event_id, last_full_check_at, last_push_at, last_error, check_requested, google_hd,
    calendar_on, drive_on, scopes, two_way, sync_token, last_pull_at";

fn link_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Link> {
    let projects: String = r.get(5)?;
    Ok(Link {
        id: r.get(0)?,
        user_id: r.get(1)?,
        google_email: r.get(2)?,
        calendar_id: r.get(3)?,
        selection: r.get(4)?,
        projects: serde_json::from_str(&projects).unwrap_or_default(),
        refresh_token: r.get(6)?,
        status: r.get(7)?,
        paused_reason: r.get(8)?,
        last_seq: r.get(9)?,
        last_event_id: r.get(10)?,
        last_full_check_at: r.get(11)?,
        last_push_at: r.get(12)?,
        last_error: r.get(13)?,
        check_requested: r.get(14)?,
        google_hd: r.get(15)?,
        calendar_on: r.get(16)?,
        drive_on: r.get(17)?,
        scopes: r.get(18)?,
        two_way: r.get(19)?,
        sync_token: r.get(20)?,
        last_pull_at: r.get(21)?,
    })
}

pub fn link_of_user(c: &Connection, user_id: &str) -> Result<Option<Link>> {
    Ok(c.query_row(&format!("SELECT {LINK_COLS} FROM google_link WHERE user_id = ?1"), [user_id], link_row)
        .optional()?)
}

pub fn link(c: &Connection, id: &str) -> Result<Option<Link>> {
    Ok(c.query_row(&format!("SELECT {LINK_COLS} FROM google_link WHERE id = ?1"), [id], link_row).optional()?)
}

pub fn links(c: &Connection) -> Result<Vec<Link>> {
    let mut s = c.prepare(&format!("SELECT {LINK_COLS} FROM google_link ORDER BY created_at"))?;
    Ok(s.query_map([], link_row)?.collect::<rusqlite::Result<_>>()?)
}

/// The fence this copy writes: the instance's epoch (the server slice's,
/// D17), its counter and random part. A desktop file never restored is at
/// counter 0 with no random part.
pub fn epoch(c: &Connection) -> (i64, String) {
    crate::features::server::store::epoch(c).map(|e| (e.counter, e.nonce)).unwrap_or((0, String::new()))
}

pub fn fence_line(instance_id: &str, epoch: &(i64, String)) -> String {
    format!("crewline-fence: instance={instance_id} epoch={}:{}", epoch.0, epoch.1)
}

/// Reads a fence line: (instance id, epoch counter, epoch nonce).
pub fn parse_fence(description: &str) -> Option<(String, i64, String)> {
    let line = description.lines().find_map(|l| l.trim().strip_prefix("crewline-fence:"))?;
    let mut inst = None;
    let mut ep = None;
    for part in line.split_whitespace() {
        if let Some(v) = part.strip_prefix("instance=") {
            inst = Some(v.to_string());
        } else if let Some(v) = part.strip_prefix("epoch=") {
            let (n, nonce) = v.split_once(':').unwrap_or((v, ""));
            ep = Some((n.parse().ok()?, nonce.to_string()));
        }
    }
    let (n, nonce) = ep?;
    Some((inst?, n, nonce))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fence {
    /// Ours, or none, or an older one of ours: this copy writes.
    Ours,
    /// Ours but written before a restore: overwrite it.
    Older,
    Missing,
    /// Another copy updates this calendar.
    Other,
}

pub fn judge_fence(description: &str, instance_id: &str, mine: &(i64, String)) -> Fence {
    match parse_fence(description) {
        None => Fence::Missing,
        Some((inst, _, _)) if inst != instance_id => Fence::Other,
        Some((_, n, nonce)) if n == mine.0 && nonce == mine.1 => Fence::Ours,
        Some((_, n, _)) if n < mine.0 => Fence::Older,
        Some(_) => Fence::Other,
    }
}

pub fn calendar_name(workspace: &str) -> String {
    format!("Crewline: {workspace}")
}

pub fn calendar_description(workspace: &str, fence: &str) -> String {
    format!(
        "Tasks from the Crewline workspace \"{workspace}\". Crewline keeps this calendar up to date. Moving one of its events to other days changes the task's dates in Crewline (unless that is turned off in Crewline's settings); other changes made to its events here are put back, and events you add yourself stay.\n\n{fence}"
    )
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct PushReport {
    pub link_id: String,
    pub full: bool,
    pub inserted: usize,
    pub updated: usize,
    pub deleted: usize,
    pub unchanged: usize,
    /// What stopped it, if anything.
    pub stopped: Option<String>,
    /// Tasks whose dates came back from Google (two-way).
    pub pulled: usize,
    /// Date changes made in Google that Crewline did not take (the person
    /// may not edit the task, or it changed in Crewline too): their events
    /// are put back.
    pub pull_refused: usize,
}

struct Ctx<'a> {
    svc: &'a Service,
    st: &'a GoogleState,
    g: Google,
    client: Client,
    key: [u8; 32],
    instance_id: String,
    workspace: String,
    timezone: String,
    kind: AppKind,
    base_url: Option<String>,
}

/// Push state (not content, not logged: section 5).
fn record(svc: &Service, f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<()>) -> Result<()> {
    svc.store().write(f)
}

fn set_error(svc: &Service, link_id: &str, msg: Option<&str>) -> Result<()> {
    record(svc, |tx| {
        tx.execute("UPDATE google_link SET last_error = ?1 WHERE id = ?2", params![msg, link_id])?;
        Ok(())
    })
}

fn set_status(svc: &Service, link_id: &str, status: &str, reason: Option<&str>) -> Result<()> {
    svc.command(&system(), None, |w| cal::link_status(w, link_id, status, reason)).map(|_| ())
}

impl Ctx<'_> {
    /// An access token for the link, refreshed when needed. A refused
    /// refresh token turns the link to "reconnect".
    fn access(&self, l: &Link) -> std::result::Result<String, GErr> {
        {
            let cache = self.st.access.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((t, until)) = cache.get(&l.id)
                && *until > Instant::now() + Duration::from_secs(60)
            {
                return Ok(t.clone());
            }
        }
        let sealed = l.refresh_token.as_deref().ok_or_else(|| GErr::Auth("no token".into()))?;
        let refresh = super::open(&self.key, sealed, &l.user_id).map_err(|e| GErr::Auth(e.to_string()))?;
        let t = self.g.refresh(&self.client, &refresh)?;
        let mut cache = self.st.access.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(l.id.clone(), (t.access_token.clone(), Instant::now() + Duration::from_secs(t.expires_in)));
        Ok(t.access_token)
    }
}

fn ctx<'a>(svc: &'a Service, st: &'a GoogleState, kind: AppKind) -> Result<Option<Ctx<'a>>> {
    let dir = super::data_dir(svc.store());
    let (client, info, ws, base_url) = svc.store().read(|c| {
        Ok((
            super::client_for(c, &dir, kind, st)?,
            crate::ops::file_info(c)?,
            crate::service::query::workspace(c)?,
            super::workspace_url(c, kind)?,
        ))
    })?;
    let (Some(client), Some(ws)) = (client, ws) else { return Ok(None) };
    Ok(Some(Ctx {
        svc,
        st,
        g: Google::new(st.endpoints(), st.timing()),
        client,
        key: super::token_key(&dir)?,
        instance_id: info.instance_id.unwrap_or_default(),
        workspace: ws.name,
        timezone: ws.timezone,
        kind,
        base_url,
    }))
}

/// An access token for a link, for Google Drive. A token Google refuses
/// turns the link to "reconnect" (Calendar and Drive share it). Errors come
/// back in plain words, never with a token.
pub fn access_for(svc: &Service, st: &GoogleState, kind: AppKind, l: &Link) -> Result<(Google, String)> {
    let cx = ctx(svc, st, kind)?
        .ok_or_else(|| Error::Refused("The Google client was removed. Set it up again in Settings.".into()))?;
    match cx.access(l) {
        Ok(t) => Ok((Google::new(st.endpoints(), st.timing()), t)),
        Err(e) => Err(gerr(svc, st, &l.id, e)),
    }
}

/// A Google error as plain words; a refused token turns the link to
/// "reconnect".
pub fn gerr(svc: &Service, st: &GoogleState, link_id: &str, e: GErr) -> Error {
    match e {
        GErr::Auth(_) => {
            st.access.lock().unwrap_or_else(|e| e.into_inner()).remove(link_id);
            let msg = "Google no longer accepts Crewline's access. Choose Reconnect Google.";
            let _ = set_error(svc, link_id, Some(msg));
            let _ = set_status(svc, link_id, "reconnect", None);
            Error::Refused(msg.into())
        }
        GErr::NotFound => Error::Refused("That file is no longer in Google Drive.".into()),
        e if e.is_unreachable() => {
            Error::Refused(format!("Crewline couldn't reach Google Drive ({e}). Try again in a moment."))
        }
        e => Error::Refused(e.to_string()),
    }
}

/// The set of tasks a link sends, after the admin's policy and guest access.
pub(super) fn link_set(c: &Connection, l: &Link, kind: AppKind) -> Result<Option<Set>> {
    let (policy, _) = super::policy(c)?;
    if kind == AppKind::Server && policy == "off" {
        return Ok(None);
    }
    Ok(Some(match l.selection.as_str() {
        "projects" if kind == AppKind::Desktop || policy == "members_choose" => {
            let role: Option<String> =
                c.query_row("SELECT role FROM user WHERE id = ?1", [&l.user_id], |r| r.get(0)).optional()?;
            if role.as_deref() == Some("guest") {
                let mut stmt =
                    c.prepare("SELECT project_id FROM membership WHERE user_id = ?1 AND deleted_at IS NULL")?;
                let allowed: BTreeSet<String> =
                    stmt.query_map([&l.user_id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?;
                let filtered: Vec<String> = l.projects.iter().filter(|p| allowed.contains(*p)).cloned().collect();
                Set::Projects(filtered)
            } else {
                Set::Projects(l.projects.clone())
            }
        }
        _ => Set::Person(l.user_id.clone()),
    }))
}

/// Which tasks the log's events since `after` touch; None means "check
/// everything" (a timezone, policy, role or membership change).
pub fn affected_tasks(c: &Connection, after: i64) -> Result<Option<BTreeSet<String>>> {
    let mut out = BTreeSet::new();
    let mut s = c.prepare("SELECT entity_type, entity_id, changes FROM activity_event WHERE seq > ?1 ORDER BY seq")?;
    let mut rows = s.query([after])?;
    let tasks_of_project = |pid: &str, out: &mut BTreeSet<String>| -> Result<()> {
        let mut s = c.prepare("SELECT id FROM task WHERE project_id = ?1")?;
        for id in s.query_map([pid], |r| r.get::<_, String>(0))? {
            out.insert(id?);
        }
        Ok(())
    };
    while let Some(r) = rows.next()? {
        let et: String = r.get(0)?;
        let eid: String = r.get(1)?;
        let changes: String = r.get(2)?;
        let fields: Vec<String> = serde_json::from_str::<Vec<Value>>(&changes)
            .unwrap_or_default()
            .iter()
            .filter_map(|c| c["field"].as_str().map(str::to_string))
            .collect();
        match et.as_str() {
            "task" => {
                out.insert(eid);
            }
            "project" => {
                let shown = ["key", "name", "statuses", "status", "deleted_at"];
                if fields.iter().any(|f| shown.contains(&f.as_str())) {
                    tasks_of_project(&eid, &mut out)?;
                }
            }
            "user" => {
                if fields.iter().any(|f| f == "name" || f == "deleted_at") {
                    let mut s = c.prepare("SELECT id FROM task WHERE assignee_id = ?1")?;
                    for id in s.query_map([&eid], |r| r.get::<_, String>(0))? {
                        out.insert(id?);
                    }
                }
            }
            "workspace" => {
                if fields.iter().any(|f| f == "timezone" || f == "google_calendar" || f == "google_domain") {
                    return Ok(None);
                }
            }
            "membership" | "user_access" => return Ok(None),
            // Dependencies, comments, baselines, labels and holidays don't
            // show in calendar events.
            _ => {}
        }
    }
    Ok(Some(out))
}

/// Is the link's cursor still on the log it was read from?
fn cursor_ok(c: &Connection, l: &Link) -> Result<bool> {
    let (Some(seq), Some(id)) = (l.last_seq, l.last_event_id.as_deref()) else {
        return Ok(l.last_seq == Some(0));
    };
    let found: Option<String> =
        c.query_row("SELECT id FROM activity_event WHERE seq = ?1", [seq], |r| r.get(0)).optional()?;
    Ok(found.as_deref() == Some(id))
}

fn head(c: &Connection) -> Result<(i64, Option<String>)> {
    Ok(c.query_row("SELECT seq, id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| {
        Ok((r.get::<_, i64>(0)?, Some(r.get::<_, String>(1)?)))
    })
    .optional()?
    .unwrap_or((0, None)))
}

/// Does this link need a push now?
pub fn due(c: &Connection, l: &Link, full_every: chrono::Duration) -> Result<bool> {
    if l.status != "active" || !l.calendar_on {
        return Ok(false);
    }
    if l.check_requested || l.calendar_id.is_none() || full_check_due(l, full_every) {
        return Ok(true);
    }
    Ok(head(c)?.0 != l.last_seq.unwrap_or(-1) || !cursor_ok(c, l)?)
}

fn full_check_due(l: &Link, every: chrono::Duration) -> bool {
    match l.last_full_check_at.as_deref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()) {
        Some(t) => chrono::Utc::now().signed_duration_since(t) > every,
        None => true,
    }
}

fn differs(remote: &Value, body: &Value) -> bool {
    remote["status"].as_str() == Some("cancelled")
        || remote["summary"] != body["summary"]
        || remote["description"] != body["description"]
        || remote["start"]["date"] != body["start"]["date"]
        || remote["end"]["date"] != body["end"]["date"]
        || remote["transparency"].as_str().unwrap_or("opaque") != "transparent"
}

/// Pushes every link that is due. Errors are kept on each link. Before
/// that it reads the fence of paused links again when asked (at start, and
/// after this copy's epoch changed), and it finishes every Disconnect that
/// waits for Google and disconnects the link of anyone disabled or removed,
/// whatever that link's status.
pub fn push_due(svc: &Service, st: &GoogleState, kind: AppKind) -> Result<Vec<PushReport>> {
    let _one = st.pushing.lock().unwrap_or_else(|e| e.into_inner());
    if st.fences_due.swap(false, std::sync::atomic::Ordering::SeqCst) {
        recheck_fences(svc, st, kind)?;
    }
    let full_every = st.timing().full_check;
    // Links with something to push, and (false) links that only pull.
    let due_links: Vec<(Link, bool)> = svc.store().read(|c| {
        let mut out = Vec::new();
        for l in links(c)? {
            if l.status == DISCONNECTING || person_gone(c, &l.user_id)? || due(c, &l, full_every)? {
                out.push((l, true));
            } else if super::pull::wanted(&l) {
                out.push((l, false));
            }
        }
        Ok(out)
    })?;
    let mut out = Vec::new();
    for (l, pushing) in due_links {
        let r = push_link_locked(svc, st, kind, &l.id, false)?;
        // A pull that found nothing is not reported.
        if pushing || r.pulled > 0 || r.pull_refused > 0 || r.stopped.is_some() {
            out.push(r);
        }
    }
    Ok(out)
}

/// Pushes one link now; `full` forces a full check ("Check now").
pub fn push_link(svc: &Service, st: &GoogleState, kind: AppKind, link_id: &str, full: bool) -> Result<PushReport> {
    let _one = st.pushing.lock().unwrap_or_else(|e| e.into_inner());
    push_link_locked(svc, st, kind, link_id, full)
}

fn push_link_locked(svc: &Service, st: &GoogleState, kind: AppKind, link_id: &str, full: bool) -> Result<PushReport> {
    let mut report = PushReport { link_id: link_id.to_string(), ..Default::default() };
    let Some(l) = svc.store().read(|c| link(c, link_id))? else {
        return Err(Error::NotFound("Google link"));
    };
    // A Disconnect that could not reach Google: try it again.
    if l.status == DISCONNECTING {
        let why = l.paused_reason.clone().unwrap_or_else(|| "disconnected".into());
        let out = disconnect_locked(svc, st, kind, &system(), link_id, &why)?;
        report.stopped =
            Some(if out.pending { "still waiting for Google to disconnect" } else { "disconnected" }.into());
        return Ok(report);
    }
    // A person who was disabled or removed loses their link, as Disconnect
    // does (section 8), even if the command that disabled them didn't call
    // `features::calendar::disconnect_person`, and whatever the link's
    // status: a paused link's token is still valid at Google.
    if svc.store().read(|c| person_gone(c, &l.user_id))? {
        disconnect_locked(svc, st, kind, &system(), link_id, "person_disabled")?;
        report.stopped = Some("the person was disabled or removed".into());
        return Ok(report);
    }
    if l.status != "active" {
        report.stopped = Some(format!("the link is {}", l.status));
        return Ok(report);
    }
    if !l.calendar_on {
        report.stopped = Some("Google Calendar is off for this link".into());
        return Ok(report);
    }
    let Some(cx) = ctx(svc, st, kind)? else {
        report.stopped = Some("Google is not set up".into());
        set_error(svc, link_id, Some("The Google client was removed. Set it up again in Settings."))?;
        return Ok(report);
    };
    match run(&cx, &l, full, &mut report) {
        Ok(()) => {
            set_error(svc, link_id, None)?;
        }
        Err(GErr::Auth(m)) => {
            st.access.lock().unwrap_or_else(|e| e.into_inner()).remove(link_id);
            set_error(svc, link_id, Some("Google no longer accepts Crewline's access. Choose Reconnect Google."))?;
            set_status(svc, link_id, "reconnect", None)?;
            report.stopped = Some(format!("reconnect: {m}"));
        }
        Err(GErr::NotFound) => {
            set_error(svc, link_id, Some("The Crewline calendar was deleted in Google."))?;
            set_status(svc, link_id, "paused", Some("calendar_deleted"))?;
            report.stopped = Some("calendar deleted".into());
        }
        Err(e) => {
            let msg = e.to_string();
            set_error(svc, link_id, Some(&msg))?;
            report.stopped = Some(msg);
        }
    }
    Ok(report)
}

/// One push. Errors that mean "stop" come back as GErr.
fn run(cx: &Ctx<'_>, l: &Link, force_full: bool, report: &mut PushReport) -> std::result::Result<(), GErr> {
    let db = |e: Error| GErr::Other(e.to_string());
    let token = cx.access(l)?;
    let mine = cx.svc.store().read(|c| Ok(epoch(c))).map_err(db)?;
    let fence = fence_line(&cx.instance_id, &mine);
    let name = calendar_name(&cx.workspace);
    let description = calendar_description(&cx.workspace, &fence);
    // The calendar, and the fence.
    let mut full = force_full || l.check_requested;
    let mut ours = false;
    let cal_id = match &l.calendar_id {
        Some(id) => {
            let cal = cx.g.get_calendar(&token, id)?;
            match judge_fence(cal["description"].as_str().unwrap_or(""), &cx.instance_id, &mine) {
                Fence::Ours => {
                    if cal["summary"].as_str() != Some(name.as_str()) {
                        cx.g.patch_calendar(&token, id, &name, &description)?;
                    }
                    ours = true;
                }
                Fence::Missing | Fence::Older => {
                    // What this copy pushed may not be what the calendar
                    // holds (a restore): pulling starts again from scratch.
                    cx.g.patch_calendar(&token, id, &name, &description)?;
                    super::pull::forget_token(cx.svc, &l.id).map_err(db)?;
                    full = true;
                }
                Fence::Other => {
                    set_status(cx.svc, &l.id, "paused", Some("other_copy")).map_err(db)?;
                    report.stopped = Some("another copy updates this calendar".into());
                    return Ok(());
                }
            }
            id.clone()
        }
        None => {
            let id = cx.g.create_calendar(&token, &name, &description, &cx.timezone)?;
            let id2 = id.clone();
            record(cx.svc, |tx| {
                tx.execute(
                    "UPDATE google_link SET calendar_id = ?1, sync_token = NULL WHERE id = ?2",
                    params![id2, l.id],
                )?;
                Ok(())
            })
            .map_err(db)?;
            full = true;
            id
        }
    };
    // Date changes made in Google come back first, through the service, so
    // the push below sends them on as Crewline's own.
    let mut force: BTreeSet<String> = BTreeSet::new();
    if ours && l.two_way {
        let p = super::pull::pull(
            &super::pull::PullCx { svc: cx.svc, g: &cx.g, kind: cx.kind, instance_id: &cx.instance_id },
            &token,
            l,
            &cal_id,
        )?;
        report.pulled = p.applied;
        report.pull_refused = p.refused.len();
        force = p.refused;
    }
    if !full && force.is_empty() && !cx.svc.store().read(|c| due(c, l, cx.st.timing().full_check)).map_err(db)? {
        // Only a pull, and nothing came back: nothing to push.
        return Ok(());
    }
    let today = util::today();
    let (set, (head_seq, head_id), cursor_good, stale) = cx
        .svc
        .store()
        .read(|c| {
            Ok((link_set(c, l, cx.kind)?, head(c)?, cursor_ok(c, l)?, full_check_due(l, cx.st.timing().full_check)))
        })
        .map_err(db)?;
    if !cursor_good || stale {
        full = true;
    }
    let affected = if full {
        None
    } else {
        cx.svc.store().read(|c| affected_tasks(c, l.last_seq.unwrap_or(0))).map_err(db)?.map(|mut a| {
            a.extend(force.iter().cloned());
            a
        })
    };
    let full = full || affected.is_none();
    report.full = full;
    let pushed: HashMap<String, (String, String)> = cx
        .svc
        .store()
        .read(|c| {
            let mut s = c.prepare("SELECT task_id, event_id, content_hash FROM google_event WHERE link_id = ?1")?;
            let rows = s
                .query_map([&l.id], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, String>(2)?))))?
                .collect::<rusqlite::Result<HashMap<_, _>>>()?;
            Ok(rows)
        })
        .map_err(db)?;
    if full {
        let desired: Vec<events::CalEvent> = match &set {
            Some(s) => cx.svc.store().read(|c| events::events(c, s, today, cx.base_url.as_deref())).map_err(db)?,
            None => Vec::new(),
        };
        let remote = cx.g.list_tagged(&token, &cal_id, &cx.instance_id)?;
        let mut remote_by_task: HashMap<String, Value> = HashMap::new();
        for item in remote {
            if let Some(t) = item["extendedProperties"]["private"]["crewline_task"].as_str() {
                remote_by_task.insert(t.to_string(), item.clone());
            }
        }
        let mut keep = BTreeSet::new();
        for e in &desired {
            keep.insert(e.task_id.clone());
            let body = events::google_body(e, &cx.instance_id);
            let hash = events::content_hash(&body);
            let etag = match remote_by_task.get(&e.task_id) {
                Some(r) if !differs(r, &body) => {
                    report.unchanged += 1;
                    r["etag"].as_str().map(str::to_string)
                }
                Some(_) => {
                    report.updated += 1;
                    put(cx, &token, &cal_id, &body)?
                }
                None => {
                    report.inserted += 1;
                    upsert(cx, &token, &cal_id, &body)?
                }
            };
            save_event(cx.svc, &l.id, &e.task_id, &body, &hash, etag.as_deref()).map_err(db)?;
        }
        for (task_id, item) in &remote_by_task {
            if !keep.contains(task_id) {
                if let Some(eid) = item["id"].as_str() {
                    cx.g.delete_event(&token, &cal_id, eid)?;
                }
                report.deleted += 1;
            }
        }
        let gone: Vec<String> = pushed.keys().filter(|t| !keep.contains(*t)).cloned().collect();
        for t in gone {
            forget_event(cx.svc, &l.id, &t).map_err(db)?;
        }
    } else if let (Some(tasks), Some(s)) = (affected, &set) {
        for task_id in tasks {
            let e = cx
                .svc
                .store()
                .read(|c| events::event_for_task(c, s, &task_id, today, cx.base_url.as_deref()))
                .map_err(db)?;
            match (e, pushed.get(&task_id)) {
                (Some(e), prev) => {
                    let body = events::google_body(&e, &cx.instance_id);
                    let hash = events::content_hash(&body);
                    if prev.is_some_and(|(_, h)| *h == hash) && !force.contains(&task_id) {
                        report.unchanged += 1;
                        continue;
                    }
                    let etag = if prev.is_some() {
                        report.updated += 1;
                        put(cx, &token, &cal_id, &body)?
                    } else {
                        report.inserted += 1;
                        upsert(cx, &token, &cal_id, &body)?
                    };
                    save_event(cx.svc, &l.id, &task_id, &body, &hash, etag.as_deref()).map_err(db)?;
                }
                (None, Some((eid, _))) => {
                    cx.g.delete_event(&token, &cal_id, eid)?;
                    forget_event(cx.svc, &l.id, &task_id).map_err(db)?;
                    report.deleted += 1;
                }
                (None, None) => {}
            }
        }
    }
    let now = crate::clock::now();
    record(cx.svc, |tx| {
        tx.execute(
            "UPDATE google_link SET last_seq = ?1, last_event_id = ?2, last_push_at = ?3,
               last_full_check_at = CASE WHEN ?4 THEN ?3 ELSE last_full_check_at END,
               check_requested = CASE WHEN ?4 THEN 0 ELSE check_requested END
             WHERE id = ?5",
            params![head_seq, head_id, now, full, l.id],
        )?;
        Ok(())
    })
    .map_err(db)?;
    Ok(())
}

/// Inserts an event; if its id exists already (pushed before, or deleted in
/// Google), replaces it instead.
fn upsert(cx: &Ctx<'_>, token: &str, cal: &str, body: &Value) -> std::result::Result<Option<String>, GErr> {
    match cx.g.insert_event(token, cal, body) {
        Err(GErr::Conflict) => cx.g.update_event(token, cal, body["id"].as_str().unwrap_or_default(), body),
        other => other,
    }
}

fn put(cx: &Ctx<'_>, token: &str, cal: &str, body: &Value) -> std::result::Result<Option<String>, GErr> {
    match cx.g.update_event(token, cal, body["id"].as_str().unwrap_or_default(), body) {
        Err(GErr::NotFound) => upsert(cx, token, cal, body),
        other => other,
    }
}

fn save_event(svc: &Service, link_id: &str, task_id: &str, body: &Value, hash: &str, etag: Option<&str>) -> Result<()> {
    let eid = body["id"].as_str().unwrap_or_default().to_string();
    svc.store().write(|tx| {
        tx.execute(
            "INSERT INTO google_event (link_id, task_id, event_id, content_hash, etag, pushed_at, pushed_start, pushed_end)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (link_id, task_id) DO UPDATE SET event_id = ?3, content_hash = ?4, etag = ?5, pushed_at = ?6,
               pushed_start = ?7, pushed_end = ?8",
            params![
                link_id,
                task_id,
                eid,
                hash,
                etag,
                crate::clock::now(),
                body["start"]["date"].as_str(),
                body["end"]["date"].as_str()
            ],
        )?;
        Ok(())
    })
}

fn forget_event(svc: &Service, link_id: &str, task_id: &str) -> Result<()> {
    svc.store().write(|tx| {
        tx.execute("DELETE FROM google_event WHERE link_id = ?1 AND task_id = ?2", params![link_id, task_id])?;
        Ok(())
    })
}

/// A link whose Disconnect waits for Google: it no longer pushes, and keeps
/// its token until Google has its events removed and the token revoked.
/// `paused_reason` holds why it was disconnected.
pub const DISCONNECTING: &str = "disconnecting";

#[derive(Debug, Default, Serialize)]
pub struct Disconnected {
    pub events_removed: usize,
    /// Crewline's access at Google is gone (revoked now, or already dead).
    pub revoked: bool,
    /// Google could not be reached: the link stopped, and keeps its token
    /// until the pusher finishes this Disconnect.
    pub pending: bool,
    /// Plain words for the window.
    pub message: String,
}

/// Disconnect (section 8): reads the fence; on a link this copy still
/// updates, deletes Crewline's tagged events, revokes the token at Google
/// and forgets it. The calendar stays, and the message says why. On a link
/// another copy now updates, it only forgets the token here. Best effort
/// only where Google answers: if it already refuses the token, the events
/// stay. When Google can't be reached, nothing is forgotten: the link stops
/// ("disconnecting") and the pusher tries again until Google answers, so
/// the token is never left valid at Google.
pub fn disconnect(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    actor: &Actor,
    link_id: &str,
    why: &str,
) -> Result<Disconnected> {
    let _one = st.pushing.lock().unwrap_or_else(|e| e.into_inner());
    disconnect_locked(svc, st, kind, actor, link_id, why)
}

/// Does this Disconnect end only the Calendar part, keeping the link for
/// Drive? Only the panel's Disconnect ("disconnected") and the admin's
/// policy do; offboarding, a move and "Revoke every ..." end the whole link.
/// Then Crewline removes its events but keeps the link and its access, and
/// revokes nothing: Google's grant is one per account and client, so a
/// revoke would end Drive too.
fn calendar_only(l: &Link, why: &str) -> bool {
    l.drive_on && l.calendar_on && matches!(why, "disconnected" | "policy")
}

/// What Disconnect managed at Google, when Google answered.
struct AtGoogle {
    /// The fence is this copy's (or there is no calendar left).
    ours: bool,
    /// Google refused the token: Crewline's access was already removed.
    refused: bool,
    /// Another answer from Google that stopped part of it.
    problem: Option<String>,
}

/// Removes Crewline's tagged events from a calendar this copy updates.
fn remove_events(
    cx: &Ctx<'_>,
    token: &str,
    cal: &str,
    at: &mut AtGoogle,
    out: &mut Disconnected,
) -> std::result::Result<(), GErr> {
    let mine = cx.svc.store().read(|c| Ok(epoch(c))).map_err(|e| GErr::Other(e.to_string()))?;
    let v = match cx.g.get_calendar(token, cal) {
        Ok(v) => v,
        Err(GErr::NotFound) => return Ok(()),
        Err(e) => return Err(e),
    };
    if judge_fence(v["description"].as_str().unwrap_or(""), &cx.instance_id, &mine) == Fence::Other {
        at.ours = false;
        return Ok(());
    }
    let items = match cx.g.list_tagged(token, cal, &cx.instance_id) {
        Ok(items) => items,
        Err(GErr::NotFound) => return Ok(()),
        Err(e) => return Err(e),
    };
    for item in items {
        if let Some(eid) = item["id"].as_str() {
            cx.g.delete_event(token, cal, eid)?;
            out.events_removed += 1;
        }
    }
    Ok(())
}

/// Disconnect's part at Google. Err only when Google could not be reached.
fn at_google(cx: &Ctx<'_>, l: &Link, revoke: bool, out: &mut Disconnected) -> std::result::Result<AtGoogle, GErr> {
    let mut at = AtGoogle { ours: true, refused: false, problem: None };
    let step = match cx.access(l) {
        Ok(token) => match &l.calendar_id {
            Some(cal) => remove_events(cx, &token, cal, &mut at, out),
            None => Ok(()),
        },
        Err(e) => Err(e),
    };
    match step {
        Ok(()) => {}
        Err(e) if e.is_unreachable() => return Err(e),
        Err(GErr::Auth(_)) => at.refused = true,
        Err(e) => at.problem = Some(e.to_string()),
    }
    // Revoke even when the token was refused: Google answers an already
    // dead token with 400, which `revoke` takes as done.
    if at.ours
        && revoke
        && let Some(sealed) = &l.refresh_token
        && let Ok(refresh) = super::open(&cx.key, sealed, &l.user_id)
    {
        match cx.g.revoke(&refresh) {
            Ok(()) => out.revoked = true,
            Err(e) if e.is_unreachable() => return Err(e),
            Err(e) => {
                at.problem.get_or_insert(e.to_string());
            }
        }
    }
    Ok(at)
}

fn disconnect_locked(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    actor: &Actor,
    link_id: &str,
    why: &str,
) -> Result<Disconnected> {
    let Some(l) = svc.store().read(|c| link(c, link_id))? else {
        return Err(Error::NotFound("Google link"));
    };
    // A Disconnect tried again keeps the reason it was first asked for.
    let why = match (l.status == DISCONNECTING, l.paused_reason.as_deref()) {
        (true, Some(first)) => first.to_string(),
        _ => why.to_string(),
    };
    let mut out = Disconnected::default();
    let only_calendar = calendar_only(&l, &why);
    let cx = ctx(svc, st, kind)?;
    // Another copy's fence on the calendar: only forget the token here.
    let mut other_copy = l.status == "paused" && l.paused_reason.as_deref() == Some("other_copy");
    if let (Some(cx), false) = (&cx, other_copy) {
        match at_google(cx, &l, !only_calendar, &mut out) {
            Err(e) => {
                // Google could not be reached: keep the link and its token,
                // stop pushing, and try again at the next push.
                let msg = e.to_string();
                svc.command(actor, None, |w| cal::link_status(w, link_id, DISCONNECTING, Some(&why)))?;
                set_error(svc, link_id, Some(&msg))?;
                out.pending = true;
                out.message = "Crewline couldn't reach Google, so it isn't disconnected yet. It has stopped sending tasks to your calendar, and will remove its events and revoke its access as soon as Google answers.".into();
                return Ok(out);
            }
            Ok(at) => {
                other_copy = !at.ours;
                let removed = format!(
                    "Removed {} event{} Crewline had added.",
                    out.events_removed,
                    if out.events_removed == 1 { "" } else { "s" }
                );
                out.message = if !at.ours {
                    "Another copy of this workspace now updates that calendar, so Crewline only forgot its access here."
                        .into()
                } else if at.refused {
                    "Google no longer accepts Crewline's access, so its events stay in your Google calendar; remove them there if you like.".into()
                } else if let Some(p) = at.problem {
                    format!(
                        "{removed} Google refused part of Disconnect ({p}), so some of Crewline's events may stay in your Google calendar; remove them there if you like."
                    )
                } else {
                    format!(
                        "{removed} The calendar \"{}\" stays in your Google account, because events you added to it yourself are yours; delete it in Google Calendar if you no longer need it.",
                        calendar_name(&cx.workspace)
                    )
                };
            }
        }
    } else if other_copy {
        out.message = "Crewline forgot its access here. Another copy of this workspace updates that calendar.".into();
    } else {
        out.message =
            "Crewline forgot its access here. Its events stay in your Google calendar; remove them there if you like."
                .into();
    }
    if !only_calendar {
        st.access.lock().unwrap_or_else(|e| e.into_inner()).remove(link_id);
    }
    // Keep the calendar's id (never a token), so connecting the same Google
    // account again adopts this calendar instead of making a second one.
    if let (Some(cal_id), false) = (&l.calendar_id, other_copy) {
        let (uid, email, cal_id) = (l.user_id.clone(), l.google_email.clone(), cal_id.clone());
        record(svc, move |tx| {
            tx.execute(
                "INSERT INTO google_calendar_kept (user_id, google_email, calendar_id, kept_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (user_id) DO UPDATE SET google_email = ?2, calendar_id = ?3, kept_at = ?4",
                params![uid, email, cal_id, crate::clock::now()],
            )?;
            Ok(())
        })?;
    }
    if only_calendar {
        out.revoked = false;
        out.message.push_str(" Crewline keeps its access for Google Drive.");
        svc.command(actor, None, |w| cal::link_calendar_off(w, link_id, &why))?;
    } else {
        svc.command(actor, None, |w| cal::link_forget(w, link_id, &why))?;
    }
    Ok(out)
}

/// Is this person disabled or removed?
fn person_gone(c: &Connection, user_id: &str) -> Result<bool> {
    let row: Option<(Option<String>, i64)> = c
        .query_row("SELECT deleted_at, disabled FROM user WHERE id = ?1", [user_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match row {
        Some((deleted, disabled)) => deleted.is_some() || disabled != 0,
        None => true,
    })
}

/// Disconnects one person's link, as Disconnect does: for offboarding
/// (disabling or removing a person). None when they had no link.
pub fn disconnect_person(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    actor: &Actor,
    user_id: &str,
    why: &str,
) -> Result<Option<Disconnected>> {
    let _one = st.pushing.lock().unwrap_or_else(|e| e.into_inner());
    match svc.store().read(|c| link_of_user(c, user_id))? {
        Some(l) => disconnect_locked(svc, st, kind, actor, &l.id, why).map(Some),
        None => Ok(None),
    }
}

/// Disconnects every link: "Revoke every API token and calendar link", the
/// lost-or-stolen revoke (2.7), and before any move off this machine, while
/// this copy still holds the tokens (D23).
pub fn disconnect_all(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    actor: &Actor,
    why: &str,
) -> Result<Vec<Disconnected>> {
    let _one = st.pushing.lock().unwrap_or_else(|e| e.into_inner());
    let all = svc.store().read(links)?;
    let mut out = Vec::new();
    for l in all {
        out.push(disconnect_locked(svc, st, kind, actor, &l.id, why)?);
    }
    Ok(out)
}

/// After a restore: every link runs a full check at its next push, and
/// takes its calendar over through the fence (section 8, 9.6).
pub fn request_check_all(svc: &Service) -> Result<()> {
    let ids: Vec<String> = svc.store().read(|c| Ok(links(c)?.into_iter().map(|l| l.id).collect()))?;
    for id in ids {
        request_check(svc, &id)?;
    }
    Ok(())
}

/// Re-reads the fence of links another copy paused, and resumes those this
/// copy now owns (at each start, and when this copy's epoch changes: both
/// through `GoogleState::fences_due`, which `push_due` reads).
pub fn recheck_fences(svc: &Service, st: &GoogleState, kind: AppKind) -> Result<()> {
    let paused: Vec<Link> = svc.store().read(|c| {
        Ok(links(c)?
            .into_iter()
            .filter(|l| l.status == "paused" && l.paused_reason.as_deref() == Some("other_copy"))
            .collect())
    })?;
    if paused.is_empty() {
        return Ok(());
    }
    let Some(cx) = ctx(svc, st, kind)? else { return Ok(()) };
    let mine = svc.store().read(|c| Ok(epoch(c)))?;
    for l in paused {
        let (Ok(token), Some(cal)) = (cx.access(&l), &l.calendar_id) else { continue };
        if let Ok(v) = cx.g.get_calendar(&token, cal)
            && judge_fence(v["description"].as_str().unwrap_or(""), &cx.instance_id, &mine) != Fence::Other
        {
            svc.command(&system(), None, |w| {
                cal::link_status(w, &l.id, "active", None)?;
                cal::link_request_check(w, &l.id)
            })?;
        }
    }
    Ok(())
}

/// After the admin (`actor`) changed the policy: links it no longer allows
/// are disconnected; links narrowed to "My tasks" get a full check.
pub fn apply_policy(svc: &Service, st: &GoogleState, kind: AppKind, actor: &Actor) -> Result<Vec<String>> {
    if kind == AppKind::Desktop {
        return Ok(Vec::new());
    }
    let (policy, domain) = svc.store().read(super::policy)?;
    let all = svc.store().read(links)?;
    let mut removed = Vec::new();
    for l in all {
        let refused = policy == "off" || !super::domain_ok(domain.as_deref(), &l.google_email, l.google_hd.as_deref());
        if refused && l.calendar_on {
            disconnect(svc, st, kind, actor, &l.id, "policy")?;
            removed.push(l.id);
        } else if policy == "my_tasks" && l.selection == "projects" {
            svc.command(actor, None, |w| cal::link_selection(w, &l.id, "mine", &[]))?;
        }
    }
    Ok(removed)
}

/// "Make the calendar again", for a link paused because its calendar was
/// deleted in Google; refused for any other link.
pub fn recreate(svc: &Service, actor: &Actor, link_id: &str) -> Result<()> {
    svc.command(actor, None, |w| cal::link_recreate(w, link_id))
}

/// Saves a confirmed link and revokes the token it replaces. A different
/// Google account from the link's own ends that link first, as Disconnect
/// does (its events leave the old account's calendar, its token is revoked,
/// and that calendar is kept for the old account), and starts a new one.
pub fn save_confirmed(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    actor: &Actor,
    dir: &Path,
    c: &super::oauth::Confirmed,
) -> Result<String> {
    let shares_grant = actor
        .user_id
        .as_deref()
        .and_then(|u| svc.store().read(|x| link_of_user(x, u)).ok().flatten())
        .is_some_and(|l| l.google_email.eq_ignore_ascii_case(&c.email));
    let saved = save_confirmed_inner(svc, st, kind, actor, dir, c);
    if saved.is_err() && !shares_grant {
        // Nothing was kept, so the token Google gave goes back (never when
        // it shares the grant of the person's link: that would end it too).
        let _ = Google::new(st.endpoints(), st.timing()).revoke(&c.refresh_token);
    }
    saved
}

fn save_confirmed_inner(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    actor: &Actor,
    dir: &Path,
    c: &super::oauth::Confirmed,
) -> Result<String> {
    let refresh = c.refresh_token.as_str();
    let user_id = actor.user_id.clone().ok_or_else(|| Error::Refused("Set up the workspace first".into()))?;
    let existing = svc.store().read(|x| link_of_user(x, &user_id))?;
    // Calendar and Drive share one Google account: adding one to a link
    // of another account is refused, never a silent switch.
    if let Some(old) = &existing
        && !old.google_email.eq_ignore_ascii_case(&c.email)
        && (c.purpose == super::oauth::Purpose::Drive || old.drive_on)
    {
        let other = if old.drive_on && c.purpose == super::oauth::Purpose::Calendar {
            "Google Drive"
        } else {
            "Google Calendar"
        };
        return Err(Error::Refused(format!(
            "{other} is connected as {}, and Crewline uses one Google account for both. Choose {} on Google's page, or disconnect {other} first.",
            old.google_email, old.google_email
        )));
    }
    if let Some(old) = existing
        && !old.google_email.eq_ignore_ascii_case(&c.email)
    {
        let out = disconnect(svc, st, kind, actor, &old.id, "account_changed")?;
        if out.pending {
            return Err(Error::Refused(format!(
                "Crewline couldn't reach Google to disconnect {} first, so it kept nothing for {}. Connect again in a moment.",
                old.google_email, c.email
            )));
        }
    }
    let key = super::token_key(dir)?;
    let sealed = super::seal(&key, refresh, &user_id)?;
    let saved = svc.command(actor, None, |w| {
        cal::link_save(
            w,
            &cal::LinkInput {
                user_id: &user_id,
                google_email: &c.email,
                google_hd: c.hd.as_deref(),
                selection: &c.selection,
                projects: &c.projects,
                refresh_token_enc: &sealed,
                purpose: c.purpose.as_str(),
                scopes: &c.scopes,
            },
        )
    })?;
    if let Some((token, exp)) = c.access.clone() {
        st.access
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(saved.id.clone(), (token.clone(), Instant::now() + Duration::from_secs(exp)));
        if !saved.reconnected && c.purpose == super::oauth::Purpose::Calendar {
            adopt_kept(svc, st, &saved.id, &user_id, &c.email, &token)?;
        }
    }
    // The token it replaces is not revoked: Google keeps one grant per
    // account and client, and the new token belongs to it, so revoking the
    // old one would end the new one too. A token Google already refused is
    // dead anyway.
    Ok(saved.id)
}

/// A new link of a person who disconnected before takes the calendar their
/// old link used, when it is still there in the same Google account and no
/// other copy's fence is on it. The full check then puts its events back.
fn adopt_kept(svc: &Service, st: &GoogleState, link_id: &str, user_id: &str, email: &str, token: &str) -> Result<()> {
    let kept: Option<(String, String)> = svc.store().read(|c| {
        Ok(c.query_row(
            "SELECT google_email, calendar_id FROM google_calendar_kept WHERE user_id = ?1",
            [user_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
    })?;
    let Some((kept_email, cal_id)) = kept else { return Ok(()) };
    if !kept_email.eq_ignore_ascii_case(email) {
        return Ok(());
    }
    let (instance_id, mine) =
        svc.store().read(|c| Ok((crate::ops::file_info(c)?.instance_id.unwrap_or_default(), epoch(c))))?;
    let g = Google::new(st.endpoints(), st.timing());
    let usable = match g.get_calendar(token, &cal_id) {
        Ok(v) => judge_fence(v["description"].as_str().unwrap_or(""), &instance_id, &mine) != Fence::Other,
        Err(_) => false,
    };
    record(svc, |tx| {
        if usable {
            tx.execute(
                "UPDATE google_link SET calendar_id = ?1, sync_token = NULL WHERE id = ?2 AND calendar_id IS NULL",
                params![cal_id, link_id],
            )?;
        }
        tx.execute("DELETE FROM google_calendar_kept WHERE user_id = ?1", [user_id])?;
        Ok(())
    })
}

/// Asks for a full check of one link and wakes the worker.
pub fn request_check(svc: &Service, link_id: &str) -> Result<()> {
    svc.command(&system(), None, |w| cal::link_request_check(w, link_id))
}
