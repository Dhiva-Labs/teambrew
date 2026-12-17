//! The Done report: what finished in a period, by project and by person,
//! against planned end (or deadline), with totals and the on-time rate;
//! Open work (overdue, due soon); and the same report as CSV.

mod common;

use chrono::NaiveDate;
use crewline_core::features::calendar::report;
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use serde_json::{Value, json};

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

fn t(title: &str, rest: Value) -> NewTask {
    NewTask { title: title.into(), rest: rest.as_object().unwrap().clone() }
}

#[test]
fn the_done_report_groups_and_measures_against_plan() {
    let ws = common::workspace();
    let me = ws.owner.user_id.clone().unwrap();
    ws.svc
        .command(&ws.owner, None, |w| {
            let web = project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            let ops = project::create(
                w,
                &NewProject { key: "OPS".into(), name: "Office".into(), colour: None, description: None, status: None },
            )?;
            let done = |w: &mut crewline_core::service::W<'_>, p: &str, title: &str, rest: Value, fin: &str| {
                let id = task::create(w, p, &t(title, rest))?;
                task::update(w, &id, json!({"status": "done", "completed_at": fin}).as_object().unwrap())?;
                Ok::<_, crewline_core::Error>(id)
            };
            // On time, early, late by plan; late by deadline; no date.
            done(w, &web, "Audit", json!({"planned_end": "2026-12-09", "assignee_id": me}), "2026-12-09")?;
            done(w, &web, "Copy", json!({"planned_end": "2026-12-11", "assignee_id": me}), "2026-12-08")?;
            done(w, &web, "Design", json!({"planned_end": "2026-12-07"}), "2026-12-10")?;
            done(w, &ops, "Lease", json!({"deadline": "2026-12-08", "assignee_id": me}), "2026-12-09")?;
            done(w, &ops, "Tidy", json!({}), "2026-12-10")?;
            // Outside the period.
            done(w, &ops, "Earlier", json!({"planned_end": "2026-11-01"}), "2026-11-30")?;
            // Open work.
            task::create(w, &web, &t("Overdue", json!({"planned_end": "2026-12-15", "deadline": "2026-12-20"})))?;
            task::create(w, &web, &t("Soon", json!({"deadline": "2026-12-22"})))?;
            task::create(w, &web, &t("Later", json!({"planned_end": "2027-02-01"})))?;
            // A finish date on a task that isn't done is not "done".
            task::create(w, &ops, &t("Not done", json!({"completed_at": "2026-12-09"})))?;
            Ok(())
        })
        .unwrap();
    let r = ws.svc.store().read(|c| report::done_report(c, "2026-12-07", "2026-12-13", d("2026-12-18"))).unwrap();
    assert_eq!(r.totals.done, 5);
    assert_eq!(r.totals.on_time, 2);
    assert_eq!(r.totals.late, 2);
    assert_eq!(r.totals.no_date, 1);
    assert_eq!(r.totals.on_time_rate, Some(0.5));
    let by_key: std::collections::HashMap<_, _> = r.tasks.iter().map(|x| (x.title.as_str(), x)).collect();
    assert_eq!(by_key["Audit"].days_late, Some(0));
    assert_eq!(by_key["Copy"].days_late, Some(-3));
    assert_eq!(by_key["Design"].days_late, Some(3));
    assert_eq!(by_key["Lease"].against, Some("deadline"));
    assert_eq!(by_key["Lease"].days_late, Some(1));
    assert_eq!(by_key["Tidy"].days_late, None);
    assert_eq!(report::result_text(by_key["Copy"]), "3 days early");
    assert_eq!(report::result_text(by_key["Lease"]), "1 day late");

    let projects: Vec<_> = r.by_project.iter().map(|g| (g.name.as_str(), g.totals.done)).collect();
    assert_eq!(projects, [("OPS Office", 2), ("WEB Website", 3)]);
    let people: Vec<_> = r.by_person.iter().map(|g| (g.name.as_str(), g.totals.done)).collect();
    assert_eq!(people, [("Asha Rao", 3), ("Nobody assigned", 2)]);
    assert_eq!(r.by_person[0].totals.on_time_rate, Some(2.0 / 3.0));

    let overdue: Vec<_> = r.overdue.iter().map(|x| (x.title.as_str(), x.days_over)).collect();
    assert_eq!(overdue, [("Overdue", 3)]);
    let soon: Vec<_> = r.due_soon.iter().map(|x| x.title.as_str()).collect();
    assert_eq!(soon, ["Soon"]);

    let csv = report::done_csv(&r).unwrap();
    let lines: Vec<_> = csv.lines().collect();
    assert_eq!(lines[0], "Project,Key,Title,Assignee,Planned end,Deadline,Finished,Result,Days late");
    assert_eq!(lines.len(), 6);
    assert!(csv.contains("WEB Website,WEB-3,Design,,2026-12-07,,2026-12-10,3 days late,3"), "{csv}");

    assert!(ws.svc.store().read(|c| report::done_report(c, "2026-12-13", "2026-12-07", d("2026-12-18"))).is_err());
    assert!(ws.svc.store().read(|c| report::done_report(c, "soon", "2026-12-07", d("2026-12-18"))).is_err());
}
