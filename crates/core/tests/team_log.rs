//! The team slice's commands keep the one-write-path rules (plan, section
//! 5): every write is logged, and each event's changes describe exactly the
//! field diff. The harness is the one in log_rules.rs.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use crewline_core::features::team::service::{board, comments, people};
use crewline_core::service::fields::{self, BOOKKEEPING, CONTENT_TABLES};
use crewline_core::service::label::{self, NewLabel};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, Via};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

type Snapshot = BTreeMap<(String, String), Map<String, Value>>;

/// Every row of every content table, logged columns only. Fails on a column
/// that is neither logged nor named bookkeeping, and on an unknown table.
fn snapshot(c: &Connection) -> Snapshot {
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut out = Snapshot::new();
    // Tables that are not content: written outside commands, or the log itself.
    let not_content = crewline_core::features::not_content_tables();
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

/// (table, id, field, old, new) for every changed or created field.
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

fn table_of(entity_type: &str) -> &str {
    match entity_type {
        "user_access" => "user",
        t => t,
    }
}

/// The diff the events of one command describe.
fn described(c: &Connection, seqs: &[i64]) -> Diff {
    let mut d = Diff::new();
    for seq in seqs {
        let (et, eid, changes): (String, String, String) = c
            .query_row("SELECT entity_type, entity_id, changes FROM activity_event WHERE seq = ?1", [seq], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        // Requests and nudges are the slice's own tables, not content: their
        // events are checked in team_roles.rs, not against the snapshot.
        if crewline_core::features::not_content_tables().contains(&table_of(&et)) {
            continue;
        }
        let changes: Vec<Value> = serde_json::from_str(&changes).unwrap();
        for ch in changes {
            d.insert((
                table_of(&et).to_string(),
                eid.clone(),
                ch["field"].as_str().unwrap().to_string(),
                ch["old"].to_string(),
                ch["new"].to_string(),
            ));
        }
    }
    d
}

struct Checker<'a> {
    svc: &'a Service,
    actor: Actor,
    conn: Connection,
    commands: usize,
}

impl Checker<'_> {
    /// Runs one command and checks its events against the table diff.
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
        let described = described(&self.conn, &out.events);
        if !d.is_empty() {
            assert!(!out.events.is_empty(), "{name}: a write produced no event");
        }
        assert_eq!(described, d, "{name}: events do not describe the change exactly");
        // Every event of one command shares the batch and the time.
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
        self.commands += 1;
        out.value
    }
}

