//! The schedule slice's rules through the service and its reads: links and
//! loops, red flags, holidays and the working week in pushes, baselines and
//! slippage, the Calendar, Portfolio and Workload numbers.

mod common;

use chrono::NaiveDate;
use serde_json::{Map, Value, json};
use teambrew_core::Error;
use teambrew_core::features::schedule::{query, service};
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

struct Fx {
    ws: common::Ws,
    web: String,
}

impl Fx {
    fn new(auto: bool) -> Fx {
        let ws = common::workspace();
        let web = ws
            .svc
            .command(&ws.owner, None, |w| {
                let p = project::create(
                    w,
                    &NewProject {
                        key: "WEB".into(),
                        name: "Website relaunch".into(),
                        colour: None,
                        description: None,
                        status: None,
                    },
                )?;
                project::update(w, &p, &obj(json!({"auto_schedule": auto})))?;
                Ok(p)
            })
            .unwrap();
        Fx { ws, web }
    }

    fn task(&self, title: &str, rest: Value) -> String {
        let web = self.web.clone();
        self.ws
            .svc
            .command(&self.ws.owner, None, |w| task::create(w, &web, &NewTask { title: title.into(), rest: obj(rest) }))
            .unwrap()
    }

    fn link(&self, p: &str, s: &str, lag: i64) -> teambrew_core::Result<service::DependencyOutcome> {
        let input = service::NewDependency {
            predecessor_id: p.into(),
            successor_id: s.into(),
            lag_days: Some(json!(lag)),
            kind: None,
        };
        self.ws.svc.command(&self.ws.owner, None, |w| service::add_dependency(w, &input))
    }

    fn move_to(&self, id: &str, start: &str, end: &str) -> service::MoveOutcome {
        let patch = obj(json!({"planned_start": start, "planned_end": end}));
        self.ws.svc.command(&self.ws.owner, None, |w| service::set_dates(w, id, &patch)).unwrap()
    }

    fn dates(&self, id: &str) -> (String, String) {
        let t = self.ws.svc.store().read(|c| teambrew_core::service::query::task(c, id)).unwrap();
        (t.planned_start.unwrap_or_default(), t.planned_end.unwrap_or_default())
    }

    fn timeline(&self) -> query::Timeline {
        self.ws.svc.store().read(|c| query::timeline(c, &self.web)).unwrap()
    }
}

#[test]
fn links_refuse_loops_repeats_and_deleted_tasks() {
    let fx = Fx::new(false);
    let a = fx.task("A", json!({"planned_start": "2026-12-07", "planned_end": "2026-12-08"}));
    let b = fx.task("B", json!({"planned_start": "2026-12-09", "planned_end": "2026-12-10"}));
    let c = fx.task("C", json!({}));
    fx.link(&a, &b, 0).unwrap();
    fx.link(&b, &c, 0).unwrap();
    assert!(matches!(fx.link(&c, &a, 0), Err(Error::Invalid(m)) if m.contains("loop")));
    assert!(matches!(fx.link(&b, &a, 0), Err(Error::Invalid(_))));
    assert!(matches!(fx.link(&a, &a, 0), Err(Error::Invalid(_))));
    assert!(matches!(fx.link(&a, &b, 0), Err(Error::Conflict(_))));
    assert!(matches!(fx.link(&a, &c, 999), Err(Error::Invalid(_))));
    let input = service::NewDependency {
        predecessor_id: a.clone(),
        successor_id: c.clone(),
        lag_days: None,
        kind: Some("ss".into()),
    };
    assert!(fx.ws.svc.command(&fx.ws.owner, None, |w| service::add_dependency(w, &input)).is_err());
    fx.ws.svc.command(&fx.ws.owner, None, |w| task::delete(w, &c)).unwrap();
    assert!(matches!(fx.link(&a, &c, 0), Err(Error::Refused(_))));
    // Links to a deleted task stop showing, and count again for loops.
    assert_eq!(fx.timeline().dependencies.len(), 1);
    fx.ws.svc.command(&fx.ws.owner, None, |w| task::restore(w, &c)).unwrap();
    assert_eq!(fx.timeline().dependencies.len(), 2);
}

