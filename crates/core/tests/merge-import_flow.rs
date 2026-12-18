//! M7, joining a workspace that already has data: a desktop project with a
//! month of history is exported and imported into a busy workspace (plan,
//! section 13, M7; sections 2.4 and 5).

mod common;
#[path = "merge-import_support/mod.rs"]
mod support;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crewline_core::Error;
use crewline_core::features::merge_import::bundle::{self, Bundle};
use crewline_core::features::merge_import::history;
use crewline_core::features::merge_import::service::export::{ExportRequest, export_projects};
use crewline_core::features::merge_import::service::{self as mi, ImportChoices, ImportReport};
use crewline_core::service::label::{self, NewLabel};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Via, query};
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use support::{add_baseline, add_comment, add_dependency, add_holiday, add_person, at, checked, on};

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn new_project(key: &str, name: &str) -> NewProject {
    NewProject { key: key.into(), name: name.into(), colour: None, description: None, status: None }
}

fn new_task(title: &str, rest: Value) -> NewTask {
    NewTask { title: title.into(), rest: obj(rest) }
}

fn as_person(id: &str) -> Actor {
    Actor { user_id: Some(id.to_string()), via: Via::Web, agent: None }
}

/// The desktop the projects come from.
struct Source {
    ws: common::Ws,
    web: String,
    ben: String,
    cara: String,
    audit: String,
    wireframes: String,
    labels: HashMap<&'static str, String>,
}

/// A desktop workspace with a month of history in WEB, made through the
/// service layer: tasks and subtasks, a subtask moved under a newer task,
/// labels (one deleted), a deleted task, assignees and watchers, a
/// dependency, comments, a baseline, holidays, status changes by three
/// people, and changes an AI made.
fn source() -> Source {
    let ws = common::workspace();
    let asha = ws.owner.clone();
    let ben = add_person(&ws, "Ben Ito", Some("ben@example.com"), false);
    let cara = add_person(&ws, "Cara Diaz", None, false);
    let ai = Actor { user_id: asha.user_id.clone(), via: Via::Mcp, agent: Some("Claude".into()) };
    let svc = &ws.svc;
    on(svc, &asha, &at(1, 8), |w| {
        add_holiday(w, "2026-11-26", "Thanksgiving")?;
        add_holiday(w, "2026-12-25", "Christmas Day")?;
        add_holiday(w, "2027-05-01", "May Day")
    })
    .unwrap();
    let web = on(svc, &asha, &at(1, 9), |w| {
        project::create(
            w,
            &NewProject {
                key: "WEB".into(),
                name: "Website relaunch".into(),
                colour: None,
                description: Some("The new site".into()),
                status: None,
            },
        )
    })
    .unwrap();
    // A project that stays behind.
    let doc = on(svc, &asha, &at(1, 10), |w| project::create(w, &new_project("DOC", "Docs"))).unwrap();
    on(svc, &asha, &at(1, 11), |w| task::create(w, &doc, &new_task("Style guide", json!({})))).unwrap();

    let mut labels = HashMap::new();
    for (name, day) in [("Design", 2), ("Copy", 2), ("Old", 2)] {
        let id = on(svc, &asha, &at(day, 9), |w| label::create(w, &web, &NewLabel { name: name.into(), colour: None }))
            .unwrap();
        labels.insert(name, id);
    }
    let audit = on(svc, &asha, &at(3, 9), |w| {
        task::create(
            w,
            &web,
            &new_task(
                "Content audit",
                json!({"planned_start": "2026-11-02", "planned_end": "2026-11-13", "deadline": "2026-11-20",
                       "assignee_id": ben, "watchers": [cara], "labels": [labels["Copy"]], "estimate_hours": 12}),
            ),
        )
    })
    .unwrap();
    on(svc, &asha, &at(3, 10), |w| task::create(w, &web, &new_task("List every page", json!({"parent_id": audit}))))
        .unwrap();
    let sitemap = on(svc, &asha, &at(4, 9), |w| task::create(w, &web, &new_task("Sitemap", json!({})))).unwrap();
    let wireframes = on(svc, &asha, &at(5, 9), |w| {
        task::create(
            w,
            &web,
            &new_task(
                "Wireframes",
                json!({"planned_start": "2026-11-16", "planned_end": "2026-11-27", "assignee_id": cara,
                       "labels": [labels["Design"], labels["Old"]]}),
            ),
        )
    })
    .unwrap();
    on(svc, &asha, &at(5, 10), |w| {
        task::create(
            w,
            &web,
            &new_task(
                "Launch",
                json!({"milestone": true, "planned_start": "2026-12-28", "planned_end": "2026-12-28", "deadline": "2026-12-31"}),
            ),
        )
    })
    .unwrap();
    // The older Sitemap moves under the newer Wireframes.
    on(svc, &asha, &at(6, 9), |w| task::update(w, &sitemap, &obj(json!({"parent_id": wireframes})))).unwrap();
    on(svc, &asha, &at(6, 10), |w| add_dependency(w, &web, &audit, &wireframes)).unwrap();
    on(svc, &as_person(&ben), &at(7, 9), |w| add_comment(w, &web, &audit, &ben, "Started on the audit", &[&cara]))
        .unwrap();
    on(svc, &asha, &at(10, 9), |w| {
        add_baseline(
            w,
            &web,
            "Plan v1",
            json!([{"task_id": audit, "planned_start": "2026-11-02", "planned_end": "2026-11-13", "deadline": "2026-11-20"}]),
        )
    })
    .unwrap();
    on(svc, &as_person(&ben), &at(12, 9), |w| {
        task::update(w, &audit, &obj(json!({"status": "in_progress", "actual_start": "2026-11-12"})))
    })
    .unwrap();
    for day in 8..=20u32 {
        on(svc, &asha, &at(day, 17), |w| task::update(w, &audit, &obj(json!({"progress": ((day - 7) * 7).min(95)}))))
            .unwrap();
    }
    on(svc, &ai, &at(15, 14), |w| {
        task::update(w, &wireframes, &obj(json!({"title": "Wireframes for every template"})))?;
        add_comment(w, &web, &wireframes, asha.user_id.as_deref().unwrap(), "Drafted the template list.", &[])
    })
    .unwrap();
    on(svc, &as_person(&cara), &at(21, 9), |w| {
        task::update(w, &audit, &obj(json!({"status": "done", "completed_at": "2026-11-21", "progress": 100})))
    })
    .unwrap();
    let scrap = on(svc, &asha, &at(22, 9), |w| task::create(w, &web, &new_task("Old banner", json!({})))).unwrap();
    on(svc, &asha, &at(23, 9), |w| task::delete(w, &scrap)).unwrap();
    on(svc, &asha, &at(24, 9), |w| label::delete(w, &labels["Old"])).unwrap();
    on(svc, &asha, &at(28, 16), |w| project::update(w, &web, &obj(json!({"lead_id": cara})))).unwrap();
    Source { ws, web, ben, cara, audit, wireframes, labels }
}

/// The busy workspace the projects go into: its own WEB and OPS, members
/// who sign in (one with Ben's email), and Christmas already a holiday.
struct Target {
    ws: common::Ws,
    web: String,
    ben: String,
}

