//! Live updates (plan, sections 5 and 7, M1 "Live and audit"): one SSE
//! stream carrying every committed event, from this process or any other.
//!
//! One pump per process polls `PRAGMA data_version` on its own connection
//! (it changes whenever another connection commits, the CLI and `crewline
//! mcp` included), reads the log past its cursor and broadcasts each event.
//! Before broadcasting it brings notifications up to date, so a window that
//! refetches its bell on an event sees the new ones. Reminders are not
//! events: when the pump adds any, it sends a "refresh" instead.
//!
//! SSE ids are `<epoch>:<seq>:<event_id>`. A reconnecting window sends
//! Last-Event-ID; it is replayed what it missed only when the epoch matches
//! and the event at that seq still has that id. Otherwise it is told to
//! reload, so a restored file never replays another history onto a page.

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use tokio::sync::broadcast;

use super::service::notify;
use crate::api::App;
use crate::api::handlers::{ApiError, blocking, service};
use crate::error::Result;

/// How often the pump looks at `data_version`.
const POLL: Duration = Duration::from_millis(200);
/// How long the pump waits after an error before it reads again.
const RETRY: Duration = Duration::from_secs(2);
/// How often reminders (due tomorrow, overdue) are checked.
const REMINDERS: Duration = Duration::from_secs(600);
/// The most events one reconnect replays; past that the window reloads.
const MAX_REPLAY: i64 = 2000;

/// One committed event, as the stream sends it: ids and kinds only. Windows
/// refetch what they show through the normal API.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub seq: i64,
    pub id: String,
    pub project_id: Option<String>,
    pub entity_type: String,
    pub entity_id: String,
    pub action: String,
    pub batch_id: Option<String>,
    pub actor_id: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Msg {
    Change(String, Change),
    /// The file was swapped (a restore): windows reload.
    Reload(String),
    /// Something windows show changed without an event (a reminder was
    /// added): they refetch, as after any change.
    Refresh(String),
}

pub struct Hub {
    tx: broadcast::Sender<Msg>,
    running: AtomicBool,
    /// Held while a window reads the head and, the first time, starts the
    /// pump from it: the pump then never starts past a head a window was
    /// given, so no event between the two is lost.
    start: Mutex<()>,
}

impl Default for Hub {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(1024);
        Hub { tx, running: AtomicBool::new(false), start: Mutex::new(()) }
    }
}

/// Where the pump has read the log to: a seq, the event id there, and the
/// file's epoch.
#[derive(Clone, Debug)]
struct Cursor {
    seq: i64,
    id: String,
    epoch: String,
}

