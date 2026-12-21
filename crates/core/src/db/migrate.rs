//! The migration runner (spike 2 chose our own over a library; see
//! docs/spikes/2-migrations.md) and the schema checks every start runs.
//!
//! Each step runs in its own `BEGIN IMMEDIATE` transaction and sets
//! `user_version` inside it, so a failed step leaves the file at the step
//! before. Only the main program calls [`apply`]; it holds the data-folder
//! lock and has written a snapshot first (see `ops::upgrade`).

use rusqlite::{Connection, TransactionBehavior};

use crate::error::{Error, Result};

pub struct Step {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Every schema step, in order. A step is never edited after a build that
/// ran it is out; a change is a new step. Never rebuild `activity_event`:
/// steps may only ADD COLUMN (nullable) and CREATE INDEX on it.
pub const STEPS: &[Step] = &[
    Step { version: 1, name: "core", sql: include_str!("../../migrations/0001_core.sql") },
    Step { version: 2, name: "labels", sql: include_str!("../../migrations/0002_labels.sql") },
    Step { version: 3, name: "shared", sql: include_str!("../../migrations/0003_shared.sql") },
    // Steps 4 to 9 are reserved, one per slice (docs/dev/SLICES.md). Each
    // slice fills only its own file; an empty step still advances user_version.
    Step { version: 4, name: "server", sql: include_str!("../../migrations/0004_server.sql") },
    Step { version: 5, name: "moves", sql: include_str!("../../migrations/0005_moves.sql") },
    Step { version: 6, name: "team", sql: include_str!("../../migrations/0006_team.sql") },
    Step { version: 7, name: "schedule", sql: include_str!("../../migrations/0007_schedule.sql") },
    Step { version: 8, name: "calendar", sql: include_str!("../../migrations/0008_calendar.sql") },
    Step { version: 9, name: "ai", sql: include_str!("../../migrations/0009_ai.sql") },
    Step { version: 10, name: "lan", sql: include_str!("../../migrations/0010_lan.sql") },
    Step { version: 11, name: "sync", sql: include_str!("../../migrations/0011_sync.sql") },
    Step { version: 12, name: "oauth", sql: include_str!("../../migrations/0012_oauth.sql") },
    Step { version: 13, name: "merge_import", sql: include_str!("../../migrations/0013_merge_import.sql") },
    Step { version: 14, name: "sync_s2", sql: include_str!("../../migrations/0014_sync_s2.sql") },
    Step { version: 15, name: "release_ops", sql: include_str!("../../migrations/0015_release_ops.sql") },
    Step { version: 16, name: "google_drive", sql: include_str!("../../migrations/0016_google_drive.sql") },
    Step { version: 17, name: "roles", sql: include_str!("../../migrations/0017_roles.sql") },
    Step { version: 18, name: "calendar_two_way", sql: include_str!("../../migrations/0018_calendar_two_way.sql") },
    Step { version: 19, name: "visibility", sql: include_str!("../../migrations/0019_visibility.sql") },
];

pub const LATEST: i64 = STEPS.len() as i64;

/// What the file needs, compared with this program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// A file with no schema yet.
    Empty,
    UpToDate,
    Upgrade {
        from: i64,
        to: i64,
    },
    /// Written by a newer Teambrew; this program must not touch it.
    Newer {
        file: i64,
        program: i64,
    },
}

pub fn user_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

pub fn plan(conn: &Connection) -> Result<Plan> {
    let v = user_version(conn)?;
    Ok(match v {
        0 => Plan::Empty,
        v if v == LATEST => Plan::UpToDate,
        v if v < LATEST => Plan::Upgrade { from: v, to: LATEST },
        v => Plan::Newer { file: v, program: LATEST },
    })
}

/// Applies the steps after the file's version, up to `to`.
pub fn apply(conn: &mut Connection, to: i64) -> Result<()> {
    if to > LATEST {
        return Err(Error::Refused(format!("this build knows schema steps up to {LATEST}")));
    }
    for step in STEPS.iter().filter(|s| s.version <= to) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Read inside the write lock, so two migrators can never both apply a step.
        let current: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if current > LATEST {
            return Err(newer(current));
        }
        if current >= step.version {
            continue;
        }
        if current != step.version - 1 {
            return Err(Error::Refused(format!(
                "schema step {} needs version {}, the file is at {current}",
                step.version,
                step.version - 1
            )));
        }
        tx.execute_batch(step.sql)
            .map_err(|e| Error::Refused(format!("schema step {} ({}) failed: {e}", step.version, step.name)))?;
        tx.pragma_update(None, "user_version", step.version)?;
        tx.commit()?;
    }
    Ok(())
}

pub fn newer(file: i64) -> Error {
    Error::Refused(format!(
        "This workspace was saved by a newer Teambrew (schema {file}); this build knows schema {LATEST}."
    ))
}

/// One row of `sqlite_master`, the unit of the schema check.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SchemaObject {
    pub kind: String,
    pub name: String,
    pub table: String,
    pub sql: Option<String>,
}

/// The schema a file at `version` must have exactly: the steps replayed into
/// an empty in-memory database.
pub fn expected_schema(version: i64) -> Result<Vec<SchemaObject>> {
    if !(1..=LATEST).contains(&version) {
        return Err(Error::Refused(format!("no schema {version} in this build")));
    }
    let mut mem = Connection::open_in_memory()?;
    apply(&mut mem, version)?;
    actual_schema(&mem)
}

