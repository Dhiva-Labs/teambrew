//! "Due tomorrow" and "overdue" reminders, and the daily email digest
//! (plan, section 8), as scheduler jobs.
//!
//! - Each person gets them at 8:00 in their own timezone (their own, else
//!   the workspace's, else UTC), see [`super::when`].
//! - The rules match the team slice's in-app reminders: a task's due date is
//!   its deadline, or else its planned end; only open tasks (not in a "done"
//!   status) that are not deleted, in projects that are not deleted, count;
//!   each reminder is sent once per task, kind and due date. Moving the due
//!   date makes a new reminder.
//! - Each kind, and the digest, can be switched off per person
//!   ([`super::data::enabled`]).
//! - A marker in `reminder_sent` makes every send happen at most once, across
//!   restarts and processes.

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use rusqlite::Connection;
use serde::Serialize;

use super::data::{self, Marker};
use super::jobs::{Cx, DigestItem, Hooks, Job, JobReport, Reminder};
use super::when::{self, date_part, iso, person_zone, slot_day};
use crate::error::Result;
use crate::service::query;

/// A person who may get reminders.
#[derive(Clone, Debug, Serialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    /// Only for people who can sign in: someone who has not joined yet
    /// (a person without sign-in, plan section 8) gets no email.
    pub email: Option<String>,
    /// The IANA zone used for their 8:00.
    pub timezone: String,
}

/// An open task with a due date, and whose it is.
#[derive(Clone, Debug, Serialize)]
pub struct DueTask {
    pub task_id: String,
    pub project_id: String,
    pub key: String,
    pub title: String,
    #[serde(serialize_with = "as_text")]
    pub due: NaiveDate,
    pub user_id: String,
}

/// What is due for one person at one moment.
#[derive(Clone, Debug, Serialize)]
pub struct PersonPlan {
    pub person: Person,
    /// The local day of the latest 8:00 slot.
    #[serde(serialize_with = "as_text")]
    pub day: NaiveDate,
    pub due_tomorrow: Vec<DueTask>,
    pub overdue: Vec<DueTask>,
    /// Gets the email digest: has an address and has not switched it off.
    pub digest: bool,
}

/// Dates go out as YYYY-MM-DD (chrono's serde feature is not on).
fn as_text<S: serde::Serializer>(d: &NaiveDate, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.collect_str(d)
}

/// The SQL test for "this task is not in a done status" (the team slice's).
const NOT_DONE: &str = "NOT EXISTS (SELECT 1 FROM json_each(p.statuses) s
    WHERE json_extract(s.value, '$.id') = t.status AND json_extract(s.value, '$.category') = 'done')";

/// People who are in the workspace and not disabled.
pub fn people(c: &Connection) -> Result<Vec<Person>> {
    let ws_tz: Option<String> = query::workspace(c)?.map(|w| w.timezone);
    let mut stmt = c.prepare(
        "SELECT id, name, CASE WHEN can_sign_in = 1 THEN email END, timezone
         FROM user WHERE deleted_at IS NULL AND disabled = 0 ORDER BY created_at",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get(3)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, email, tz): (String, String, Option<String>, Option<String>) = row?;
        let zone = person_zone(tz.as_deref(), ws_tz.as_deref());
        let email = email.map(|e| e.trim().to_string()).filter(|e| e.contains('@'));
        out.push(Person { id, name, email, timezone: zone.name().to_string() });
    }
    Ok(out)
}

/// Every open task with a due date and someone to remind: its assignee, or
/// `unassigned_to` when nobody is assigned.
pub fn due_tasks(c: &Connection, unassigned_to: Option<&str>) -> Result<Vec<DueTask>> {
    let mut stmt = c.prepare(&format!(
        "SELECT t.id, t.project_id, p.key || '-' || t.number, t.title,
                substr(coalesce(t.deadline, t.planned_end), 1, 10), coalesce(t.assignee_id, ?1)
         FROM task t JOIN project p ON p.id = t.project_id
         WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL
           AND coalesce(t.deadline, t.planned_end) IS NOT NULL
           AND coalesce(t.assignee_id, ?1) IS NOT NULL
           AND {NOT_DONE}
         ORDER BY 5, p.key, t.number"
    ))?;
    let rows = stmt.query_map([unassigned_to], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (task_id, project_id, key, title, due, user_id) = row?;
        if let Some(due) = date_part(&due) {
            out.push(DueTask { task_id, project_id, key, title, due, user_id });
        }
    }
    Ok(out)
}

