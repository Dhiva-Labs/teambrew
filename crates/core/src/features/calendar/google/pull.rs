//! Two-way dates (docs/GOOGLE.md): moving one of Teambrew's events to other
//! days in Google changes the task's dates in Teambrew.
//!
//! - Each pull lists what changed in the link's calendar since the last one,
//!   with Google's sync token. Without a token (a new link, a new calendar,
//!   the switch just turned on, a restore) it only takes one: nothing made
//!   in Google before that is applied. A token Google no longer takes (410)
//!   lists everything again, and that list is applied.
//! - Only Teambrew's own events count: this copy's instance, a task id, and
//!   the event id that task's events always have (a copy made in Google
//!   carries the same properties under another id).
//! - Teambrew's own pushes come back too: an event whose dates are the ones
//!   Teambrew last sent is not an edit. Events pushed before schema 18 have
//!   no dates kept, and are never taken until they are pushed again.
//! - Only dates come back. A deleted event never deletes the task, and a
//!   title or description changed in Google is put back by the push.
//! - The change is a normal task update, logged as the person whose link it
//!   is (via "system"), with their role in the project checked as for any
//!   edit. A change they may not make, or one to a task whose dates also
//!   changed in Teambrew since the last push (Teambrew wins), is not taken,
//!   and the event is pushed back.
//! - Nothing is pulled into an offline copy, a workspace that moved away or
//!   one that is read-only here.

use std::collections::BTreeSet;

use chrono::{Duration, NaiveDate};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::http::{Changes, GErr, GResult, Google};
use super::push::{Link, link_set};
use crate::api::AppKind;
use crate::error::{Error, Result};
use crate::features::calendar::{events, util};
use crate::features::server::roles::{ProjectRole, check_task};
use crate::service::{Actor, CopyMode, Service, Via, task};

/// What a pull needs from the pusher.
pub struct PullCx<'a> {
    pub svc: &'a Service,
    pub g: &'a Google,
    pub kind: AppKind,
    pub instance_id: &'a str,
}

#[derive(Debug, Default)]
pub struct Pulled {
    /// Tasks whose dates changed.
    pub applied: usize,
    /// Tasks whose Google date change was not taken; their events go back.
    pub refused: BTreeSet<String>,
}

/// Does this link pull at each pass of the worker?
pub fn wanted(l: &Link) -> bool {
    l.status == "active" && l.calendar_on && l.two_way && l.calendar_id.is_some()
}

/// Tells live listeners (open windows) about task dates a pull changed.
pub fn tell_live(app: &crate::api::App, svc: &Service) {
    let head: Option<i64> =
        svc.store().read(|c| Ok(c.query_row("SELECT max(seq) FROM activity_event", [], |r| r.get(0))?)).ok().flatten();
    if let Some(seq) = head {
        let _ = app.live.send(seq);
    }
}

/// The next pull starts again by only taking a token.
pub fn forget_token(svc: &Service, link_id: &str) -> Result<()> {
    svc.store().write(|tx| {
        tx.execute("UPDATE google_link SET sync_token = NULL WHERE id = ?1", [link_id])?;
        Ok(())
    })
}

/// Pulls are only for the workspace's own, editable copy.
fn writable(svc: &Service) -> Result<bool> {
    if svc.copy_mode() == CopyMode::Working {
        return Ok(false);
    }
    Ok(svc.store().read(crate::features::moves::lock_state)?.is_none())
}

/// The days an event covers: its first and last day. All-day events end
/// the day after their last day; a timed event covers the days of its
/// start and end, as Google shows them (an end at midnight ends the day
/// before).
pub fn event_days(item: &Value) -> Option<(NaiveDate, NaiveDate)> {
    let day = |v: &Value| v.as_str().and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
    if let (Some(s), Some(e)) = (day(&item["start"]["date"]), day(&item["end"]["date"])) {
        let last = (e - Duration::days(1)).max(s);
        return Some((s, last));
    }
    let at = |v: &Value| v.as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
    let (s, e) = (at(&item["start"]["dateTime"])?, at(&item["end"]["dateTime"])?);
    let first = s.date_naive();
    let mut last = e.date_naive();
    if last > first && e.time() == chrono::NaiveTime::MIN {
        last -= Duration::days(1);
    }
    Some((first, last.max(first)))
}