#[test]
fn auto_schedule_off_flags_instead_of_pushing() {
    let fx = Fx::new(false);
    let a = fx.task("A", json!({"planned_start": "2026-12-07", "planned_end": "2026-12-08"}));
    let b = fx.task("B", json!({"planned_start": "2026-12-09", "planned_end": "2026-12-10"}));
    let dep = fx.link(&a, &b, 0).unwrap();
    assert!(dep.moved.is_empty());
    assert!(!fx.timeline().dependencies[0].conflict);
    let out = fx.move_to(&a, "2026-12-08", "2026-12-09");
    assert_eq!(out.moved.len(), 1, "only the dragged task moves");
    assert_eq!(fx.dates(&b), ("2026-12-09".into(), "2026-12-10".into()));
    let tl = fx.timeline();
    assert!(tl.dependencies[0].conflict, "the successor gets the red flag");
    assert_eq!(tl.dependencies[0].earliest_start.as_deref(), Some("2026-12-10"));
    // "Push the tasks after it" clears the flag.
    let fixed = fx.ws.svc.command(&fx.ws.owner, None, |w| service::push_after(w, &a)).unwrap();
    assert_eq!(fixed.moved.len(), 1);
    assert_eq!(fx.dates(&b), ("2026-12-10".into(), "2026-12-11".into()));
    assert!(!fx.timeline().dependencies[0].conflict);
}

#[test]
fn pushes_skip_weekends_and_holidays_and_never_pull_earlier() {
    let fx = Fx::new(true);
    fx.ws
        .svc
        .command(&fx.ws.owner, None, |w| {
            service::add_holiday(w, &service::NewHoliday { date: "2026-12-25".into(), name: "Christmas Day".into() })
        })
        .unwrap();
    let a = fx.task("A", json!({"planned_start": "2026-12-21", "planned_end": "2026-12-22"}));
    let b = fx.task("B", json!({"planned_start": "2026-12-23", "planned_end": "2026-12-24"}));
    // Linking with a lag of 1 in an auto-scheduled project pushes at once.
    let out = fx.link(&a, &b, 1).unwrap();
    assert_eq!(out.moved.len(), 1);
    // A ends Tue 22; lag 1 skips Wed 23: B starts Thu 24, and its second day skips Christmas and the weekend.
    assert_eq!(fx.dates(&b), ("2026-12-24".into(), "2026-12-28".into()));
    // Moving A earlier leaves B where it is.
    let out = fx.move_to(&a, "2026-12-14", "2026-12-15");
    assert_eq!(out.moved.len(), 1);
    assert_eq!(fx.dates(&b), ("2026-12-24".into(), "2026-12-28".into()));
    // A finished task is never pushed.
    let c = fx.task("C", json!({"planned_start": "2026-12-16", "planned_end": "2026-12-16", "status": "done", "completed_at": "2026-12-16"}));
    fx.link(&a, &c, 0).unwrap();
    fx.move_to(&a, "2026-12-16", "2026-12-17");
    assert_eq!(fx.dates(&c), ("2026-12-16".into(), "2026-12-16".into()));
    // Bad dates are refused and nothing moves.
    let patch = obj(json!({"planned_start": "2026-12-20", "planned_end": "2026-12-10"}));
    assert!(fx.ws.svc.command(&fx.ws.owner, None, |w| service::set_dates(w, &a, &patch)).is_err());
    let patch = obj(json!({"title": "Sneaky"}));
    assert!(fx.ws.svc.command(&fx.ws.owner, None, |w| service::set_dates(w, &a, &patch)).is_err());
}

#[test]
fn holidays_and_the_working_week_are_checked() {
    let fx = Fx::new(false);
    let add = |date: &str, name: &str| {
        let input = service::NewHoliday { date: date.into(), name: name.into() };
        fx.ws.svc.command(&fx.ws.owner, None, |w| service::add_holiday(w, &input))
    };
    let h = add("2027-01-01", "New Year's Day").unwrap();
    assert!(matches!(add("2027-01-01", "Again"), Err(Error::Conflict(_))));
    assert!(matches!(add("2027-13-01", "Nope"), Err(Error::Invalid(_))));
    assert!(matches!(add("2027-01-02", "  "), Err(Error::Invalid(_))));
    fx.ws.svc.command(&fx.ws.owner, None, |w| service::remove_holiday(w, &h)).unwrap();
    add("2027-01-01", "New Year's Day").unwrap();
    assert!(fx.ws.svc.command(&fx.ws.owner, None, |w| service::set_working_days(w, &[])).is_err());
    assert!(fx.ws.svc.command(&fx.ws.owner, None, |w| service::set_working_days(w, &[8])).is_err());
    fx.ws.svc.command(&fx.ws.owner, None, |w| service::set_working_days(w, &[7, 1, 2, 3, 4])).unwrap();
    let week = fx.ws.svc.store().read(query::work_week).unwrap();
    assert_eq!(week.working_days, "1,2,3,4,7");
    assert_eq!(week.holidays.len(), 1);
}