pub fn actual_schema(conn: &Connection) -> Result<Vec<SchemaObject>> {
    let mut stmt = conn.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_schema
         WHERE name NOT LIKE 'sqlite_stat%' ORDER BY type, name",
    )?;
    let rows = stmt
        .query_map([], |r| Ok(SchemaObject { kind: r.get(0)?, name: r.get(1)?, table: r.get(2)?, sql: r.get(3)? }))?;
    let mut out = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    out.sort();
    Ok(out)
}

/// Compares the file's whole schema with what its `user_version` should be.
/// Unknown tables, views or triggers, and changed ones, are refused.
pub fn check_schema(conn: &Connection) -> Result<()> {
    let version = user_version(conn)?;
    if version > LATEST {
        return Err(newer(version));
    }
    let want = expected_schema(version)?;
    let have = actual_schema(conn)?;
    if want == have {
        return Ok(());
    }
    let mut problems = Vec::new();
    for o in &have {
        match want.iter().find(|w| w.kind == o.kind && w.name == o.name) {
            None => problems.push(format!("unexpected {} {}", o.kind, o.name)),
            Some(w) if w != o => problems.push(format!("changed {} {}", o.kind, o.name)),
            _ => {}
        }
    }
    for w in &want {
        if !have.iter().any(|o| o.kind == w.kind && o.name == w.name) {
            problems.push(format!("missing {} {}", w.kind, w.name));
        }
    }
    Err(Error::Refused(format!("the database schema does not match schema {version}: {}", problems.join(", "))))
}

/// The log's append-only triggers exist and still block writes. Checked at
/// every start, and on every file opened from outside.
pub fn check_log_triggers(conn: &Connection) -> Result<()> {
    for name in ["activity_event_no_update", "activity_event_no_delete"] {
        let sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type = 'trigger' AND name = ?1 AND tbl_name = 'activity_event'",
                [name],
                |r| r.get(0),
            )
            .ok();
        match sql {
            Some(sql) if sql.contains("RAISE(ABORT") => {}
            _ => {
                return Err(Error::Refused(format!("the activity log's append-only trigger {name} is missing")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_numbered_in_order() {
        for (i, s) in STEPS.iter().enumerate() {
            assert_eq!(s.version, i as i64 + 1, "step {}", s.name);
        }
    }

    #[test]
    fn no_step_rebuilds_the_log() {
        for s in STEPS.iter().skip(1) {
            let sql = s.sql.to_ascii_lowercase();
            for bad in ["drop table activity_event", "alter table activity_event rename", "create table activity_event"]
            {
                assert!(!sql.contains(bad), "step {} must not {bad}", s.name);
            }
        }
    }

    #[test]
    fn applies_in_order_and_checks_out() {
        let mut c = Connection::open_in_memory().unwrap();
        assert_eq!(plan(&c).unwrap(), Plan::Empty);
        apply(&mut c, LATEST).unwrap();
        assert_eq!(plan(&c).unwrap(), Plan::UpToDate);
        check_schema(&c).unwrap();
        check_log_triggers(&c).unwrap();
        // Running again is a no-op.
        apply(&mut c, LATEST).unwrap();
        assert_eq!(user_version(&c).unwrap(), LATEST);
    }

    #[test]
    fn a_comment_only_step_still_advances_the_version() {
        let mut c = Connection::open_in_memory().unwrap();
        apply(&mut c, 3).unwrap();
        assert_eq!(user_version(&c).unwrap(), 3);
        let before = actual_schema(&c).unwrap();
        // Steps 4 to 9 may hold only a comment until their slice fills them.
        apply(&mut c, LATEST).unwrap();
        assert_eq!(user_version(&c).unwrap(), LATEST);
        if STEPS.iter().skip(3).all(|s| s.sql.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with("--")))
        {
            assert_eq!(actual_schema(&c).unwrap(), before);
        }
        check_schema(&c).unwrap();
    }

    #[test]
    fn newer_file_is_refused_and_left_alone() {
        let mut c = Connection::open_in_memory().unwrap();
        apply(&mut c, LATEST).unwrap();
        c.pragma_update(None, "user_version", LATEST + 1).unwrap();
        assert_eq!(plan(&c).unwrap(), Plan::Newer { file: LATEST + 1, program: LATEST });
        assert!(matches!(apply(&mut c, LATEST), Err(Error::Refused(_))));
        assert!(matches!(check_schema(&c), Err(Error::Refused(_))));
        assert_eq!(user_version(&c).unwrap(), LATEST + 1);
    }

    #[test]
    fn unknown_objects_fail_the_schema_check() {
        let mut c = Connection::open_in_memory().unwrap();
        apply(&mut c, LATEST).unwrap();
        c.execute_batch("CREATE VIEW sneaky AS SELECT 1").unwrap();
        let err = check_schema(&c).unwrap_err().to_string();
        assert!(err.contains("unexpected view sneaky"), "{err}");
    }

    #[test]
    fn a_dropped_trigger_is_caught() {
        let mut c = Connection::open_in_memory().unwrap();
        apply(&mut c, LATEST).unwrap();
        c.execute_batch("DROP TRIGGER activity_event_no_delete").unwrap();
        assert!(check_log_triggers(&c).is_err());
        assert!(check_schema(&c).is_err());
    }

    #[test]
    fn a_failing_step_rolls_back_whole() {
        // A step that fails half-way leaves neither its tables nor its version.
        let mut c = Connection::open_in_memory().unwrap();
        apply(&mut c, LATEST).unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let r = tx.execute_batch("CREATE TABLE half (x); SELECT no_such_function();");
        assert!(r.is_err());
        drop(tx); // rolls back
        assert!(c.query_row("SELECT 1 FROM sqlite_schema WHERE name = 'half'", [], |_| Ok(())).is_err());
    }
}
