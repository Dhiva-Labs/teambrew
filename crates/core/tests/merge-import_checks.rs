//! M7's checks: every bundle is hostile (plan, section 10), credentials and
//! access never travel, and the importer's choices (keys, emails) are
//! checked.

mod common;
#[path = "merge-import_support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Map, Value, json};
use support::{Entry, add_comment, add_person, at, checked, insert, on, pack, tamper, unpack};
use teambrew_core::Error;
use teambrew_core::db::migrate;
use teambrew_core::features::merge_import::bundle::{self, Bundle};
use teambrew_core::features::merge_import::service::export::{ExportRequest, export_projects, export_within};
use teambrew_core::features::merge_import::service::{self as mi, ImportChoices, ImportReport};
use teambrew_core::ops::restore;
use teambrew_core::service::label::{self, NewLabel};
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};
use teambrew_core::service::{Actor, Via, fields, query};

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

struct Small {
    ws: common::Ws,
    web: String,
    task: String,
    design: String,
}

/// A small desktop source: WEB with a label, a task and a subtask, Ben with
/// an email, his comment, and a change an AI made.
fn small() -> Small {
    let ws = common::workspace();
    let asha = ws.owner.clone();
    let ben = add_person(&ws, "Ben Ito", Some("ben@example.com"), false);
    let svc = &ws.svc;
    let web = on(svc, &asha, &at(1, 9), |w| {
        project::create(
            w,
            &NewProject { key: "WEB".into(), name: "Website".into(), colour: None, description: None, status: None },
        )
    })
    .unwrap();
    let design =
        on(svc, &asha, &at(1, 10), |w| label::create(w, &web, &NewLabel { name: "Design".into(), colour: None }))
            .unwrap();
    let task = on(svc, &asha, &at(2, 9), |w| {
        task::create(
            w,
            &web,
            &NewTask { title: "Home page".into(), rest: obj(json!({"assignee_id": ben, "labels": [design]})) },
        )
    })
    .unwrap();
    on(svc, &asha, &at(2, 10), |w| {
        task::create(w, &web, &NewTask { title: "Hero image".into(), rest: obj(json!({"parent_id": task})) })
    })
    .unwrap();
    let as_ben = Actor { user_id: Some(ben.clone()), via: Via::App, agent: None };
    on(svc, &as_ben, &at(3, 9), |w| add_comment(w, &web, &task, &ben, "On it", &[])).unwrap();
    let ai = Actor { user_id: asha.user_id.clone(), via: Via::Mcp, agent: Some("Claude".into()) };
    on(svc, &ai, &at(4, 9), |w| task::update(w, &task, &obj(json!({"description": "Hero, news, footer"})))).unwrap();
    Small { ws, web, task, design }
}

fn export(s: &Small, dir: &Path) -> PathBuf {
    let out = dir.join("web.bundle");
    let req = ExportRequest { projects: vec![s.web.clone()], exported_by: None };
    s.ws.svc.store().read(|c| export_projects(c, &req, &out)).unwrap();
    out
}

fn refused(path: &Path, scratch: &Path) -> String {
    match bundle::open(path, scratch) {
        Err(Error::Refused(m)) => {
            assert!(m.starts_with("The bundle was refused"), "{m}");
            m
        }
        Err(other) => panic!("not a refusal: {other:?}"),
        Ok(_) => panic!("{} was accepted", path.display()),
    }
}

fn confirm_all() -> ImportChoices {
    ImportChoices { confirm_placeholders: true, ..ImportChoices::default() }
}

fn import(tgt: &common::Ws, b: &Bundle) -> ImportReport {
    checked(&tgt.svc, &tgt.path(), &tgt.owner, "import", |w| mi::import(w, b, &confirm_all())).unwrap()
}

/// The original bundle's two parts, for hand-made archives.
fn parts(good: &Path, dir: &Path) -> (Vec<u8>, Vec<u8>) {
    let (manifest, db) = unpack(good, &dir.join("parts"));
    (serde_json::to_vec(&manifest).unwrap(), fs::read(db).unwrap())
}