#[test]
fn baselines_and_slippage() {
    let fx = Fx::new(false);
    let a = fx.task("Audit", json!({"planned_start": "2026-12-07", "planned_end": "2026-12-09"}));
    let b = fx.task("Build", json!({"planned_start": "2026-12-10", "planned_end": "2026-12-11"}));
    let web = fx.web.clone();
    let base = fx
        .ws
        .svc
        .command(&fx.ws.owner, None, |w| {
            service::take_baseline(w, &web, &service::NewBaseline { name: "Kickoff plan".into() })
        })
        .unwrap();
    // B slips by two working days (Fri 11 to Tue 15); A finishes a day late.
    fx.move_to(&b, "2026-12-14", "2026-12-15");
    fx.ws
        .svc
        .command(&fx.ws.owner, None, |w| {
            task::update(w, &a, &obj(json!({"status": "done", "completed_at": "2026-12-10"})))
        })
        .unwrap();
    let c = fx.task("Copy", json!({"planned_start": "2026-12-14", "planned_end": "2026-12-14"}));
    let s = fx.ws.svc.store().read(|cn| query::slippage(cn, &web, None)).unwrap();
    assert_eq!(s.baseline.as_ref().unwrap().id, base);
    let row = |id: &str| s.rows.iter().find(|r| r.id == id).unwrap();
    assert_eq!(row(&b).drift_days, Some(2));
    assert_eq!(row(&b).baseline_end.as_deref(), Some("2026-12-11"));
    assert_eq!(row(&a).drift_days, Some(0));
    assert_eq!(row(&a).finish_days, Some(1));
    assert!(!row(&c).in_baseline);
    assert_eq!(row(&c).drift_days, None);
    assert_eq!(s.summary.behind, 1);
    assert_eq!(s.summary.finished_late, 1);
    // A baseline that is not this project's is refused.
    assert!(fx.ws.svc.store().read(|cn| query::slippage(cn, &web, Some("nope"))).is_err());
    // Baselines are listed newest first on the timeline, with each task's dates.
    let tl = fx.timeline();
    assert_eq!(tl.baselines.len(), 1);
    assert_eq!(tl.baselines[0].tasks.as_array().unwrap().len(), 2);
}

#[test]
fn portfolio_counts_late_work_and_the_next_milestone() {
    let fx = Fx::new(false);
    let web = fx.web.clone();
    fx.task("Audit", json!({"planned_start": "2026-12-01", "planned_end": "2026-12-04", "status": "done", "completed_at": "2026-12-04"}));
    fx.task("Wireframes", json!({"planned_start": "2026-12-07", "planned_end": "2026-12-11", "progress": 50}));
    fx.task("Launch", json!({"planned_start": "2027-01-29", "planned_end": "2027-01-29", "milestone": true, "deadline": "2027-01-29"}));
    let rows = fx.ws.svc.store().read(|c| query::portfolio(c, d("2026-12-17"))).unwrap();
    let r = rows.iter().find(|r| r.id == web).unwrap();
    assert_eq!(r.tasks, 3);
    assert_eq!(r.done, 1);
    assert_eq!(r.progress, 50, "(100 + 50 + 0) / 3");
    assert_eq!(r.late, 1);
    assert_eq!(r.overdue, 0);
    assert_eq!(r.health, "at_risk");
    assert_eq!(r.start.as_deref(), Some("2026-12-01"));
    assert_eq!(r.end.as_deref(), Some("2027-01-29"));
    assert_eq!(r.next_milestone.as_ref().unwrap().title, "Launch");
    assert_eq!(r.lead_name.as_deref(), Some("Asha Rao"));
    // Past the launch deadline it is late.
    let rows = fx.ws.svc.store().read(|c| query::portfolio(c, d("2027-02-01"))).unwrap();
    assert_eq!(rows[0].health, "late");
}

