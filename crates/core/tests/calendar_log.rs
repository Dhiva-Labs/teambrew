//! The one-write-path rules for the calendar slice's commands (plan,
//! section 5): every content change they make is in the log with old and
//! new values, exactly; credential events (feed links, Google links, the
//! Google client) carry no secret; a CSV import is one batch.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use crewline_core::features::calendar::{export, service as cal};
use crewline_core::service::fields::{self, BOOKKEEPING, CONTENT_TABLES};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::{Actor, Service};
use rusqlite::Connection;
use serde_json::{Map, Value};

type Snapshot = BTreeMap<(String, String), Map<String, Value>>;

fn snapshot(c: &Connection) -> Snapshot {
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let not_content = crewline_core::features::not_content_tables();
    let mut out = Snapshot::new();
    for t in &tables {
        if not_content.contains(&t.as_str()) {
            continue;
        }
        assert!(CONTENT_TABLES.contains(&t.as_str()), "table {t} is not classified as content or not");
        let cols = fields::logged_columns(t);
        let mut stmt = c.prepare(&format!("SELECT * FROM {t}")).unwrap();
        let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
        for n in &names {
            assert!(
                BOOKKEEPING.contains(&n.as_str()) || cols.iter().any(|c| c.name == n),
                "{t}.{n} is neither logged nor bookkeeping"
            );
        }
        let mut rows = stmt.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let id: String = r.get("id").unwrap();
            let mut m = Map::new();
            for col in &cols {
                let i = names.iter().position(|n| n == col.name).unwrap();
                m.insert(col.name.to_string(), fields::to_json(col.kind, r.get_ref(i).unwrap()));
            }
            out.insert((t.clone(), id), m);
        }
    }
    out
}

type Diff = BTreeSet<(String, String, String, String, String)>;

fn diff(before: &Snapshot, after: &Snapshot) -> Diff {
    let mut d = Diff::new();
    for (k, new) in after {
        let empty = Map::new();
        let old = before.get(k).unwrap_or(&empty);
        for (f, nv) in new {
            let ov = old.get(f).cloned().unwrap_or(Value::Null);
            if &ov != nv {
                d.insert((k.0.clone(), k.1.clone(), f.clone(), ov.to_string(), nv.to_string()));
            }
        }
    }
    for k in before.keys() {
        assert!(after.contains_key(k), "row {k:?} was hard-deleted");
    }
    d
}

/// The content diff a command's events describe; credential events are
/// collected apart.
fn described(c: &Connection, seqs: &[i64]) -> (Diff, Vec<(String, String)>) {
    let mut d = Diff::new();
    let mut security = Vec::new();
    for seq in seqs {
        let (et, eid, changes): (String, String, String) = c
            .query_row("SELECT entity_type, entity_id, changes FROM activity_event WHERE seq = ?1", [seq], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        if !export::EXPORTED_EVENT_TYPES.contains(&et.as_str()) {
            security.push((et, changes));
            continue;
        }
        let table = if et == "user_access" { "user".to_string() } else { et };
        for ch in serde_json::from_str::<Vec<Value>>(&changes).unwrap() {
            d.insert((
                table.clone(),
                eid.clone(),
                ch["field"].as_str().unwrap().to_string(),
                ch["old"].to_string(),
                ch["new"].to_string(),
            ));
        }
    }
    (d, security)
}

struct Checker<'a> {
    svc: &'a Service,
    actor: Actor,
    conn: Connection,
    /// Secrets that must never appear in any event.
    secrets: Vec<String>,
}