fn busy_target() -> Target {
    let ws = common::workspace();
    let ben = add_person(&ws, "Benjamin Ito", Some("BEN@example.com"), true);
    let dana = add_person(&ws, "Dana Kim", Some("dana@example.com"), true);
    let web = ws.svc.command(&ws.owner, None, |w| project::create(w, &new_project("WEB", "Web store"))).unwrap();
    let ops = ws.svc.command(&ws.owner, None, |w| project::create(w, &new_project("OPS", "Office move"))).unwrap();
    for (p, title) in [(&web, "Checkout"), (&web, "Product pages"), (&ops, "Boxes"), (&ops, "Movers")] {
        ws.svc
            .command(&ws.owner, None, |w| task::create(w, p, &new_task(title, json!({"assignee_id": dana}))))
            .unwrap();
    }
    ws.svc.command(&ws.owner, None, |w| add_holiday(w, "2026-12-25", "christmas day")).unwrap();
    Target { ws, web, ben }
}

fn export(src: &Source, out: &Path) -> bundle::Manifest {
    let req = ExportRequest { projects: vec!["WEB".into()], exported_by: src.ws.owner.user_id.clone() };
    src.ws.svc.store().read(|c| export_projects(c, &req, out)).unwrap().manifest
}

fn open(path: &Path, scratch: &Path) -> Bundle {
    bundle::open(path, scratch).unwrap()
}

/// Cara has no email: the importer gives one. Asha (the source owner) has
/// none either, and is confirmed as a person without sign-in.
fn choices(src: &Source) -> ImportChoices {
    ImportChoices {
        keys: BTreeMap::new(),
        emails: BTreeMap::from([(src.cara.clone(), "cara@example.com".into())]),
        confirm_placeholders: true,
    }
}

fn import(tgt: &Target, b: &Bundle, ch: &ImportChoices) -> ImportReport {
    checked(&tgt.ws.svc, &tgt.ws.path(), &tgt.ws.owner, "import", |w| mi::import(w, b, ch)).unwrap()
}

