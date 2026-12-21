//! The S2 working-copy spike (plan, S2; docs/dev/SYNC.md, 12.4): the cost
//! of the backup-API copy when the first offline command appears, and of
//! the rebuild after a pull while commands are pending, on a workspace of a
//! few thousand tasks. Ignored by default; run it in release:
//!
//!     cargo test --release -p teambrew-core --test sync-s2_spike -- --ignored --nocapture
//!
//! Results and the decision: docs/spikes/S2-working-copy.md.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::time::Instant;

use serde_json::json;
use teambrew_core::clock;
use teambrew_core::service::task::{self, NewTask};

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn size_mb(p: &std::path::Path) -> f64 {
    std::fs::metadata(p).map(|m| m.len() as f64 / 1_048_576.0).unwrap_or(0.0)
}

fn run(tasks: usize, pending: usize) {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let projects: Vec<String> = (0..10).map(|i| auth.project(&format!("P{i}"), false)).collect();
    let t0 = Instant::now();
    // Each task with a create and two edits, as a lived-in workspace has.
    let mut ids = Vec::new();
    for chunk in 0..(tasks / 100) {
        let p = projects[chunk % projects.len()].clone();
        let made = auth
            .svc
            .command(&auth.ws.owner, None, move |w| {
                let mut out = Vec::new();
                for i in 0..100 {
                    let id = task::create(
                        w,
                        &p,
                        &NewTask {
                            title: format!("Task {chunk}-{i} with a title of a usual length"),
                            rest: support::obj(json!({"description": "x".repeat(200), "planned_start": "2027-01-04", "planned_end": "2027-01-08"})),
                        },
                    )?;
                    task::update(w, &id, &support::obj(json!({"progress": i % 100, "priority": "high"})))?;
                    task::update(w, &id, &support::obj(json!({"title": format!("Task {chunk}-{i}, renamed")})))?;
                    out.push(id);
                }
                Ok(out)
            })
            .unwrap();
        ids.extend(made);
    }
    let seed = ms(t0);
    let dev = support::device(&auth, &ravi, "Spike");
    let replica = dev.copy.paths.replica();
    let events = auth.count("SELECT count(*) FROM activity_event");
    dev.offline(true);

    // The first offline command: backup copy + the command itself.
    let t = Instant::now();
    dev.submit("update_task", json!({"id": ids[0], "patch": {"title": "First offline edit"}}));
    let first = ms(t);
    // A later offline command: the working copy is open already.
    let mut later = Vec::new();
    for id in &ids[1..pending] {
        let t = Instant::now();
        dev.submit("update_task", json!({"id": id, "patch": {"progress": 7}}));
        later.push(ms(t));
    }
    let created = clock::new_id();
    dev.submit("create_task", json!({"id": created, "project_id": projects[0], "title": "Made offline"}));
    later.sort_by(|a, b| a.total_cmp(b));
    let median = later.get(later.len() / 2).copied().unwrap_or(0.0);

    // A pull that changed something while commands are pending: rebuild.
    auth.edit(&auth.owner, &ids[tasks - 1], json!({"title": "Changed on the server"}));
    let t = Instant::now();
    let changed = dev.pull.build().unwrap();
    let pull = ms(t);
    let t = Instant::now();
    dev.copy.after_pull(changed).unwrap();
    let rebuild = ms(t);
    assert_eq!(dev.task(&ids[0])["title"], "First offline edit");

    println!(
        "SPIKE tasks={tasks} events={events} replica={:.1}MB working={:.1}MB pending={} seed={:.0}ms \
         first_offline_command={:.1}ms later_command_median={:.1}ms stand_in_pull={:.1}ms rebuild_after_pull={:.1}ms",
        size_mb(&replica),
        size_mb(&dev.working_path()),
        pending + 1,
        seed,
        first,
        median,
        pull,
        rebuild
    );
}

#[test]
#[ignore]
fn working_copy_cost_3000_tasks() {
    run(3_000, 20);
}

#[test]
#[ignore]
fn working_copy_cost_10000_tasks() {
    run(10_000, 100);
}