/// The task fields that make an event cover `first` to `last`, keeping the
/// task's shape (section 8's rule, read backwards): a task with both planned
/// dates gets both; a task with one planned date keeps to that one while the
/// event stays one day, and gets both when it is stretched; a task with only
/// a deadline gets its deadline on the last day. Only fields that change.
pub fn date_patch(
    planned_start: Option<NaiveDate>,
    planned_end: Option<NaiveDate>,
    deadline: Option<NaiveDate>,
    first: NaiveDate,
    last: NaiveDate,
) -> Map<String, Value> {
    let mut want: Vec<(&str, NaiveDate)> = Vec::new();
    match (planned_start, planned_end, deadline) {
        (Some(_), Some(_), _) => want.extend([("planned_start", first), ("planned_end", last)]),
        (Some(_), None, _) if first == last => want.push(("planned_start", first)),
        (None, Some(_), _) if first == last => want.push(("planned_end", first)),
        (Some(_), None, _) | (None, Some(_), _) => want.extend([("planned_start", first), ("planned_end", last)]),
        (None, None, Some(_)) => want.push(("deadline", last)),
        (None, None, None) => {}
    }
    let now = |f: &str| match f {
        "planned_start" => planned_start,
        "planned_end" => planned_end,
        _ => deadline,
    };
    want.into_iter()
        .filter(|(f, d)| now(f) != Some(*d))
        .map(|(f, d)| (f.to_string(), json!(d.format("%Y-%m-%d").to_string())))
        .collect()
}

enum One {
    Skip,
    Applied,
    Refused(String),
}

/// Lists what changed in the calendar and applies the date changes.
pub fn pull(cx: &PullCx<'_>, token: &str, l: &Link, cal: &str) -> GResult<Pulled> {
    let db = |e: Error| GErr::Other(e.to_string());
    let mut out = Pulled::default();
    if !l.two_way || !writable(cx.svc).map_err(db)? {
        return Ok(out);
    }
    let (items, next) = match l.sync_token.as_deref() {
        // No token yet: take one, apply nothing.
        None => match cx.g.list_changes(token, cal, None)? {
            Changes::Listed { next_sync, .. } => (Vec::new(), next_sync),
            Changes::Expired => (Vec::new(), None),
        },
        Some(t) => match cx.g.list_changes(token, cal, Some(t))? {
            Changes::Listed { items, next_sync } => (items, next_sync),
            // Google forgot the token: everything again, applied.
            Changes::Expired => match cx.g.list_changes(token, cal, None)? {
                Changes::Listed { items, next_sync } => (items, next_sync),
                Changes::Expired => (Vec::new(), None),
            },
        },
    };
    for item in &items {
        match one(cx, l, item).map_err(db)? {
            One::Skip => {}
            One::Applied => out.applied += 1,
            One::Refused(t) => {
                out.refused.insert(t);
            }
        }
    }
    let id = l.id.clone();
    cx.svc
        .store()
        .write(|tx| {
            tx.execute(
                "UPDATE google_link SET sync_token = ?1, last_pull_at = ?2 WHERE id = ?3",
                params![next, crate::clock::now(), id],
            )?;
            Ok(())
        })
        .map_err(db)?;
    Ok(out)
}

