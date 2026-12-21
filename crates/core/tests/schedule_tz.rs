//! The scheduling rules give the same dates under any timezone (plan,
//! section 7: "including runs under other TZ values"). One scenario runs
//! here, then again in child processes of this test binary with `TZ` set
//! far from UTC on both sides, and every run must report the same dates.

mod common;

use chrono::NaiveDate;
use serde_json::{Map, Value, json};
use teambrew_core::features::schedule::{query, service};
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};

/// Zones with no daylight saving, so the offset check is exact.
const ZONES: &[(&str, i32)] =
    &[("Pacific/Kiritimati", 14 * 3600), ("Pacific/Pago_Pago", -11 * 3600), ("Asia/Kolkata", 19_800)];
const CHILD: &str = "TEAMBREW_TZ_CHILD";
const MARK: &str = "SCHEDULE-DIGEST ";

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

/// Plans a small project through the service and the reads, and returns
/// every date and count they produce, with no ids or timestamps.
fn scenario() -> Value {
    let ws = common::workspace();
    let me = ws.owner.user_id.clone().unwrap();
    let run = |f: &dyn Fn(&mut teambrew_core::service::W<'_>) -> teambrew_core::Result<Value>| {
        ws.svc.command(&ws.owner, None, |w| f(w)).unwrap()
    };
    let web = run(&|w| {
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
        project::update(w, &p, &obj(json!({"auto_schedule": true})))?;
        service::add_holiday(w, &service::NewHoliday { date: "2027-01-01".into(), name: "New Year's Day".into() })?;
        Ok(Value::String(p))
    });
    let web = web.as_str().unwrap().to_string();
    let mk = |title: &str, rest: Value| -> String {
        let web = web.clone();
        let title = title.to_string();
        let v = run(&move |w| {
            Ok(Value::String(task::create(w, &web, &NewTask { title: title.clone(), rest: obj(rest.clone()) })?))
        });
        v.as_str().unwrap().to_string()
    };
    // Around the year's end: a holiday, two weekends and a month change.
    let a = mk(
        "Audit",
        json!({"planned_start": "2026-12-28", "planned_end": "2026-12-30", "estimate_hours": 24, "assignee_id": me}),
    );
    let b = mk(
        "Build",
        json!({"planned_start": "2026-12-31", "planned_end": "2027-01-05", "estimate_hours": 16, "assignee_id": me}),
    );
    let c = mk("Copy", json!({"planned_start": "2027-01-06", "planned_end": "2027-01-06", "deadline": "2027-01-08"}));
    let m = mk("Launch", json!({"planned_start": "2027-01-11", "planned_end": "2027-01-11", "milestone": true}));
    for (p, s, lag) in [(&a, &b, 0), (&b, &c, 1), (&c, &m, 0)] {
        let input = service::NewDependency {
            predecessor_id: p.clone(),
            successor_id: s.clone(),
            lag_days: Some(json!(lag)),
            kind: None,
        };
        run(&|w| Ok(serde_json::to_value(service::add_dependency(w, &input)?.moved)?));
    }
    let wb = web.clone();
    run(&move |w| Ok(Value::String(service::take_baseline(w, &wb, &service::NewBaseline { name: "Plan".into() })?)));
    // A's end moves a day later, through the push engine as other slices
    // call it: B, C and the launch move past the holiday and the weekend.
    let aa = a.clone();
    run(&move |w| {
        task::update(w, &aa, &obj(json!({"planned_end": "2026-12-31"})))?;
        Ok(serde_json::to_value(teambrew_core::features::schedule::push_from(w, &aa)?)?)
    });
    // A is finished on Saturday 2 Jan: two days late against its planned end.
    let aa = a.clone();
    run(&move |w| {
        task::update(w, &aa, &obj(json!({"status": "done", "completed_at": "2027-01-02"})))?;
        Ok(Value::Null)
    });
    // Shift whatever starts from 4 Jan on by three working days, as previewed.
    let input = service::ShiftInput { days: 3, from: Some("2027-01-04".into()), ..Default::default() };
    let preview = ws.svc.store().read(|cn| query::plan_shift(cn, &web, &input)).unwrap();
    let wb = web.clone();
    let shifted = run(&move |w| Ok(serde_json::to_value(service::shift(w, &wb, &input)?.moved)?));
    assert_eq!(shifted, serde_json::to_value(&preview.moved).unwrap());

    let read =
        |f: &dyn Fn(&rusqlite::Connection) -> teambrew_core::Result<Value>| ws.svc.store().read(|cn| f(cn)).unwrap();
    let tasks = read(&|cn| {
        let mut st = cn.prepare("SELECT title, planned_start, planned_end, completed_at FROM task ORDER BY number")?;
        let rows = st.query_map([], |r| {
            Ok(json!([
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?
            ]))
        })?;
        Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
    });
    let slip = read(&|cn| {
        let s = query::slippage(cn, &web, None)?;
        Ok(json!(s.rows.iter().map(|r| json!([r.key, r.drift_days, r.finish_days])).collect::<Vec<_>>()))
    });
    let cal = read(&|cn| {
        let x = query::calendar(cn, "2027-01-01", "2027-01-31", None)?;
        Ok(json!(
            x.tasks.iter().map(|t| json!([t.key, t.planned_start, t.planned_end, t.deadline])).collect::<Vec<_>>()
        ))
    });
    let load = read(&|cn| {
        let x = query::workload(cn, d("2026-12-28"), 3)?;
        let weeks: Vec<Value> = x.weeks.iter().map(|w| json!([w.start, w.working_days, w.capacity_hours])).collect();
        let people: Vec<Value> =
            x.people.iter().map(|p| json!([p.name, p.weeks.iter().map(|c| c.hours).collect::<Vec<_>>()])).collect();
        Ok(json!({"weeks": weeks, "people": people}))
    });
    let port = read(&|cn| {
        let x = query::portfolio(cn, d("2027-01-07"))?;
        Ok(json!(
            x.iter()
                .map(|r| json!([r.key, r.start, r.end, r.late, r.overdue, r.health, r.drift_days]))
                .collect::<Vec<_>>()
        ))
    });
    json!({"tasks": tasks, "slippage": slip, "calendar": cal, "workload": load, "portfolio": port})
}