/// An imported History entry that set the status to `to`.
fn sets_status(e: &history::HistoryEntry, to: &str) -> bool {
    e.imported.is_some() && e.event.changes.as_array().unwrap().iter().any(|c| c["field"] == "status" && c["new"] == to)
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn bundle_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

#[test]
fn a_month_of_history_imports_into_a_busy_workspace() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let file = bundle_path(tmp.path(), "web.crewline-projects");
    let manifest = export(&src, &file);
    let b = open(&file, tmp.path());

    // What travels: WEB only, with every event of WEB.
    let sc = Connection::open(src.ws.path()).unwrap();
    let source_events: HashMap<String, String> = {
        let mut s = sc.prepare("SELECT id, at FROM activity_event WHERE project_id = ?1").unwrap();
        s.query_map([&src.web], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(manifest.projects.len(), 1);
    assert_eq!(manifest.events, source_events.len());
    assert_eq!(b.events.len(), source_events.len());
    assert!(source_events.len() > 30, "a month of history: {}", source_events.len());
    assert_eq!(b.tasks.len(), 6, "every WEB task, the deleted one too");
    let holiday_names: Vec<&str> = b.holidays.iter().filter_map(|h| h.text("name")).collect();
    assert_eq!(holiday_names, ["Thanksgiving", "Christmas Day"], "holidays within the projects' dates");
    assert_eq!(b.people.len(), 3);

    // The preview names the key clash, the people step and the merges.
    let tc = Connection::open(tgt.ws.path()).unwrap();
    let pv = tgt.ws.svc.store().read(|c| mi::preview(c, &b, &ImportChoices::default())).unwrap();
    assert_eq!(pv.source_workspace, "Northwind Studio");
    assert_eq!(pv.source_mode, "desktop");
    assert_eq!(pv.exported_by.as_deref(), Some("Asha Rao"));
    assert_eq!((pv.projects[0].original_key.as_str(), pv.projects[0].key.as_str()), ("WEB", "WEB2"));
    assert!(pv.projects[0].renamed && !pv.projects[0].repeat);
    let mut no_email: Vec<&str> = pv.people_without_email.iter().map(|p| p.name.as_str()).collect();
    no_email.sort();
    assert_eq!(no_email, ["Asha Rao", "Cara Diaz"]);
    assert_eq!(pv.email_matches.len(), 1);
    assert_eq!(
        (pv.email_matches[0].name.as_str(), pv.email_matches[0].member_id.as_str()),
        ("Ben Ito", tgt.ben.as_str())
    );
    assert_eq!((pv.holidays_merged, pv.holidays_new), (1, 1));

    // People with no email must be given one or confirmed as placeholders.
    let e = tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::import(w, &b, &ImportChoices::default())).unwrap_err();
    assert!(matches!(&e, Error::Invalid(m) if m.contains("Asha Rao") && m.contains("Cara Diaz")), "{e}");
    let half = ImportChoices { confirm_placeholders: false, ..choices(&src) };
    let e = tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::import(w, &b, &half)).unwrap_err();
    assert!(matches!(&e, Error::Invalid(m) if m.contains("Asha Rao") && !m.contains("Cara")), "{e}");

    let instance_before: (i64, String, String) = tc
        .query_row("SELECT count(*), max(instance_id), max(mode) FROM instance", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    let events_before = count(&tc, "SELECT count(*) FROM activity_event");
    let r = import(&tgt, &b, &choices(&src));
    let batch = r.import_batch_id.clone().unwrap();
    assert_eq!(r.projects[0].key, "WEB2");
    assert_eq!(r.events_imported, source_events.len());
    assert_eq!(r.created["task"], 6);
    assert_eq!(r.created["label"], 3);
    assert_eq!(r.created["holiday"], 1);
    assert_eq!(r.holidays_merged, 1);
    assert!(r.conflicts.is_empty());

    // An ordinary batch: the same instance, no new epoch (D17).
    let instance_after: (i64, String, String) = tc
        .query_row("SELECT count(*), max(instance_id), max(mode) FROM instance", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(instance_before, instance_after);
    assert!(count(&tc, "SELECT count(*) FROM activity_event") > events_before);

    // Every source event arrived once, under a new id, with its original
    // time, and marked with the import.
    let mut s = tc
        .prepare("SELECT id, origin_event_id, at, imported_at, import_batch_id FROM activity_event WHERE origin_event_id IS NOT NULL")
        .unwrap();
    let copied: Vec<(String, String, String, String, String)> = s
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(copied.len(), source_events.len());
    for (id, origin, at, imported_at, ib) in &copied {
        assert_ne!(id, origin);
        assert_eq!(source_events.get(origin), Some(at), "event {origin} keeps its time");
        assert_eq!(ib, &batch);
        assert!(imported_at.starts_with("20") && imported_at > at);
    }
    // The rows the import wrote are described by its own `imported` events.
    assert!(
        count(&tc, &format!("SELECT count(*) FROM activity_event WHERE batch_id = '{batch}' AND action = 'imported'"))
            > 10
    );

    // The key clash was renamed; references are by id, so they all hold.
    let (web2, audit, wf) = tgt
        .ws
        .svc
        .store()
        .read(|c| Ok((query::project(c, "WEB2")?, query::task(c, "WEB2-1")?, query::task(c, &src.wireframes)?)))
        .unwrap();
    assert_eq!(web2.id, src.web);
    assert_eq!(web2.name, "Website relaunch");
    assert_eq!(audit.id, src.audit);
    assert_eq!(audit.status, "done");
    assert_eq!(audit.labels, json!([src.labels["Copy"]]));
    assert_eq!(wf.title, "Wireframes for every template");
    assert_eq!(wf.labels, json!([src.labels["Design"]]), "the deleted label came off");
    let native = tgt.ws.svc.store().read(|c| query::project(c, "WEB")).unwrap();
    assert_eq!((native.id.as_str(), native.name.as_str()), (tgt.web.as_str(), "Web store"));
    assert_eq!(count(&tc, &format!("SELECT count(*) FROM task WHERE project_id = '{}'", tgt.web)), 2);

    // People: Ben waits for the member with his email; Cara and Asha are
    // people without sign-in, Cara with the email the importer gave.
    let person = |sid: &str| r.people.iter().find(|p| p.source_user_id == sid).unwrap().clone();
    let ben = person(&src.ben);
    assert_eq!((ben.status.as_str(), ben.match_user_id.as_deref()), ("pending", Some(tgt.ben.as_str())));
    assert_eq!(audit.assignee_id.as_deref(), Some(ben.user_id.as_str()), "the placeholder until Ben confirms");
    let cara = person(&src.cara);
    assert_eq!(cara.status, "placeholder");
    let (email, role, sign_in): (Option<String>, String, bool) = tc
        .query_row("SELECT email, role, can_sign_in FROM user WHERE id = ?1", [&cara.user_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!((email.as_deref(), role.as_str(), sign_in), (Some("cara@example.com"), "member", false));
    assert_eq!(web2.lead_id.as_deref(), Some(cara.user_id.as_str()));
    assert_eq!(count(&tc, "SELECT count(*) FROM user WHERE can_sign_in = 1"), 2, "nobody imported can sign in");

    // Holidays merged by name: Christmas once, Thanksgiving added, May Day
    // never travelled.
    assert_eq!(count(&tc, "SELECT count(*) FROM holiday WHERE date = '2026-12-25' AND deleted_at IS NULL"), 1);
    assert_eq!(count(&tc, "SELECT count(*) FROM holiday WHERE name = 'Thanksgiving'"), 1);
    assert_eq!(count(&tc, "SELECT count(*) FROM holiday WHERE name = 'May Day'"), 0);

    // History: "imported by X, originally recorded as Y", and "AI (imported)".
    let h = tgt.ws.svc.store().read(|c| history::task_history(c, &src.wireframes)).unwrap();
    let ai = h.iter().find(|e| e.event.agent.as_deref() == Some("Claude")).unwrap();
    let p = ai.imported.as_ref().unwrap();
    assert_eq!(ai.event.actor_name.as_deref(), Some(history::AI_IMPORTED));
    assert_eq!(p.note, "Imported by Asha Rao, originally recorded as AI (Claude) for Asha Rao");
    assert_eq!(p.source_workspace, "Northwind Studio");
    let h = tgt.ws.svc.store().read(|c| history::task_history(c, &src.audit)).unwrap();
    let done = h.iter().find(|e| sets_status(e, "done")).unwrap();
    assert_eq!(done.event.at, at(21, 9));
    assert_eq!(done.event.actor_name.as_deref(), Some("Cara Diaz"));
    assert_eq!(done.imported.as_ref().unwrap().note, "Imported by Asha Rao, originally recorded as Cara Diaz");
    let mark = h.iter().find(|e| e.event.action == "imported").unwrap();
    assert!(mark.imported.is_none(), "the import's own event is an ordinary one");
    assert_eq!(h.iter().filter(|e| e.imported.is_some()).count(), h.len() - 1);
    let feed = tgt.ws.svc.store().read(|c| history::project_activity(c, &src.web, None, 500)).unwrap();
    assert_eq!(feed.iter().filter(|e| e.imported.is_some()).count(), source_events.len());

    // Importing back into the workspace they came from is refused.
    let e = src.ws.svc.command(&src.ws.owner, None, |w| mi::import(w, &b, &choices(&src))).unwrap_err();
    assert!(matches!(e, Error::Refused(_)), "{e}");
}

#[test]
fn an_email_match_waits_for_the_member_to_confirm() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let file = bundle_path(tmp.path(), "web.bundle");
    export(&src, &file);
    let b = open(&file, tmp.path());
    let r = import(&tgt, &b, &choices(&src));
    let ben = r.people.iter().find(|p| p.source_user_id == src.ben).unwrap().clone();
    let placeholder = ben.user_id.clone();

    let pending = tgt.ws.svc.store().read(|c| mi::pending_for(c, &tgt.ben)).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!((pending[0].source_name.as_str(), pending[0].tasks), ("Ben Ito", 1));
    assert_eq!(pending[0].email.as_deref(), Some("ben@example.com"));
    assert_eq!(pending[0].source_workspace, "Northwind Studio");
    // Nobody else answers for Ben, not even the owner.
    let e = tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::confirm_person(w, &ben.mapping_id, true)).unwrap_err();
    assert!(matches!(e, Error::Refused(_)), "{e}");

    let tc = Connection::open(tgt.ws.path()).unwrap();
    let me = as_person(&tgt.ben);
    let done =
        checked(&tgt.ws.svc, &tgt.ws.path(), &me, "confirm", |w| mi::confirm_person(w, &ben.mapping_id, true)).unwrap();
    assert_eq!((done.status.as_str(), done.user_id.as_str()), ("confirmed", tgt.ben.as_str()));
    let audit = tgt.ws.svc.store().read(|c| query::task(c, &src.audit)).unwrap();
    assert_eq!(audit.assignee_id.as_deref(), Some(tgt.ben.as_str()));
    let author: String =
        tc.query_row("SELECT author_id FROM comment WHERE body = 'Started on the audit'", [], |r| r.get(0)).unwrap();
    assert_eq!(author, tgt.ben);
    let gone: Option<String> =
        tc.query_row("SELECT deleted_at FROM user WHERE id = ?1", [&placeholder], |r| r.get(0)).unwrap();
    assert!(gone.is_some(), "the placeholder goes");
    assert!(tgt.ws.svc.store().read(|c| mi::pending_for(c, &tgt.ben)).unwrap().is_empty());
    let e = tgt.ws.svc.command(&me, None, |w| mi::confirm_person(w, &ben.mapping_id, true)).unwrap_err();
    assert!(matches!(e, Error::Refused(_)), "{e}");

    // History now shows the member, and still says who the source recorded.
    let h = tgt.ws.svc.store().read(|c| history::task_history(c, &src.audit)).unwrap();
    let started = h.iter().find(|e| sets_status(e, "in_progress")).unwrap();
    let p = started.imported.as_ref().unwrap();
    assert_eq!(started.event.actor_id.as_deref(), Some(tgt.ben.as_str()));
    assert_eq!(started.event.actor_name.as_deref(), Some("Benjamin Ito"));
    assert_eq!(p.original_actor_name, "Ben Ito");
    assert_eq!(p.note, "Imported by Asha Rao, originally recorded as Ben Ito");
    let people = tgt.ws.svc.store().read(|c| mi::people_of_import(c, r.import_batch_id.as_deref().unwrap())).unwrap();
    assert_eq!(people.iter().find(|p| p.source_user_id == src.ben).unwrap().user_id, tgt.ben);

    // A declined match stays a person without sign-in.
    let src2 = source();
    let tgt2 = busy_target();
    let file2 = bundle_path(tmp.path(), "web2.bundle");
    export(&src2, &file2);
    let b2 = open(&file2, tmp.path());
    let r2 = import(&tgt2, &b2, &choices(&src2));
    let ben2 = r2.people.iter().find(|p| p.source_user_id == src2.ben).unwrap().clone();
    let no =
        tgt2.ws.svc.command(&as_person(&tgt2.ben), None, |w| mi::confirm_person(w, &ben2.mapping_id, false)).unwrap();
    assert_eq!((no.status.as_str(), no.user_id.as_str()), ("declined", ben2.user_id.as_str()));
    let audit2 = tgt2.ws.svc.store().read(|c| query::task(c, &src2.audit)).unwrap();
    assert_eq!(audit2.assignee_id.as_deref(), Some(ben2.user_id.as_str()));
}

#[test]
fn repeat_imports_bring_only_what_is_new() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let first = bundle_path(tmp.path(), "first.bundle");
    export(&src, &first);
    let b1 = open(&first, tmp.path());
    let r1 = import(&tgt, &b1, &choices(&src));
    let tc = Connection::open(tgt.ws.path()).unwrap();
    let ben = r1.people.iter().find(|p| p.source_user_id == src.ben).unwrap().mapping_id.clone();
    tgt.ws.svc.command(&as_person(&tgt.ben), None, |w| mi::confirm_person(w, &ben, true)).unwrap();

    // The same bundle again: nothing new, nothing written.
    let events = count(&tc, "SELECT count(*) FROM activity_event");
    let before = support::snapshot(&tc);
    let again = import(&tgt, &b1, &choices(&src));
    assert!(again.nothing_new && again.import_batch_id.is_none());
    assert_eq!(again.events_imported, 0);
    assert_eq!(again.events_already_here, r1.events_imported);
    assert!(again.projects[0].repeat);
    assert_eq!(count(&tc, "SELECT count(*) FROM activity_event"), events);
    assert_eq!(support::snapshot(&tc), before);
    let pv = tgt.ws.svc.store().read(|c| mi::preview(c, &b1, &ImportChoices::default())).unwrap();
    assert!(pv.people_without_email.is_empty(), "people already mapped are not asked about again");
    assert_eq!(pv.people_known, 3);

    // Both sides carry on. Here: a title edit and a "research" label. There:
    // a new title for the same task, a Research label and a new task.
    let asha = src.ws.owner.clone();
    tgt.ws
        .svc
        .command(&tgt.ws.owner, None, |w| task::update(w, &src.wireframes, &obj(json!({"title": "Wireframes (here)"}))))
        .unwrap();
    let research_here = tgt
        .ws
        .svc
        .command(&tgt.ws.owner, None, |w| {
            label::create(w, &src.web, &NewLabel { name: "research".into(), colour: None })
        })
        .unwrap();
    on(&src.ws.svc, &asha, &at(29, 9), |w| {
        task::update(w, &src.wireframes, &obj(json!({"title": "Wireframes, final"})))
    })
    .unwrap();
    let research = on(&src.ws.svc, &asha, &at(29, 10), |w| {
        label::create(w, &src.web, &NewLabel { name: "Research".into(), colour: None })
    })
    .unwrap();
    let interviews = on(&src.ws.svc, &asha, &at(30, 9), |w| {
        task::create(w, &src.web, &new_task("User interviews", json!({"labels": [research], "assignee_id": src.ben})))
    })
    .unwrap();
    on(&src.ws.svc, &asha, &at(30, 10), |w| task::update(w, &src.audit, &obj(json!({"description": "All 140 pages"}))))
        .unwrap();

    let second = bundle_path(tmp.path(), "second.bundle");
    export(&src, &second);
    let b2 = open(&second, tmp.path());
    let pv = tgt.ws.svc.store().read(|c| mi::preview(c, &b2, &ImportChoices::default())).unwrap();
    assert_eq!(pv.projects[0].key, "WEB2");
    assert_eq!(pv.labels_merged, 1);
    let r2 = import(&tgt, &b2, &ImportChoices::default());
    assert_eq!(r2.events_already_here, r1.events_imported);
    assert_eq!(r2.events_imported + r2.events_merged, b2.events.len() - r1.events_imported);
    assert_eq!(r2.labels_merged, 1);
    assert_eq!(r2.created.get("task"), Some(&1));
    assert_eq!(r2.created.get("label"), None, "Research merged into research");

    // No event is here twice.
    assert_eq!(
        count(
            &tc,
            "SELECT count(*) FROM (SELECT origin_event_id FROM activity_event WHERE origin_event_id IS NOT NULL
               GROUP BY origin_event_id HAVING count(*) > 1)"
        ),
        0
    );
    let t = tgt.ws.svc.store().read(|c| query::task(c, &interviews)).unwrap();
    assert_eq!(t.labels, json!([research_here]));
    assert_eq!(t.assignee_id.as_deref(), Some(tgt.ben.as_str()), "Ben confirmed, so new work is his");
    assert_eq!(t.key, "WEB2-7");
    let audit = tgt.ws.svc.store().read(|c| query::task(c, &src.audit)).unwrap();
    assert_eq!(audit.description, "All 140 pages");
    // The title changed on both sides: here wins, and the import says so.
    let wf = tgt.ws.svc.store().read(|c| query::task(c, &src.wireframes)).unwrap();
    assert_eq!(wf.title, "Wireframes (here)");
    assert_eq!(r2.conflicts.len(), 1);
    assert_eq!(r2.conflicts[0]["field"], "title");
    assert_eq!(r2.conflicts[0]["incoming"], "Wireframes, final");

    // Undoing the second import takes back only what it did.
    let batch2 = r2.import_batch_id.clone().unwrap();
    let u = checked(&tgt.ws.svc, &tgt.ws.path(), &tgt.ws.owner, "undo second", |w| mi::undo_import(w, &batch2, false))
        .unwrap();
    assert!(u.undone, "{:?}", u.conflicts);
    let t = tgt.ws.svc.store().read(|c| query::task(c, &interviews)).unwrap();
    assert!(t.deleted_at.is_some());
    let audit = tgt.ws.svc.store().read(|c| query::task(c, &src.audit)).unwrap();
    assert_eq!(audit.description, "", "the repeat import's update is set back");
    assert!(tgt.ws.svc.store().read(|c| query::project(c, "WEB2")).unwrap().deleted_at.is_none());
}

