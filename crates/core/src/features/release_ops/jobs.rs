//! Scheduler jobs, and the traits other slices fill in.
//!
//! The team server's scheduler loop (server slice) and the desktop
//! scheduler ([`super::desktop`]) both call [`Scheduler::tick`] every few
//! minutes. Every job decides for itself what is due at `now`, and is safe to
//! run any number of times: what was sent is remembered in the database, so
//! a restart, a second tick or a second process never sends it again.
//!
//! The hooks:
//! - [`Mailer`]: SMTP, from the server slice (`features::server::mail::send`
//!   with the saved settings and password). None means email is not set up.
//! - [`Notifier`]: the in-app notification list, from the team slice (an
//!   insert into its `notification` table). None means reminders are not
//!   shown in the app.
//! - [`DigestSource`]: the other notifications the digest lists (assigned,
//!   mentioned, dates moved), from the team slice.

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction};
use serde::Serialize;
use serde_json::json;

use super::data;
use crate::db::Store;
use crate::error::Result;

/// Sends one plain-text email. Blocking; jobs run off the async threads.
pub trait Mailer: Send + Sync {
    fn send(&self, to: &str, subject: &str, body: &str) -> Result<()>;
}

/// Shows one reminder in the app.
pub trait Notifier: Send + Sync {
    /// Runs inside the reminder's own write transaction, together with its
    /// sent marker, so the reminder shows exactly once. An error rolls both
    /// back, and the next tick tries again.
    fn notify(&self, tx: &Transaction<'_>, reminder: &Reminder) -> Result<()>;
}

/// The digest's "since your last digest" part.
pub trait DigestSource: Send + Sync {
    /// What happened to this person since `since` (None: since ever), for
    /// example "Asha assigned you WEB-9 Fix the footer". Newest last.
    fn items(&self, c: &Connection, user_id: &str, since: Option<&str>) -> Result<Vec<DigestItem>>;
}

/// One reminder for one person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Reminder {
    pub user_id: String,
    /// `due_tomorrow` or `overdue`, the team slice's kinds.
    pub kind: String,
    pub task_id: String,
    pub project_id: String,
    /// WEB-42
    pub key: String,
    pub title: String,
    /// The due date (the deadline, or else the planned end), YYYY-MM-DD. The
    /// team slice keeps it as the notification's `ref`.
    pub due: String,
    /// The local day whose 8:00 slot this reminder belongs to.
    pub day: String,
}

/// One line of the digest from another slice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DigestItem {
    pub kind: String,
    pub text: String,
}

/// What the jobs are connected to. Fields left None are simply skipped.
#[derive(Clone)]
pub struct Hooks {
    pub mailer: Option<Arc<dyn Mailer>>,
    pub notifier: Option<Arc<dyn Notifier>>,
    pub digest_source: Option<Arc<dyn DigestSource>>,
    /// The workspace's address for links in emails (a server's public URL).
    pub base_url: Option<String>,
    /// On a desktop kept to itself, tasks nobody is assigned to are the
    /// owner's: the owner is the only one who uses the app.
    pub unassigned_to_owner: bool,
    /// The local hour of the reminders and the digest.
    pub send_hour: u32,
}

impl Default for Hooks {
    fn default() -> Hooks {
        Hooks {
            mailer: None,
            notifier: None,
            digest_source: None,
            base_url: None,
            unassigned_to_owner: false,
            send_hour: super::when::SEND_HOUR,
        }
    }
}

/// What a job sees when it runs.
pub struct Cx<'a> {
    pub store: &'a Store,
    pub dir: &'a Path,
    pub now: DateTime<Utc>,
    pub hooks: &'a Hooks,
}

/// One scheduler job. `run` is blocking and idempotent.
pub trait Job: Send + Sync {
    fn name(&self) -> &'static str;
    fn run(&self, cx: &Cx<'_>) -> Result<JobReport>;
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct JobReport {
    /// How many things it did (reminders shown, emails sent, backups written).
    pub done: usize,
    /// Why it did nothing, or what it did, in a few words.
    pub note: Option<String>,
}

impl JobReport {
    pub fn note(done: usize, note: impl Into<String>) -> JobReport {
        JobReport { done, note: Some(note.into()) }
    }
}

/// One job's outcome in one tick.
#[derive(Debug, Serialize)]
pub struct Ran {
    pub job: &'static str,
    pub done: usize,
    pub note: Option<String>,
    pub error: Option<String>,
}

/// A list of jobs and their hooks.
pub struct Scheduler {
    pub jobs: Vec<Box<dyn Job>>,
    pub hooks: Hooks,
}

impl Scheduler {
    pub fn new(hooks: Hooks) -> Scheduler {
        Scheduler { jobs: Vec::new(), hooks }
    }

    pub fn with(mut self, job: impl Job + 'static) -> Scheduler {
        self.jobs.push(Box::new(job));
        self
    }

    /// A team server's jobs (M4): reminders, the digest and the update check.
    /// The server slice runs its nightly backup itself.
    pub fn server(hooks: Hooks) -> Scheduler {
        Scheduler::new(hooks)
            .with(super::reminders::ReminderJob)
            .with(super::reminders::DigestJob)
            .with(super::update::UpdateCheckJob::from_build())
    }

    /// Runs every job once at `now`, and records each one's last run.
    pub fn tick(&self, store: &Store, dir: &Path, now: DateTime<Utc>) -> Vec<Ran> {
        let cx = Cx { store, dir, now, hooks: &self.hooks };
        let mut out = Vec::new();
        for job in &self.jobs {
            let r = job.run(&cx);
            let ran = match r {
                Ok(rep) => Ran { job: job.name(), done: rep.done, note: rep.note, error: None },
                Err(e) => Ran { job: job.name(), done: 0, note: None, error: Some(e.to_string()) },
            };
            if let Some(e) = &ran.error {
                eprintln!("teambrew: the {} job failed: {e}", ran.job);
            }
            out.push(ran);
        }
        record(store, &out, now);
        out
    }
}

/// Each job's last run, for `doctor`: one small write per tick.
fn record(store: &Store, ran: &[Ran], now: DateTime<Utc>) {
    let at = super::when::iso(now);
    let _ = store.write(|tx| {
        if !data::has_tables(tx) {
            return Ok(());
        }
        for r in ran {
            let key = format!("job.{}", r.job);
            let mut v = data::setting(tx, &key)?.unwrap_or_else(|| json!({}));
            v["last_run_at"] = json!(at);
            v["last_note"] = json!(r.note);
            v["last_error"] = json!(r.error);
            if r.done > 0 {
                v["last_done_at"] = json!(at);
                v["last_done"] = json!(r.done);
            }
            data::set_setting(tx, &key, &v, &at)?;
        }
        Ok(())
    });
}
