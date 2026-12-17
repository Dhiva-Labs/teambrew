// Spike 3: a static binary with the bundled SQLite opens a WAL database.
fn main() {
    let dir = std::env::temp_dir().join(format!("spike-static-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let c = rusqlite::Connection::open(dir.join("t.db")).unwrap();
    let mode: String = c.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0)).unwrap();
    c.execute_batch("CREATE TABLE t (seq INTEGER PRIMARY KEY, v TEXT); INSERT INTO t (v) VALUES ('x');").unwrap();
    let n: i64 = c.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
    println!("sqlite {} journal_mode={mode} rows={n} arch={}", rusqlite::version(), std::env::consts::ARCH);
    std::fs::remove_dir_all(&dir).unwrap();
}