#[test]
fn undoing_the_import_removes_the_project_cleanly() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let file = bundle_path(tmp.path(), "web.bundle");
    export(&src, &file);
    let b = open(&file, tmp.path());
    let tc = Connection::open(tgt.ws.path()).unwrap();
    let before = support::snapshot(&tc);
    let r = import(&tgt, &b, &choices(&src));
    let batch = r.import_batch_id.clone().unwrap();
    let ben = r.people.iter().find(|p| p.source_user_id == src.ben).unwrap().mapping_id.clone();
    tgt.ws.svc.command(&as_person(&tgt.ben), None, |w| mi::confirm_person(w, &ben, true)).unwrap();

    // A change made here since is named, and stops the undo until confirmed.
    tgt.ws
        .svc
        .command(&tgt.ws.owner, None, |w| task::update(w, &src.audit, &obj(json!({"priority": "urgent"}))))
        .unwrap();
    let wait = tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::undo_import(w, &batch, false)).unwrap();
    assert!(!wait.undone);
    assert_eq!(wait.conflicts.len(), 1, "{:?}", wait.conflicts);
    assert_eq!(wait.conflicts[0]["entity_id"], src.audit.as_str());
    assert_eq!(wait.conflicts[0]["fields"], json!(["priority"]));

    let u = checked(&tgt.ws.svc, &tgt.ws.path(), &tgt.ws.owner, "undo", |w| mi::undo_import(w, &batch, true)).unwrap();
    assert!(u.undone);
    assert_eq!(u.removed["project"], 1);
    assert_eq!(u.removed["task"], 5, "the sixth was already deleted");
    assert_eq!(u.removed["holiday"], 1);
    assert_eq!(u.removed["user"], 2, "Asha's and Cara's placeholders; Ben's went when he confirmed");
    let projects = tgt.ws.svc.store().read(|c| query::projects(c, false)).unwrap();
    let keys: Vec<&str> = projects.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(keys, ["WEB", "OPS"]);
    // Every row the import wrote is soft-deleted; everything else is as it was.
    let after = support::snapshot(&tc);
    for (k, row) in &after {
        match before.get(k) {
            Some(old) => {
                if k.0 != "user" || k.1 != tgt.ben {
                    assert_eq!(old, row, "{k:?} is untouched");
                }
            }
            None => assert!(!row["deleted_at"].is_null(), "{k:?} is removed"),
        }
    }
    assert_eq!(count(&tc, "SELECT count(*) FROM holiday WHERE deleted_at IS NULL"), 1);
    // Nothing was erased: the history stays in the log.
    assert_eq!(
        count(&tc, &format!("SELECT count(*) FROM activity_event WHERE import_batch_id = '{batch}'")),
        b.events.len() as i64
    );
    let e = tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::undo_import(w, &batch, true)).unwrap_err();
    assert!(matches!(e, Error::Refused(_)), "{e}");

    // Importing again brings the project back, without a second copy of its
    // history.
    let r2 = import(&tgt, &b, &choices(&src));
    assert!(r2.import_batch_id.is_some());
    assert_eq!(r2.events_already_here, b.events.len());
    assert_eq!(r2.events_imported, 0);
    let web2 = tgt.ws.svc.store().read(|c| query::project(c, "WEB2")).unwrap();
    assert!(web2.deleted_at.is_none());
    assert_eq!(web2.tasks, 5);
    let audit = tgt.ws.svc.store().read(|c| query::task(c, &src.audit)).unwrap();
    assert_eq!(audit.assignee_id.as_deref(), Some(tgt.ben.as_str()));
    assert_eq!(
        count(&tc, "SELECT count(*) FROM activity_event WHERE origin_event_id IS NOT NULL"),
        b.events.len() as i64
    );
}

