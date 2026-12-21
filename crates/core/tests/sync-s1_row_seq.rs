//! row_seq and access_version (plan, sections 4 and 8; SYNC.md, 4.1): every
//! event stamps its row in the same transaction, the one-time backfill
//! matches the log, stamping never rewrites updated_at, and access_version
//! follows every change of role, membership, guest status or disabling.

#[path = "sync-s1_support/mod.rs"]
mod support;

use rusqlite::Connection;
use serde_json::{Map, json};
use support::Authority;
use teambrew_core::db::migrate;
use teambrew_core::features::sync_s1::authority::level;
use teambrew_core::service::fields::CONTENT_TABLES;
use teambrew_core::service::label::{self, NewLabel};
use teambrew_core::service::{project, task};

/// Every content row's row_seq equals the newest seq of an event naming it
/// (`user_access` counts for `user`), or 0 when none does.
fn check_row_seq(c: &Connection) {
    for t in CONTENT_TABLES {
        let types = if *t == "user" { "('user', 'user_access')".to_string() } else { format!("('{t}')") };
        let bad: Vec<(String, i64, i64)> = c
            .prepare(&format!(
                "SELECT id, row_seq, coalesce((SELECT max(seq) FROM activity_event e
                   WHERE e.entity_type IN {types} AND e.entity_id = x.id), 0) AS want
                 FROM \"{t}\" x WHERE row_seq <> want"
            ))
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(bad.is_empty(), "{t}: rows whose row_seq is not their newest event: {bad:?}");
    }
}

#[test]
fn row_seq_matches_log() {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    a.rename_person(&ravi, "Ravi K");
    a.set_role(&ravi, "admin");
    let web = a.add_project("WEB", "Website");
    let ops = a.add_project("OPS", "Operations");
    let t1 = a.add_task(&web, "One");
    let t2 = a.add_task_with(&web, "Two", json!({ "parent_id": t1 }));
    a.update_task(&t1, json!({ "title": "One again", "planned_start": "2027-01-04" }));
    let (w2, o2) = (web.clone(), ops.clone());
    let (t1b, t2b) = (t1.clone(), t2.clone());
    a.run(move |w| {
        let l = label::create(w, &w2, &NewLabel { name: "urgent".into(), colour: None })?;
        task::update(w, &t2b, json!({ "labels": [l] }).as_object().unwrap())?;
        project::update(w, &o2, json!({ "name": "Ops" }).as_object().unwrap())?;
        task::delete(w, &t1b)?;
        task::restore(w, &t1b)?;
        task::move_to_project(w, &t1b, &o2)
    });
    a.add_member(&web, &ravi, "editor");
    a.set_policy(json!({ "offline_copies": "read_only", "offline_max_days": 14 }));
    let path = a.svc().store().path().to_path_buf();
    let c = Connection::open(path).unwrap();
    check_row_seq(&c);
    let ws_seq: i64 = c.query_row("SELECT row_seq FROM workspace", [], |r| r.get(0)).unwrap();
    let head: i64 = c.query_row("SELECT max(seq) FROM activity_event", [], |r| r.get(0)).unwrap();
    assert_eq!(ws_seq, head, "the policy change was the last event");
}