fn fmt(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn one(cx: &PullCx<'_>, l: &Link, item: &Value) -> Result<One> {
    let private = &item["extendedProperties"]["private"];
    if private["crewline_instance"].as_str() != Some(cx.instance_id) {
        return Ok(One::Skip);
    }
    let Some(task_id) = private["crewline_task"].as_str() else { return Ok(One::Skip) };
    if item["id"].as_str() != Some(util::event_id_for_task(task_id).as_str()) || item["status"] == "cancelled" {
        return Ok(One::Skip);
    }
    let Some((first, last)) = event_days(item) else { return Ok(One::Skip) };
    let pushed: Option<(Option<String>, Option<String>)> = cx.svc.store().read(|c| {
        Ok(c.query_row(
            "SELECT pushed_start, pushed_end FROM google_event WHERE link_id = ?1 AND task_id = ?2",
            params![l.id, task_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
    })?;
    // Not an event of this link's, or pushed before Teambrew kept its dates.
    let Some((Some(p_start), Some(p_end))) = pushed else { return Ok(One::Skip) };
    let (start, end) = (fmt(first), fmt(last + Duration::days(1)));
    if start == p_start && end == p_end {
        // What Teambrew sent, coming back.
        return Ok(One::Skip);
    }
    let today = util::today();
    let row = cx.svc.store().read(|c| {
        let Some(set) = link_set(c, l, cx.kind)? else { return Ok(None) };
        let Some(e) = events::event_for_task(c, &set, task_id, today, None)? else { return Ok(None) };
        let dates: (Option<String>, Option<String>, Option<String>) =
            c.query_row("SELECT planned_start, planned_end, deadline FROM task WHERE id = ?1", [task_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        Ok(Some((e, dates)))
    })?;
    // The task left the link's set (or has no dates): the push removes it.
    let Some((now, (ps, pe, dl))) = row else { return Ok(One::Skip) };
    if fmt(now.start) == start && fmt(now.end) == end {
        return Ok(One::Skip);
    }
    if fmt(now.start) != p_start || fmt(now.end) != p_end {
        // Its dates changed in Teambrew too since the last push: Teambrew's win.
        return Ok(One::Refused(task_id.to_string()));
    }
    let d = |s: &Option<String>| s.as_deref().and_then(util::date);
    let patch = date_patch(d(&ps), d(&pe), d(&dl), first, last);
    if patch.is_empty() {
        return Ok(One::Skip);
    }
    let actor = Actor { user_id: Some(l.user_id.clone()), via: Via::System, agent: None };
    let planned = patch.contains_key("planned_start") || patch.contains_key("planned_end");
    let tid = task_id.to_string();
    let done = cx.svc.command(&actor, None, |w| {
        check_task(w.tx, &actor, &tid, ProjectRole::Editor)?;
        task::update(w, &tid, &patch)?;
        if planned {
            crate::features::schedule::push_from(w, &tid)?;
        }
        Ok(())
    });
    match done {
        Ok(()) => Ok(One::Applied),
        Err(Error::Db(e)) => Err(Error::Db(e)),
        Err(Error::Io(e)) => Err(Error::Io(e)),
        // Refused for the person's role, a lock, a deleted task or a rule
        // (a planned end before the start): Teambrew's dates stay.
        Err(_) => Ok(One::Refused(tid)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn keys(m: &Map<String, Value>) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> =
            m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        out.sort();
        out
    }

    #[test]
    fn the_task_keeps_its_shape() {
        let (s, e) = (Some(d("2026-12-07")), Some(d("2026-12-11")));
        // Both planned dates: both move.
        assert_eq!(
            keys(&date_patch(s, e, None, d("2026-12-14"), d("2026-12-18"))),
            [("planned_end".into(), "2026-12-18".into()), ("planned_start".into(), "2026-12-14".into())]
        );
        // Only the end moved: only the end changes.
        assert_eq!(
            keys(&date_patch(s, e, None, d("2026-12-07"), d("2026-12-12"))),
            [("planned_end".into(), "2026-12-12".into())]
        );
        // One planned date: that one, while the event stays one day.
        assert_eq!(
            keys(&date_patch(None, Some(d("2026-12-20")), None, d("2026-12-22"), d("2026-12-22"))),
            [("planned_end".into(), "2026-12-22".into())]
        );
        assert_eq!(
            keys(&date_patch(Some(d("2026-12-20")), None, None, d("2026-12-21"), d("2026-12-21"))),
            [("planned_start".into(), "2026-12-21".into())]
        );
        // Stretched to more days: both planned dates.
        assert_eq!(
            keys(&date_patch(None, Some(d("2026-12-20")), None, d("2026-12-18"), d("2026-12-20"))),
            [("planned_start".into(), "2026-12-18".into())]
        );
        // Only a deadline: the deadline, on the last day; a deadline beside
        // planned dates is never moved.
        assert_eq!(
            keys(&date_patch(None, None, Some(d("2027-01-29")), d("2027-02-01"), d("2027-02-01"))),
            [("deadline".into(), "2027-02-01".into())]
        );
        assert!(!date_patch(s, e, Some(d("2027-01-29")), d("2026-12-14"), d("2026-12-18")).contains_key("deadline"));
        assert!(date_patch(None, None, None, d("2026-12-14"), d("2026-12-18")).is_empty());
    }

    #[test]
    fn the_days_of_an_event() {
        let all_day = json!({"start": {"date": "2026-12-07"}, "end": {"date": "2026-12-12"}});
        assert_eq!(event_days(&all_day), Some((d("2026-12-07"), d("2026-12-11"))));
        let timed = json!({"start": {"dateTime": "2026-12-09T09:00:00+05:30"}, "end": {"dateTime": "2026-12-09T10:00:00+05:30"}});
        assert_eq!(event_days(&timed), Some((d("2026-12-09"), d("2026-12-09"))));
        let to_midnight =
            json!({"start": {"dateTime": "2026-12-09T22:00:00Z"}, "end": {"dateTime": "2026-12-10T00:00:00Z"}});
        assert_eq!(event_days(&to_midnight), Some((d("2026-12-09"), d("2026-12-09"))));
        assert_eq!(event_days(&json!({"start": {}, "end": {}})), None);
    }
}