#[test]
fn workload_spreads_estimates_over_working_days() {
    let fx = Fx::new(false);
    let me = fx.ws.owner.user_id.clone().unwrap();
    // 40 h over Mon 14 to Fri 25 Dec (10 working days): 20 h a week.
    fx.task(
        "Copywriting",
        json!({"planned_start": "2026-12-14", "planned_end": "2026-12-25", "estimate_hours": 40, "assignee_id": me}),
    );
    // 30 h in one week: with the 20 h above, 50 h is over 40.
    fx.task(
        "Visual design",
        json!({"planned_start": "2026-12-14", "planned_end": "2026-12-18", "estimate_hours": 30, "assignee_id": me}),
    );
    fx.task("Unassigned", json!({"planned_start": "2026-12-21", "planned_end": "2026-12-21", "estimate_hours": 4}));
    fx.task("No dates", json!({"estimate_hours": 4, "assignee_id": me}));
    fx.task("Done", json!({"planned_start": "2026-12-14", "planned_end": "2026-12-14", "estimate_hours": 99, "assignee_id": me, "status": "done"}));
    let wl = fx.ws.svc.store().read(|c| query::workload(c, d("2026-12-16"), 3)).unwrap();
    assert_eq!(wl.weeks[0].start, "2026-12-14");
    assert_eq!(wl.weeks[0].capacity_hours, 40.0);
    let asha = wl.people.iter().find(|p| p.id.as_deref() == Some(me.as_str())).unwrap();
    assert_eq!(asha.weeks[0].hours, 50.0);
    assert!(asha.weeks[0].over);
    assert_eq!(asha.weeks[0].tasks.len(), 2);
    assert_eq!(asha.weeks[1].hours, 20.0);
    assert!(!asha.weeks[1].over);
    assert_eq!(asha.weeks[2].hours, 0.0);
    assert_eq!(asha.over_weeks, 1);
    assert_eq!(wl.unassigned.weeks[1].hours, 4.0);
    assert_eq!(wl.undated, 1);
    // A holiday lowers that week's capacity.
    fx.ws
        .svc
        .command(&fx.ws.owner, None, |w| {
            service::add_holiday(w, &service::NewHoliday { date: "2026-12-25".into(), name: "Christmas Day".into() })
        })
        .unwrap();
    let wl = fx.ws.svc.store().read(|c| query::workload(c, d("2026-12-14"), 2)).unwrap();
    assert_eq!(wl.weeks[1].capacity_hours, 32.0);
    assert!(wl.people.iter().all(|p| !p.inactive));
    // A disabled member keeps their row, marked, while they still hold work.
    let conn = rusqlite::Connection::open(fx.ws.path()).unwrap();
    conn.execute("UPDATE user SET disabled = 1 WHERE id = ?1", [&me]).unwrap();
    let wl = fx.ws.svc.store().read(|c| query::workload(c, d("2026-12-16"), 3)).unwrap();
    let gone = wl.people.iter().find(|p| p.id.as_deref() == Some(me.as_str())).expect("still listed");
    assert!(gone.inactive);
    assert_eq!(gone.weeks[0].hours, 52.2, "the holiday above spreads the 40 h over 9 days");
    assert!(gone.weeks[0].over);
    assert_eq!(wl.unassigned.weeks[0].hours, 0.0, "their work is not counted as unassigned");
    // With no work in these weeks, they drop out.
    let wl = fx.ws.svc.store().read(|c| query::workload(c, d("2027-03-01"), 2)).unwrap();
    assert!(wl.people.iter().all(|p| p.id.as_deref() != Some(me.as_str())));
}