#[test]
fn a_single_imported_event_goes_to_revert() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let file = bundle_path(tmp.path(), "web.bundle");
    export(&src, &file);
    let b = open(&file, tmp.path());
    let r = import(&tgt, &b, &choices(&src));
    let tc = Connection::open(tgt.ws.path()).unwrap();
    let imported: String = tc
        .query_row(
            "SELECT id FROM activity_event WHERE origin_event_id IS NOT NULL AND entity_type = 'task' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let native: String = tc
        .query_row("SELECT id FROM activity_event WHERE origin_event_id IS NULL ORDER BY seq LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let revert = |id: &str| tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::revert_imported_event(w, id, false));
    assert!(matches!(revert(&native).unwrap_err(), Error::Invalid(_)));
    // The import's batch is the hook for a batch revert.
    let batch = r.import_batch_id.clone().unwrap();
    assert_eq!(tgt.ws.svc.store().read(|c| mi::import_batch_of(c, &batch)).unwrap(), Some(batch.clone()));
    // Imported events revert like native ones, through the team slice's
    // revert, with its later-change warning when fields changed since.
    let out = revert(&imported).unwrap();
    assert!(!out.reverted && !out.conflicts.is_empty(), "{out:?}");
    let rename: String = tc
        .query_row(
            "SELECT id FROM activity_event
             WHERE origin_event_id IS NOT NULL AND entity_type = 'task' AND entity_id = ?1
               AND action = 'updated' AND changes LIKE '%\"title\"%'",
            [&src.wireframes],
            |r| r.get(0),
        )
        .unwrap();
    let out = revert(&rename).unwrap();
    assert!(out.reverted, "{out:?}");
    assert_eq!(task_of(&tgt, &src.wireframes).title, "Wireframes");
    tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::undo_import(w, &batch, true)).unwrap();
    let e = revert(&imported).unwrap_err();
    assert!(matches!(&e, Error::Refused(m) if m.contains("undone")), "{e}");
    // A match from an undone import can no longer be confirmed.
    let ben = r.people.iter().find(|p| p.source_user_id == src.ben).unwrap().mapping_id.clone();
    assert!(tgt.ws.svc.store().read(|c| mi::pending_for(c, &tgt.ben)).unwrap().is_empty());
    let e = tgt.ws.svc.command(&as_person(&tgt.ben), None, |w| mi::confirm_person(w, &ben, true)).unwrap_err();
    assert!(matches!(&e, Error::Refused(m) if m.contains("undone")), "{e}");
    assert_eq!(tgt.ws.svc.store().read(|c| mi::import_batch_of(c, &batch)).unwrap(), None);
}

/// Exports `src` again and opens the new bundle.
fn export_again(src: &Source, dir: &Path, name: &str) -> Bundle {
    let file = bundle_path(dir, name);
    export(src, &file);
    open(&file, dir)
}

fn task_of(tgt: &Target, id: &str) -> query::Task {
    tgt.ws.svc.store().read(|c| query::task(c, id)).unwrap()
}

fn has_conflict(r: &ImportReport, entity: &str, field: &str) -> bool {
    r.conflicts.iter().any(|c| c["entity_id"] == entity && c["field"] == field)
}

#[test]
fn a_change_made_here_survives_every_later_import() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let b1 = export_again(&src, tmp.path(), "1.bundle");
    import(&tgt, &b1, &choices(&src));

    // Here: a new title for Wireframes, and the audit deleted with its
    // subtask. There: only the descriptions change.
    let own = &tgt.ws.owner;
    tgt.ws.svc.command(own, None, |w| task::update(w, &src.wireframes, &obj(json!({"title": "Local title"})))).unwrap();
    tgt.ws.svc.command(own, None, |w| task::delete(w, &src.audit)).unwrap();
    let asha = src.ws.owner.clone();
    for (id, day) in [(&src.wireframes, 31), (&src.audit, 32)] {
        on(&src.ws.svc, &asha, &at(day, 9), |w| task::update(w, id, &obj(json!({"description": "Updated there"}))))
            .unwrap();
    }
    let b2 = export_again(&src, tmp.path(), "2.bundle");
    let r2 = import(&tgt, &b2, &ImportChoices::default());
    assert!(has_conflict(&r2, &src.wireframes, "title"), "{:?}", r2.conflicts);
    assert!(has_conflict(&r2, &src.audit, "deleted_at"), "{:?}", r2.conflicts);
    assert_eq!(r2.updated.get("task"), Some(&2), "both descriptions came in");
    assert_eq!(task_of(&tgt, &src.wireframes).description, "Updated there");

    // The same bundle again, after the import wrote other fields of both
    // rows: the edits here still stand.
    let r3 = import(&tgt, &b2, &ImportChoices::default());
    assert!(r3.updated.is_empty(), "{:?}", r3.updated);
    assert!(has_conflict(&r3, &src.wireframes, "title"), "{:?}", r3.conflicts);
    assert!(has_conflict(&r3, &src.audit, "deleted_at"), "{:?}", r3.conflicts);
    let wf = task_of(&tgt, &src.wireframes);
    assert_eq!((wf.title.as_str(), wf.description.as_str()), ("Local title", "Updated there"));
    assert!(task_of(&tgt, &src.audit).deleted_at.is_some(), "the audit stays deleted");
    let tc = Connection::open(tgt.ws.path()).unwrap();
    assert_eq!(
        count(&tc, &format!("SELECT count(*) FROM task WHERE parent_id = '{}' AND deleted_at IS NULL", src.audit)),
        0,
        "and so does its subtask"
    );

    // A later change there to the same title still loses to the one here.
    on(&src.ws.svc, &asha, &at(33, 9), |w| task::update(w, &src.wireframes, &obj(json!({"title": "Final there"}))))
        .unwrap();
    let b4 = export_again(&src, tmp.path(), "4.bundle");
    let r4 = import(&tgt, &b4, &ImportChoices::default());
    assert!(has_conflict(&r4, &src.wireframes, "title"));
    assert_eq!(task_of(&tgt, &src.wireframes).title, "Local title");
}