impl Checker<'_> {
    fn run<T>(
        &mut self,
        name: &str,
        f: impl FnOnce(&mut crewline_core::service::W<'_>) -> crewline_core::Result<T>,
    ) -> T
    where
        T: serde::Serialize + serde::de::DeserializeOwned,
    {
        let before = snapshot(&self.conn);
        let out = self.svc.command_outcome(&self.actor, None, f).unwrap_or_else(|e| panic!("{name}: {e}"));
        let after = snapshot(&self.conn);
        let d = diff(&before, &after);
        let (desc, security) = described(&self.conn, &out.events);
        if !d.is_empty() {
            assert!(!out.events.is_empty(), "{name}: a write produced no event");
        }
        assert_eq!(desc, d, "{name}: events do not describe the change exactly");
        for (_, changes) in &security {
            for s in &self.secrets {
                assert!(!changes.contains(s.as_str()), "{name}: a security event holds a secret");
            }
        }
        let batches: BTreeSet<String> = out
            .events
            .iter()
            .map(|s| {
                self.conn
                    .query_row("SELECT batch_id || at FROM activity_event WHERE seq = ?1", [s], |r| r.get(0))
                    .unwrap()
            })
            .collect();
        assert!(batches.len() <= 1, "{name}: one command, one batch");
        out.value
    }
}

#[test]
fn the_slice_tables_are_not_content_and_the_policy_is_logged() {
    let nc = crewline_core::features::not_content_tables();
    for t in ["feed_token", "google_client", "google_link", "google_event"] {
        assert!(nc.contains(&t), "{t} should be listed as not content");
    }
    assert!(fields::WORKSPACE.iter().any(|c| c.name == "google_calendar"));
    assert!(fields::WORKSPACE.iter().any(|c| c.name == "google_domain"));
}