/// What each person is due at `now`, after their switches. People with
/// nothing due and no digest are left out.
pub fn plan(c: &Connection, now: chrono::DateTime<chrono::Utc>, hooks: &Hooks) -> Result<Vec<PersonPlan>> {
    let owner = if hooks.unassigned_to_owner { query::owner(c)?.map(|o| o.id) } else { None };
    let mut by_person: HashMap<String, Vec<DueTask>> = HashMap::new();
    for t in due_tasks(c, owner.as_deref())? {
        by_person.entry(t.user_id.clone()).or_default().push(t);
    }
    let mut out = Vec::new();
    for person in people(c)? {
        let tz = when::zone(Some(person.timezone.as_str())).unwrap_or(chrono_tz::Tz::UTC);
        let day = slot_day(now, tz, hooks.send_hour);
        // Past 8:00 today, or still on yesterday's slot? "Due tomorrow" and
        // the digest go only from 8:00 on the day itself: before it, a
        // reminder of yesterday's slot would call today's task "due
        // tomorrow", and a digest would arrive at whatever hour it is. Overdue
        // catches up at once, since it stays true.
        let past_eight = day == now.with_timezone(&tz).date_naive();
        let tomorrow = day + Duration::days(1);
        let tasks = by_person.remove(&person.id).unwrap_or_default();
        let want_tomorrow = past_eight && data::enabled(c, &person.id, "due_tomorrow")?;
        let want_overdue = data::enabled(c, &person.id, "overdue")?;
        let due_tomorrow: Vec<DueTask> =
            if want_tomorrow { tasks.iter().filter(|t| t.due == tomorrow).cloned().collect() } else { Vec::new() };
        let overdue: Vec<DueTask> =
            if want_overdue { tasks.iter().filter(|t| t.due < day).cloned().collect() } else { Vec::new() };
        let digest = past_eight && person.email.is_some() && data::enabled(c, &person.id, "digest")?;
        if due_tomorrow.is_empty() && overdue.is_empty() && !digest {
            continue;
        }
        out.push(PersonPlan { person, day, due_tomorrow, overdue, digest });
    }
    Ok(out)
}

/// Has this send been dealt with for good (sent, empty, in flight, or failed
/// too often)?
fn settled(c: &Connection, m: Marker<'_>) -> Result<bool> {
    use rusqlite::OptionalExtension;
    let row: Option<(String, i64)> = c
        .query_row(
            "SELECT status, attempts FROM reminder_sent WHERE user_id = ?1 AND kind = ?2 AND ref = ?3 AND channel = ?4",
            [m.user_id, m.kind, m.reference, m.channel],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        None => false,
        Some((status, attempts)) => status != "failed" || attempts >= data::MAX_ATTEMPTS,
    })
}

/// The in-app reminders, through the [`super::jobs::Notifier`].
pub struct ReminderJob;

