//! `GET /api/sync/v1/snapshot` (SYNC.md, 6.7): every row the person may see
//! and every visible event, as JSON Lines, streamed from one read
//! transaction. The device validates each line and never opens the stream
//! as a SQLite file.
//!
//! Lines: a header, then rows table by table in [`feed::FEED_TABLES`] order,
//! then events in seq order, then an `end` line with the counts. A stream
//! without its `end` line is incomplete and the device drops it.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;

use super::auth::DeviceCaller;
use super::device::Caller;
use super::{epoch, feed, level, service};
use crate::api::App;
use crate::clock;
use crate::error::Result;
use crate::features::sync_s1::error::SyncError;
use crate::features::sync_s1::protocol::{SnapshotHeader, SnapshotLine};

/// Writes the snapshot's lines to `emit`, which answers false to stop (the
/// device went away). Run it inside one read transaction.
pub fn produce(c: &Connection, caller: &Caller, emit: &mut dyn FnMut(&SnapshotLine) -> bool) -> Result<()> {
    let protocol = caller.protocol;
    let head = epoch::head(c)?;
    let workspace_id: String = c.query_row("SELECT id FROM workspace LIMIT 1", [], |r| r.get(0))?;
    let header = SnapshotLine::Header(SnapshotHeader {
        protocol,
        instance_id: epoch::instance_id(c)?,
        workspace_id,
        epoch: epoch::current(c)?,
        user_id: caller.user_id.clone(),
        access_version: level::access_version(c, &caller.user_id)?,
        level: caller.level,
        head_seq: head.seq,
        head_event_id: head.event_id.clone(),
        at: clock::now(),
        tables: feed::header_tables(protocol),
    });
    if !emit(&header) {
        return Ok(());
    }
    let _visible = feed::visible_projects(c, &caller.user_id);
    let mut rows = 0u64;
    for (table, cols) in feed::tables(protocol) {
        let sql = format!("SELECT {} FROM {table} ORDER BY id", feed::select_list(c, table, cols)?);
        let mut stmt = c.prepare(&sql)?;
        let mut q = stmt.query([])?;
        while let Some(r) = q.next()? {
            let row = feed::row_json(r, cols)?;
            rows += 1;
            if !emit(&SnapshotLine::Row { table: table.to_string(), row }) {
                return Ok(());
            }
        }
    }
    let fields = feed::event_fields(protocol);
    let sql = format!(
        "SELECT {} FROM activity_event WHERE entity_type IN ({}) AND seq <= ?1 ORDER BY seq",
        feed::select_list(c, "activity_event", &fields)?,
        feed::event_types_sql()
    );
    let mut stmt = c.prepare(&sql)?;
    let mut q = stmt.query([head.seq])?;
    let mut events = 0u64;
    while let Some(r) = q.next()? {
        if let Some(event) = feed::event_json(r, &fields, protocol)? {
            events += 1;
            if !emit(&SnapshotLine::Event { event }) {
                return Ok(());
            }
        }
    }
    emit(&SnapshotLine::End { rows, events });
    Ok(())
}

/// Runs [`produce`] in one read transaction on `c`.
pub fn produce_in_transaction(
    c: &Connection,
    caller: &Caller,
    emit: &mut dyn FnMut(&SnapshotLine) -> bool,
) -> Result<()> {
    c.execute_batch("BEGIN")?;
    let out = produce(c, caller, emit);
    let _ = c.execute_batch("ROLLBACK");
    out
}

/// Streams the snapshot on its own read-only connection, never one of the
/// store's pooled readers, so a device that reads slowly can't hold up the
/// authority's other reads. At most [`super::MAX_SNAPSHOTS`] stream at once,
/// and one whose device stops reading ends after
/// [`super::SNAPSHOT_STALL`], freeing its place and its read transaction.
pub async fn handler(State(app): State<Arc<App>>, caller: DeviceCaller) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let settings = super::settings(&app);
    let stall = settings.snapshot_stall();
    let permit = settings
        .snapshots
        .clone()
        .try_acquire_owned()
        .map_err(|_| SyncError::unavailable("The team is sending other offline copies; trying again shortly."))?;
    let conn = crate::db::connect(svc.store().path()).map_err(SyncError::from)?;
    conn.pragma_update(None, "query_only", "ON").map_err(SyncError::from)?;
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);
    let caller: Caller = caller.0;
    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut stalled = false;
        let out = produce_in_transaction(&conn, &caller, &mut |line| match serde_json::to_string(line) {
            Ok(mut s) => {
                s.push('\n');
                match rt.block_on(tx.send_timeout(s, stall)) {
                    Ok(()) => true,
                    Err(tokio::sync::mpsc::error::SendTimeoutError::Timeout(_)) => {
                        stalled = true;
                        false
                    }
                    Err(tokio::sync::mpsc::error::SendTimeoutError::Closed(_)) => false,
                }
            }
            Err(_) => false,
        });
        if let Err(e) = out {
            eprintln!("crewline: snapshot stopped: {e}");
        } else if stalled {
            eprintln!("crewline: a snapshot stopped: its device read nothing for {} s", stall.as_secs());
        }
    });
    let stream =
        futures_util::stream::unfold(
            rx,
            |mut rx| async move { rx.recv().await.map(|s| (Ok::<_, std::io::Error>(s), rx)) },
        );
    Ok((
        [(header::CONTENT_TYPE, "application/x-ndjson"), (header::CACHE_CONTROL, "no-store")],
        Body::from_stream(stream),
    )
        .into_response())
}