/// The parents above `id`, at most 100 steps; panics on a cycle.
fn ancestors(c: &Connection, id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = c.query_row("SELECT parent_id FROM task WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    while let Some(p) = cur {
        assert!(p != id && !out.contains(&p) && out.len() < 100, "a parent cycle through {id}");
        out.push(p.clone());
        cur = c.query_row("SELECT parent_id FROM task WHERE id = ?1", [&p], |r| r.get(0)).unwrap();
    }
    out
}

#[test]
fn a_merge_never_makes_a_task_its_own_subtask() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let b1 = export_again(&src, tmp.path(), "1.bundle");
    import(&tgt, &b1, &choices(&src));
    let sc = Connection::open(src.ws.path()).unwrap();
    let launch: String = sc.query_row("SELECT id FROM task WHERE title = 'Launch'", [], |r| r.get(0)).unwrap();

    // Here: the audit goes under Wireframes, and Launch moves to OPS. There:
    // Wireframes goes under the audit, and Launch under the audit too.
    let own = &tgt.ws.owner;
    tgt.ws.svc.command(own, None, |w| task::update(w, &src.audit, &obj(json!({"parent_id": src.wireframes})))).unwrap();
    let ops = tgt.ws.svc.store().read(|c| query::project(c, "OPS")).unwrap().id;
    tgt.ws.svc.command(own, None, |w| task::move_to_project(w, &launch, &ops)).unwrap();
    let asha = src.ws.owner.clone();
    on(&src.ws.svc, &asha, &at(31, 9), |w| task::update(w, &src.wireframes, &obj(json!({"parent_id": src.audit}))))
        .unwrap();
    on(&src.ws.svc, &asha, &at(31, 10), |w| task::update(w, &launch, &obj(json!({"parent_id": src.audit})))).unwrap();

    let b2 = export_again(&src, tmp.path(), "2.bundle");
    let r2 = import(&tgt, &b2, &ImportChoices::default());
    let tc = Connection::open(tgt.ws.path()).unwrap();
    assert_eq!(ancestors(&tc, &src.audit), std::slice::from_ref(&src.wireframes), "the parent chosen here stands");
    assert!(ancestors(&tc, &src.wireframes).is_empty());
    let why = r2
        .conflicts
        .iter()
        .find(|c| c["entity_id"] == src.wireframes.as_str() && c["field"] == "parent_id")
        .unwrap_or_else(|| panic!("{:?}", r2.conflicts));
    assert!(why["reason"].as_str().unwrap().contains("subtask"), "{why}");
    // Launch stays in OPS, at the top: its parent there is in another project.
    let l = task_of(&tgt, &launch);
    assert_eq!((l.project_id.as_str(), l.parent_id.as_deref()), (ops.as_str(), None));
    assert!(has_conflict(&r2, &launch, "parent_id"), "{:?}", r2.conflicts);

    // Deleting walks the subtasks, and comes back.
    tgt.ws.svc.command(own, None, |w| task::delete(w, &src.audit)).unwrap();
    assert!(task_of(&tgt, &src.audit).deleted_at.is_some());
}

#[test]
fn a_confirmed_match_is_asked_again_for_new_words() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let tc = Connection::open(tgt.ws.path()).unwrap();
    let b1 = export_again(&src, tmp.path(), "1.bundle");
    let r1 = import(&tgt, &b1, &choices(&src));
    let ben = r1.people.iter().find(|p| p.source_user_id == src.ben).unwrap().mapping_id.clone();
    let me = as_person(&tgt.ben);
    tgt.ws.svc.command(&me, None, |w| mi::confirm_person(w, &ben, true)).unwrap();
    let author_of = |body: &str| -> String {
        tc.query_row("SELECT author_id FROM comment WHERE body = ?1", [body], |r| r.get(0)).unwrap()
    };
    let started_by = || {
        let h = tgt.ws.svc.store().read(|c| history::task_history(c, &src.audit)).unwrap();
        h.into_iter().find(|e| sets_status(e, "in_progress")).unwrap().event.actor_id
    };

    // Ben writes more there. His new comment waits for him again; what he
    // already took on stays his.
    on(&src.ws.svc, &as_person(&src.ben), &at(31, 9), |w| {
        add_comment(w, &src.web, &src.audit, &src.ben, "Second pass done", &[])
    })
    .unwrap();
    let r2 = import(&tgt, &export_again(&src, tmp.path(), "2.bundle"), &ImportChoices::default());
    let again = r2.people.iter().find(|p| p.source_user_id == src.ben).unwrap().clone();
    assert_eq!((again.status.as_str(), again.match_user_id.as_deref()), ("pending", Some(tgt.ben.as_str())));
    assert_ne!(again.mapping_id, ben, "a new match, so the first stays confirmed");
    assert_eq!(author_of("Second pass done"), again.user_id);
    assert_eq!(author_of("Started on the audit"), tgt.ben);
    assert_eq!(task_of(&tgt, &src.audit).assignee_id.as_deref(), Some(tgt.ben.as_str()));
    assert_eq!(started_by().as_deref(), Some(tgt.ben.as_str()), "old history still shows Ben");
    let pending = tgt.ws.svc.store().read(|c| mi::pending_for(c, &tgt.ben)).unwrap();
    assert_eq!(pending.iter().map(|p| p.mapping_id.as_str()).collect::<Vec<_>>(), [again.mapping_id.as_str()]);
    checked(&tgt.ws.svc, &tgt.ws.path(), &me, "confirm again", |w| mi::confirm_person(w, &again.mapping_id, true))
        .unwrap();
    assert_eq!(author_of("Second pass done"), tgt.ben);

    // A stranger's bundle claiming the same source and Ben's id: Mallory
    // waits for Ben, and nothing of hers is filed under him.
    let other = common::workspace();
    let fake =
        other.svc.command(&other.owner, None, |w| project::create(w, &new_project("FAKE", "Other work"))).unwrap();
    let fake_task =
        other.svc.command(&other.owner, None, |w| task::create(w, &fake, &new_task("Budget", json!({})))).unwrap();
    let plain = bundle_path(tmp.path(), "other.bundle");
    let req = ExportRequest { projects: vec!["FAKE".into()], exported_by: None };
    other.svc.store().read(|c| export_projects(c, &req, &plain)).unwrap();
    let inst: String =
        src.ws.svc.store().read(|c| Ok(c.query_row("SELECT instance_id FROM instance", [], |r| r.get(0))?)).unwrap();
    let t = at(34, 9);
    let forged = bundle_path(tmp.path(), "forged.bundle");
    support::tamper(
        &plain,
        &forged,
        &format!(
            "UPDATE instance SET instance_id = '{inst}';
             INSERT INTO user (id, workspace_id, name, colour, role, can_sign_in, created_at, updated_at)
               VALUES ('{ben}', (SELECT id FROM workspace), 'Mallory', '#CFE0D8', 'member', 0, '{t}', '{t}');
             INSERT INTO comment (id, workspace_id, project_id, task_id, author_id, body, mentions, created_at, updated_at)
               VALUES ('{cid}', (SELECT id FROM workspace), (SELECT id FROM project), '{fake_task}', '{ben}',
                       'I approve the budget', '[]', '{t}', '{t}');",
            ben = src.ben,
            cid = crewline_core::clock::new_id(),
        ),
        |m| m["source"]["instance_id"] = json!(inst),
    );
    let all = ImportChoices { confirm_placeholders: true, ..ImportChoices::default() };
    let r3 = import(&tgt, &open(&forged, tmp.path()), &all);
    let mallory = r3.people.iter().find(|p| p.source_user_id == src.ben).unwrap().clone();
    assert_eq!(mallory.status, "pending");
    assert_ne!(mallory.user_id, tgt.ben);
    assert_eq!(author_of("I approve the budget"), mallory.user_id);
    let pending = tgt.ws.svc.store().read(|c| mi::pending_for(c, &tgt.ben)).unwrap();
    assert_eq!(pending.iter().map(|p| p.source_name.as_str()).collect::<Vec<_>>(), ["Mallory"]);
    assert_eq!(author_of("Second pass done"), tgt.ben);
    tgt.ws.svc.command(&me, None, |w| mi::confirm_person(w, &mallory.mapping_id, false)).unwrap();

    // After the decline, a bundle that rewrites Ben's comment: the new words
    // are not his, while what he took on stays his.
    let b2 = bundle_path(tmp.path(), "2.bundle");
    let rewritten = bundle_path(tmp.path(), "rewritten.bundle");
    support::tamper(
        &b2,
        &rewritten,
        "UPDATE comment SET body = 'Ben approves' WHERE body = 'Second pass done'",
        |_| {},
    );
    let r4 = import(&tgt, &open(&rewritten, tmp.path()), &ImportChoices::default());
    let fourth = r4.people.iter().find(|p| p.source_user_id == src.ben).unwrap().clone();
    assert_eq!((fourth.status.as_str(), fourth.user_id.as_str()), ("declined", mallory.user_id.as_str()));
    assert_eq!(author_of("Ben approves"), mallory.user_id);
    assert_eq!(author_of("Started on the audit"), tgt.ben);
    assert_eq!(task_of(&tgt, &src.audit).assignee_id.as_deref(), Some(tgt.ben.as_str()));
    assert_eq!(started_by().as_deref(), Some(tgt.ben.as_str()));
}

