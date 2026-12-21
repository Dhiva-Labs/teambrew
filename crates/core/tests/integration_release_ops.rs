//! End-to-end integration tests for release_ops wiring:
//! - Desktop closed two days writes a daily backup (keeping 14) at launch and
//!   creates an overdue reminder in the team slice's `notification` table via
//!   `wiring::desktop_tick` and `TeamNotifier`.
//! - Server reminders and daily digest emails reach a fake SMTP sink with no
//!   cron job via `wiring::server_tick`, `SmtpMailer`, `TeamNotifier`, and
//!   `TeamDigest`, respecting per-person switches and guest project visibility.
//! - Live reminders (`team::service::notify::reminders_at`) respect workspace
//!   and per-person timezones instead of the server's OS local timezone.

mod common;
mod server_util;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use server_util::*;
use teambrew_core::api::{App, Mode};
use teambrew_core::config::Storage;
use teambrew_core::features::release_ops::{data, wiring};
use teambrew_core::features::server::config::ServerConfig;
use teambrew_core::features::team::{query as team_query, service::notify as team_notify};
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

fn backups(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir.join("backups"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        // Both names: archives from before the rename to Teambrew too.
        .filter(|n| (n.starts_with("teambrew-backup-") || n.starts_with("crewline-backup-")) && n.ends_with(".tar"))
        .collect();
    // By time: both prefixes are 16 characters long.
    v.sort_by(|a, b| a[16..].cmp(&b[16..]));
    v
}

fn stamp(t: DateTime<Utc>) -> String {
    t.format("%Y%m%dT%H%M%S%.3fZ").to_string().replace('.', "")
}

/// Minimal local SMTP sink on a port below 32768 that accepts messages and
/// records each raw DATA payload.
fn smtp_sink() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = (27110..=27199)
        .find_map(|p| TcpListener::bind(("127.0.0.1", p)).ok())
        .expect("a free port below 32768 for the fake SMTP sink");
    let port = listener.local_addr().unwrap().port();
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut c) = conn else { continue };
            let g = g.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let _ = c.write_all(b"220 sink ESMTP\r\n");
                let mut line = String::new();
                loop {
                    line.clear();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let cmd = line.trim_end().to_ascii_uppercase();
                    let reply: &[u8] = if cmd.starts_with("EHLO") {
                        b"250-sink\r\n250 8BITMIME\r\n"
                    } else if cmd.starts_with("HELO")
                        || cmd.starts_with("MAIL")
                        || cmd.starts_with("RCPT")
                        || cmd.starts_with("RSET")
                        || cmd.starts_with("NOOP")
                    {
                        b"250 OK\r\n"
                    } else if cmd == "DATA" {
                        let _ = c.write_all(b"354 go ahead\r\n");
                        let mut msg = String::new();
                        loop {
                            let mut l2 = String::new();
                            if r.read_line(&mut l2).unwrap_or(0) == 0 || l2.trim_end() == "." {
                                break;
                            }
                            msg.push_str(&l2);
                        }
                        g.lock().unwrap().push(msg);
                        b"250 queued\r\n"
                    } else if cmd == "QUIT" {
                        let _ = c.write_all(b"221 bye\r\n");
                        break;
                    } else {
                        b"502 no\r\n"
                    };
                    let _ = c.write_all(reply);
                }
            });
        }
    });
    (port, got)
}