#[test]
fn every_calendar_write_is_logged_exactly() {
    let ws = common::workspace();
    let conn = Connection::open(ws.path()).unwrap();
    let me = ws.owner.user_id.clone().unwrap();
    let mut ck = Checker { svc: &ws.svc, actor: ws.owner.clone(), conn, secrets: vec![] };

    let web = ck.run("create project", |w| {
        project::create(
            w,
            &NewProject { key: "WEB".into(), name: "Website".into(), colour: None, description: None, status: None },
        )
    });

    // Feed links: a feed_token event, never the hash or the secret.
    let hash = "f".repeat(64);
    ck.secrets.push(hash.clone());
    let feed = ck.run("person feed", |w| cal::feed_create(w, &me, None, &hash));
    let hash2 = "e".repeat(64);
    ck.secrets.push(hash2.clone());
    let pfeed = ck.run("project feed", |w| cal::feed_create(w, &me, Some(&web), &hash2));
    let hash3 = "d".repeat(64);
    ck.secrets.push(hash3.clone());
    ck.run("reset the person feed", |w| cal::feed_create(w, &me, None, &hash3));
    ck.run("remove the project feed", |w| cal::feed_revoke(w, &me, &pfeed.id));
    let revoked: Option<String> =
        ck.conn.query_row("SELECT revoked_at FROM feed_token WHERE id = ?1", [&feed.id], |r| r.get(0)).unwrap();
    assert!(revoked.is_some(), "reset revokes the old link");
    let n: i64 = ck
        .conn
        .query_row("SELECT count(*) FROM activity_event WHERE entity_type = 'feed_token'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 5, "created, created, revoked + created, revoked");

    // The Google Calendar policy: a workspace event with old and new values.
    ck.run("policy members choose", |w| cal::set_policy(w, "members_choose", Some("@Example.com")));
    ck.run("policy off", |w| cal::set_policy(w, "off", None));
    ck.run("policy unchanged", |w| cal::set_policy(w, "off", None));
    let changes: String = ck
        .conn
        .query_row(
            "SELECT changes FROM activity_event WHERE entity_type = 'workspace' AND action = 'updated' ORDER BY seq LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: Vec<Value> = serde_json::from_str(&changes).unwrap();
    assert_eq!(v[0]["field"], "google_calendar");
    assert_eq!(v[0]["old"], Value::Null);
    assert_eq!(v[0]["new"], "members_choose");
    assert_eq!(v[1]["new"], "example.com");
    assert!(ck.svc.command(&ws.owner, None, |w| cal::set_policy(w, "everyone", None)).is_err());

    // CSV import: tasks and new labels, one batch, exactly described.
    let csv = "Title,Status,Planned start,Planned end,Deadline,Labels,Assignee,Estimate\n\
               Content audit,In progress,2026-12-07,2026-12-11,2026-12-15,\"Copy, Urgent\",Asha Rao,6.5\n\
               Wireframes,Done,2026-12-01,2026-12-03,,Copy,,\n\
               ,,,,,,,\n\
               Bad dates,Planned,2026-12-10,2026-12-01,,,,\n";
    let parsed = export::parse_csv(csv).unwrap();
    let mapping = export::suggest_mapping(&parsed.headers);
    let res = ck.run("import", |w| cal::import(w, &web, &mapping, &parsed.rows));
    assert_eq!(res.created, 2);
    assert_eq!(res.skipped.len(), 1);
    assert_eq!(res.skipped[0].row, 5);
    assert!(res.event_id.is_some());
    let in_batch: i64 = ck
        .conn
        .query_row("SELECT count(*) FROM activity_event WHERE batch_id = ?1", [&res.batch_id], |r| r.get(0))
        .unwrap();
    assert_eq!(in_batch, 4, "two labels and two tasks in one batch");
    let labels: String =
        ck.conn.query_row("SELECT labels FROM task WHERE id = ?1", [&res.task_ids[0]], |r| r.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Vec<String>>(&labels).unwrap().len(), 2);

    // Google links: google_link events, never the token.
    let sealed = "v1:sealed-refresh-token-bytes";
    ck.secrets.push(sealed.into());
    let saved = ck.run("connect google", |w| {
        cal::link_save(
            w,
            &cal::LinkInput {
                user_id: &me,
                google_email: "asha@example.com",
                google_hd: None,
                selection: "mine",
                projects: &[],
                refresh_token_enc: sealed,
                purpose: "calendar",
                scopes: "https://www.googleapis.com/auth/calendar.app.created",
            },
        )
    });
    ck.run("what goes", |w| cal::link_selection(w, &saved.id, "projects", std::slice::from_ref(&web)));
    ck.run("reconnect", |w| cal::link_status(w, &saved.id, "reconnect", None));
    ck.run("reconnected", |w| {
        cal::link_save(
            w,
            &cal::LinkInput {
                user_id: &me,
                google_email: "asha@example.com",
                google_hd: None,
                selection: "mine",
                projects: &[],
                refresh_token_enc: "v1:another-sealed-token",
                purpose: "calendar",
                scopes: "https://www.googleapis.com/auth/calendar.app.created",
            },
        )
    });
    ck.run("disconnect", |w| cal::link_forget(w, &saved.id, "disconnected"));
    let kinds: Vec<String> = ck
        .conn
        .prepare("SELECT action FROM activity_event WHERE entity_type = 'google_link' ORDER BY seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(kinds, ["created", "updated", "updated", "updated", "deleted"]);
    let all: String =
        ck.conn.query_row("SELECT group_concat(changes, ' ') FROM activity_event", [], |r| r.get(0)).unwrap();
    assert!(!all.contains("sealed"), "no token in the log");
}

#[test]
fn a_bad_import_writes_nothing() {
    let ws = common::workspace();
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
    let head = |svc: &Service| svc.store().read(crewline_core::service::query::head).unwrap();
    let before = head(&ws.svc);
    let parsed = export::parse_csv("Title,Status\nOne,Nonsense\n").unwrap();
    let mapping = export::suggest_mapping(&parsed.headers);
    let err = ws.svc.command(&ws.owner, None, |w| cal::import(w, &web, &mapping, &parsed.rows)).unwrap_err();
    assert!(err.to_string().contains("No rows"), "{err}");
    assert_eq!(head(&ws.svc), before);
    let parsed = export::parse_csv("Name\nOne\n").unwrap();
    let err = ws.svc.command(&ws.owner, None, |w| cal::import(w, &web, &[None], &parsed.rows)).unwrap_err();
    assert!(err.to_string().contains("title"), "{err}");
}
