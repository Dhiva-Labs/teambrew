//! `POST /api/sync/v1/pull` (SYNC.md, 6.8): the rows and events after a
//! cursor, paged, or `reset` or `rebuild`.
//!
//! Checks, in order: another instance, another epoch, a cursor past the
//! head, a cursor whose event id does not match (all `reset`), then a
//! changed access_version (`rebuild`). A page ends on a seq boundary: it
//! holds every feed row with `row_seq` in `(after, to_seq]` and every visible
//! event in that range, where `to_seq` is the page-size-th seq after `after`
//! in the whole log, or the head. Each event stamps at most one row, so a
//! page holds at most page-size rows.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension};

use super::device::Caller;
use super::{epoch, feed, level};
use crate::error::Result;
use crate::features::sync_s1::protocol::{Page, PullRequest, PullResponse, ResetWhy};

/// Rows per page (plan, 2.8: about 5,000).
pub const PAGE_SIZE: usize = 5000;

/// Answers one pull request, in one read transaction on `c`.
pub fn pull(c: &Connection, caller: &Caller, req: &PullRequest, page_size: usize) -> Result<PullResponse> {
    c.execute_batch("BEGIN")?;
    let out = pull_in(c, caller, req, page_size);
    let _ = c.execute_batch("ROLLBACK");
    out
}

fn pull_in(c: &Connection, caller: &Caller, req: &PullRequest, page_size: usize) -> Result<PullResponse> {
    let current = epoch::current(c)?;
    let head = epoch::head(c)?;
    let reset = |why| Ok(PullResponse::Reset { why, epoch: current.clone(), head_seq: head.seq });
    if req.cursor.instance_id != epoch::instance_id(c)? {
        return reset(ResetWhy::Instance);
    }
    if req.cursor.epoch != current {
        return reset(ResetWhy::Epoch);
    }
    if req.cursor.seq > head.seq || req.after.seq > head.seq || req.after.seq < req.cursor.seq {
        return reset(ResetWhy::PastHead);
    }
    for (seq, id) in [(req.cursor.seq, &req.cursor.event_id), (req.after.seq, &req.after.event_id)] {
        let found = if seq == 0 { None } else { epoch::event_id_at(c, seq)? };
        if &found != id {
            return reset(ResetWhy::EventMismatch);
        }
    }
    let access_version = level::access_version(c, &caller.user_id)?;
    if req.access_version != access_version {
        return Ok(PullResponse::Rebuild { access_version });
    }

    let from = req.after.seq;
    let offset = page_size.saturating_sub(1) as i64;
    let to: Option<i64> = c
        .query_row(
            "SELECT seq FROM activity_event WHERE seq > ?1 ORDER BY seq LIMIT 1 OFFSET ?2",
            rusqlite::params![from, offset],
            |r| r.get(0),
        )
        .optional()?;
    let to_seq = to.unwrap_or(head.seq).max(from);
    let to_event_id = if to_seq == head.seq { head.event_id.clone() } else { epoch::event_id_at(c, to_seq)? };

    let _visible = feed::visible_projects(c, &caller.user_id);
    let mut rows = BTreeMap::new();
    for (table, cols) in feed::tables(caller.protocol) {
        let sql = format!(
            "SELECT {} FROM {table} WHERE row_seq > ?1 AND row_seq <= ?2 ORDER BY row_seq, id",
            feed::select_list(c, table, cols)?
        );
        let mut stmt = c.prepare(&sql)?;
        let list =
            stmt.query_map([from, to_seq], |r| feed::row_json(r, cols))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.insert(table.to_string(), list);
    }
    let fields = feed::event_fields(caller.protocol);
    let sql = format!(
        "SELECT {} FROM activity_event WHERE seq > ?1 AND seq <= ?2 AND entity_type IN ({}) ORDER BY seq",
        feed::select_list(c, "activity_event", &fields)?,
        feed::event_types_sql()
    );
    let mut stmt = c.prepare(&sql)?;
    let mut events = Vec::new();
    let mut q = stmt.query([from, to_seq])?;
    while let Some(r) = q.next()? {
        if let Some(e) = feed::event_json(r, &fields, caller.protocol)? {
            events.push(e);
        }
    }
    Ok(PullResponse::Rows(Page {
        from_seq: from,
        to_seq,
        to_event_id,
        head_seq: head.seq,
        more: to_seq < head.seq,
        level: caller.level,
        access_version,
        rows,
        events,
        holds_changed: false,
    }))
}