impl Job for ReminderJob {
    fn name(&self) -> &'static str {
        "reminders"
    }

    fn run(&self, cx: &Cx<'_>) -> Result<JobReport> {
        let Some(notifier) = cx.hooks.notifier.clone() else {
            return Ok(JobReport::note(0, "no in-app notifications in this build"));
        };
        let at = iso(cx.now);
        // Read first, so a tick with nothing new writes nothing.
        let todo: Vec<Reminder> = cx.store.read(|c| {
            let mut todo = Vec::new();
            for p in plan(c, cx.now, cx.hooks)? {
                for (kind, list) in [("due_tomorrow", &p.due_tomorrow), ("overdue", &p.overdue)] {
                    for t in list {
                        let reference = format!("{}@{}", t.task_id, t.due);
                        let m = Marker { user_id: &p.person.id, kind, reference: &reference, channel: "app" };
                        if settled(c, m)? {
                            continue;
                        }
                        todo.push(Reminder {
                            user_id: p.person.id.clone(),
                            kind: kind.to_string(),
                            task_id: t.task_id.clone(),
                            project_id: t.project_id.clone(),
                            key: t.key.clone(),
                            title: t.title.clone(),
                            due: t.due.to_string(),
                            day: p.day.to_string(),
                        });
                    }
                }
            }
            Ok(todo)
        })?;
        let mut shown = 0;
        let mut failed: Vec<String> = Vec::new();
        for r in &todo {
            let reference = format!("{}@{}", r.task_id, r.due);
            let m = Marker { user_id: &r.user_id, kind: &r.kind, reference: &reference, channel: "app" };
            // The marker and the notification commit together, or neither.
            let outcome = cx.store.write(|tx| {
                if !data::claim(tx, m, &at)? {
                    return Ok(false);
                }
                notifier.notify(tx, r)?;
                data::finish(tx, m, "sent", None, &at)?;
                Ok(true)
            });
            match outcome {
                Ok(done) => shown += usize::from(done),
                // One reminder that fails must not hold back the others:
                // mark it failed on its own, so it is tried again on later
                // ticks, MAX_ATTEMPTS times in all, and go on.
                Err(e) => {
                    let msg = e.to_string();
                    cx.store.write(|tx| {
                        if data::claim(tx, m, &at)? {
                            data::finish(tx, m, "failed", Some(&msg), &at)?;
                        }
                        Ok(())
                    })?;
                    failed.push(format!("{} for {}: {msg}", r.key, r.kind));
                }
            }
        }
        let note = match failed.as_slice() {
            [] => None,
            [one] => Some(format!("1 reminder failed: {one}")),
            [first, ..] => Some(format!("{} reminders failed, the first: {first}", failed.len())),
        };
        Ok(JobReport { done: shown, note })
    }
}

/// The daily email digest, through the [`super::jobs::Mailer`].
pub struct DigestJob;

impl Job for DigestJob {
    fn name(&self) -> &'static str {
        "digest"
    }

    fn run(&self, cx: &Cx<'_>) -> Result<JobReport> {
        let Some(mailer) = cx.hooks.mailer.clone() else {
            return Ok(JobReport::note(0, "email is not set up"));
        };
        let at = iso(cx.now);
        let plans = cx.store.read(|c| plan(c, cx.now, cx.hooks))?;
        let mut sent = 0;
        let mut failed = 0;
        for p in plans.into_iter().filter(|p| p.digest) {
            let Some(to) = p.person.email.clone() else { continue };
            let reference = p.day.to_string();
            let m = Marker { user_id: &p.person.id, kind: "digest", reference: &reference, channel: "email" };
            let prepared = cx.store.read(|c| {
                if settled(c, m)? {
                    return Ok(None);
                }
                let since = data::last_digest(c, &p.person.id)?;
                let items = match &cx.hooks.digest_source {
                    Some(src) => src.items(c, &p.person.id, since.as_deref())?,
                    None => Vec::new(),
                };
                let workspace = query::workspace(c)?.map(|w| w.name).unwrap_or_default();
                Ok(Some(compose(&p, &items, &workspace, cx.hooks.base_url.as_deref())))
            })?;
            let Some(mail) = prepared else { continue };
            let Some(mail) = mail else {
                // Nothing to say today: remember that, so it is not asked again.
                cx.store.write(|tx| {
                    if data::claim(tx, m, &at)? {
                        data::finish(tx, m, "empty", None, &at)?;
                    }
                    Ok(())
                })?;
                continue;
            };
            // Claim first and commit, then send: a crash in between loses this
            // one email rather than sending it twice.
            if !cx.store.write(|tx| data::claim(tx, m, &at))? {
                continue;
            }
            match mailer.send(&to, &mail.subject, &mail.body) {
                Ok(()) => {
                    cx.store.write(|tx| data::finish(tx, m, "sent", None, &at))?;
                    sent += 1;
                }
                Err(e) => {
                    let msg = e.to_string();
                    cx.store.write(|tx| data::finish(tx, m, "failed", Some(&msg), &at))?;
                    failed += 1;
                }
            }
        }
        Ok(JobReport { done: sent, note: (failed > 0).then(|| format!("{failed} digest emails failed")) })
    }
}

/// One digest email.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mail {
    pub subject: String,
    pub body: String,
}

/// Text from people (titles, names) with control characters made spaces, so
/// it can't start a new header or fake a line.
fn plain(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_string()
}

fn short_date(d: NaiveDate) -> String {
    d.format("%a %-d %b").to_string()
}