impl Hub {
    /// Reads the head with `c` and, on the first call in this process,
    /// starts the pump from that head. Returns the head (seq, event id) and
    /// the epoch. The caller subscribes before calling, so it receives every
    /// event after the head it is given.
    fn head_and_start(&self, app: &Arc<App>, c: &Connection) -> Result<(i64, String, String)> {
        let _held = self.start.lock().unwrap_or_else(|e| e.into_inner());
        let (seq, id) = head(c)?;
        let ep = epoch(c);
        if !self.running.swap(true, Ordering::SeqCst) {
            let weak = Arc::downgrade(app);
            let from = Cursor { seq, id: id.clone(), epoch: ep.clone() };
            let started = std::thread::Builder::new().name("crewline-live".into()).spawn(move || pump(weak, from));
            if started.is_err() {
                self.running.store(false, Ordering::SeqCst);
            }
        }
        Ok((seq, id, ep))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Msg> {
        self.tx.subscribe()
    }

    /// Tells every open window to refetch what it shows, for a change that
    /// is not an event (the scheduler added reminders).
    pub fn refresh(&self, why: &str) {
        let _ = self.tx.send(Msg::Refresh(why.to_string()));
    }

    /// Starts the cross-process live pump if it isn't running yet, so
    /// subscribers (like S1 poke) receive changes from other processes too.
    pub fn ensure_started(&self, app: &Arc<App>, c: &Connection) -> Result<()> {
        let _ = self.head_and_start(app, c)?;
        Ok(())
    }
}

/// The file's epoch (plan, D17): the restore counter and its random part.
/// Until a build adds `instance.epoch_counter` and `epoch_nonce`, every
/// file is epoch "0"; the event-id check still catches a rolled-back log.
pub fn epoch(c: &Connection) -> String {
    c.query_row("SELECT epoch_counter || '.' || epoch_nonce FROM instance LIMIT 1", [], |r| r.get::<_, String>(0))
        .ok()
        .map(|s| s.replace(':', "."))
        .unwrap_or_else(|| "0".into())
}

fn head(c: &Connection) -> Result<(i64, String)> {
    Ok(c.query_row("SELECT seq, id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .unwrap_or((0, String::new())))
}

fn changes_after(c: &Connection, seq: i64, limit: i64) -> Result<Vec<Change>> {
    let mut stmt = c.prepare(
        "SELECT seq, id, project_id, entity_type, entity_id, action, batch_id, actor_id
         FROM activity_event WHERE seq > ?1 ORDER BY seq LIMIT ?2",
    )?;
    let rows = stmt.query_map([seq, limit], |r| {
        Ok(Change {
            seq: r.get(0)?,
            id: r.get(1)?,
            project_id: r.get(2)?,
            entity_type: r.get(3)?,
            entity_id: r.get(4)?,
            action: r.get(5)?,
            batch_id: r.get(6)?,
            actor_id: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn sse_id(epoch: &str, c: &Change) -> String {
    format!("{epoch}:{}:{}", c.seq, c.id)
}

struct Pump {
    /// The store the cursor belongs to, to notice a swapped file. A Weak
    /// keeps the allocation, so the comparison can't be fooled by a reused
    /// address. None until the first look.
    store: Option<Weak<crate::db::Store>>,
    /// The pump's own read connection; dropped after an error and opened
    /// again, keeping the cursor, so no event is skipped.
    conn: Option<Connection>,
    data_version: i64,
    at: Cursor,
}

/// One look at the file; broadcasts what is new.
fn step(app: &App, p: &mut Pump, tx: &broadcast::Sender<Msg>, remind: bool) -> Result<()> {
    let Some(svc) = app.service() else {
        // Recovery: nothing to read until a restore brings a file back.
        p.conn = None;
        return Ok(());
    };
    let store = svc.store_arc();
    let mut swapped = false;
    match &p.store {
        Some(w) if std::ptr::eq(w.as_ptr(), Arc::as_ptr(&store)) => {}
        Some(_) => swapped = true,
        None => {}
    }
    if swapped || p.store.is_none() {
        p.store = Some(Arc::downgrade(&store));
    }
    if swapped {
        p.conn = None;
    }
    if p.conn.is_none() {
        let conn = crate::db::connect(svc.store().path())?;
        conn.pragma_update(None, "query_only", "ON")?;
        p.conn = Some(conn);
        p.data_version = -1;
    }
    let conn = p.conn.as_ref().expect("pump connection");
    if swapped {
        // The file was swapped under us (a restore): start at its end.
        let (seq, id) = head(conn)?;
        p.at = Cursor { seq, id, epoch: epoch(conn) };
        let _ = tx.send(Msg::Reload("The workspace was restored from a backup".into()));
    }
    let dv: i64 = conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
    let changed = dv != p.data_version;
    if (remind || changed) && notify::reminders_at(svc.store(), chrono::Utc::now())? > 0 {
        // A new due date, or a new day, made a reminder due. Reminders are
        // not events, so nothing else would tell the windows' bells.
        let _ = tx.send(Msg::Refresh("reminders".into()));
    }
    if !changed {
        return Ok(());
    }
    // Our own writes (notifications) move data_version too; read it again so
    // they don't cause another pass.
    notify::process(svc.store())?;
    p.data_version = conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
    let ep = epoch(conn);
    if p.at.seq > 0 {
        let there: Option<String> =
            conn.query_row("SELECT id FROM activity_event WHERE seq = ?1", [p.at.seq], |r| r.get(0)).optional()?;
        if there.as_deref() != Some(p.at.id.as_str()) || ep != p.at.epoch {
            let (seq, id) = head(conn)?;
            p.at = Cursor { seq, id, epoch: ep };
            let _ = tx.send(Msg::Reload("The workspace's history changed (a restore)".into()));
            return Ok(());
        }
    }
    loop {
        let batch = changes_after(conn, p.at.seq, 500)?;
        let Some(last) = batch.last() else { break };
        p.at.seq = last.seq;
        p.at.id = last.id.clone();
        let full = batch.len() == 500;
        for c in batch {
            let _ = tx.send(Msg::Change(sse_id(&p.at.epoch, &c), c));
        }
        if !full {
            break;
        }
    }
    Ok(())
}

fn pump(weak: Weak<App>, from: Cursor) {
    let mut p = Pump { store: None, conn: None, data_version: -1, at: from };
    let mut last_reminder: Option<Instant> = None;
    loop {
        let Some(app) = weak.upgrade() else { return };
        let remind = last_reminder.is_none_or(|t| t.elapsed() >= REMINDERS);
        if remind {
            last_reminder = Some(Instant::now());
        }
        let tx = app.slices.team.live.tx.clone();
        let failed = match step(&app, &mut p, &tx, remind) {
            Ok(()) => false,
            Err(e) => {
                eprintln!("crewline: live updates: {e}");
                // Read again on a fresh connection, from the same cursor.
                p.conn = None;
                true
            }
        };
        drop(app);
        std::thread::sleep(if failed { RETRY } else { POLL });
    }
}

fn change_event(id: &str, c: &Change) -> SseEvent {
    SseEvent::default().event("change").id(id).data(serde_json::to_string(c).unwrap_or_default())
}

/// GET /api/events/live: the stream. Replaces M0's /api/live probe. A
/// guest's stream carries only events of their own projects (the server
/// slice's role rules).
pub async fn stream(
    State(app): State<Arc<App>>,
    crate::api::CurrentActor(actor): crate::api::CurrentActor,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    use futures_util::StreamExt;
    use tokio::sync::broadcast::error::RecvError;

    let svc = service(&app)?;
    let within = {
        let s2 = svc.clone();
        blocking(move || s2.store().read(|c| crate::features::server::roles::scope_for(c, &actor))).await?
    };
    let shows = move |c: &Change| crate::features::server::roles::in_scope(&within, c.project_id.as_deref());
    let shows2 = shows.clone();
    // Subscribe first, then read the head: every event after that head is
    // then either replayed below or received here.
    let rx = app.slices.team.live.subscribe();
    let last = headers.get("last-event-id").and_then(|v| v.to_str().ok()).map(str::to_string);

    // What to send first: a replay of what was missed, or a hello at the
    // head, or a reload when the window's id belongs to another history.
    let app2 = app.clone();
    let (first, from_seq) = blocking(move || {
        svc.store().read(|c| {
            let (hseq, hid, ep) = app2.slices.team.live.head_and_start(&app2, c)?;
            let hello = || {
                SseEvent::default()
                    .event("hello")
                    .id(format!("{ep}:{hseq}:{hid}"))
                    .data(serde_json::json!({ "epoch": ep, "seq": hseq }).to_string())
            };
            let Some(last) = last else { return Ok((vec![hello()], hseq)) };
            let parts: Vec<&str> = last.splitn(3, ':').collect();
            let (lep, lseq, lid) = match parts.as_slice() {
                [e, s, i] => (*e, s.parse::<i64>().unwrap_or(-1), *i),
                _ => ("", -1, ""),
            };
            let matches = lep == ep
                && lseq >= 0
                && lseq <= hseq
                && (lseq == 0
                    || c.query_row("SELECT id FROM activity_event WHERE seq = ?1", [lseq], |r| r.get::<_, String>(0))
                        .optional()?
                        .as_deref()
                        == Some(lid));
            if !matches || hseq - lseq > MAX_REPLAY {
                let reload = SseEvent::default().event("reload").data("This window's copy is out of date");
                return Ok((vec![reload, hello()], hseq));
            }
            let missed = changes_after(c, lseq, MAX_REPLAY)?;
            let upto = missed.last().map(|m| m.seq).unwrap_or(lseq);
            Ok((missed.iter().filter(|m| shows2(m)).map(|m| change_event(&sse_id(&ep, m), m)).collect(), upto))
        })
    })
    .await?;

    let rest = futures_util::stream::unfold((rx, from_seq, shows), |(mut rx, mut sent, shows)| async move {
        loop {
            match rx.recv().await {
                Ok(Msg::Change(id, c)) => {
                    if c.seq <= sent {
                        continue;
                    }
                    sent = c.seq;
                    if !shows(&c) {
                        continue;
                    }
                    return Some((Ok::<_, Infallible>(change_event(&id, &c)), (rx, sent, shows)));
                }
                Ok(Msg::Reload(why)) => {
                    return Some((Ok(SseEvent::default().event("reload").data(why)), (rx, sent, shows)));
                }
                Ok(Msg::Refresh(why)) => {
                    return Some((Ok(SseEvent::default().event("refresh").data(why)), (rx, sent, shows)));
                }
                Err(RecvError::Lagged(_)) => {
                    // Too slow to keep up: the window refetches everything.
                    return Some((Ok(SseEvent::default().event("refresh").data("lagged")), (rx, sent, shows)));
                }
                Err(RecvError::Closed) => return None,
            }
        }
    });
    let stream = futures_util::stream::iter(first.into_iter().map(Ok::<_, Infallible>)).chain(rest);
    let mut res = Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))).into_response();
    let h = res.headers_mut();
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    h.insert("cache-control", HeaderValue::from_static("no-cache"));
    Ok(res)
}