#[test]
fn team_commands_are_logged_and_described_exactly() {
    let ws = common::workspace();
    let conn = Connection::open(ws.path()).unwrap();
    let mut ck = Checker { svc: &ws.svc, actor: ws.owner.clone(), conn, commands: 0 };
    let me = ws.owner.user_id.clone().unwrap();

    let web = ck.run("create project", |w| {
        project::create(
            w,
            &NewProject { key: "WEB".into(), name: "Website".into(), colour: None, description: None, status: None },
        )
    });
    let ops = ck.run("create second project", |w| {
        project::create(
            w,
            &NewProject {
                key: "OPS".into(),
                name: "Office move".into(),
                colour: None,
                description: None,
                status: None,
            },
        )
    });
    // People without sign-in.
    let mei = ck.run("add a person", |w| {
        people::create(
            w,
            &people::NewPerson {
                name: "Mei Chen".into(),
                email: Some("mei@example.com".into()),
                colour: None,
                ..Default::default()
            },
        )
    });
    let tom = ck.run("add a person without email", |w| {
        people::create(
            w,
            &people::NewPerson {
                name: "Tom Okafor".into(),
                email: None,
                colour: Some("#CFE0D8".into()),
                ..Default::default()
            },
        )
    });
    ck.run("edit a person", |w| {
        people::update(
            w,
            &tom,
            json!({"name": "Tom Okafor-Reid", "email": "tom@example.com", "colour": "#DCD3EC"}).as_object().unwrap(),
        )
    });
    ck.run("clear an email", |w| people::update(w, &tom, json!({"email": ""}).as_object().unwrap()));
    ck.run("remove a person", |w| people::set_deleted(w, &tom, true));
    ck.run("bring a person back", |w| people::set_deleted(w, &tom, false));

    // Assigning and watching.
    let t1 =
        ck.run("create task", |w| task::create(w, &web, &NewTask { title: "Wireframes".into(), rest: Map::new() }));
    let t2 =
        ck.run("create second task", |w| task::create(w, &web, &NewTask { title: "Copy".into(), rest: Map::new() }));
    let t3 =
        ck.run("create third task", |w| task::create(w, &web, &NewTask { title: "Launch".into(), rest: Map::new() }));
    ck.run("assign", |w| task::update(w, &t1, json!({"assignee_id": mei}).as_object().unwrap()));
    ck.run("watch", |w| board::set_watching(w, &t1, &me, true));
    ck.run("watch again changes nothing", |w| board::set_watching(w, &t1, &me, true));
    ck.run("another watcher", |w| board::set_watching(w, &t1, &tom, true));
    ck.run("stop watching", |w| board::set_watching(w, &t1, &me, false));

    // Board: another column, then reorder.
    ck.run("to another column", |w| board::place(w, &t1, Some("in_progress"), None, None));
    ck.run("to done, after a card", |w| board::place(w, &t2, Some("done"), Some(&t1), None));
    ck.run("to the top", |w| board::place(w, &t3, None, None, Some(&t1)));
    ck.run("to the end", |w| board::place(w, &t1, None, None, None));
    // A subtask's key can equal a top-level task's key: placing between them never panics.
    let sub = ck.run("create subtask", |w| {
        task::create(
            w,
            &web,
            &NewTask { title: "Sketches".into(), rest: json!({"parent_id": t1}).as_object().unwrap().clone() },
        )
    });
    ck.run("after a card whose key a subtask shares", |w| board::place(w, &t2, None, Some(&sub), None));
    ck.run("before it", |w| board::place(w, &t3, None, None, Some(&sub)));

    // Comments with mentions.
    let c1 = ck.run("comment", |w| comments::add(w, &t1, &format!("<@{mei}> the **sitemap** is in")));
    ck.run("edit a comment", |w| comments::edit(w, &c1, &format!("<@{mei}> <@{tom}> the sitemap is in")));
    ck.run("delete a comment", |w| comments::delete(w, &c1));

    // Revert, as one event and as a batch.
    let urgent = ck.run("label", |w| label::create(w, &web, &NewLabel { name: "Urgent".into(), colour: None }));
    ck.run("label a task", |w| task::update(w, &t2, json!({"labels": [urgent]}).as_object().unwrap()));
    let seq_of = |c: &Connection, sql: &str| -> String { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    let last_title = {
        ck.run("retitle", |w| task::update(w, &t3, json!({"title": "Launch day"}).as_object().unwrap()));
        seq_of(&ck.conn, "SELECT id FROM activity_event ORDER BY seq DESC LIMIT 1")
    };
    ck.run("revert a field", |w| crewline_core::features::team::revert(w, &last_title, false, false));
    let del = {
        ck.run("delete label", |w| label::delete(w, &urgent));
        seq_of(&ck.conn, "SELECT id FROM activity_event ORDER BY seq DESC LIMIT 1")
    };
    ck.run("revert the label delete, whole batch", |w| crewline_core::features::team::revert(w, &del, true, false));
    let mv = {
        ck.run("move", |w| task::move_to_project(w, &t1, &ops));
        seq_of(&ck.conn, "SELECT id FROM activity_event ORDER BY seq DESC LIMIT 1")
    };
    ck.run("revert the move", |w| crewline_core::features::team::revert(w, &mv, false, false));
    let gone = {
        ck.run("delete task", |w| task::delete(w, &t1));
        seq_of(
            &ck.conn,
            "SELECT id FROM activity_event WHERE action = 'deleted' AND entity_type = 'task' ORDER BY seq LIMIT 1",
        )
    };
    ck.run("revert the delete", |w| crewline_core::features::team::revert(w, &gone, false, false));
    let created =
        seq_of(&ck.conn, &format!("SELECT id FROM activity_event WHERE entity_id = '{t3}' AND action = 'created'"));
    ck.run("revert a create (with confirm)", |w| crewline_core::features::team::revert(w, &created, false, true));
    let person = seq_of(
        &ck.conn,
        &format!(
            "SELECT id FROM activity_event WHERE entity_id = '{tom}' AND entity_type = 'user' AND action = 'created'"
        ),
    );
    ck.run("revert adding a person", |w| crewline_core::features::team::revert(w, &person, true, true));
    // Watchers and labels revert as sets; a comment and a restore revert too.
    let watch = {
        ck.run("watch t2", |w| board::set_watching(w, &t2, &me, true));
        seq_of(&ck.conn, "SELECT id FROM activity_event ORDER BY seq DESC LIMIT 1")
    };
    let out = ck.run("revert the watch", |w| crewline_core::features::team::revert(w, &watch, false, false));
    assert!(out.reverted, "revert the watch: {:?}", out.message);
    let labelled = {
        ck.run("label t2 again", |w| task::update(w, &t2, json!({"labels": []}).as_object().unwrap()));
        seq_of(&ck.conn, "SELECT id FROM activity_event ORDER BY seq DESC LIMIT 1")
    };
    let out =
        ck.run("revert taking a label off", |w| crewline_core::features::team::revert(w, &labelled, false, false));
    assert!(out.reverted, "revert taking a label off: {:?}", out.message);
    let said = {
        ck.run("comment again", |w| comments::add(w, &t2, "looks good"));
        seq_of(&ck.conn, "SELECT id FROM activity_event ORDER BY seq DESC LIMIT 1")
    };
    let out = ck.run("revert a comment", |w| crewline_core::features::team::revert(w, &said, false, false));
    assert!(out.reverted, "revert a comment: {:?}", out.message);
    let back = {
        ck.run("delete t2", |w| task::delete(w, &t2));
        ck.run("restore t2", |w| task::restore(w, &t2));
        seq_of(&ck.conn, "SELECT id FROM activity_event ORDER BY seq DESC LIMIT 1")
    };
    let out = ck.run("revert a restore", |w| crewline_core::features::team::revert(w, &back, false, false));
    assert!(out.reverted, "revert a restore: {:?}", out.message);

    // Team roles (schema step 17): placement, members, permissions, review,
    // blocked, requests and nudges.
    use crewline_core::features::team::service::lead;
    ck.run("place a person", |w| {
        people::update(w, &mei, json!({"job_title": "Designer", "team": "Web", "manager_id": me}).as_object().unwrap())
    });
    ck.run("clear a job title", |w| people::update(w, &mei, json!({"job_title": ""}).as_object().unwrap()));
    ck.run("add a member", |w| lead::set_member(w, &ops, &mei, Some("editor")));
    ck.run("make them lead", |w| lead::set_member(w, &ops, &mei, Some("lead")));
    ck.run("take them off", |w| lead::set_member(w, &ops, &mei, None));
    ck.run("permissions", |w| {
        lead::set_permissions(w, json!({"assign": ["editor", "lead", "admin"]}).as_object().unwrap())
    });
    ck.run("permissions back to default", |w| lead::set_permissions(w, json!({"assign": null}).as_object().unwrap()));
    ck.run("require review", |w| project::update(w, &web, json!({"require_review": true}).as_object().unwrap()));
    let t4 =
        ck.run("a task to review", |w| task::create(w, &web, &NewTask { title: "Hero copy".into(), rest: Map::new() }));
    ck.run("a reviewer", |w| task::update(w, &t4, json!({"reviewer_id": mei}).as_object().unwrap()));
    ck.run("ready for review", |w| task::update(w, &t4, json!({"review_state": "ready"}).as_object().unwrap()));
    ck.run("approve and finish", |w| {
        task::update(w, &t4, json!({"review_state": "approved", "status": "done"}).as_object().unwrap())
    });
    ck.run("blocked", |w| task::update(w, &t4, json!({"blocked_reason": "Waiting on copy"}).as_object().unwrap()));
    ck.run("unblocked", |w| task::update(w, &t4, json!({"blocked_reason": null}).as_object().unwrap()));
    ck.run("no reviewer", |w| task::update(w, &t4, json!({"reviewer_id": null}).as_object().unwrap()));
    let req = ck.run("ask the lead", |w| {
        lead::ask(
            w,
            &lead::NewRequest {
                kind: "assign".into(),
                task: t4.clone(),
                payload: json!({"assignee_id": mei}).as_object().unwrap().clone(),
                note: None,
            },
        )
    });
    ck.run("approve the request", |w| lead::decide(w, &req, true));
    ck.run("nudge", |w| lead::nudge(w, &t4, Some("How is it going?")));
    assert!(ck.commands >= 30);
    let _ = (Actor { user_id: None, via: Via::App, agent: None }, Value::Null);
}
