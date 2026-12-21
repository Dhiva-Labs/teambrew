//! The log's shape survives what SQLite does to tables (plan, section 5):
//! ADD COLUMN, CREATE INDEX and VACUUM keep the append-only triggers and
//! the seq values, even with gaps in seq.

use rusqlite::Connection;
use teambrew_core::db::{self, migrate};

fn seqs(c: &Connection) -> Vec<(i64, String)> {
    let mut s = c.prepare("SELECT seq, id FROM activity_event ORDER BY seq").unwrap();
    s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
}

fn triggers(c: &Connection) -> Vec<(String, String)> {
    let mut s = c
        .prepare(
            "SELECT name, sql FROM sqlite_schema WHERE type = 'trigger' AND tbl_name = 'activity_event' ORDER BY name",
        )
        .unwrap();
    s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
}

#[test]
fn add_column_index_and_vacuum_keep_triggers_and_seq() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewline.db");
    let mut c = db::connect(&path).unwrap();
    migrate::apply(&mut c, migrate::LATEST).unwrap();
    // Gaps on purpose: a contiguous 1..N would pass even if VACUUM renumbered.
    for seq in [1i64, 2, 10, 500, 501, 9_000_000_000] {
        c.execute(
            "INSERT INTO activity_event (seq, id, workspace_id, at, via, entity_type, entity_id, action, changes)
             VALUES (?1, ?2, 'w', '2026-12-17T10:00:00.000Z', 'app', 'task', 't', 'created', '[]')",
            rusqlite::params![seq, format!("event-{seq}")],
        )
        .unwrap();
    }
    // A control table with an implicit rowid and the same gaps.
    c.execute_batch("CREATE TABLE control (v TEXT)").unwrap();
    for i in 1..=20 {
        c.execute("INSERT INTO control (rowid, v) VALUES (?1, ?2)", rusqlite::params![i * 7, format!("r{i}")]).unwrap();
    }
    let before = seqs(&c);
    let trig_before = triggers(&c);
    // The two append-only triggers, plus any that only read NEW (schema step
    // 11's row_seq stamp).
    let names: Vec<&str> = trig_before.iter().map(|t| t.0.as_str()).collect();
    assert!(names.contains(&"activity_event_no_update") && names.contains(&"activity_event_no_delete"), "{names:?}");

    c.execute_batch(
        "ALTER TABLE activity_event ADD COLUMN shape_probe TEXT;
         CREATE INDEX activity_event_shape_probe ON activity_event(shape_probe);",
    )
    .unwrap();
    c.execute_batch("VACUUM").unwrap();
    drop(c);

    let c = db::connect(&path).unwrap();
    assert_eq!(seqs(&c), before, "seq values changed");
    assert_eq!(triggers(&c), trig_before, "triggers changed");
    migrate::check_log_triggers(&c).unwrap();
    assert!(c.execute("UPDATE activity_event SET action = 'x' WHERE seq = 10", []).is_err());
    assert!(c.execute("DELETE FROM activity_event WHERE seq = 500", []).is_err());
    // New events still go after the highest seq.
    c.execute(
        "INSERT INTO activity_event (id, workspace_id, at, via, entity_type, entity_id, action, changes)
         VALUES ('next', 'w', '2026-12-17T10:00:01.000Z', 'app', 'task', 't', 'updated', '[]')",
        [],
    )
    .unwrap();
    assert_eq!(c.last_insert_rowid(), 9_000_000_001);

    let control: Vec<i64> = c
        .prepare("SELECT rowid FROM control ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let version: String = c.query_row("SELECT sqlite_version()", [], |r| r.get(0)).unwrap();
    println!(
        "sqlite {version}: activity_event seq kept {:?}; implicit-rowid control after VACUUM starts {:?}",
        before.iter().map(|b| b.0).collect::<Vec<_>>(),
        &control[..4]
    );
}

#[test]
fn the_log_refuses_update_and_delete() {
    let mut c = Connection::open_in_memory().unwrap();
    migrate::apply(&mut c, migrate::LATEST).unwrap();
    c.execute(
        "INSERT INTO activity_event (id, workspace_id, at, via, entity_type, entity_id, action, changes)
         VALUES ('a', 'w', '2026-12-17T10:00:00.000Z', 'app', 'task', 't', 'created', '[]')",
        [],
    )
    .unwrap();
    let e = c.execute("UPDATE activity_event SET changes = '[1]'", []).unwrap_err().to_string();
    assert!(e.contains("append-only"), "{e}");
    let e = c.execute("DELETE FROM activity_event", []).unwrap_err().to_string();
    assert!(e.contains("append-only"), "{e}");
}