#[test]
fn the_calendar_finds_tasks_by_dates_and_deadlines() {
    let fx = Fx::new(false);
    fx.task("Spans the month start", json!({"planned_start": "2026-11-27", "planned_end": "2026-12-02"}));
    fx.task("Deadline only", json!({"deadline": "2026-12-15"}));
    fx.task("Later", json!({"planned_start": "2027-02-01", "planned_end": "2027-02-02"}));
    let web = fx.web.clone();
    let cal = fx.ws.svc.store().read(|c| query::calendar(c, "2026-12-01", "2026-12-31", Some(web.as_str()))).unwrap();
    let titles: Vec<&str> = cal.tasks.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, vec!["Spans the month start", "Deadline only"]);
    let all = fx.ws.svc.store().read(|c| query::calendar(c, "2026-12-01", "2026-12-31", None)).unwrap();
    assert_eq!(all.tasks.len(), 2);
    assert_eq!(all.projects.len(), 1);
    assert_eq!(cal.working_days, "1,2,3,4,5");
}

#[test]
fn a_drag_preview_shows_exactly_what_the_drop_writes() {
    let fx = Fx::new(true);
    let a = fx.task("A", json!({"planned_start": "2027-03-01", "planned_end": "2027-03-03"}));
    let b = fx.task("B", json!({"planned_start": "2027-03-04", "planned_end": "2027-03-05"}));
    let c = fx.task("C", json!({"planned_start": "2027-03-08", "planned_end": "2027-03-09"}));
    fx.link(&a, &b, 0).unwrap();
    fx.link(&b, &c, 1).unwrap();
    let preview = |patch: Value| fx.ws.svc.store().read(|c| query::preview_dates(c, &a, &obj(patch)));
    let events = || {
        fx.ws
            .svc
            .store()
            .read(|c| Ok(c.query_row("SELECT count(*) FROM activity_event", [], |r| r.get::<_, i64>(0))?))
            .unwrap()
    };

    let before = events();
    let p = preview(json!({"planned_start": "2027-03-03", "planned_end": "2027-03-05"})).unwrap();
    assert_eq!(events(), before, "a preview writes nothing");
    assert_eq!(fx.dates(&b), ("2027-03-04".into(), "2027-03-05".into()));
    let ids: Vec<&str> = p.moved.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec![a.as_str(), b.as_str(), c.as_str()]);
    assert!(!p.moved[0].pushed && p.moved[1].pushed && p.moved[2].pushed);
    assert!(p.conflicts.is_empty());

    // The drop writes the same moves.
    let out = fx.move_to(&a, "2027-03-03", "2027-03-05");
    assert_eq!(out.moved, p.moved);
    // B ends Tue 9; C waits one working day more: Thu 11 to Fri 12.
    assert_eq!(fx.dates(&c), ("2027-03-11".into(), "2027-03-12".into()));

    // Unchanged dates move nothing; bad patches are refused as the drop would be.
    assert!(preview(json!({"planned_end": "2027-03-05"})).unwrap().moved.is_empty());
    assert!(matches!(preview(json!({"planned_end": "2027-03-01"})), Err(Error::Invalid(_))));
    assert!(matches!(preview(json!({"title": "Sneaky"})), Err(Error::Invalid(_))));
    assert!(matches!(preview(json!({"planned_end": "soon"})), Err(Error::Invalid(_))));
    assert!(matches!(preview(json!({})), Err(Error::Invalid(_))));

    // With auto-schedule off, the preview names the red flags instead.
    let web = fx.web.clone();
    fx.ws.svc.command(&fx.ws.owner, None, |w| project::update(w, &web, &obj(json!({"auto_schedule": false})))).unwrap();
    let p = preview(json!({"planned_start": "2027-03-04", "planned_end": "2027-03-08"})).unwrap();
    assert_eq!(p.moved.len(), 1);
    assert_eq!(p.conflicts.len(), 1);
    let flagged = &fx.timeline().dependencies;
    assert!(flagged.iter().all(|d| !d.conflict), "nothing is flagged until the drop");
    let ab = flagged.iter().find(|d| d.predecessor_id == a).unwrap();
    assert_eq!(p.conflicts, vec![ab.id.clone()]);
    fx.move_to(&a, "2027-03-04", "2027-03-08");
    assert!(fx.timeline().dependencies.iter().find(|d| d.id == ab.id).unwrap().conflict);
}

