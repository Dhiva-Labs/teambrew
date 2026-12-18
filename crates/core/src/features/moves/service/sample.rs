//! "Start from a sample project" (plan, 9.1): a realistic website relaunch
//! with dates around today, a few done, subtasks, labels, a milestone and
//! three people without sign-in. No dependencies: those belong to the
//! schedule slice. Every row goes through the normal commands, so the
//! sample's history reads like real work.

use chrono::{Duration, NaiveDate};
use serde_json::{Map, Value, json};

use super::add_person;
use crate::error::Result;
use crate::service::W;
use crate::service::label::{self, NewLabel};
use crate::service::project::{self, NewProject};
use crate::service::task::{self, NewTask};

pub const SAMPLE_KEY: &str = "WEB";

struct T {
    title: &'static str,
    who: usize,
    start: i64,
    end: i64,
    status: &'static str,
    extra: Value,
}

/// Makes the sample. `today` sets the dates; returns the project key.
pub fn create(w: &mut W<'_>, today: NaiveDate) -> Result<String> {
    let d = |n: i64| (today + Duration::days(n)).format("%Y-%m-%d").to_string();
    let owner = w.actor_id.clone();
    let mei = add_person(w, "Mei Chen", "#CFE0D8", None)?;
    let tomas = add_person(w, "Tomás Ortiz", "#DCD3EC", None)?;
    let ravi = add_person(w, "Ravi Kumar", "#F1D4C2", None)?;
    let people = [owner, Some(mei), Some(tomas), Some(ravi)];

    let pid = project::create(
        w,
        &NewProject {
            key: SAMPLE_KEY.into(),
            name: "Website relaunch".into(),
            colour: Some("#3A63C9".into()),
            description: Some(
                "A sample project: a new website for a small studio, launching in about three weeks. \
                 Change anything, or delete the project when you are done with it."
                    .into(),
            ),
            status: Some("active".into()),
        },
    )?;
    let design = label::create(w, &pid, &NewLabel { name: "Design".into(), colour: Some("#B9A2EA".into()) })?;
    let copy = label::create(w, &pid, &NewLabel { name: "Copy".into(), colour: Some("#E59A5B".into()) })?;

    let tasks = [
        T {
            title: "Kick-off with the client",
            who: 0,
            start: -14,
            end: -14,
            status: "done",
            extra: json!({ "completed_at": d(-14) }),
        },
        T {
            title: "Content audit",
            who: 1,
            start: -12,
            end: -8,
            status: "done",
            extra: json!({ "completed_at": d(-7), "labels": [copy] }),
        },
        T {
            title: "Sitemap and page list",
            who: 2,
            start: -8,
            end: -5,
            status: "done",
            extra: json!({ "completed_at": d(-5) }),
        },
        T {
            title: "Wireframes for the home page",
            who: 2,
            start: -4,
            end: 3,
            status: "in_progress",
            extra: json!({ "deadline": d(5), "progress": 60, "labels": [design], "actual_start": d(-4) }),
        },
        T {
            title: "Write the homepage copy",
            who: 1,
            start: -2,
            end: 6,
            status: "in_progress",
            extra: json!({ "labels": [copy], "actual_start": d(-1), "estimate_hours": 10.0 }),
        },
        T {
            title: "Pick a photo style",
            who: 3,
            start: 2,
            end: 4,
            status: "planned",
            extra: json!({ "labels": [design] }),
        },
        T {
            title: "Build the page templates",
            who: 3,
            start: 7,
            end: 18,
            status: "planned",
            extra: json!({ "estimate_hours": 24.0 }),
        },
        T {
            title: "Accessibility check",
            who: 1,
            start: 19,
            end: 21,
            status: "planned",
            extra: json!({ "deadline": d(22) }),
        },
        T { title: "Redirects for old pages", who: 3, start: 20, end: 22, status: "planned", extra: json!({}) },
        T {
            title: "Launch",
            who: 0,
            start: 24,
            end: 24,
            status: "planned",
            extra: json!({ "deadline": d(24), "milestone": true, "priority": "high" }),
        },
    ];
    let mut wireframes = None;
    for t in &tasks {
        let mut rest: Map<String, Value> = t.extra.as_object().cloned().unwrap_or_default();
        rest.insert("planned_start".into(), json!(d(t.start)));
        rest.insert("planned_end".into(), json!(d(t.end)));
        rest.insert("status".into(), json!(t.status));
        if let Some(p) = &people[t.who] {
            rest.insert("assignee_id".into(), json!(p));
        }
        let id = task::create(w, &pid, &NewTask { title: t.title.into(), rest })?;
        if t.title.starts_with("Wireframes") {
            wireframes = Some(id);
        }
    }
    if let Some(parent) = wireframes {
        let subtasks = [("Mobile layout", 2, -1, 2), ("Review the wireframes together", 0, 3, 3)];
        for (title, who, start, end) in subtasks {
            let mut rest = Map::new();
            rest.insert("parent_id".into(), json!(parent));
            rest.insert("planned_start".into(), json!(d(start)));
            rest.insert("planned_end".into(), json!(d(end)));
            if let Some(p) = &people[who] {
                rest.insert("assignee_id".into(), json!(p));
            }
            task::create(w, &pid, &NewTask { title: title.into(), rest })?;
        }
    }
    Ok(SAMPLE_KEY.to_string())
}
