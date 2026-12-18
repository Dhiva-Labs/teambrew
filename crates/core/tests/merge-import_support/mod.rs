#![allow(dead_code)]
//! Helpers for the merge-import tests: rows the core service has no command
//! for yet (people with email, comments, dependencies, baselines, holidays),
//! written through `Service::command` with their events; the completeness
//! check for one command; and taking a bundle apart to tamper with it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crewline_core::clock;
use crewline_core::service::fields::{self, BOOKKEEPING, CONTENT_TABLES, Col};
use crewline_core::service::{Actor, Service, W};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::common::Ws;

/// A time in the month of history: day 1 is 45 days ago (UTC), so every
/// source event is in the past wherever the tests run.
pub fn at(day: u32, hour: u32) -> String {
    static START: OnceLock<chrono::NaiveDate> = OnceLock::new();
    let start = START.get_or_init(|| (chrono::Utc::now() - chrono::Duration::days(45)).date_naive());
    let t = start.and_hms_opt(hour, 0, 0).unwrap() + chrono::Duration::days(i64::from(day) - 1);
    t.and_utc().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Runs one command as `actor`, as if committed at `when`.
pub fn on<T>(
    svc: &Service,
    actor: &Actor,
    when: &str,
    f: impl FnOnce(&mut W<'_>) -> crewline_core::Result<T>,
) -> crewline_core::Result<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let when = when.to_string();
    svc.command(actor, None, move |w| {
        w.at = when;
        f(w)
    })
}

fn object(v: Value) -> Map<String, Value> {
    v.as_object().cloned().expect("object").into_iter().filter(|(_, v)| !v.is_null()).collect()
}

/// Inserts a content row and its event, the way the service does.
pub fn insert(
    w: &mut W<'_>,
    table: &str,
    cols: &[Col],
    id: Option<&str>,
    row: Value,
    project_id: Option<&str>,
    action: &str,
) -> crewline_core::Result<String> {
    let id = id.map(str::to_string).unwrap_or_else(clock::new_id);
    let row = object(row);
    fields::insert(
        w.tx,
        table,
        cols,
        &row,
        &[
            ("id", id.clone().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event(table, &id, project_id, action, &fields::created(cols, &row))?;
    Ok(id)
}

/// A person, with an email and sign-in when given, as the team and server
/// slices will add them.
pub fn add_person(ws: &Ws, name: &str, email: Option<&str>, can_sign_in: bool) -> String {
    ws.svc
        .command(&ws.owner, None, |w| {
            let id = clock::new_id();
            let user = object(json!({"name": name, "colour": "#CFE0D8", "email": email}));
            let access = object(json!({"role": "member", "can_sign_in": can_sign_in, "disabled": false}));
            let mut all = user.clone();
            all.extend(access.clone());
            fields::insert(
                w.tx,
                "user",
                &fields::logged_columns("user"),
                &all,
                &[
                    ("id", id.clone().into()),
                    ("workspace_id", w.workspace_id.clone().into()),
                    ("created_at", w.at.clone().into()),
                    ("updated_at", w.at.clone().into()),
                ],
            )?;
            w.event("user", &id, None, "created", &fields::created(fields::USER, &user))?;
            w.event("user_access", &id, None, "updated", &fields::created(fields::USER_ACCESS, &access))?;
            Ok(id)
        })
        .unwrap()
}

pub fn add_comment(
    w: &mut W<'_>,
    project: &str,
    task: &str,
    author: &str,
    body: &str,
    mentions: &[&str],
) -> crewline_core::Result<String> {
    insert(
        w,
        "comment",
        fields::COMMENT,
        None,
        json!({"project_id": project, "task_id": task, "author_id": author, "body": body, "mentions": mentions}),
        Some(project),
        "commented",
    )
}

pub fn add_dependency(w: &mut W<'_>, project: &str, pred: &str, succ: &str) -> crewline_core::Result<String> {
    insert(
        w,
        "dependency",
        fields::DEPENDENCY,
        None,
        json!({"project_id": project, "predecessor_id": pred, "successor_id": succ, "type": "fs", "lag_days": 0}),
        Some(project),
        "created",
    )
}

pub fn add_baseline(w: &mut W<'_>, project: &str, name: &str, tasks: Value) -> crewline_core::Result<String> {
    let taken = w.at.clone();
    insert(
        w,
        "baseline",
        fields::BASELINE,
        None,
        json!({"project_id": project, "name": name, "taken_at": taken, "tasks": tasks}),
        Some(project),
        "created",
    )
}

pub fn add_holiday(w: &mut W<'_>, date: &str, name: &str) -> crewline_core::Result<String> {
    insert(w, "holiday", fields::HOLIDAY, None, json!({"date": date, "name": name}), None, "created")
}

// The completeness check of log_rules.rs, for one command. Events copied
// from a bundle (origin_event_id set) describe the source's changes at their
// original times, not this command's, so they are left out.

type Snapshot = BTreeMap<(String, String), Map<String, Value>>;
type Diff = BTreeSet<(String, String, String, String, String)>;

pub fn snapshot(c: &Connection) -> Snapshot {
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let not_content = crewline_core::features::not_content_tables();
    let mut out = Snapshot::new();
    for t in &tables {
        if not_content.contains(&t.as_str()) {
            continue;
        }
        assert!(CONTENT_TABLES.contains(&t.as_str()), "table {t} is not classified");
        let cols = fields::logged_columns(t);
        let mut stmt = c.prepare(&format!("SELECT * FROM {t}")).unwrap();
        let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
        for n in &names {
            assert!(BOOKKEEPING.contains(&n.as_str()) || cols.iter().any(|c| c.name == n), "{t}.{n}");
        }
        let mut rows = stmt.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let id: String = r.get("id").unwrap();
            let mut m = Map::new();
            for col in &cols {
                let i = names.iter().position(|n| n == col.name).unwrap();
                m.insert(col.name.to_string(), fields::to_json(col.kind, r.get_ref(i).unwrap()));
            }
            out.insert((t.clone(), id), m);
        }
    }
    out
}

fn diff(before: &Snapshot, after: &Snapshot) -> Diff {
    let mut d = Diff::new();
    for (k, new) in after {
        let empty = Map::new();
        let old = before.get(k).unwrap_or(&empty);
        for (f, nv) in new {
            let ov = old.get(f).cloned().unwrap_or(Value::Null);
            if &ov != nv {
                d.insert((k.0.clone(), k.1.clone(), f.clone(), ov.to_string(), nv.to_string()));
            }
        }
    }
    for k in before.keys() {
        assert!(after.contains_key(k), "row {k:?} was hard-deleted");
    }
    d
}

fn described(c: &Connection, seqs: &[i64]) -> (Diff, BTreeSet<String>) {
    let mut d = Diff::new();
    let mut batches = BTreeSet::new();
    for seq in seqs {
        let (et, eid, changes, batch, origin): (String, String, String, String, Option<String>) = c
            .query_row(
                "SELECT entity_type, entity_id, changes, coalesce(batch_id, '') || ' ' || at, origin_event_id FROM activity_event WHERE seq = ?1",
                [seq],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        if origin.is_some() {
            continue;
        }
        batches.insert(batch);
        let table = if et == "user_access" { "user".to_string() } else { et };
        let changes: Vec<Value> = serde_json::from_str(&changes).unwrap();
        for ch in changes {
            d.insert((
                table.clone(),
                eid.clone(),
                ch["field"].as_str().unwrap().to_string(),
                ch["old"].to_string(),
                ch["new"].to_string(),
            ));
        }
    }
    (d, batches)
}

/// Runs one command and checks that its own events describe exactly what
/// it changed, in one batch.
pub fn checked<T>(
    svc: &Service,
    db: &Path,
    actor: &Actor,
    name: &str,
    f: impl FnOnce(&mut W<'_>) -> crewline_core::Result<T>,
) -> crewline_core::Result<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let conn = Connection::open(db).unwrap();
    let before = snapshot(&conn);
    let out = svc.command_outcome(actor, None, f)?;
    let after = snapshot(&conn);
    let d = diff(&before, &after);
    let (desc, batches) = described(&conn, &out.events);
    assert_eq!(desc, d, "{name}: events do not describe the change exactly");
    assert!(batches.len() <= 1, "{name}: one command, one batch");
    Ok(out.value)
}

// Taking a bundle apart and putting it back together.

/// Extracts a bundle's two files into `dir`: (manifest JSON, bundle.db path).
pub fn unpack(bundle: &Path, dir: &Path) -> (Value, PathBuf) {
    fs::create_dir_all(dir).unwrap();
    let mut tar = tar::Archive::new(File::open(bundle).unwrap());
    let mut manifest = Value::Null;
    let db = dir.join("bundle.db");
    for e in tar.entries().unwrap() {
        let mut e = e.unwrap();
        let name = e.path().unwrap().to_string_lossy().to_string();
        let mut bytes = Vec::new();
        e.read_to_end(&mut bytes).unwrap();
        match name.as_str() {
            "manifest.json" => manifest = serde_json::from_slice(&bytes).unwrap(),
            "bundle.db" => fs::write(&db, bytes).unwrap(),
            other => panic!("unexpected {other}"),
        }
    }
    (manifest, db)
}

/// One entry of a hand-made archive.
pub enum Entry<'a> {
    File(&'a str, Vec<u8>),
    /// A file whose name is written into the header as is, unchecked.
    RawName(&'a str, Vec<u8>),
    Symlink(&'a str, &'a str),
    Dir(&'a str),
}

/// Writes a tar archive of exactly these entries.
pub fn pack(out: &Path, entries: Vec<Entry<'_>>) {
    let mut b = tar::Builder::new(File::create(out).unwrap());
    for e in entries {
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o600);
        h.set_mtime(0);
        match e {
            Entry::File(name, bytes) => {
                h.set_size(bytes.len() as u64);
                h.set_cksum();
                b.append_data(&mut h, name, bytes.as_slice()).unwrap();
            }
            Entry::RawName(name, bytes) => {
                h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
                h.set_size(bytes.len() as u64);
                h.set_cksum();
                b.append(&h, bytes.as_slice()).unwrap();
            }
            Entry::Symlink(name, target) => {
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                b.append_link(&mut h, name, target).unwrap();
            }
            Entry::Dir(name) => {
                h.set_entry_type(tar::EntryType::Directory);
                h.set_size(0);
                h.set_cksum();
                b.append_data(&mut h, name, std::io::empty()).unwrap();
            }
        }
    }
    b.into_inner().unwrap();
}

/// A copy of `bundle` at `out`, with `sql` run on its database and
/// `edit` applied to its manifest.
pub fn tamper(bundle: &Path, out: &Path, sql: &str, edit: impl FnOnce(&mut Value)) {
    let dir = out.with_extension("parts");
    let (mut manifest, db) = unpack(bundle, &dir);
    if !sql.is_empty() {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(sql).unwrap();
    }
    edit(&mut manifest);
    pack(
        out,
        vec![
            Entry::File("manifest.json", serde_json::to_vec(&manifest).unwrap()),
            Entry::File("bundle.db", fs::read(&db).unwrap()),
        ],
    );
    let _ = fs::remove_dir_all(dir);
}