#[test]
fn hostile_archives_are_refused() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());
    assert!(bundle::open(&good, tmp.path()).is_ok());
    let (m, db) = parts(&good, tmp.path());
    let bad = tmp.path().join("bad.bundle");
    let cases: Vec<(&str, Vec<Entry<'_>>, &str)> = vec![
        (
            "extra file",
            vec![
                Entry::File("manifest.json", m.clone()),
                Entry::File("bundle.db", db.clone()),
                Entry::File("run.sh", b"rm -rf ~".to_vec()),
            ],
            "unexpected entry",
        ),
        (
            "path outside",
            vec![Entry::File("manifest.json", m.clone()), Entry::RawName("../bundle.db", db.clone())],
            "unexpected entry",
        ),
        (
            "nested path",
            vec![Entry::File("manifest.json", m.clone()), Entry::File("x/bundle.db", db.clone())],
            "unexpected entry",
        ),
        (
            "symlink",
            vec![Entry::File("manifest.json", m.clone()), Entry::Symlink("bundle.db", "/etc/passwd")],
            "plain files",
        ),
        ("directory", vec![Entry::Dir("bundle.db"), Entry::File("manifest.json", m.clone())], "plain files"),
        (
            "twice",
            vec![
                Entry::File("manifest.json", m.clone()),
                Entry::File("manifest.json", m.clone()),
                Entry::File("bundle.db", db.clone()),
            ],
            "unexpected entry",
        ),
        ("no database", vec![Entry::File("manifest.json", m.clone())], "not a Teambrew project bundle"),
        ("no manifest", vec![Entry::File("bundle.db", db.clone())], "not a Teambrew project bundle"),
        (
            "manifest not JSON",
            vec![Entry::File("manifest.json", b"{nope".to_vec()), Entry::File("bundle.db", db.clone())],
            "bad manifest",
        ),
        (
            "manifest not UTF-8",
            vec![Entry::File("manifest.json", vec![0xff, 0xfe, 0x00]), Entry::File("bundle.db", db.clone())],
            "refused",
        ),
        (
            "database not SQLite",
            vec![
                Entry::File("manifest.json", m.clone()),
                Entry::File("bundle.db", b"SQLite format 3\0 but not really".to_vec()),
            ],
            "refused",
        ),
    ];
    for (name, entries, want) in cases {
        pack(&bad, entries);
        let msg = refused(&bad, tmp.path());
        assert!(msg.contains(want), "{name}: {msg}");
    }
    fs::write(&bad, b"not an archive").unwrap();
    refused(&bad, tmp.path());
    fs::write(&bad, vec![7u8; 4096]).unwrap();
    refused(&bad, tmp.path());

    // The manifest must describe the database exactly.
    type Edit = Box<dyn FnOnce(&mut Value)>;
    let edits: Vec<(&str, Edit, &str)> = vec![
        ("kind", Box::new(|m: &mut Value| m["kind"] = json!("teambrew-backup")), "not a Teambrew project bundle"),
        ("format", Box::new(|m: &mut Value| m["format"] = json!(2)), "bundle format 2"),
        ("schema", Box::new(|m: &mut Value| m["schema"] = json!(migrate::LATEST - 1)), "does not match"),
        (
            "instance",
            Box::new(|m: &mut Value| m["source"]["instance_id"] = json!("0190aaaa-0000-7000-8000-000000000000")),
            "does not match",
        ),
        (
            "projects",
            Box::new(|m: &mut Value| m["projects"][0]["id"] = json!("0190aaaa-0000-7000-8000-000000000001")),
            "does not match",
        ),
        ("a copy as source", Box::new(|m: &mut Value| m["source"]["mode"] = json!("replica")), "replica"),
        ("control characters", Box::new(|m: &mut Value| m["exported_by"] = json!("Eve\u{7}")), "malformed"),
    ];
    for (name, edit, want) in edits {
        tamper(&good, &bad, "", edit);
        let msg = refused(&bad, tmp.path());
        assert!(msg.contains(want), "{name}: {msg}");
    }
    // Nothing is left behind in the scratch folder.
    let left: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".import-"))
        .collect();
    assert!(left.is_empty());
}

#[test]
fn hostile_databases_are_refused() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());
    let bad = tmp.path().join("bad.bundle");
    let cases = [
        ("a desktop workspace", "UPDATE instance SET mode = 'desktop'", "desktop"),
        ("a replica", "UPDATE instance SET mode = 'replica'", "replica"),
        ("no instance", "DELETE FROM instance", "no instance record"),
        ("an extra table", "CREATE TABLE stash (x)", "unexpected table stash"),
        ("an extra view", "CREATE VIEW peek AS SELECT 1", "unexpected view peek"),
        ("an extra trigger", "CREATE TRIGGER t AFTER INSERT ON task BEGIN SELECT 1; END", "unexpected trigger t"),
        ("an extra index", "CREATE INDEX sneaky ON task(title)", "unexpected index sneaky"),
        ("no log trigger", "DROP TRIGGER activity_event_no_delete", "activity_event_no_delete"),
        ("a newer schema", "PRAGMA user_version = 999", "newer Teambrew"),
        (
            "two workspaces",
            "INSERT INTO workspace (id, name, timezone, working_days, created_at, updated_at) VALUES ('w2', 'Other', 'UTC', '1,2,3,4,5', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
            "exactly one workspace",
        ),
    ];
    for (name, sql, want) in cases {
        tamper(&good, &bad, sql, |_| {});
        let msg = refused(&bad, tmp.path());
        assert!(msg.contains(want), "{name}: {msg}");
    }
}

