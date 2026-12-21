//! The Done report: what finished in a period, by project and by person,
//! against planned end (or deadline), with totals and the on-time rate;
//! Open work (overdue, due soon); and the same report as CSV.

mod common;

use chrono::NaiveDate;
use serde_json::{Value, json};
use teambrew_core::features::calendar::report;
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};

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
            let done = |w: &mut teambrew_core::service::W<'_>, p: &str, title: &str, rest: Value, fin: &str| {
                let id = task::create(w, p, &t(title, rest))?;
                task::update(w, &id, json!({"status": "done", "completed_at": fin}).as_object().unwrap())?;
                Ok::<_, teambrew_core::Error>(id)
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

/// "What we delivered" over a seeded year: throughput per month, on-time
/// rate and average days late, milestones, the biggest slips with their
/// latest comment, burn-up against the baseline, slippage, the person and
/// project filters, the CSV, and the HTML page with its charts.
#[test]
fn the_delivered_report_over_a_seeded_year() {
    use teambrew_core::features::calendar::delivered::{self, Filter};
    use teambrew_core::features::schedule::service::{NewBaseline, take_baseline};
    use teambrew_core::features::team::service::{comments, people};

    let ws = common::workspace();
    let me = ws.owner.user_id.clone().unwrap();
    let (web, ops, ravi) = ws
        .svc
        .command(&ws.owner, None, |w| {
            let mk = |w: &mut teambrew_core::service::W<'_>, key: &str, name: &str| {
                project::create(
                    w,
                    &NewProject { key: key.into(), name: name.into(), colour: None, description: None, status: None },
                )
            };
            let web = mk(w, "WEB", "Website <b>")?;
            let ops = mk(w, "OPS", "Office")?;
            let ravi = people::create(
                w,
                &people::NewPerson { name: "Ravi Iyer".into(), email: None, colour: None, ..Default::default() },
            )?;
            Ok((web, ops, ravi))
        })
        .unwrap();
    // Twelve months: in each, one on time for Asha, and every third month
    // one late for Ravi (late by the month number, in days).
    let mut late_ids = Vec::new();
    ws.svc
        .command(&ws.owner, None, |w| {
            for m in 1..=12u32 {
                let end = format!("2026-{m:02}-10");
                let id = task::create(
                    w,
                    &web,
                    &t(&format!("Ship {m}"), json!({"planned_end": end, "assignee_id": me, "milestone": m == 6})),
                )?;
                task::update(w, &id, json!({"status": "done", "completed_at": end}).as_object().unwrap())?;
                if m % 3 == 0 {
                    let id = task::create(
                        w,
                        &ops,
                        &t(&format!("Fix {m}"), json!({"planned_end": format!("2026-{m:02}-05"), "assignee_id": ravi})),
                    )?;
                    let fin = format!("2026-{m:02}-{:02}", 5 + m);
                    task::update(w, &id, json!({"status": "done", "completed_at": fin}).as_object().unwrap())?;
                    late_ids.push(id);
                }
            }
            // A milestone planned in the year and missed (still open).
            task::create(w, &web, &t("Launch", json!({"planned_end": "2026-11-20", "milestone": true})))?;
            // Last year: outside the period.
            let id = task::create(w, &web, &t("Old", json!({"planned_end": "2025-06-01"})))?;
            task::update(w, &id, json!({"status": "done", "completed_at": "2025-06-01"}).as_object().unwrap())?;
            take_baseline(w, &ops, &NewBaseline { name: "Kick-off".into() })?;
            Ok(())
        })
        .unwrap();
    ws.svc
        .command(&ws.owner, None, |w| {
            comments::add(w, &late_ids[3], &format!("Waited on the supplier, <@{ravi}> says"))
        })
        .unwrap();
    // After the baseline: OPS's last task moves a week later.
    ws.svc
        .command(&ws.owner, None, |w| {
            task::update(w, &late_ids[3], json!({"planned_end": "2026-12-12"}).as_object().unwrap())
        })
        .unwrap();

    let f = |v: Value| -> Filter { serde_json::from_value(v).unwrap() };
    let read = |x: Filter| ws.svc.store().read(|c| delivered::delivered(c, &x)).unwrap();
    let r = read(f(json!({"from": "2026-01-01", "to": "2026-12-31", "today": "2026-12-20"})));
    assert_eq!(r.bucket, "month");
    assert_eq!(r.throughput.len(), 12);
    assert_eq!(r.throughput[0].label, "Jan 2026");
    assert_eq!(r.throughput.iter().map(|b| b.done).collect::<Vec<_>>(), [1, 1, 2, 1, 1, 2, 1, 1, 2, 1, 1, 2]);
    assert_eq!(r.throughput[2].late, 1);
    assert_eq!(r.totals.done, 16);
    assert_eq!(r.totals.on_time, 12);
    assert_eq!(r.totals.late, 4);
    assert_eq!(r.totals.on_time_rate, Some(0.75));
    // Late by 3, 6 and 9 days, and Fix 12 by 5: its plan moved a week
    // later after the baseline, and it finished on the 17th.
    assert_eq!(r.totals.late_days, 3 + 6 + 9 + 5);
    let late: Vec<_> = r.slips.iter().map(|s| (s.task.title.as_str(), s.task.days_late)).collect();
    assert_eq!(late[0], ("Fix 9", Some(9)));
    assert_eq!(r.totals.avg_days_late, Some(r.totals.late_days as f64 / r.totals.late as f64));
    // The milestone in June was hit; Launch, planned in November, was not.
    assert_eq!((r.milestones.planned, r.milestones.hit), (2, 1));
    assert_eq!(r.milestones.finished.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), ["Ship 6"]);
    // People, most finished first.
    let ppl: Vec<_> = r.by_person.iter().map(|g| (g.name.as_str(), g.totals.done)).collect();
    assert_eq!(ppl, [("Asha Rao", 12), ("Ravi Iyer", 4)]);
    // Burn-up, cumulative, one point per month end, the last one today:
    // WEB has done 12 by November, last year's included (Launch, open, was
    // entered after it).
    let wb = r.burn.iter().find(|b| b.key == "WEB").unwrap();
    assert_eq!(wb.points.len(), 12);
    let nov = &wb.points[10];
    assert_eq!((nov.date.as_str(), nov.scope, nov.done), ("2026-11-30", Some(12), Some(12)));
    // The month under way ends today.
    assert_eq!((wb.points[11].date.as_str(), wb.points[11].done), ("2026-12-20", Some(13)));
    assert_eq!(wb.points[0].done, Some(2));
    assert!(wb.baseline_name.is_none() && nov.baseline.is_none());
    let ob = r.burn.iter().find(|b| b.key == "OPS").unwrap();
    assert_eq!(ob.baseline_name.as_deref(), Some("Kick-off"));
    assert_eq!(ob.points.last().unwrap().baseline, Some(4));
    assert_eq!(ob.points[2].baseline, Some(1));
    // Slippage: OPS's plan ends a week after its baseline, and it's done.
    let os = r.slippage.iter().find(|s| s.key == "OPS").unwrap();
    assert_eq!(os.baseline_end.as_deref(), Some("2026-12-05"));
    assert_eq!(os.planned_end.as_deref(), Some("2026-12-12"));
    assert_eq!(os.drift_days, Some(7));
    assert_eq!(os.actual_end.as_deref(), Some("2026-12-17"));
    assert_eq!(os.open, 0);
    let wsl = r.slippage.iter().find(|s| s.key == "WEB").unwrap();
    assert_eq!((wsl.open, wsl.actual_end.as_deref()), (1, None));

    // A person, and a project.
    let rv = read(f(json!({"from": "2026-01-01", "to": "2026-12-31", "today": "2026-12-20", "person": ravi})));
    assert_eq!(rv.totals.done, 4);
    assert_eq!(rv.person.as_deref(), Some("Ravi Iyer"));
    assert!(rv.burn.iter().all(|b| b.key == "OPS"));
    let w = read(f(json!({"from": "2026-01-01", "to": "2026-12-31", "today": "2026-12-20", "project": "WEB"})));
    assert_eq!(w.totals.done, 12);
    assert_eq!(w.project.as_deref(), Some("WEB Website <b>"));
    assert_eq!(w.slippage.len(), 1);
    // Weeks for a short period, starting on Monday.
    let wk = read(f(json!({"from": "2026-12-01", "to": "2026-12-20", "today": "2026-12-20"})));
    assert_eq!(wk.bucket, "week");
    assert_eq!(wk.throughput.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["Nov 30", "Dec 7", "Dec 14"]);
    assert_eq!(wk.throughput[0].start, "2026-12-01");
    // Defaults: this year.
    let d = read(f(json!({"today": "2026-12-20"})));
    assert_eq!((d.from.as_str(), d.to.as_str()), ("2026-01-01", "2026-12-31"));
    assert!(
        ws.svc
            .store()
            .read(|c| delivered::delivered(c, &f(json!({"from": "2026-02-01", "to": "2026-01-01"}))))
            .is_err()
    );
    assert!(ws.svc.store().read(|c| delivered::delivered(c, &f(json!({"bucket": "day"})))).is_err());

    // The latest comment, with mentions as names, is the slip's note.
    let note = r.slips.iter().find(|s| s.task.title == "Fix 12").and_then(|s| s.note.clone());
    assert_eq!(note.as_deref(), Some("Waited on the supplier, @Ravi Iyer says"));

    let csv = delivered::delivered_csv(&r).unwrap();
    let lines: Vec<_> = csv.lines().collect();
    assert_eq!(lines[0], "Project,Key,Title,Assignee,Milestone,Planned end,Deadline,Finished,Result,Days late");
    assert_eq!(lines.len(), 17);
    assert!(csv.contains("Ship 6,Asha Rao,Yes,2026-06-10,,2026-06-10,On time,"), "{csv}");

    let html = delivered::delivered_html(&r);
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("default-src 'none'"));
    assert!(!html.to_lowercase().contains("<script"));
    assert!(html.contains("Website &lt;b&gt;") && !html.contains("Website <b>"));
    assert!(html.contains("<title>What we delivered, 2026-01-01 to 2026-12-31: Northwind Studio</title>"));
    assert_eq!(html.matches("<svg ").count(), 4 + r.burn.len(), "throughput, donut, people, slippage and each burn-up");
    assert!(html.contains("<desc>16 tasks finished across 12 periods; the most in one was 2.</desc>"));
    assert!(html.contains("<strong>75%</strong>on-time rate"));
    assert!(html.contains("<strong>1 of 2</strong>milestones hit"));
    assert!(html.contains("Waited on the supplier, @Ravi Iyer says"));
}
