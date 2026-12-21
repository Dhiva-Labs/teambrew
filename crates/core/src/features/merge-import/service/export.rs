//! Export: writes chosen projects of a workspace into a project bundle
//! (`bundle.rs` describes the file). It reads the workspace and writes only
//! the new bundle file; the workspace itself is never changed.
//!
//! What goes in:
//! - the chosen projects, all their tasks and subtasks (deleted ones too),
//!   labels, dependencies between two exported tasks, comments and baselines
//! - every person those rows or events name, with public fields only, each
//!   written as a member without sign-in
//! - the workspace's holidays that fall within the projects' dates
//! - every event of those projects about those rows, in commit order, each
//!   under its original id (`origin_event_id` when the event was itself
//!   imported)
//!
//! What never goes in: credentials, sessions, tokens, invites, reset links,
//! Google links, memberships, and any event outside `bundle::HISTORY_TYPES`.

use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::bundle::{
    self, BUNDLE_DB, BUNDLE_MODE, BundleEvent, FORMAT, HISTORY_TYPES, KIND, MANIFEST, MAX_PROJECTS, Manifest,
    ManifestProject, PERSON_FIELDS, Row, SourceInfo, select_rows,
};
use crate::clock;
use crate::db::{self, migrate};
use crate::error::{Error, Result, invalid};
use crate::ops::upgrade::VERSION;
use crate::service::{SERVER_ADMIN, fields};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExportRequest {
    /// Project ids or keys.
    pub projects: Vec<String>,
    /// The person exporting (named in the manifest).
    #[serde(default)]
    pub exported_by: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ExportReport {
    pub path: PathBuf,
    pub manifest: Manifest,
    pub bytes: u64,
}

fn json_ids<'a>(ids: impl IntoIterator<Item = &'a String>) -> String {
    Value::Array(ids.into_iter().map(|s| Value::String(s.clone())).collect()).to_string()
}

/// Every person id a value names.
fn collect_people(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::String(s) => {
            out.insert(s.clone());
        }
        Value::Array(a) => a.iter().for_each(|x| collect_people(x, out)),
        _ => {}
    }
}

/// Writes the bundle to `out`. `src` is a connection to the workspace (the
/// read pool's is fine); the export reads one consistent snapshot. `out` may
/// replace an earlier file, never a database (this workspace's or any
/// other), and is left alone when the export fails.
pub fn export_projects(src: &Connection, req: &ExportRequest, out: &Path) -> Result<ExportReport> {
    export_within(src, req, out, bundle::MAX_BUNDLE_BYTES)
}

/// Refuses an `out` that is not a plain file, or that holds a database.
fn check_out(src: &Connection, out: &Path) -> Result<()> {
    let refuse = || Error::Refused(format!("{} holds a database or folder; choose another file.", out.display()));
    let Ok(meta) = fs::symlink_metadata(out) else {
        return Ok(());
    };
    if !meta.is_file() {
        return Err(refuse());
    }
    // This workspace's own files, under any name that reaches them.
    if let (Some(db), Ok(target)) = (src.path(), fs::canonicalize(out))
        && let Ok(db) = fs::canonicalize(db)
    {
        let name = db.as_os_str().to_owned();
        let own = ["", "-wal", "-shm", "-journal"].iter().any(|suffix| {
            let mut n = name.clone();
            n.push(suffix);
            target == Path::new(&n)
        });
        if own {
            return Err(refuse());
        }
    }
    // Any SQLite file (another data folder's crewline.db, a backup).
    let mut head = [0u8; 16];
    let n = std::io::Read::read(&mut File::open(out)?, &mut head)?;
    if n == 16 && &head == b"SQLite format 3\0" {
        return Err(refuse());
    }
    Ok(())
}