#[test]
fn hostile_rows_and_events_are_refused() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());
    let bad = tmp.path().join("bad.bundle");
    let (ws_id, person): (String, String) = {
        let (_, db) = unpack(&good, &tmp.path().join("peek"));
        let c = Connection::open(db).unwrap();
        c.query_row("SELECT (SELECT id FROM workspace), (SELECT id FROM user LIMIT 1)", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
    };
    let event = |entity_type: &str, entity_id: &str, action: &str, changes: &str, when: &str| {
        format!(
            "INSERT INTO activity_event (id, workspace_id, project_id, at, actor_id, via, agent, entity_type, entity_id, action, changes)
             VALUES ('{}', '{ws_id}', '{}', '{when}', '{person}', 'app', NULL, '{entity_type}', '{entity_id}', '{action}', '{changes}')",
            teambrew_core::clock::new_id(),
            s.web
        )
    };
    let fk_off = "PRAGMA foreign_keys = OFF;";
    let cases = vec![
        ("a parent outside", format!("{fk_off} UPDATE task SET parent_id = 'elsewhere' WHERE parent_id IS NOT NULL"), "malformed field"),
        ("a status the project lacks", "UPDATE task SET status = 'limbo' WHERE parent_id IS NULL".to_string(), "malformed field"),
        ("a subtask of itself", format!("{fk_off} UPDATE task SET parent_id = id WHERE parent_id IS NULL"), "malformed field"),
        ("a stranger as author", format!("{fk_off} UPDATE comment SET author_id = 'stranger'"), "comment"),
        ("a stranger as assignee", format!("{fk_off} UPDATE task SET assignee_id = 'stranger'"), "malformed field"),
        ("a label of another project", format!("{fk_off} UPDATE label SET project_id = 'elsewhere'"), "label"),
        ("an id that is not text", format!("{fk_off} UPDATE label SET id = x'00ff'"), "refused"),
        ("a name with control characters", "UPDATE user SET name = 'Ben' || char(7)".to_string(), "person"),
        ("a task counter behind", "UPDATE project SET next_task_number = 1".to_string(), "counter"),
        ("a bad holiday", "INSERT INTO holiday (id, workspace_id, date, name, created_at, updated_at, deleted_at) VALUES ('h1', (SELECT id FROM workspace), 'someday', 'Party', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL)".to_string(), "holiday"),
        ("an access field in an event", event("task", &s.task, "updated", r#"[{"field":"password_hash","old":null,"new":"x"}]"#, &at(5, 9)), "may not"),
        ("a role change in a task event", event("task", &s.task, "updated", r#"[{"field":"role","old":"member","new":"owner"}]"#, &at(5, 9)), "may not"),
        ("an event about a row elsewhere", event("task", "elsewhere", "updated", "[]", &at(5, 9)), "outside the bundle"),
        ("an unknown action", event("task", &s.task, "exploded", "[]", &at(5, 9)), "outside the bundle"),
        ("an event from the future", event("task", &s.task, "updated", "[]", "2999-01-01T00:00:00.000Z"), "outside the bundle"),
        ("changes that are not a list", event("task", &s.task, "updated", r#"{"a":1}"#, &at(5, 9)), "changes"),
        ("a person who is not in the bundle", event("task", &s.task, "updated", r#"[{"field":"assignee_id","old":null,"new":"stranger"}]"#, &at(5, 9)), "person outside"),
    ];
    for (name, sql, want) in cases {
        tamper(&good, &bad, &sql, |_| {});
        let msg = refused(&bad, tmp.path());
        assert!(msg.contains(want), "{name}: {msg}");
    }

    // A row id that already belongs to something here, natively, is refused
    // at import, before anything is written.
    let tgt = common::workspace();
    let here = tgt.svc.command(&tgt.owner, None, |w| {
        project::create(
            w,
            &NewProject { key: "OPS".into(), name: "Ops".into(), colour: None, description: None, status: None },
        )
    });
    let here = here.unwrap();
    tgt.svc
        .command(&tgt.owner, None, |w| {
            insert(
                w,
                "label",
                fields::LABEL,
                Some(&s.design),
                json!({"project_id": here, "name": "Mine", "colour": "#CFE0D8"}),
                Some(&here),
                "created",
            )
        })
        .unwrap();
    let b = bundle::open(&good, tmp.path()).unwrap();
    let events: i64 =
        tgt.svc.store().read(|c| Ok(c.query_row("SELECT count(*) FROM activity_event", [], |r| r.get(0))?)).unwrap();
    let e = tgt.svc.command(&tgt.owner, None, |w| mi::import(w, &b, &confirm_all())).unwrap_err();
    assert!(matches!(&e, Error::Refused(m) if m.contains("label")), "{e}");
    let e = tgt.svc.store().read(|c| mi::preview(c, &b, &confirm_all())).unwrap_err();
    assert!(matches!(e, Error::Refused(_)));
    let after: i64 =
        tgt.svc.store().read(|c| Ok(c.query_row("SELECT count(*) FROM activity_event", [], |r| r.get(0))?)).unwrap();
    assert_eq!(events, after);
}

#[test]
fn credentials_and_access_never_travel() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());

    // The exporter writes everyone as a member without sign-in, and only the
    // projects' history: no people, workspace or access events.
    let (_, db) = unpack(&good, &tmp.path().join("look"));
    let c = Connection::open(&db).unwrap();
    let owners: i64 = c
        .query_row("SELECT count(*) FROM user WHERE role <> 'member' OR can_sign_in <> 0 OR disabled <> 0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(owners, 0);
    let mut stmt = c.prepare("SELECT DISTINCT entity_type FROM activity_event ORDER BY 1").unwrap();
    let types: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(types, ["comment", "label", "project", "task"]);
    let (mode, inst): (String, String) =
        c.query_row("SELECT mode, instance_id FROM instance", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(mode, bundle::BUNDLE_MODE);
    let src_inst: String =
        s.ws.svc.store().read(|c| Ok(c.query_row("SELECT instance_id FROM instance", [], |r| r.get(0))?)).unwrap();
    assert_eq!(inst, src_inst);
    drop(stmt);
    drop(c);

    // A doctored bundle: everyone an owner who signs in, and credential,
    // session, token and access events, one of them filed under the project.
    let ws_id: String = Connection::open(&db).unwrap().query_row("SELECT id FROM workspace", [], |r| r.get(0)).unwrap();
    let ev = |t: &str, project: &str, changes: &str| {
        format!(
            "INSERT INTO activity_event (id, workspace_id, project_id, at, via, entity_type, entity_id, action, changes)
             VALUES ('{}', '{ws_id}', {project}, '{}', 'web', '{t}', 'x', 'updated', '{changes}');",
            teambrew_core::clock::new_id(),
            at(5, 9)
        )
    };
    let web = format!("'{}'", s.web);
    let sql = [
        "UPDATE user SET role = 'owner', can_sign_in = 1;".to_string(),
        ev("credential", "NULL", r#"[{"field":"password_hash","old":null,"new":"$argon2id$secret"}]"#),
        ev("session", "NULL", "[]"),
        ev("api_token", &web, r#"[{"field":"token_hash","old":null,"new":"tok-zz-9"}]"#),
        ev("user_access", "NULL", r#"[{"field":"role","old":"member","new":"owner"}]"#),
        ev("two_factor", "NULL", r#"[{"field":"totp_secret","old":null,"new":"JBSWY3DP"}]"#),
    ]
    .join("\n");
    let doctored = tmp.path().join("doctored.bundle");
    tamper(&good, &doctored, &sql, |_| {});
    let b = bundle::open(&doctored, tmp.path()).unwrap();
    assert_eq!(b.dropped_events, 5);
    let tgt = common::workspace();
    let r = import(&tgt, &b);
    assert_eq!(r.events_dropped, 5);
    let tc = Connection::open(tgt.path()).unwrap();
    let n = |sql: &str| -> i64 { tc.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(n("SELECT count(*) FROM user WHERE can_sign_in <> 0 OR role <> 'member' AND role <> 'owner'"), 0);
    assert_eq!(n("SELECT count(*) FROM user WHERE role = 'owner'"), 1, "only this workspace's own owner");
    assert_eq!(
        n(
            "SELECT count(*) FROM activity_event WHERE entity_type IN ('credential', 'session', 'api_token', 'two_factor')"
        ),
        0
    );
    assert_eq!(
        n(
            "SELECT count(*) FROM activity_event WHERE changes LIKE '%secret%' OR changes LIKE '%JBSWY3DP%' OR changes LIKE '%tok-zz-9%'"
        ),
        0
    );
    // The only access events are this workspace's: the owner's, and each
    // placeholder made a member without sign-in.
    let mut stmt =
        tc.prepare("SELECT changes FROM activity_event WHERE entity_type = 'user_access' ORDER BY seq").unwrap();
    let access: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(access.len(), 1 + r.people.len());
    for a in &access[1..] {
        assert_eq!(
            serde_json::from_str::<Value>(a).unwrap(),
            json!([{"field": "role", "old": null, "new": "member"}, {"field": "can_sign_in", "old": null, "new": false}, {"field": "disabled", "old": null, "new": false}])
        );
    }
}

#[test]
fn a_bundle_is_never_a_backup() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());
    let (_, db) = unpack(&good, &tmp.path().join("parts"));
    let data = tempfile::tempdir().unwrap();
    let e = restore::prepare(data.path(), restore::Source::File(db)).err().unwrap();
    assert!(matches!(&e, Error::Refused(m) if m.contains("bundle")), "{e}");
}

#[test]
fn export_checks_what_it_is_asked() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("x.bundle");
    let run = |projects: Vec<String>| {
        let req = ExportRequest { projects, exported_by: None };
        s.ws.svc.store().read(|c| export_projects(c, &req, &out))
    };
    assert!(matches!(run(vec![]), Err(Error::Invalid(_))));
    assert!(matches!(run(vec!["NOPE".into()]), Err(Error::NotFound(_))));
    s.ws.svc.command(&s.ws.owner, None, |w| project::set_deleted(w, &s.web, true)).unwrap();
    assert!(matches!(run(vec!["WEB".into()]), Err(Error::Refused(_))));
    assert!(!out.exists());
    s.ws.svc.command(&s.ws.owner, None, |w| project::set_deleted(w, &s.web, false)).unwrap();
    // By key or id, once each.
    let r = run(vec!["WEB".into(), s.web.clone()]).unwrap();
    assert_eq!(r.manifest.projects.len(), 1);
    assert_eq!(r.manifest.projects[0].tasks, 2);
    // Nothing is left beside the bundle.
    let names: Vec<String> =
        fs::read_dir(tmp.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into()).collect();
    assert_eq!(names, ["x.bundle"]);
}

#[test]
fn the_importer_chooses_keys_and_emails() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());
    let b = bundle::open(&good, tmp.path()).unwrap();
    let tgt = common::workspace();
    for key in ["WEB", "WEB2"] {
        tgt.svc
            .command(&tgt.owner, None, |w| {
                project::create(
                    w,
                    &NewProject { key: key.into(), name: key.into(), colour: None, description: None, status: None },
                )
            })
            .unwrap();
    }
    let pv = tgt.svc.store().read(|c| mi::preview(c, &b, &ImportChoices::default())).unwrap();
    assert_eq!(pv.projects[0].key, "WEB3", "the next free key");
    let with = |keys: &[(&str, &str)], emails: &[(&str, &str)]| ImportChoices {
        keys: keys.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<BTreeMap<_, _>>(),
        emails: emails.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<BTreeMap<_, _>>(),
        confirm_placeholders: true,
    };
    let read = |ch: &ImportChoices| tgt.svc.store().read(|c| mi::preview(c, &b, ch));
    assert!(matches!(read(&with(&[(&s.web, "WEB2")], &[])), Err(Error::Conflict(_))));
    assert!(matches!(read(&with(&[(&s.web, "no good")], &[])), Err(Error::Invalid(_))));
    assert!(matches!(read(&with(&[("elsewhere", "SITE")], &[])), Err(Error::Invalid(_))));
    let asha = b.people.iter().find(|p| p.text("name") == Some("Asha Rao")).unwrap().id.clone();
    assert!(matches!(read(&with(&[], &[(&asha, "not an email")])), Err(Error::Invalid(_))));
    assert!(matches!(read(&with(&[], &[("stranger", "a@b.c")])), Err(Error::Invalid(_))));
    let ch = with(&[(&s.web, "site")], &[(&asha, "asha@example.com")]);
    assert!(read(&ch).unwrap().people_without_email.is_empty());
    let r = checked(&tgt.svc, &tgt.path(), &tgt.owner, "import", |w| mi::import(w, &b, &ch)).unwrap();
    assert_eq!((r.projects[0].key.as_str(), r.projects[0].renamed), ("SITE", true));
    let email: Option<String> = tgt
        .svc
        .store()
        .read(|c| {
            let id = &r.people.iter().find(|p| p.source_user_id == asha).unwrap().user_id;
            Ok(c.query_row("SELECT email FROM user WHERE id = ?1", [id], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(email.as_deref(), Some("asha@example.com"));
    let t = tgt.svc.store().read(|c| teambrew_core::service::query::task(c, "SITE-1")).unwrap();
    assert_eq!(t.id, s.task);
}

#[test]
fn a_server_exports_and_a_copy_does_not() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("x.bundle");
    let req = ExportRequest { projects: vec!["WEB".into()], exported_by: None };
    let set_mode = |mode: &str| {
        Connection::open(s.ws.path()).unwrap().execute("UPDATE instance SET mode = ?1", [mode]).unwrap();
    };
    // A desktop host's hosted file and a team server are both server mode.
    set_mode("server");
    let r = s.ws.svc.store().read(|c| export_projects(c, &req, &out)).unwrap();
    assert_eq!(r.manifest.source.mode, "server");
    let b = bundle::open(&out, tmp.path()).unwrap();
    let tgt = common::workspace();
    import(&tgt, &b);
    // Copies are never a source (plan, section 10).
    set_mode("replica");
    fs::remove_file(&out).unwrap();
    let e = s.ws.svc.store().read(|c| export_projects(c, &req, &out)).unwrap_err();
    assert!(matches!(&e, Error::Refused(m) if m.contains("replica")), "{e}");
    assert!(!out.exists());
}

#[test]
fn an_older_bundle_is_upgraded_on_the_way_in() {
    // A bundle written by a Teambrew at schema 3, before the log had
    // origin_event_id.
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bundle.db");
    let t = at(1, 9);
    let inst = teambrew_core::clock::new_id();
    {
        let mut c = Connection::open(&db).unwrap();
        migrate::apply(&mut c, 3).unwrap();
        c.execute(
            "INSERT INTO instance (mode, instance_id, created_at, created_by_version) VALUES ('bundle', ?1, ?2, '0.0.1')",
            [&inst, &t],
        )
        .unwrap();
        c.execute_batch(&format!(
            "INSERT INTO workspace VALUES ('w1', 'Old desk', 'UTC', '1,2,3,4,5', '{t}', '{t}');
             INSERT INTO user (id, workspace_id, name, colour, role, can_sign_in, created_at, updated_at)
               VALUES ('u1', 'w1', 'Old Owner', '#CFE0D8', 'member', 0, '{t}', '{t}');
             INSERT INTO project (id, workspace_id, key, name, colour, status, lead_id, description, statuses,
                                  next_task_number, sort_key, created_at, updated_at)
               VALUES ('p1', 'w1', 'OLD', 'Old project', '#3A63C9', 'active', 'u1', '', '{statuses}', 2, 'V', '{t}', '{t}');
             INSERT INTO task (id, workspace_id, project_id, number, title, status, sort_key, created_at, updated_at)
               VALUES ('t1', 'w1', 'p1', 1, 'Old task', 'planned', 'V', '{t}', '{t}');
             INSERT INTO activity_event (id, workspace_id, project_id, at, actor_id, via, entity_type, entity_id, action, changes)
               VALUES ('e1', 'w1', 'p1', '{t}', 'u1', 'app', 'project', 'p1', 'created', '[]'),
                      ('e2', 'w1', 'p1', '{t}', 'u1', 'app', 'task', 't1', 'created',
                       '[{{\"field\":\"title\",\"old\":null,\"new\":\"Old task\"}}]');",
            statuses = project::default_statuses()
        ))
        .unwrap();
    }
    let manifest = json!({
        "format": 1, "kind": bundle::KIND, "created_at": t, "crewline_version": "0.0.1", "schema": 3,
        "source": {"instance_id": inst, "mode": "desktop", "workspace_name": "Old desk"},
        "exported_by": null,
        "projects": [{"id": "p1", "key": "OLD", "name": "Old project", "tasks": 1}],
        "events": 2,
    });
    let file = tmp.path().join("old.bundle");
    pack(
        &file,
        vec![
            Entry::File("manifest.json", serde_json::to_vec(&manifest).unwrap()),
            Entry::File("bundle.db", fs::read(&db).unwrap()),
        ],
    );
    let b = bundle::open(&file, tmp.path()).unwrap();
    assert_eq!((b.projects.len(), b.tasks.len(), b.events.len()), (1, 1, 2));
    let tgt = common::workspace();
    let r = import(&tgt, &b);
    assert_eq!(r.events_imported, 2);
    let task = tgt.svc.store().read(|c| teambrew_core::service::query::task(c, "OLD-1")).unwrap();
    assert_eq!(task.title, "Old task");
    // The file given was left as it was.
    assert_eq!(migrate::user_version(&Connection::open(&db).unwrap()).unwrap(), 3);
}

/// An event about the small source's task, as SQL for its bundle.
fn event_sql(db_dir: &Path, good: &Path, s: &Small, id_sql: &str, changes: &str) -> String {
    let (_, db) = unpack(good, db_dir);
    let ws_id: String = Connection::open(db).unwrap().query_row("SELECT id FROM workspace", [], |r| r.get(0)).unwrap();
    format!(
        "INSERT INTO activity_event (id, workspace_id, project_id, at, actor_id, via, entity_type, entity_id, action, changes)
         VALUES ({id_sql}, '{ws_id}', '{}', '{}', NULL, 'app', 'task', '{}', 'updated', '{changes}')",
        s.web,
        at(6, 9),
        s.task
    )
}

#[test]
fn imported_history_naming_rows_elsewhere_is_not_reverted() {
    let s = small();
    let asha = s.ws.owner.clone();
    // A task made in DOC and moved into WEB: its move names DOC, which stays
    // behind. A genuine bundle, so it opens and imports.
    let doc = on(&s.ws.svc, &asha, &at(5, 9), |w| {
        project::create(
            w,
            &NewProject { key: "DOC".into(), name: "Docs".into(), colour: None, description: None, status: None },
        )
    })
    .unwrap();
    let spec = on(&s.ws.svc, &asha, &at(5, 10), |w| {
        task::create(w, &doc, &NewTask { title: "Spec".into(), rest: obj(json!({})) })
    })
    .unwrap();
    on(&s.ws.svc, &asha, &at(5, 11), |w| task::move_to_project(w, &spec, &s.web)).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());

    // A doctored event says the task was in the target's own OPS.
    let tgt = common::workspace();
    let ops = tgt
        .svc
        .command(&tgt.owner, None, |w| {
            project::create(
                w,
                &NewProject { key: "OPS".into(), name: "Ops".into(), colour: None, description: None, status: None },
            )
        })
        .unwrap();
    let forged = teambrew_core::clock::new_id();
    let changes = format!(r#"[{{"field":"project_id","old":"{ops}","new":"{}"}}]"#, s.web);
    let doctored = tmp.path().join("doctored.bundle");
    tamper(&good, &doctored, &event_sql(&tmp.path().join("p1"), &good, &s, &format!("'{forged}'"), &changes), |_| {});
    let b = bundle::open(&doctored, tmp.path()).unwrap();
    import(&tgt, &b);

    let tc = Connection::open(tgt.path()).unwrap();
    let copy = |cond: &str| -> String {
        tc.query_row(&format!("SELECT id FROM activity_event WHERE origin_event_id IS NOT NULL AND {cond}"), [], |r| {
            r.get(0)
        })
        .unwrap()
    };
    let revert = |id: &str| tgt.svc.command(&tgt.owner, None, |w| mi::revert_imported_event(w, id, false)).unwrap_err();
    for id in [copy(&format!("origin_event_id = '{forged}'")), copy("action = 'moved'")] {
        let e = revert(&id);
        assert!(matches!(&e, Error::Refused(m) if m.contains("did not come with")), "{e}");
    }
    let plain = copy("entity_type = 'task' AND action = 'updated' AND changes LIKE '%description%'");
    let out = tgt.svc.command(&tgt.owner, None, |w| mi::revert_imported_event(w, &plain, false)).unwrap();
    assert!(out.reverted, "{out:?}");
    let t = tgt.svc.store().read(|c| query::task(c, &s.task)).unwrap();
    assert_ne!(t.project_id, ops);
    assert_eq!(t.description, "");

    // A value of the wrong shape is refused when the bundle is opened.
    let bad = tmp.path().join("bad.bundle");
    for (field, value) in
        [("parent_id", "12345"), ("labels", r#""Design""#), ("number", "0"), ("project_id", r#""a b""#)]
    {
        let changes = format!(r#"[{{"field":"{field}","old":null,"new":{value}}}]"#);
        let sql =
            event_sql(&tmp.path().join("p2"), &good, &s, &format!("'{}'", teambrew_core::clock::new_id()), &changes);
        tamper(&good, &bad, &sql, |_| {});
        let msg = refused(&bad, tmp.path());
        assert!(msg.contains(&format!("malformed {field}")), "{field}: {msg}");
    }
}

#[test]
fn a_bundle_too_big_for_memory_is_refused() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());
    let budget = 256 << 10;
    assert!(bundle::open_within(&good, tmp.path(), budget).is_ok());
    // 40 KB of text that takes 640 KB once parsed.
    let zeros = format!("[{}]", vec!["0"; 20_000].join(","));
    let changes = format!(r#"[{{"field":"title","old":{zeros},"new":null}}]"#);
    let bad = tmp.path().join("bad.bundle");
    let id = format!("'{}'", teambrew_core::clock::new_id());
    for sql in
        [event_sql(&tmp.path().join("p"), &good, &s, &id, &changes), format!("UPDATE task SET labels = '{zeros}'")]
    {
        tamper(&good, &bad, &sql, |_| {});
        match bundle::open_within(&bad, tmp.path(), budget) {
            Err(Error::Refused(m)) => assert!(m.contains("too much memory"), "{m}"),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn hostile_text_is_never_repeated() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let good = export(&s, tmp.path());
    let bad = tmp.path().join("bad.bundle");
    let mark = "<img src=x onerror=alert(1)>";

    // The manifest's time and version are checked, so neither reaches the
    // preview or the import record.
    type Edit = Box<dyn FnOnce(&mut Value)>;
    let edits: Vec<Edit> = vec![
        Box::new(move |m: &mut Value| m["created_at"] = json!(mark)),
        Box::new(|m: &mut Value| m["created_at"] = json!("2026-01-01T00:00:00Z".repeat(1000))),
        Box::new(move |m: &mut Value| m["crewline_version"] = json!(mark)),
        Box::new(|m: &mut Value| m["crewline_version"] = json!("1".repeat(500))),
    ];
    for edit in edits {
        tamper(&good, &bad, "", edit);
        let msg = refused(&bad, tmp.path());
        assert!(msg.contains("malformed time or version"), "{msg}");
    }
    tamper(&good, &bad, "", |m| m["source"]["mode"] = json!(mark));
    let msg = refused(&bad, tmp.path());
    assert!(!msg.contains("<img"), "{msg}");

    // An event whose id is not an id: it is not repeated.
    let id_sql = "'<script>' || char(7) || hex(randomblob(2000))";
    tamper(&good, &bad, &event_sql(&tmp.path().join("p"), &good, &s, id_sql, "[]"), |_| {});
    let msg = refused(&bad, tmp.path());
    assert!(msg.contains("an event is malformed") && !msg.contains("<script>") && msg.len() < 200, "{msg}");

    // Nor are odd names in the archive, or what serde quotes from the manifest.
    let (m, db) = parts(&good, tmp.path());
    pack(&bad, vec![Entry::File("manifest.json", m), Entry::File("bundle.db", db.clone()), Entry::File(mark, vec![1])]);
    let msg = refused(&bad, tmp.path());
    assert!(msg.contains("unexpected entry") && !msg.contains("<img"), "{msg}");
    let manifest = br#"{"format": "<secret>", "kind": "crewline-project-bundle"}"#.to_vec();
    pack(&bad, vec![Entry::File("manifest.json", manifest), Entry::File("bundle.db", db)]);
    let msg = refused(&bad, tmp.path());
    assert!(msg.contains("bad manifest") && !msg.contains("secret"), "{msg}");
}

#[test]
fn export_never_replaces_a_database() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let req = ExportRequest { projects: vec!["WEB".into()], exported_by: None };
    let run = |out: &Path, max: u64| s.ws.svc.store().read(|c| export_within(c, &req, out, max));
    let big = bundle::MAX_BUNDLE_BYTES;
    let is_refused = |r: teambrew_core::Result<_>| matches!(r, Err(Error::Refused(_)));

    // This workspace's own files, another database, and a folder.
    let own = s.ws.path();
    assert!(is_refused(run(&own, big)));
    let wal = own.with_file_name("crewline.db-wal");
    if wal.exists() {
        assert!(is_refused(run(&wal, big)));
    }
    assert_eq!(s.ws.svc.store().read(|c| query::project(c, "WEB")).unwrap().id, s.web, "the workspace is untouched");
    let other = tmp.path().join("crewline.db");
    Connection::open(&other).unwrap().execute_batch("CREATE TABLE kept (x); INSERT INTO kept VALUES (1);").unwrap();
    let other_bytes = fs::read(&other).unwrap();
    assert!(is_refused(run(&other, big)));
    assert_eq!(fs::read(&other).unwrap(), other_bytes);
    let folder = tmp.path().join("folder");
    fs::create_dir(&folder).unwrap();
    assert!(is_refused(run(&folder, big)));

    // A bundle that comes out too large leaves the file already there as
    // it was; a good one replaces it.
    let old = tmp.path().join("old.bundle");
    fs::write(&old, b"an earlier export").unwrap();
    let e = run(&old, 1).unwrap_err();
    assert!(matches!(&e, Error::Refused(m) if m.contains("too large")), "{e}");
    assert_eq!(fs::read(&old).unwrap(), b"an earlier export");
    run(&old, big).unwrap();
    assert!(bundle::open(&old, tmp.path()).is_ok());
    let mut names: Vec<String> =
        fs::read_dir(tmp.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into()).collect();
    names.sort();
    assert_eq!(names, ["crewline.db", "folder", "old.bundle"], "nothing left behind");
}

#[test]
fn a_reimport_that_only_brings_history_back_is_recorded() {
    let s = small();
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle::open(&export(&s, tmp.path()), tmp.path()).unwrap();
    let tgt = common::workspace();
    let batch1 = import(&tgt, &b).import_batch_id.unwrap();
    tgt.svc.command(&tgt.owner, None, |w| mi::undo_import(w, &batch1, true)).unwrap();
    // Someone puts every row back by hand.
    tgt.svc
        .command(&tgt.owner, None, |w| {
            let undo: String =
                w.tx.query_row("SELECT undo_batch_id FROM import_batch WHERE id = ?1", [&batch1], |r| r.get(0))?;
            let rows: Vec<(String, String)> = {
                let mut stmt = w.tx.prepare("SELECT entity_type, entity_id FROM activity_event WHERE batch_id = ?1")?;
                stmt.query_map([&undo], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
            };
            for (t, id) in rows {
                let cols = if t == "user" { fields::USER.to_vec() } else { fields::logged_columns(&t) };
                let row = fields::read(w.tx, &t, &cols, &id)?.unwrap();
                let changes = vec![teambrew_core::service::Change {
                    field: "deleted_at".into(),
                    old: row["deleted_at"].clone(),
                    new: Value::Null,
                }];
                fields::apply(w.tx, &t, &cols, &id, &changes, &w.at)?;
                let project = match t.as_str() {
                    "project" => Some(id.clone()),
                    _ => row.get("project_id").and_then(Value::as_str).map(str::to_string),
                };
                w.event(&t, &id, project.as_deref(), "restored", &changes)?;
            }
            Ok(())
        })
        .unwrap();
    // The rows are all here, so the import writes nothing, but the history
    // is its own again.
    let r2 = import(&tgt, &b);
    assert!(!r2.nothing_new && r2.import_batch_id.is_some());
    assert_eq!(r2.events_imported, 0);
    let one: String = tgt
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT id FROM activity_event WHERE origin_event_id IS NOT NULL AND entity_type = 'task' LIMIT 1",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    let out = tgt.svc.command(&tgt.owner, None, |w| mi::revert_imported_event(w, &one, false)).unwrap();
    assert!(!out.conflicts.is_empty() || out.reverted, "{out:?}");
}
