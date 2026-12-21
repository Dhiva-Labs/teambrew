//! What the scheduler jobs are connected to, and the two loops that run them
//! (plan, M4's "more scheduler jobs" and M5's desktop scheduler).
//!
//! - [`TeamNotifier`]: a reminder becomes a row in the team slice's
//!   `notification` list, with the team slice's own rules (the person's
//!   switch, what they may see, once per task, kind and due date). The team
//!   slice's live pump makes the same reminders the moment a due date
//!   changes; both land on the same unique row, so a reminder shows once.
//! - [`TeamDigest`]: the digest's "since your last digest" lines are the
//!   person's other notifications (assigned, mentioned, comments, dates
//!   moved).
//! - [`SmtpMailer`]: the server slice's SMTP settings and password, read
//!   again on every tick, so settings saved in Admin count from the next
//!   tick, and a server without email sends none.
//! - [`start_server`]: `teambrew serve` runs it beside the nightly backup.
//!   [`start_desktop`]: `teambrew serve --desktop` runs it from launch (the
//!   daily backup and the reminders' catch-up first). No cron job either way.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction};

use super::jobs::{DigestItem, DigestSource, Hooks, Mailer, Notifier, Ran, Reminder, Scheduler};
use super::{desktop, reminders, update};
use crate::api::{App, AppKind};
use crate::error::Result;
use crate::features::server::mail::{self, SmtpSettings};
use crate::features::{moves, server, team};

/// How often a team server's reminders, digest and update check run. The
/// first run is at start.
pub const SERVER_TICK: Duration = Duration::from_secs(300);

/// The team slice's in-app notifications.
pub struct TeamNotifier;

impl Notifier for TeamNotifier {
    fn notify(&self, tx: &Transaction<'_>, r: &Reminder) -> Result<()> {
        team::service::notify::remind(tx, &r.user_id, &r.kind, &r.task_id, &r.project_id, &r.due)?;
        Ok(())
    }
}

/// The most "since your last digest" lines one digest lists.
pub const DIGEST_ITEMS: usize = 50;

/// The digest's other lines: what the bell showed this person since their
/// last digest (the last day before `now`, before their first).
pub struct TeamDigest {
    pub now: DateTime<Utc>,
}

impl TeamDigest {
    pub fn at(now: DateTime<Utc>) -> TeamDigest {
        TeamDigest { now }
    }
}

impl DigestSource for TeamDigest {
    fn items(&self, c: &Connection, user_id: &str, since: Option<&str>) -> Result<Vec<DigestItem>> {
        let since = since.map(str::to_string).unwrap_or_else(|| super::when::iso(self.now - chrono::Duration::days(1)));
        let sql = format!(
            "SELECT n.kind, a.name, p.key || '-' || t.number, t.title
             FROM notification n
             JOIN task t ON t.id = n.task_id
             JOIN project p ON p.id = t.project_id
             LEFT JOIN user a ON a.id = n.actor_id
             WHERE n.user_id = ?1 AND n.created_at > ?2
               AND n.kind IN ('assigned', 'mentioned', 'comment', 'dates_moved')
               AND t.deleted_at IS NULL AND p.deleted_at IS NULL
               AND {}
             ORDER BY n.created_at DESC, n.id DESC LIMIT ?3",
            team::service::notify::MAY_SEE.replace("{uid}", "?1")
        );
        let mut stmt = c.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params![user_id, since, DIGEST_ITEMS as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (kind, actor, key, title) = row?;
            let who = actor.unwrap_or_else(|| "Someone".into());
            let task = format!("{key} {title}");
            let text = match kind.as_str() {
                "assigned" => format!("{who} assigned you {task}"),
                "mentioned" => format!("{who} mentioned you on {task}"),
                "comment" => format!("{who} commented on {task}"),
                _ => format!("{who} moved the dates of {task}"),
            };
            out.push(DigestItem { kind, text });
        }
        out.reverse();
        Ok(out)
    }
}

/// The server slice's SMTP, with the settings as saved when the tick began.
pub struct SmtpMailer {
    pub settings: SmtpSettings,
    pub password: Option<String>,
}

impl Mailer for SmtpMailer {
    fn send(&self, to: &str, subject: &str, body: &str) -> Result<()> {
        mail::send(&self.settings, self.password.as_deref(), to, subject, body)
    }
}

/// The saved SMTP settings, if email is set up on this install.
pub fn smtp_settings(c: &Connection) -> Result<Option<SmtpSettings>> {
    if !has_table(c, "server_setting") {
        return Ok(None);
    }
    Ok(server::store::setting(c, mail::SETTING)?.and_then(|v| serde_json::from_value(v).ok()))
}

fn has_table(c: &Connection, name: &str) -> bool {
    c.query_row("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1", [name], |_| Ok(())).is_ok()
}

/// Can a digest be emailed from this install? A team server with SMTP set
/// up. The desktop has no email settings.
pub fn email_ready(app: &App, c: &Connection) -> Result<bool> {
    Ok(app.kind == AppKind::Server && server::runtime(app).is_some() && smtp_settings(c)?.is_some())
}