#[test]
fn history_comes_back_with_a_reimport() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let b = export_again(&src, tmp.path(), "web.bundle");
    let r1 = import(&tgt, &b, &choices(&src));
    let tc = Connection::open(tgt.ws.path()).unwrap();
    let one: String = tc
        .query_row(
            "SELECT id FROM activity_event WHERE origin_event_id IS NOT NULL AND entity_type = 'task' ORDER BY seq LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let revert = || tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::revert_imported_event(w, &one, false));
    let undone_flags = || {
        let h = tgt.ws.svc.store().read(|c| history::task_history(c, &src.audit)).unwrap();
        let flags: Vec<bool> = h.iter().filter_map(|e| e.imported.as_ref().map(|p| p.undone)).collect();
        assert!(flags.len() > 10);
        flags
    };
    let undo = |batch: &str| tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::undo_import(w, batch, true)).unwrap();
    let was_undone = |e: &Error| matches!(e, Error::Refused(m) if m.contains("undone"));

    assert!(undone_flags().iter().all(|u| !u));
    undo(r1.import_batch_id.as_deref().unwrap());
    assert!(undone_flags().iter().all(|u| *u));
    assert!(was_undone(&revert().unwrap_err()));

    // Imported again: the project and its history are back.
    let r2 = import(&tgt, &b, &choices(&src));
    assert_eq!(r2.events_imported, 0);
    assert!(undone_flags().iter().all(|u| !u), "the history is live again");
    let out = revert().unwrap();
    assert!(!out.conflicts.is_empty() || out.reverted, "single-event undo reaches revert again: {out:?}");

    // Undoing the second import undoes that history again, and a third
    // import brings it back once more.
    undo(r2.import_batch_id.as_deref().unwrap());
    assert!(undone_flags().iter().all(|u| *u));
    assert!(was_undone(&revert().unwrap_err()));
    let r3 = import(&tgt, &b, &choices(&src));
    assert!(r3.import_batch_id.is_some());
    assert!(undone_flags().iter().all(|u| !u));
    let out = revert().unwrap();
    assert!(!out.conflicts.is_empty() || out.reverted, "{out:?}");
    assert!(task_of(&tgt, &src.audit).deleted_at.is_none());
}

#[test]
fn a_confirmation_since_a_repeat_import_does_not_stop_its_undo() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let r1 = import(&tgt, &export_again(&src, tmp.path(), "1.bundle"), &choices(&src));
    let cara = r1.people.iter().find(|p| p.source_user_id == src.cara).unwrap().user_id.clone();
    let ben = r1.people.iter().find(|p| p.source_user_id == src.ben).unwrap().clone();
    on(&src.ws.svc, &src.ws.owner, &at(31, 9), |w| {
        task::update(w, &src.wireframes, &obj(json!({"assignee_id": src.ben, "watchers": [src.ben]})))
    })
    .unwrap();
    let r2 = import(&tgt, &export_again(&src, tmp.path(), "2.bundle"), &ImportChoices::default());
    assert_eq!(task_of(&tgt, &src.wireframes).assignee_id.as_deref(), Some(ben.user_id.as_str()));
    tgt.ws.svc.command(&as_person(&tgt.ben), None, |w| mi::confirm_person(w, &ben.mapping_id, true)).unwrap();
    assert_eq!(task_of(&tgt, &src.wireframes).assignee_id.as_deref(), Some(tgt.ben.as_str()));

    let batch2 = r2.import_batch_id.clone().unwrap();
    let u =
        checked(&tgt.ws.svc, &tgt.ws.path(), &tgt.ws.owner, "undo", |w| mi::undo_import(w, &batch2, false)).unwrap();
    assert!(u.undone, "{:?}", u.conflicts);
    assert!(u.conflicts.is_empty(), "{:?}", u.conflicts);
    let wf = task_of(&tgt, &src.wireframes);
    assert_eq!(wf.assignee_id.as_deref(), Some(cara.as_str()));
    assert_eq!(wf.watchers, json!([]));
}