/// The digest for one person, or None when there is nothing to say.
pub fn compose(p: &PersonPlan, items: &[DigestItem], workspace: &str, base_url: Option<&str>) -> Option<Mail> {
    if p.due_tomorrow.is_empty() && p.overdue.is_empty() && items.is_empty() {
        return None;
    }
    let link = |key: &str| base_url.map(|b| format!("  {}/t/{key}", b.trim_end_matches('/'))).unwrap_or_default();
    let mut body = format!(
        "Good morning, {}. Your Crewline digest for {}.\n",
        plain(&p.person.name),
        p.day.format("%A %-d %B %Y")
    );
    if !p.overdue.is_empty() {
        body.push_str(&format!("\nOverdue ({})\n", p.overdue.len()));
        for t in &p.overdue {
            body.push_str(&format!("  {}  {} (due {}){}\n", t.key, plain(&t.title), short_date(t.due), link(&t.key)));
        }
    }
    if !p.due_tomorrow.is_empty() {
        body.push_str(&format!("\nDue tomorrow ({})\n", p.due_tomorrow.len()));
        for t in &p.due_tomorrow {
            body.push_str(&format!("  {}  {}{}\n", t.key, plain(&t.title), link(&t.key)));
        }
    }
    if !items.is_empty() {
        body.push_str(&format!("\nSince your last digest ({})\n", items.len()));
        for i in items {
            body.push_str(&format!("  {}\n", plain(&i.text)));
        }
    }
    if let Some(b) = base_url {
        body.push_str(&format!("\nOpen Crewline: {}/\n", b.trim_end_matches('/')));
    }
    body.push_str(
        "\nYou get this because the daily digest is on. Turn it off in Crewline: Settings, Notifications, \
         \"A daily email digest\".\n",
    );
    let mut counts = Vec::new();
    if !p.overdue.is_empty() {
        counts.push(format!("{} overdue", p.overdue.len()));
    }
    if !p.due_tomorrow.is_empty() {
        counts.push(format!("{} due tomorrow", p.due_tomorrow.len()));
    }
    if !items.is_empty() {
        counts.push(format!("{} update{}", items.len(), if items.len() == 1 { "" } else { "s" }));
    }
    let ws: String = plain(workspace).chars().take(60).collect();
    let subject = if ws.is_empty() {
        format!("Crewline: {}", counts.join(", "))
    } else {
        format!("Crewline ({ws}): {}", counts.join(", "))
    };
    Some(Mail { subject, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(key: &str, title: &str, due: &str) -> DueTask {
        DueTask {
            task_id: format!("id-{key}"),
            project_id: "p".into(),
            key: key.into(),
            title: title.into(),
            due: NaiveDate::parse_from_str(due, "%Y-%m-%d").unwrap(),
            user_id: "u".into(),
        }
    }

    #[test]
    fn composes_a_plain_digest() {
        let p = PersonPlan {
            person: Person {
                id: "u".into(),
                name: "Asha\nRao".into(),
                email: Some("a@x.test".into()),
                timezone: "UTC".into(),
            },
            day: NaiveDate::from_ymd_opt(2026, 12, 18).unwrap(),
            due_tomorrow: vec![task("OPS-1", "Sign the lease", "2026-12-19")],
            overdue: vec![task("WEB-3", "Content\r\nBcc: x@y audit", "2026-12-15")],
            digest: true,
        };
        let m = compose(&p, &[], "North\nwind", Some("https://plan.example.com/")).unwrap();
        assert_eq!(m.subject, "Crewline (North wind): 1 overdue, 1 due tomorrow");
        assert!(m.body.contains("Good morning, Asha Rao. Your Crewline digest for Friday 18 December 2026."));
        assert!(m.body.contains("WEB-3  Content  Bcc: x@y audit (due Tue 15 Dec)  https://plan.example.com/t/WEB-3"));
        assert!(m.body.contains("OPS-1  Sign the lease  https://plan.example.com/t/OPS-1"));
        assert!(!m.subject.contains('\n'));
        let empty = PersonPlan { due_tomorrow: vec![], overdue: vec![], ..p };
        assert_eq!(compose(&empty, &[], "W", None), None);
        let one = compose(
            &empty,
            &[DigestItem { kind: "assigned".into(), text: "You were assigned WEB-9".into() }],
            "",
            None,
        )
        .unwrap();
        assert_eq!(one.subject, "Crewline: 1 update");
    }
}