/// The workspace moved away (the moves slice's lock): the team's reminders
/// and digests come from where it went, and nothing here changes.
fn locked(c: &Connection) -> Result<Option<String>> {
    if !has_table(c, "instance") {
        return Ok(None);
    }
    Ok(moves::lock_state(c).ok().flatten().map(|l| moves::moved_to_name(l.moved_to.as_deref())))
}

/// One run of a team server's jobs at `now`: the reminders, the digest
/// (when email is set up) and, once setup is finished, the update check.
/// Nothing before the owner exists. None when there was nothing to run.
pub fn server_tick(app: &App, now: DateTime<Utc>) -> Option<Vec<Ran>> {
    let svc = app.service()?;
    let rt = server::runtime(app)?;
    let store = svc.store();
    let (state, locked_to, smtp) =
        store.read(|c| Ok((server::store::setup_state(c)?, locked(c)?, smtp_settings(c)?))).ok()?;
    if !state.owner_ready || locked_to.is_some() {
        return None;
    }
    // The digest lists the bell's notifications: bring them up to date
    // first, as the live pump would if a window were open.
    if let Err(e) = team::service::notify::process(store) {
        eprintln!("teambrew: notifications: {e}");
    }
    let mailer: Option<Arc<dyn Mailer>> =
        smtp.map(|settings| Arc::new(SmtpMailer { settings, password: rt.secrets().smtp_password }) as Arc<dyn Mailer>);
    let hooks = Hooks {
        mailer,
        notifier: Some(Arc::new(TeamNotifier)),
        digest_source: Some(Arc::new(TeamDigest::at(now))),
        base_url: Some(rt.cfg.public_url.clone()),
        ..Hooks::default()
    };
    let mut sched = Scheduler::new(hooks).with(reminders::ReminderJob).with(reminders::DigestJob);
    // The setup checklist shows the update check's switch: no request
    // before the owner has seen it.
    if state.completed_at.is_some() {
        sched = sched.with(update::UpdateCheckJob::from_build());
    }
    let ran = sched.tick(store, &app.dir, now);
    refresh_windows(app, &ran);
    Some(ran)
}

/// One run of the desktop's jobs at `now`: the daily backup, the reminders
/// (tasks nobody is assigned to are the owner's), and the update check. A
/// desktop has no email, so no digest. In recovery (a newer file), before
/// first launch, or after the workspace moved away, nothing runs but the
/// update check.
pub fn desktop_tick(app: &App, now: DateTime<Utc>) -> Option<Vec<Ran>> {
    let svc = app.service()?;
    let store = svc.store();
    let locked_to = store.read(locked).ok()?;
    let hooks = Hooks {
        notifier: Some(Arc::new(TeamNotifier)),
        digest_source: Some(Arc::new(TeamDigest::at(now))),
        ..Hooks::default()
    };
    let sched = match locked_to {
        Some(_) => Scheduler::new(hooks).with(update::UpdateCheckJob::from_build()),
        None => desktop::scheduler(hooks),
    };
    let ran = sched.tick(store, &app.dir, now);
    refresh_windows(app, &ran);
    Some(ran)
}

/// Reminders are no events, so the live stream would not tell open windows'
/// bells about them.
fn refresh_windows(app: &App, ran: &[Ran]) {
    if ran.iter().any(|r| r.job == "reminders" && r.done > 0) {
        app.slices.team.live.refresh("reminders");
    }
}

/// Runs a team server's jobs for as long as it serves: at once, then every
/// [`SERVER_TICK`].
pub fn start_server(app: &Arc<App>) -> tokio::task::JoinHandle<()> {
    run_every(app, SERVER_TICK, server_tick)
}

/// Runs the desktop scheduler for as long as the app is open: the launch
/// catch-up at once (today's backup, the latest reminder slot), then every
/// [`desktop::TICK`].
pub fn start_desktop(app: &Arc<App>) -> tokio::task::JoinHandle<()> {
    run_every(app, desktop::TICK, desktop_tick)
}

/// One line on what the first run did, for the log.
pub fn first_run_line(ran: &[Ran]) -> String {
    let done = |job: &str| ran.iter().filter(|r| r.job == job).map(|r| r.done).sum::<usize>();
    let mut parts = Vec::new();
    if ran.iter().any(|r| r.job == "desktop_backup") {
        parts.push(format!("backup {}", if done("desktop_backup") > 0 { "written" } else { "not due" }));
    }
    parts.push(format!("{} reminders", done("reminders")));
    if ran.iter().any(|r| r.job == "digest") {
        parts.push(format!("{} digest emails", done("digest")));
    }
    format!("teambrew: scheduler started: {}", parts.join(", "))
}

fn run_every(
    app: &Arc<App>,
    every: Duration,
    tick: fn(&App, DateTime<Utc>) -> Option<Vec<Ran>>,
) -> tokio::task::JoinHandle<()> {
    let weak = Arc::downgrade(app);
    tokio::spawn(async move {
        let mut first = true;
        loop {
            let Some(app) = weak.upgrade() else { return };
            let ran = tokio::task::spawn_blocking(move || tick(&app, Utc::now())).await.ok().flatten();
            if first && let Some(ran) = &ran {
                eprintln!("{}", first_run_line(ran));
            }
            first = false;
            tokio::time::sleep(every).await;
        }
    })
}