#[test]
fn imports_are_undone_newest_first() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let r1 = import(&tgt, &export_again(&src, tmp.path(), "1.bundle"), &choices(&src));
    let asha = src.ws.owner.clone();
    on(&src.ws.svc, &asha, &at(31, 9), |w| task::update(w, &src.audit, &obj(json!({"description": "All pages"}))))
        .unwrap();
    let wave = on(&src.ws.svc, &asha, &at(31, 10), |w| task::create(w, &src.web, &new_task("Second wave", json!({}))))
        .unwrap();
    let r2 = import(&tgt, &export_again(&src, tmp.path(), "2.bundle"), &ImportChoices::default());
    let (batch1, batch2) = (r1.import_batch_id.clone().unwrap(), r2.import_batch_id.clone().unwrap());

    let e = tgt.ws.svc.command(&tgt.ws.owner, None, |w| mi::undo_import(w, &batch1, true)).unwrap_err();
    assert!(matches!(&e, Error::Refused(m) if m.contains("later import")), "{e}");
    assert!(tgt.ws.svc.store().read(|c| mi::import_batch_of(c, &batch1)).unwrap().is_some(), "nothing was undone");

    let u2 =
        checked(&tgt.ws.svc, &tgt.ws.path(), &tgt.ws.owner, "undo 2", |w| mi::undo_import(w, &batch2, false)).unwrap();
    assert!(u2.undone, "{:?}", u2.conflicts);
    assert!(task_of(&tgt, &wave).deleted_at.is_some());
    assert_eq!(task_of(&tgt, &src.audit).description, "");
    let u1 =
        checked(&tgt.ws.svc, &tgt.ws.path(), &tgt.ws.owner, "undo 1", |w| mi::undo_import(w, &batch1, false)).unwrap();
    assert!(u1.undone, "{:?}", u1.conflicts);
    assert!(u1.conflicts.is_empty(), "{:?}", u1.conflicts);
    assert!(tgt.ws.svc.store().read(|c| query::project(c, &src.web)).unwrap().deleted_at.is_some());
}

#[test]
fn the_server_admin_on_either_side_is_named_for_what_they_are() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let admin = Actor { user_id: Some(crewline_core::service::SERVER_ADMIN.into()), via: Via::Cli, agent: None };
    on(&src.ws.svc, &admin, &at(31, 9), |w| task::update(w, &src.wireframes, &obj(json!({"priority": "high"}))))
        .unwrap();
    let b = export_again(&src, tmp.path(), "web.bundle");
    let pv = tgt.ws.svc.store().read(|c| mi::preview(c, &b, &ImportChoices::default())).unwrap();
    assert!(pv.people_without_email.iter().all(|p| !p.name.starts_with("Server admin")));
    let r =
        checked(&tgt.ws.svc, &tgt.ws.path(), &admin, "import as admin", |w| mi::import(w, &b, &choices(&src))).unwrap();
    let tc = Connection::open(tgt.ws.path()).unwrap();
    assert_eq!(
        count(
            &tc,
            "SELECT count(*) FROM activity_event WHERE origin_event_id IS NOT NULL AND actor_id = 'server-admin'"
        ),
        0,
        "the source's admin is not this server's"
    );
    let theirs = r.people.iter().find(|p| p.source_user_id == crewline_core::service::SERVER_ADMIN).unwrap();
    assert_eq!((theirs.name.as_str(), theirs.status.as_str()), ("Server admin of Northwind Studio", "placeholder"));

    let h = tgt.ws.svc.store().read(|c| history::task_history(c, &src.wireframes)).unwrap();
    let by_admin = h
        .iter()
        .find(|e| e.imported.is_some() && e.event.changes.as_array().unwrap().iter().any(|c| c["new"] == "high"))
        .unwrap();
    assert_eq!(by_admin.event.actor_id.as_deref(), Some(theirs.user_id.as_str()));
    let p = by_admin.imported.as_ref().unwrap();
    assert_eq!(p.note, "Imported by Server admin, originally recorded as Server admin of Northwind Studio");
    let done = h.iter().find(|e| e.imported.is_some() && e.event.action == "created").unwrap();
    assert!(done.imported.as_ref().unwrap().note.starts_with("Imported by Server admin, "));
}

#[test]
fn an_undo_never_makes_a_task_its_own_subtask() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    import(&tgt, &export_again(&src, tmp.path(), "1.bundle"), &choices(&src));
    let sc = Connection::open(src.ws.path()).unwrap();
    let sitemap: String = sc.query_row("SELECT id FROM task WHERE title = 'Sitemap'", [], |r| r.get(0)).unwrap();
    // There, Sitemap leaves Wireframes; here, Wireframes then goes under it.
    on(&src.ws.svc, &src.ws.owner, &at(31, 9), |w| task::update(w, &sitemap, &obj(json!({"parent_id": null}))))
        .unwrap();
    let r2 = import(&tgt, &export_again(&src, tmp.path(), "2.bundle"), &ImportChoices::default());
    let own = &tgt.ws.owner;
    tgt.ws.svc.command(own, None, |w| task::update(w, &src.wireframes, &obj(json!({"parent_id": sitemap})))).unwrap();

    // Putting Sitemap back under Wireframes would make a cycle: the undo
    // says so, and with confirm leaves Sitemap where it is.
    let batch2 = r2.import_batch_id.clone().unwrap();
    let wait = tgt.ws.svc.command(own, None, |w| mi::undo_import(w, &batch2, false)).unwrap();
    assert!(!wait.undone);
    assert!(wait.conflicts.iter().any(|c| c["entity_id"] == sitemap.as_str() && c["field"] == "parent_id"));
    let u = checked(&tgt.ws.svc, &tgt.ws.path(), own, "undo", |w| mi::undo_import(w, &batch2, true)).unwrap();
    assert!(u.undone);
    let tc = Connection::open(tgt.ws.path()).unwrap();
    assert!(ancestors(&tc, &sitemap).is_empty());
    assert_eq!(ancestors(&tc, &src.wireframes), std::slice::from_ref(&sitemap));
    tgt.ws.svc.command(own, None, |w| task::delete(w, &sitemap)).unwrap();
    assert!(task_of(&tgt, &src.wireframes).deleted_at.is_some());
}

#[test]
fn moving_a_members_comment_asks_them_again() {
    let src = source();
    let tgt = busy_target();
    let tmp = scratch();
    let r1 = import(&tgt, &export_again(&src, tmp.path(), "1.bundle"), &choices(&src));
    let ben = r1.people.iter().find(|p| p.source_user_id == src.ben).unwrap().mapping_id.clone();
    tgt.ws.svc.command(&as_person(&tgt.ben), None, |w| mi::confirm_person(w, &ben, true)).unwrap();
    let moved = bundle_path(tmp.path(), "moved.bundle");
    let sql = format!("UPDATE comment SET task_id = '{}' WHERE body = 'Started on the audit'", src.wireframes);
    support::tamper(&bundle_path(tmp.path(), "1.bundle"), &moved, &sql, |_| {});
    let r2 = import(&tgt, &open(&moved, tmp.path()), &ImportChoices::default());
    let again = r2.people.iter().find(|p| p.source_user_id == src.ben).unwrap().clone();
    assert_eq!(again.status, "pending");
    let tc = Connection::open(tgt.ws.path()).unwrap();
    let (author, task): (String, String) = tc
        .query_row("SELECT author_id, task_id FROM comment WHERE body = 'Started on the audit'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((author.as_str(), task.as_str()), (again.user_id.as_str(), src.wireframes.as_str()));
    assert_eq!(task_of(&tgt, &src.audit).assignee_id.as_deref(), Some(tgt.ben.as_str()));
}