/// Run in a child process with `TZ` set: prints the digest for the parent.
#[test]
fn scenario_in_this_timezone() {
    let Ok(zone) = std::env::var(CHILD) else { return };
    let want: i32 = std::env::var("TEAMBREW_TZ_OFFSET").unwrap().parse().unwrap();
    let got = chrono::Local::now().offset().local_minus_utc();
    assert_eq!(got, want, "TZ={zone} did not take effect");
    println!("{MARK}{}", scenario());
}

#[test]
#[cfg(unix)]
fn the_rules_give_the_same_dates_in_every_timezone() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    let here = scenario();
    // A few fixed answers, so the digest is not trivially equal.
    let tasks = here["tasks"].as_array().unwrap();
    assert_eq!(tasks[0], json!(["Audit", "2026-12-28", "2026-12-31", "2027-01-02"]));
    // Build was pushed to Mon 4 to Wed 6 Jan, then shifted three working days.
    assert_eq!(tasks[1], json!(["Build", "2027-01-07", "2027-01-11", null]));
    assert_eq!(
        here["slippage"][0],
        json!(["WEB-1", 1, 2]),
        "Audit ends a working day later and finished two days late"
    );

    let exe = std::env::current_exe().unwrap();
    use std::process::Command;
    let mut ran = 0;
    for (zone, offset) in ZONES {
        if !std::path::Path::new("/usr/share/zoneinfo").join(zone).exists() {
            eprintln!("skipping {zone}: no tz data on this machine");
            continue;
        }
        let out = Command::new(&exe)
            .args(["--exact", "scenario_in_this_timezone", "--nocapture", "--test-threads=1"])
            .env("TZ", zone)
            .env(CHILD, zone)
            .env("TEAMBREW_TZ_OFFSET", offset.to_string())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "TZ={zone}: {stdout}\n{}", String::from_utf8_lossy(&out.stderr));
        let line = stdout.lines().find_map(|l| l.split_once(MARK).map(|(_, j)| j.to_string()));
        let there: Value =
            serde_json::from_str(&line.unwrap_or_else(|| panic!("TZ={zone}: no digest in {stdout}"))).unwrap();
        assert_eq!(there, here, "TZ={zone} gave other dates");
        ran += 1;
    }
    assert!(ran > 0, "no timezone data found under /usr/share/zoneinfo");
}