#[test]
fn stamping_row_seq_keeps_updated_at() {
    let a = Authority::start();
    let web = a.add_project("WEB", "Website");
    let t = a.add_task(&web, "One");
    let path = a.svc().store().path().to_path_buf();
    let c = Connection::open(&path).unwrap();
    let (at, updated): (String, String) = c
        .query_row(
            "SELECT e.at, t.updated_at FROM task t JOIN activity_event e ON e.seq = t.row_seq WHERE t.id = ?1",
            [&t],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(updated, at, "the event's stamp left the command's updated_at alone");
    c.execute("UPDATE task SET row_seq = row_seq + 1000 WHERE id = ?1", [&t]).unwrap();
    let after: String = c.query_row("SELECT updated_at FROM task WHERE id = ?1", [&t], |r| r.get(0)).unwrap();
    assert_eq!(after, updated);
    // A content UPDATE that forgets updated_at still gets it.
    c.execute("UPDATE task SET title = 'x' WHERE id = ?1", [&t]).unwrap();
    let after: String = c.query_row("SELECT updated_at FROM task WHERE id = ?1", [&t], |r| r.get(0)).unwrap();
    assert_ne!(after, updated);
}

#[test]
fn access_version_follows_role_membership_disable() {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    let av = || a.read(|c| level::access_version(c, &ravi));
    let updated = || {
        let id = ravi.clone();
        a.read(move |c| Ok(c.query_row("SELECT updated_at FROM user WHERE id = ?1", [&id], |r| r.get::<_, String>(0))?))
    };
    let mut v = av();
    let mut step = |what: &str, f: &dyn Fn(), bump: bool| {
        f();
        let now = av();
        assert_eq!(now, if bump { v + 1 } else { v }, "{what}");
        v = now;
    };
    step("role to admin", &|| a.set_role(&ravi, "admin"), true);
    step("a rename is not access", &|| a.rename_person(&ravi, "Ravi K"), false);
    let m = std::cell::RefCell::new(String::new());
    step("added to a project", &|| *m.borrow_mut() = a.add_member(&web, &ravi, "editor"), true);
    let mid = m.borrow().clone();
    let id2 = mid.clone();
    step(
        "project role changed",
        &|| {
            let id = id2.clone();
            let p = web.clone();
            a.run(move |w| {
                let old = teambrew_core::service::fields::read(
                    w.tx,
                    "membership",
                    teambrew_core::service::fields::MEMBERSHIP,
                    &id,
                )?
                .unwrap();
                let mut new = old.clone();
                new.insert("role".into(), json!("viewer"));
                let ch = teambrew_core::service::fields::diff(teambrew_core::service::fields::MEMBERSHIP, &old, &new);
                teambrew_core::service::fields::apply(
                    w.tx,
                    "membership",
                    teambrew_core::service::fields::MEMBERSHIP,
                    &id,
                    &ch,
                    &w.at,
                )?;
                w.event("membership", &id, Some(&p), "updated", &ch)?;
                Ok(())
            })
        },
        true,
    );
    step(
        "removed from the project",
        &|| {
            let id = mid.clone();
            let p = web.clone();
            a.run(move |w| {
                let old = teambrew_core::service::fields::read(
                    w.tx,
                    "membership",
                    teambrew_core::service::fields::MEMBERSHIP,
                    &id,
                )?
                .unwrap();
                let mut new: Map<_, _> = old.clone();
                new.insert("deleted_at".into(), json!(w.at.clone()));
                let ch = teambrew_core::service::fields::diff(teambrew_core::service::fields::MEMBERSHIP, &old, &new);
                teambrew_core::service::fields::apply(
                    w.tx,
                    "membership",
                    teambrew_core::service::fields::MEMBERSHIP,
                    &id,
                    &ch,
                    &w.at,
                )?;
                w.event("membership", &id, Some(&p), "updated", &ch)?;
                Ok(())
            })
        },
        true,
    );
    step("made a guest", &|| a.set_role(&ravi, "guest"), true);
    let before = updated();
    step("disabled", &|| a.set_disabled(&ravi, true), true);
    // The bump itself never rewrites updated_at beyond the command's own.
    let after = updated();
    let at: String =
        a.read(|c| Ok(c.query_row("SELECT at FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| r.get(0))?));
    assert!(after == at && after >= before, "updated_at {after} is the command's {at}");
}

#[test]
fn backfill_matches_log_on_upgrade() {
    // A file at step 10 with rows and events, written as an older build
    // would have left it; step 11 then backfills row_seq once.
    let mut c = Connection::open_in_memory().unwrap();
    migrate::apply(&mut c, 10).unwrap();
    let ts = "2026-12-01T10:00:00.000Z";
    c.execute_batch(&format!(
        "INSERT INTO instance (id, mode, instance_id, created_at, created_by_version) VALUES (1, 'server', 'i', '{ts}', '0');
         INSERT INTO workspace (id, name, timezone, working_days, created_at, updated_at) VALUES ('w', 'Northwind', 'UTC', '1,2,3,4,5', '{ts}', '{ts}');
         INSERT INTO user (id, workspace_id, name, colour, role, created_at, updated_at) VALUES ('u', 'w', 'Asha', '#fff', 'owner', '{ts}', '{ts}');
         INSERT INTO user (id, workspace_id, name, colour, role, created_at, updated_at) VALUES ('v', 'w', 'Ravi', '#fff', 'member', '{ts}', '{ts}');
         INSERT INTO project (id, workspace_id, key, name, colour, status, statuses, sort_key, created_at, updated_at)
           VALUES ('p', 'w', 'WEB', 'Website', '#000', 'active', '[]', 'a', '{ts}', '{ts}');
         INSERT INTO task (id, workspace_id, project_id, number, title, status, sort_key, created_at, updated_at)
           VALUES ('t', 'w', 'p', 1, 'One', 'todo', 'a', '{ts}', '{ts}');
         INSERT INTO task (id, workspace_id, project_id, number, title, status, sort_key, created_at, updated_at)
           VALUES ('t2', 'w', 'p', 2, 'Never logged', 'todo', 'b', '{ts}', '{ts}');"
    ))
    .unwrap();
    let ev = |c: &Connection, et: &str, id: &str| {
        c.execute(
            "INSERT INTO activity_event (id, workspace_id, at, via, entity_type, entity_id, action, changes)
             VALUES (?1, 'w', ?2, 'app', ?3, ?4, 'updated', '[]')",
            rusqlite::params![teambrew_core::clock::new_id(), ts, et, id],
        )
        .unwrap()
    };
    ev(&c, "workspace", "w");
    ev(&c, "user", "u");
    ev(&c, "project", "p");
    ev(&c, "task", "t");
    ev(&c, "user_access", "u");
    ev(&c, "task", "t");
    ev(&c, "user", "v");
    ev(&c, "session", "u");
    migrate::apply(&mut c, 11).unwrap();
    check_row_seq(&c);
    let seq = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(seq("SELECT row_seq FROM task WHERE id = 't'"), 6);
    assert_eq!(seq("SELECT row_seq FROM task WHERE id = 't2'"), 0);
    assert_eq!(seq("SELECT row_seq FROM user WHERE id = 'u'"), 5, "user_access counts, a session event does not");
    assert_eq!(seq("SELECT access_version FROM user WHERE id = 'v'"), 1);
    let updated: String = c.query_row("SELECT updated_at FROM task WHERE id = 't'", [], |r| r.get(0)).unwrap();
    assert_eq!(updated, ts, "the backfill never rewrites updated_at");
    let policy: String = c.query_row("SELECT offline_copies FROM workspace", [], |r| r.get(0)).unwrap();
    assert_eq!(policy, "members_choose");
    migrate::check_schema(&c).unwrap();
    migrate::check_log_triggers(&c).unwrap();
    // From now on every event stamps its row.
    ev(&c, "task", "t2");
    assert_eq!(seq("SELECT row_seq FROM task WHERE id = 't2'"), 9);
    assert_eq!(seq("SELECT updated_at = '2026-12-01T10:00:00.000Z' FROM task WHERE id = 't2'"), 1);
}

/// Taking a task number changes `project.next_task_number` with no event,
/// so it must leave `updated_at` alone: a copy kept current by pulls then
/// ends at the authority's state, as one built by a snapshot does (SYNC.md,
/// 6.8).
#[test]
fn a_new_task_leaves_its_projects_updated_at_alone() {
    use teambrew_core::features::sync_s1::client::settings::Choice;
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    let mut d = support::Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let before = {
        let id = web.clone();
        a.read(move |c| {
            Ok(c.query_row("SELECT updated_at FROM project WHERE id = ?1", [&id], |r| r.get::<_, String>(0))?)
        })
    };
    std::thread::sleep(std::time::Duration::from_millis(20));
    a.add_task(&web, "One");
    assert_eq!(d.step().state, teambrew_core::features::sync_s1::client::settings::CopyState::Ready);
    let id = web.clone();
    let (on_authority, number): (String, i64) = a.read(move |c| {
        Ok(c.query_row("SELECT updated_at, next_task_number FROM project WHERE id = ?1", [&id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?)
    });
    assert_eq!(number, 2, "the number was taken");
    assert_eq!(on_authority, before, "taking a number is not a change to the project");
    let in_copy: String =
        d.copy().0.query_row("SELECT updated_at FROM project WHERE id = ?1", [&web], |r| r.get(0)).unwrap();
    assert_eq!(in_copy, on_authority, "the copy ends at the authority's state");
}