#[test]
fn desktop_closed_two_days_writes_backup_and_shows_overdue_reminder_in_team_bell() {
    let ws = common::workspace(); // Europe/London
    let dir = ws.dir.path().to_path_buf();
    let owner = ws.owner.user_id.clone().unwrap();
    let now = Utc::now();
    let today = now.with_timezone(&chrono_tz::Europe::London).date_naive();

    let web = ws
        .svc
        .command(&ws.owner, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    // Unassigned on a desktop workspace belongs to the owner.
    let due = (today - Duration::days(2)).to_string();
    ws.svc
        .command(&ws.owner, None, |w| {
            task::create(
                w,
                &web,
                &NewTask {
                    title: "Send the invoice".into(),
                    rest: json!({ "deadline": due }).as_object().unwrap().clone(),
                },
            )
        })
        .unwrap();

    // Build a real desktop App and run the real wired `wiring::desktop_tick`.
    let common::Ws { dir: _keep, lock, svc, owner: owner_actor } = ws;
    let svc = Arc::new(svc);
    let storage = Storage::inspect(&dir);
    let app = Arc::new(App::new(Mode::Normal(svc.clone()), 27101, "0".repeat(64), Arc::new(lock), storage));

    // Seed 14 backups ending two days ago so launch must write a fresh backup and keep 14.
    let two_days_ago = now - Duration::days(2);
    for i in 0..14 {
        let t = two_days_ago - Duration::days(i);
        fs::write(dir.join("backups").join(format!("crewline-backup-{}.tar", stamp(t))), b"old").unwrap();
    }

    // Relaunch after two days closed.
    let ran = wiring::desktop_tick(&app, now).expect("desktop tick ran");
    assert!(ran.iter().any(|r| r.job == "desktop_backup" && r.done == 1 && r.error.is_none()), "{ran:?}");
    assert!(ran.iter().any(|r| r.job == "reminders" && r.done == 1 && r.error.is_none()), "{ran:?}");

    // 14 backups kept, newest is a real tar backup.
    let kept = backups(&dir);
    assert_eq!(kept.len(), 14, "{kept:?}");
    let scratch = tempfile::tempdir().unwrap();
    let manifest =
        teambrew_core::ops::backup::extract(&dir.join("backups").join(&kept[13]), &scratch.path().join("c.db"))
            .unwrap();
    assert!(manifest.file.events > 0);

    // The overdue reminder landed in the real team `notification` table via TeamNotifier.
    let notifs = svc.store().read(|c| team_query::notifications(c, &owner, false, 50)).unwrap();
    assert_eq!(notifs.len(), 1, "{notifs:?}");
    assert_eq!(notifs[0].kind, "overdue");
    assert_eq!(notifs[0].task_key.as_deref(), Some("WEB-1"));
    assert_eq!(notifs[0].due.as_deref(), Some(due.as_str()));
    assert_eq!(svc.store().read(|c| team_query::unread_count(c, &owner)).unwrap(), 1);

    // A second tick the same day writes no second backup and adds no duplicate notification.
    let ran2 = wiring::desktop_tick(&app, now + Duration::minutes(5)).expect("second tick");
    assert!(ran2.iter().any(|r| r.job == "desktop_backup" && r.done == 0), "{ran2:?}");
    assert!(ran2.iter().any(|r| r.job == "reminders" && r.done == 0), "{ran2:?}");
    assert_eq!(svc.store().read(|c| team_query::notifications(c, &owner, false, 50)).unwrap().len(), 1);

    // Turning off overdue via team's `notification_setting` stops release_ops too (shared table).
    team_notify::set_enabled(svc.store(), &owner, "overdue", false).unwrap();
    let due2 = (today - Duration::days(3)).to_string();
    svc.command(&owner_actor, None, |w| {
        task::create(
            w,
            &web,
            &NewTask { title: "Renew domain".into(), rest: json!({ "deadline": due2 }).as_object().unwrap().clone() },
        )
    })
    .unwrap();
    let ran3 = wiring::desktop_tick(&app, now + Duration::minutes(10)).expect("third tick");
    assert!(ran3.iter().any(|r| r.job == "reminders" && r.done == 0), "{ran3:?}");
    assert_eq!(svc.store().read(|c| team_query::notifications(c, &owner, false, 50)).unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reminder_and_digest_emails_reach_fake_smtp_sink_with_no_cron() {
    let s = server_with(ServerConfig::loopback(27102));
    let owner = s.owner().await;
    // Finish setup with Europe/London timezone.
    assert_eq!(
        s.post(
            "/api/server/setup/workspace",
            Some(&owner),
            json!({ "name": "Northwind", "timezone": "Europe/London", "working_days": "1,2,3,4,5" }),
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(s.post("/api/server/setup/email", Some(&owner), json!({ "skip": true })).await.status, StatusCode::OK);
    // Setup checks include the release_ops update-check checklist item.
    let checks = s.get("/api/server/setup/checks", Some(&owner)).await;
    assert_eq!(checks.status, StatusCode::OK);
    let updates_item = checks.body["checklist"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == json!("updates"))
        .expect("updates checklist item");
    assert!(updates_item["text"].as_str().unwrap().contains("release key"), "{updates_item:?}");
    assert_eq!(s.post("/api/server/setup/finish", Some(&owner), json!({})).await.status, StatusCode::OK);

    // Before SMTP is configured, /api/ops/reminders says email is not ready.
    let prefs = s.get("/api/ops/reminders", Some(&owner)).await;
    assert_eq!(prefs.status, StatusCode::OK);
    assert_eq!(prefs.body["email"]["ready"], json!(false));
    assert_eq!(prefs.body["email"]["address"], json!("asha@example.com"));
    assert_eq!(prefs.body["timezone"], json!("Europe/London"));

    // Configure SMTP pointing to our local fake SMTP sink (< 32768).
    let (smtp_port, sent_raw) = smtp_sink();
    let r = s
        .call(
            Method::PUT,
            "/api/admin/email",
            Some(&owner),
            Some(json!({
                "host": "127.0.0.1",
                "port": smtp_port,
                "security": "none",
                "from_address": "plan@example.com",
                "from_name": "Teambrew"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.get("/api/ops/reminders", Some(&owner)).await.body["email"]["ready"], json!(true));

    // Create two projects, a teammate, and a guest who will be removed from OPS.
    let web = s.project(&owner, "WEB").await;
    let ops = s.project(&owner, "OPS").await;
    let owner_id = s.me(&owner).await["user"]["id"].as_str().unwrap().to_string();
    let ravi = s.join(&owner, "ravi@example.com", "member", json!([])).await;
    let guest = s
        .join(
            &owner,
            "guest@example.com",
            "guest",
            json!([
                { "project_id": web, "role": "editor" },
                { "project_id": ops, "role": "editor" }
            ]),
        )
        .await;
    let guest_id = s.me(&guest).await["user"]["id"].as_str().unwrap().to_string();

    // Advance notification cursor before creating the assignment so Ravi's assignment creates a bell item.
    assert_eq!(s.get("/api/notifications", Some(&owner)).await.status, StatusCode::OK);

    // Overdue task and due-tomorrow task for Asha, plus Ravi assigns Asha a third task.
    assert_eq!(
        s.post(
            &format!("/api/projects/{web}/tasks"),
            Some(&owner),
            json!({ "title": "Content audit", "deadline": "2026-12-15", "assignee_id": owner_id }),
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        s.post(
            &format!("/api/projects/{web}/tasks"),
            Some(&owner),
            json!({ "title": "Sign the lease", "deadline": "2026-12-19", "assignee_id": owner_id }),
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        s.post(
            &format!("/api/projects/{web}/tasks"),
            Some(&ravi),
            json!({ "title": "Fix the footer", "assignee_id": owner_id }),
        )
        .await
        .status,
        StatusCode::OK
    );
    // Assign the guest an overdue task in OPS, then remove the guest from OPS.
    assert_eq!(
        s.post(
            &format!("/api/projects/{ops}/tasks"),
            Some(&owner),
            json!({ "title": "Secret server budget", "deadline": "2026-12-10", "assignee_id": guest_id }),
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        s.call(
            Method::PUT,
            &format!("/api/admin/users/{guest_id}/projects/{ops}"),
            Some(&owner),
            Some(json!({ "role": null })),
        )
        .await
        .status,
        StatusCode::OK
    );

    // Run one tick of the server's built-in scheduler at 08:00 London time (no cron job).
    let app = s.app.clone();
    let ran = tokio::task::spawn_blocking(move || wiring::server_tick(&app, utc("2026-12-18T08:00:00Z")))
        .await
        .unwrap()
        .expect("server tick ran");
    assert!(ran.iter().any(|r| r.job == "reminders" && r.done == 2 && r.error.is_none()), "{ran:?}");
    assert!(ran.iter().any(|r| r.job == "digest" && r.done == 1 && r.error.is_none()), "{ran:?}");

    // The fake SMTP sink received Asha's digest email, and nothing for the removed guest.
    let mails = sent_raw.lock().unwrap().clone();
    assert_eq!(mails.len(), 1, "expected 1 digest email, got {mails:?}");
    let body = mails[0].replace("=\r\n", "").replace("=3D", "=");
    assert!(body.contains("To: asha@example.com"), "{body}");
    assert!(body.contains("Subject: Teambrew (Northwind): 1 overdue, 1 due tomorrow, 1 update"), "{body}");
    assert!(body.contains("WEB-1  Content audit"), "{body}");
    assert!(body.contains("WEB-2  Sign the lease"), "{body}");
    assert!(body.contains("ravi assigned you WEB-3 Fix the footer"), "{body}");
    assert!(body.contains(&format!("{}/t/WEB-1", s.cfg.public_url)), "{body}");
    assert!(!body.contains("Secret server budget"), "removed guest's hidden task leaked: {body}");

    // Asha's in-app notifications have the overdue, due_tomorrow, and assigned items.
    let notifs = s.get("/api/notifications", Some(&owner)).await;
    assert_eq!(notifs.status, StatusCode::OK);
    let mut kinds: Vec<&str> = notifs.body.as_array().unwrap().iter().map(|n| n["kind"].as_str().unwrap()).collect();
    kinds.sort();
    assert_eq!(kinds, vec!["assigned", "due_tomorrow", "overdue"]);

    // The removed guest got neither an in-app reminder nor an email about OPS.
    let g_notifs = s.get("/api/notifications", Some(&guest)).await;
    assert!(g_notifs.body.as_array().unwrap().is_empty(), "{:?}", g_notifs.body);

    // Running another tick 5 minutes later sends no duplicate email and no duplicate notification.
    let app = s.app.clone();
    let ran2 = tokio::task::spawn_blocking(move || wiring::server_tick(&app, utc("2026-12-18T08:05:00Z")))
        .await
        .unwrap()
        .expect("second tick");
    assert!(ran2.iter().any(|r| r.job == "reminders" && r.done == 0), "{ran2:?}");
    assert!(ran2.iter().any(|r| r.job == "digest" && r.done == 0), "{ran2:?}");
    assert_eq!(sent_raw.lock().unwrap().len(), 1);

    // Asha turns off the daily digest switch; the next morning sends no email to Asha.
    let r = s.post("/api/ops/reminders", Some(&owner), json!({ "digest": false })).await;
    assert_eq!(r.status, StatusCode::OK);
    let app = s.app.clone();
    let ran3 = tokio::task::spawn_blocking(move || wiring::server_tick(&app, utc("2026-12-19T08:00:00Z")))
        .await
        .unwrap()
        .expect("next morning tick");
    assert!(ran3.iter().any(|r| r.job == "digest" && r.done == 0), "{ran3:?}");
    assert_eq!(sent_raw.lock().unwrap().len(), 1);
}

#[test]
fn live_reminders_respect_workspace_and_person_timezone() {
    let ws = common::workspace();
    let owner = ws.owner.user_id.clone().unwrap();
    // Workspace is Pacific/Auckland (UTC+13 in December), owner has no separate timezone.
    ws.svc
        .store()
        .write(|tx| {
            tx.execute("UPDATE workspace SET timezone = 'Pacific/Auckland'", [])?;
            tx.execute("UPDATE user SET timezone = NULL WHERE id = ?1", [&owner])?;
            Ok(())
        })
        .unwrap();
    let web = ws
        .svc
        .command(&ws.owner, None, |w| {
            project::create(
                w,
                &NewProject { key: "WEB".into(), name: "Web".into(), colour: None, description: None, status: None },
            )
        })
        .unwrap();
    // Due 2026-12-20.
    // At 2026-12-18T12:00:00Z:
    //   - In UTC it is 2026-12-18 (2 days away -> not due tomorrow)
    //   - In Pacific/Auckland (UTC+13) it is 2026-12-19 01:00 (1 day away -> DUE TOMORROW!)
    ws.svc
        .command(&ws.owner, None, |w| {
            task::create(
                w,
                &web,
                &NewTask {
                    title: "Auckland launch".into(),
                    rest: json!({ "assignee_id": owner, "deadline": "2026-12-20" }).as_object().unwrap().clone(),
                },
            )
        })
        .unwrap();

    let added = team_notify::reminders_at(ws.svc.store(), utc("2026-12-18T12:00:00Z")).unwrap();
    assert_eq!(added, 1, "Auckland is already on 19 Dec, so 20 Dec is due tomorrow");
    let notifs = ws.svc.store().read(|c| team_query::notifications(c, &owner, false, 20)).unwrap();
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0].kind, "due_tomorrow");
    assert_eq!(notifs[0].due.as_deref(), Some("2026-12-20"));

    // Verify `data::enabled` agrees with `notification_setting`.
    assert!(ws.svc.store().read(|c| data::enabled(c, &owner, "due_tomorrow")).unwrap());
}