#[test]
fn dates_past_9999_are_refused_in_previews_and_writes() {
    let fx = Fx::new(true);
    let a = fx.task("A", json!({"planned_start": "9999-12-28", "planned_end": "9999-12-30"}));
    let web = fx.web.clone();
    let input = service::ShiftInput { days: 5, ..Default::default() };
    let preview = fx.ws.svc.store().read(|c| query::plan_shift(c, &web, &input));
    assert!(matches!(preview, Err(Error::Invalid(m)) if m.contains("9999-12-31")));
    let shifted = fx.ws.svc.command(&fx.ws.owner, None, |w| service::shift(w, &web, &input));
    assert!(matches!(shifted, Err(Error::Invalid(_))));
    assert_eq!(fx.dates(&a), ("9999-12-28".into(), "9999-12-30".into()));

    // B starts on the last day there is (a Friday), on time after A.
    // Stretching A to that Friday would push B into year 10000: refused,
    // in the drag's preview and in the drop, and nothing changes.
    let b = fx.task("B", json!({"planned_start": "9999-12-31", "planned_end": "9999-12-31"}));
    assert!(fx.link(&a, &b, 0).unwrap().moved.is_empty());
    let patch = obj(json!({"planned_end": "9999-12-31"}));
    assert!(matches!(fx.ws.svc.store().read(|c| query::preview_dates(c, &a, &patch)), Err(Error::Invalid(_))));
    let out = fx.ws.svc.command(&fx.ws.owner, None, |w| service::set_dates(w, &a, &patch));
    assert!(matches!(out, Err(Error::Invalid(_))));
    assert_eq!(fx.dates(&a), ("9999-12-28".into(), "9999-12-30".into()));
    assert_eq!(fx.dates(&b), ("9999-12-31".into(), "9999-12-31".into()));

    // Earlier than year 0 is refused the same way.
    let z = fx.task("Z", json!({"planned_start": "0000-01-03", "planned_end": "0000-01-04"}));
    let back = service::ShiftInput { days: -5, from: Some("0000-01-01".into()), ..Default::default() };
    let out = fx.ws.svc.command(&fx.ws.owner, None, |w| service::shift(w, &web, &back));
    assert!(matches!(out, Err(Error::Invalid(m)) if m.contains("0000-01-01")));
    assert_eq!(fx.dates(&z), ("0000-01-03".into(), "0000-01-04".into()));
}

#[test]
fn link_events_follow_the_successor_to_its_new_project() {
    let fx = Fx::new(false);
    let b = fx.task("B", json!({"planned_start": "2027-01-04", "planned_end": "2027-01-05"}));
    let c = fx.task("C", json!({"planned_start": "2027-01-06", "planned_end": "2027-01-07"}));
    let d = fx.task("D", json!({"planned_start": "2027-01-06", "planned_end": "2027-01-07"}));
    let bc = fx.link(&b, &c, 0).unwrap().id;
    let bd = fx.link(&b, &d, 0).unwrap().id;
    let ops = fx
        .ws
        .svc
        .command(&fx.ws.owner, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "OPS".into(),
                    name: "Operations".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    for t in [&c, &d] {
        fx.ws.svc.command(&fx.ws.owner, None, |w| task::move_to_project(w, t, &ops)).unwrap();
    }
    let read = |sql: &str, id: &str| -> Vec<String> {
        fx.ws
            .svc
            .store()
            .read(|conn| {
                let mut st = conn.prepare(sql)?;
                let rows = st.query_map([id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .unwrap()
    };
    let feed = |id: &str, action: &str| -> Vec<String> {
        read(
            &format!(
                "SELECT project_id FROM activity_event WHERE entity_type = 'dependency' AND entity_id = ?1 AND action = '{action}'"
            ),
            id,
        )
    };

    // Changing the lag is logged in the successor's new project, and the
    // link's own project_id catches up.
    fx.ws
        .svc
        .command(&fx.ws.owner, None, |w| service::update_dependency(w, &bc, &obj(json!({"lag_days": 2}))))
        .unwrap();
    assert_eq!(feed(&bc, "updated"), vec![ops.clone()]);
    assert_eq!(read("SELECT project_id FROM dependency WHERE id = ?1", &bc), vec![ops.clone()]);

    // Removing a link whose successor moved is logged there too.
    fx.ws.svc.command(&fx.ws.owner, None, |w| service::remove_dependency(w, &bd)).unwrap();
    assert_eq!(feed(&bd, "deleted"), vec![ops.clone()]);
    assert_eq!(read("SELECT project_id FROM dependency WHERE id = ?1", &bd), vec![ops.clone()]);
}
