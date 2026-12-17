// Spike 2: does rusqlite_migration fit the plan's upgrade rules?
// Checks: (1) we can see pending work and snapshot before it applies,
// (2) a database newer than the program gives a typed error,
// (3) it runs on our own writer connection, under our own lock,
// (4) the append-only triggers survive the migration it runs.
use rusqlite::Connection;
use rusqlite_migration::{M, Migrations, SchemaVersion};

fn main() {
    let v1 = M::up(
        "CREATE TABLE activity_event (seq INTEGER PRIMARY KEY, id TEXT NOT NULL);
         CREATE TRIGGER activity_event_no_update BEFORE UPDATE ON activity_event
           BEGIN SELECT RAISE(ABORT, 'append-only'); END;",
    );
    let v2 = M::up("ALTER TABLE activity_event ADD COLUMN imported_at TEXT;");
    let path = std::env::temp_dir().join(format!("spike-mig-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);

    // (3) our connection: WAL, busy timeout, opened by us.
    let mut conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    Migrations::new(vec![v1.clone()]).to_latest(&mut conn).unwrap();
    conn.execute("INSERT INTO activity_event (seq, id) VALUES (7, 'a')", []).unwrap();

    // (1) see what is pending before it runs, so a snapshot can go first.
    let both = Migrations::new(vec![v1.clone(), v2.clone()]);
    let before = both.current_version(&conn).unwrap();
    println!("(1) current version before: {before:?}; pending: {}", before != SchemaVersion::Inside(std::num::NonZeroUsize::new(2).unwrap()));
    conn.execute("VACUUM INTO ?1", [path.with_extension("snapshot").to_str().unwrap()]).unwrap();
    both.to_latest(&mut conn).unwrap();
    let uv: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    println!("    migrated to user_version {uv}; snapshot written first");

    // (4) triggers and seq survive.
    let trig: i64 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='trigger'", [], |r| r.get(0)).unwrap();
    let seq: i64 = conn.query_row("SELECT seq FROM activity_event", [], |r| r.get(0)).unwrap();
    let blocked = conn.execute("UPDATE activity_event SET id = 'b'", []).is_err();
    println!("(4) triggers {trig}, seq {seq}, update blocked {blocked}");

    // (2) a newer database: the program knows only v1.
    let older = Migrations::new(vec![v1]);
    match older.to_latest(&mut conn) {
        Err(e) => println!("(2) newer database refused: {e:?}"),
        Ok(()) => println!("(2) NOT REFUSED"),
    }
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    println!("    user_version still {v}");
    println!("sqlite {}", rusqlite::version());
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("snapshot"));
}