/// [`export_projects`], with a size limit other than
/// [`bundle::MAX_BUNDLE_BYTES`] (for tests).
#[doc(hidden)]
pub fn export_within(src: &Connection, req: &ExportRequest, out: &Path, max_bytes: u64) -> Result<ExportReport> {
    check_out(src, out)?;
    let tx = src.unchecked_transaction()?;
    let c: &Connection = &tx;
    let (mode, instance_id): (String, String) = c
        .query_row("SELECT mode, instance_id FROM instance LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(Error::NotFound("workspace"))?;
    if mode != "desktop" && mode != "server" {
        // Copies are never a source (plan, section 10).
        return Err(Error::Refused(format!("Projects cannot be exported from a {mode} file.")));
    }
    let ws_row: Option<(String, String, String, String)> = c
        .query_row("SELECT id, name, timezone, working_days FROM workspace LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()?;
    let (ws_id, ws_name, ws_tz, ws_days) = ws_row.ok_or(Error::NotFound("workspace"))?;

    // The chosen projects, by id or key, live only.
    let mut chosen: Vec<String> = Vec::new();
    for p in &req.projects {
        let found: Option<(String, Option<String>)> = c
            .query_row("SELECT id, deleted_at FROM project WHERE id = ?1 OR key = ?1", [p], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        match found {
            None => return Err(Error::NotFound("project")),
            Some((_, Some(_))) => return Err(Error::Refused("Restore the project before exporting it.".into())),
            Some((id, None)) if !chosen.contains(&id) => chosen.push(id),
            Some(_) => {}
        }
    }
    if chosen.is_empty() {
        return Err(invalid("Choose at least one project to export"));
    }
    if chosen.len() > MAX_PROJECTS {
        return Err(invalid(format!("Export at most {MAX_PROJECTS} projects at a time")));
    }
    let pids = json_ids(&chosen);
    let in_projects = "WHERE project_id IN (SELECT value FROM json_each(?1)) ORDER BY created_at, id";
    let projects = select_rows(
        c,
        "project",
        fields::PROJECT,
        "WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY sort_key, id",
        [&pids],
    )?;
    let labels = select_rows(c, "label", fields::LABEL, in_projects, [&pids])?;
    let tasks = select_rows(c, "task", fields::TASK, in_projects, [&pids])?;
    let task_ids: HashSet<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
    let dependencies: Vec<Row> = select_rows(c, "dependency", fields::DEPENDENCY, in_projects, [&pids])?
        .into_iter()
        .filter(|d| {
            d.text("predecessor_id").is_some_and(|p| task_ids.contains(p))
                && d.text("successor_id").is_some_and(|s| task_ids.contains(s))
        })
        .collect();
    let comments: Vec<Row> = select_rows(c, "comment", fields::COMMENT, in_projects, [&pids])?
        .into_iter()
        .filter(|cm| cm.text("task_id").is_some_and(|t| task_ids.contains(t)))
        .collect();
    let baselines = select_rows(c, "baseline", fields::BASELINE, in_projects, [&pids])?;

    // Holidays within the projects' dates.
    let mut dates: Vec<&str> = tasks
        .iter()
        .flat_map(|t| {
            ["planned_start", "planned_end", "deadline", "actual_start", "completed_at"]
                .into_iter()
                .filter_map(|k| t.text(k))
        })
        .collect();
    dates.sort();
    let holidays = match (dates.first(), dates.last()) {
        (Some(lo), Some(hi)) => select_rows(
            c,
            "holiday",
            fields::HOLIDAY,
            "WHERE deleted_at IS NULL AND date BETWEEN ?1 AND ?2 ORDER BY date, id",
            [lo, hi],
        )?,
        _ => Vec::new(),
    };

    // The projects' history, about the rows that travel.
    let mut keep: HashSet<(&str, &str)> = HashSet::new();
    for (t, rows) in [
        ("project", &projects),
        ("label", &labels),
        ("task", &tasks),
        ("dependency", &dependencies),
        ("comment", &comments),
        ("baseline", &baselines),
    ] {
        for r in rows.iter() {
            keep.insert((t, r.id.as_str()));
        }
    }
    let types = json_ids(&HISTORY_TYPES.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let mut events = Vec::new();
    {
        let mut stmt = c.prepare(
            "SELECT coalesce(origin_event_id, id), at, project_id, actor_id, via, agent, entity_type, entity_id, action,
                    changes, batch_id
             FROM activity_event
             WHERE project_id IN (SELECT value FROM json_each(?1))
               AND entity_type IN (SELECT value FROM json_each(?2))
             ORDER BY seq",
        )?;
        let mut q = stmt.query(params![pids, types])?;
        while let Some(r) = q.next()? {
            let et: String = r.get(6)?;
            let eid: String = r.get(7)?;
            if !keep.contains(&(et.as_str(), eid.as_str())) {
                continue;
            }
            let changes: String = r.get(9)?;
            let parsed: Vec<crate::service::Change> = serde_json::from_str(&changes)?;
            if parsed.iter().any(|ch| fields::ACCESS_FIELDS.contains(&ch.field.as_str())) {
                continue;
            }
            events.push(BundleEvent {
                origin_id: r.get(0)?,
                at: r.get(1)?,
                project_id: r.get(2)?,
                actor_id: r.get(3)?,
                via: r.get(4)?,
                agent: r.get(5)?,
                entity_type: et,
                entity_id: eid,
                action: r.get(8)?,
                changes: parsed,
                batch_id: r.get(10)?,
            });
        }
    }

    // Everyone the rows and events name.
    let mut people_ids = BTreeSet::new();
    for p in &projects {
        collect_people(&p.fields["lead_id"], &mut people_ids);
    }
    for t in &tasks {
        collect_people(&t.fields["assignee_id"], &mut people_ids);
        collect_people(&t.fields["watchers"], &mut people_ids);
        collect_people(&t.fields["reviewer_id"], &mut people_ids);
    }
    for cm in &comments {
        collect_people(&cm.fields["author_id"], &mut people_ids);
        collect_people(&cm.fields["mentions"], &mut people_ids);
    }
    for e in &events {
        if let Some(a) = &e.actor_id {
            people_ids.insert(a.clone());
        }
        for ch in &e.changes {
            if PERSON_FIELDS.contains(&(e.entity_type.as_str(), ch.field.as_str())) {
                collect_people(&ch.old, &mut people_ids);
                collect_people(&ch.new, &mut people_ids);
            }
        }
    }
    people_ids.remove(SERVER_ADMIN);
    let people = select_rows(
        c,
        "user",
        fields::USER,
        "WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY created_at, id",
        [json_ids(&people_ids)],
    )?;
    let exported_by = match &req.exported_by {
        Some(id) => c.query_row("SELECT name FROM user WHERE id = ?1", [id], |r| r.get(0)).optional()?,
        None => None,
    };
    let schema = migrate::user_version(c)?;
    let manifest = Manifest {
        format: FORMAT,
        kind: KIND.into(),
        created_at: clock::now(),
        crewline_version: VERSION.into(),
        schema,
        source: SourceInfo { instance_id: instance_id.clone(), mode: mode.clone(), workspace_name: ws_name.clone() },
        exported_by,
        projects: projects
            .iter()
            .map(|p| ManifestProject {
                id: p.id.clone(),
                key: p.text("key").unwrap_or_default().into(),
                name: p.text("name").unwrap_or_default().into(),
                tasks: tasks.iter().filter(|t| t.text("project_id") == Some(p.id.as_str())).count(),
            })
            .collect(),
        events: events.len(),
    };
    drop(tx);

    // Write the bundle's database in a scratch folder beside `out`.
    let folder = out.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let scratch = folder.join(format!(".teambrew-export-{}-{}", clock::stamp(), &clock::new_id()[24..]));
    fs::create_dir_all(&scratch)?;
    let result = (|| -> Result<ExportReport> {
        let dbfile = scratch.join(BUNDLE_DB);
        {
            let mut b = Connection::open(&dbfile)?;
            crate::config::tighten_file(&dbfile)?;
            migrate::apply(&mut b, schema)?;
            let t = b.transaction()?;
            // Rows go in by creation time, so a task may come before the
            // newer task it was later moved under: check references at commit.
            t.pragma_update(None, "defer_foreign_keys", "ON")?;
            t.execute(
                "INSERT INTO instance (mode, instance_id, created_at, created_by_version) VALUES (?1, ?2, ?3, ?4)",
                params![BUNDLE_MODE, instance_id, manifest.created_at, VERSION],
            )?;
            let ws = json!({"name": ws_name, "timezone": ws_tz, "working_days": ws_days});
            fields::insert(
                &t,
                "workspace",
                fields::WORKSPACE,
                ws.as_object().expect("object"),
                &[
                    ("id", ws_id.clone().into()),
                    ("created_at", manifest.created_at.clone().into()),
                    ("updated_at", manifest.created_at.clone().into()),
                ],
            )?;
            let book = |r: &Row| {
                vec![
                    ("id", r.id.clone().into()),
                    ("workspace_id", ws_id.clone().into()),
                    ("created_at", r.created_at.clone().into()),
                    ("updated_at", manifest.created_at.clone().into()),
                ]
            };
            // People travel as members without sign-in, whatever they are here.
            let user_cols = fields::logged_columns("user");
            for p in &people {
                let mut row = p.fields.clone();
                row.insert("role".into(), json!("member"));
                row.insert("can_sign_in".into(), json!(false));
                row.insert("disabled".into(), json!(false));
                fields::insert(&t, "user", &user_cols, &row, &book(p))?;
            }
            for p in &projects {
                let mut bk = book(p);
                bk.push(("next_task_number", p.next_task_number.unwrap_or(1).into()));
                fields::insert(&t, "project", fields::PROJECT, &p.fields, &bk)?;
            }
            for (table, cols, rows) in [
                ("label", fields::LABEL, &labels),
                ("task", fields::TASK, &tasks),
                ("dependency", fields::DEPENDENCY, &dependencies),
                ("comment", fields::COMMENT, &comments),
                ("baseline", fields::BASELINE, &baselines),
                ("holiday", fields::HOLIDAY, &holidays),
            ] {
                for r in rows.iter() {
                    fields::insert(&t, table, cols, &r.fields, &book(r))?;
                }
            }
            for e in &events {
                t.execute(
                    "INSERT INTO activity_event
                       (id, workspace_id, project_id, at, actor_id, via, agent, entity_type, entity_id, action, changes, batch_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        e.origin_id,
                        ws_id,
                        e.project_id,
                        e.at,
                        e.actor_id,
                        e.via,
                        e.agent,
                        e.entity_type,
                        e.entity_id,
                        e.action,
                        serde_json::to_string(&e.changes)?,
                        e.batch_id
                    ],
                )?;
            }
            t.commit()?;
            if !db::integrity_ok(&b, false)? {
                return Err(Error::Refused("the bundle failed its integrity check".into()));
            }
        }
        let tmp = scratch.join("bundle.tar");
        {
            let f = File::create(&tmp)?;
            crate::config::tighten_file(&tmp)?;
            let mut tar = tar::Builder::new(f);
            let body = serde_json::to_vec_pretty(&manifest)?;
            let now = chrono::Utc::now().timestamp().max(0) as u64;
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o600);
            h.set_mtime(now);
            h.set_cksum();
            tar.append_data(&mut h, MANIFEST, body.as_slice())?;
            let mut dbf = File::open(&dbfile)?;
            let mut h = tar::Header::new_gnu();
            h.set_size(dbf.metadata()?.len());
            h.set_mode(0o600);
            h.set_mtime(now);
            h.set_cksum();
            tar.append_data(&mut h, BUNDLE_DB, &mut dbf)?;
            tar.into_inner()?.sync_all()?;
        }
        // Checked before the rename, so a file already at `out` stays as it
        // was when the bundle is refused.
        let bytes = fs::metadata(&tmp)?.len();
        if bytes > max_bytes {
            return Err(Error::Refused("These projects are too large for one bundle; export fewer at a time.".into()));
        }
        check_out(src, out)?;
        fs::rename(&tmp, out)?;
        crate::ops::fsync_dir(folder);
        Ok(ExportReport { path: out.to_path_buf(), manifest: manifest.clone(), bytes })
    })();
    let _ = fs::remove_dir_all(&scratch);
    result
}
