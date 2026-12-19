//! Two real processes on one database (plan, M0 "Done looks like"):
//! - two processes writing interleaved get seq in commit order
//! - a writer killed mid-write leaves a database that checks out
//!
//! The child processes are this test binary run again with CREWLINE_CHILD
//! set, so they use the real service layer.

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use crewline_core::db::{self, migrate};
use crewline_core::ops::upgrade;
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, Via};
use serde_json::{Map, json};

fn child_env() -> Option<(String, String, String, usize, String)> {
    let mode = std::env::var("CREWLINE_CHILD").ok()?;
    Some((
        mode,
        std::env::var("CREWLINE_CHILD_DB").unwrap(),
        std::env::var("CREWLINE_CHILD_TAG").unwrap(),
        std::env::var("CREWLINE_CHILD_COUNT").unwrap().parse().unwrap(),
        std::env::var("CREWLINE_CHILD_OUT").unwrap_or_default(),
    ))
}

/// The child's body. A no-op when run as an ordinary test.
#[test]
fn child_writer() {
    let Some((mode, db_path, tag, count, out)) = child_env() else { return };
    let store = common::open_store(Path::new(&db_path));
    let svc = Service::new(Arc::new(store));
    let owner: String =
        svc.store().read(|c| Ok(c.query_row("SELECT id FROM user WHERE role = 'owner'", [], |r| r.get(0))?)).unwrap();
    let actor = Actor { user_id: Some(owner), via: Via::Cli, agent: None };
    let project_id: String =
        svc.store().read(|c| Ok(c.query_row("SELECT id FROM project WHERE key = 'WEB'", [], |r| r.get(0))?)).unwrap();
    // Start together: signal ready, then wait for the parent's go file.
    let ready = Path::new(&db_path).with_file_name(format!("ready-{tag}"));
    let _ = std::fs::write(&ready, "");
    let go = Path::new(&db_path).with_file_name("go");
    while !go.exists() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut lines = String::new();
    let mut i = 0usize;
    loop {
        if mode == "seq" && i >= count {
            break;
        }
        let mut t_in = 0u128;
        let outcome = svc
            .command_outcome(&actor, None, |w| {
                // Taken while this process holds SQLite's write lock.
                t_in = common::mono_ns();
                let id = task::create(w, &project_id, &NewTask { title: format!("{tag} {i}"), rest: Map::new() })?;
                task::update(
                    w,
                    &id,
                    json!({"progress": (i % 99) as i64 + 1, "description": "x".repeat(i % 50)}).as_object().unwrap(),
                )?;
                Ok(id)
            })
            .unwrap();
        for seq in &outcome.events {
            lines.push_str(&format!("{tag} {seq} {t_in}\n"));
        }
        i += 1;
        // A little work between commands, outside the lock, as real callers have.
        std::thread::sleep(Duration::from_micros(300));
    }
    std::fs::write(out, lines).unwrap();
}

fn spawn_child(mode: &str, db: &Path, tag: &str, count: usize, out: &Path) -> std::process::Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_writer", "--nocapture", "--test-threads=1"])
        .env("CREWLINE_CHILD", mode)
        .env("CREWLINE_CHILD_DB", db)
        .env("CREWLINE_CHILD_TAG", tag)
        .env("CREWLINE_CHILD_COUNT", count.to_string())
        .env("CREWLINE_CHILD_OUT", out)
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

fn with_project() -> common::Ws {
    let ws = common::workspace();
    ws.svc
        .command(&ws.owner, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    ws
}

#[test]
fn two_processes_writing_interleaved_get_seq_in_commit_order() {
    if child_env().is_some() {
        return;
    }
    let ws = with_project();
    let db = ws.path();
    let (oa, ob) = (ws.dir.path().join("a.txt"), ws.dir.path().join("b.txt"));
    let mut a = spawn_child("seq", &db, "A", 300, &oa);
    let mut b = spawn_child("seq", &db, "B", 300, &ob);
    let (ra, rb) = (ws.dir.path().join("ready-A"), ws.dir.path().join("ready-B"));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while (!ra.exists() || !rb.exists()) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::fs::write(ws.dir.path().join("go"), "").unwrap();
    assert!(a.wait().unwrap().success());
    assert!(b.wait().unwrap().success());

    // (tag, seq, time inside the write lock)
    let mut rows: Vec<(String, i64, u128)> = Vec::new();
    for f in [&oa, &ob] {
        for line in std::fs::read_to_string(f).unwrap().lines() {
            let p: Vec<&str> = line.split(' ').collect();
            rows.push((p[0].to_string(), p[1].parse().unwrap(), p[2].parse().unwrap()));
        }
    }
    assert_eq!(rows.len(), 2 * 300 * 2, "each command writes a created and an updated event");
    // Lock-holding periods never overlap, so ordering by the time taken
    // inside them is the commit order. seq must follow it exactly.
    rows.sort_by_key(|r| (r.2, r.1));
    for w in rows.windows(2) {
        assert!(w[0].1 < w[1].1, "seq {} committed before seq {}", w[1].1, w[0].1);
    }
    let switches = rows.windows(2).filter(|w| w[0].0 != w[1].0).count();
    assert!(switches >= 10, "the writers barely interleaved ({switches} switches)");

    // The log has no gaps and every event is accounted for.
    let c = db::connect(&db).unwrap();
    let (min, max, n): (i64, i64, i64) = c
        .query_row("SELECT min(seq), max(seq), count(*) FROM activity_event", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(max - min + 1, n);
    println!("{} events from two processes, {switches} switches between them, seq in commit order", rows.len());
}

#[test]
fn a_writer_killed_mid_write_leaves_a_sound_database() {
    if child_env().is_some() {
        return;
    }
    let ws = with_project();
    let db_path = ws.path();
    for round in 0..3 {
        let out = ws.dir.path().join(format!("kill-{round}.txt"));
        let mut child = spawn_child("forever", &db_path, &format!("K{round}"), 0, &out);
        std::fs::write(ws.dir.path().join("go"), "").unwrap();
        std::thread::sleep(Duration::from_millis(300 + round * 170));
        child.kill().unwrap(); // SIGKILL
        child.wait().unwrap();

        // Relaunch: the same checks every start runs.
        let c = db::connect(&db_path).unwrap();
        assert!(db::integrity_ok(&c, false).unwrap(), "integrity_check after kill {round}");
        migrate::check_schema(&c).unwrap();
        migrate::check_log_triggers(&c).unwrap();
        upgrade::check_open_file(&c, "desktop").unwrap();
        // Every task that exists has its created event; no event without its row.
        let (tasks, created, updated): (i64, i64, i64) = c
            .query_row(
                "SELECT (SELECT count(*) FROM task),
                        (SELECT count(*) FROM activity_event WHERE entity_type = 'task' AND action = 'created'),
                        (SELECT count(*) FROM activity_event WHERE entity_type = 'task' AND action = 'updated')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(tasks, created, "round {round}");
        // Each command wrote a create and an update together: never one alone.
        assert_eq!(updated, created, "round {round}");
        assert!(tasks > 0, "the child wrote nothing before it was killed");
        let _ = std::io::stdout().flush();
    }
}
