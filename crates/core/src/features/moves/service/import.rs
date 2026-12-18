//! The import itself (plan, 2.4 steps 4 to 6, 9.3): a row copy from a
//! checked desktop file into an empty server-mode workspace, in one write
//! transaction. Every content row keeps its id, so history still points at
//! it, and every event keeps its id, time, author, via and batch, with
//! `imported_at` and `import_batch_id` set at insert (the log is
//! append-only, so they can never be set later). The server keeps its own
//! instance id: a whole-workspace import is a new instance (D17).

use std::collections::BTreeSet;

use rusqlite::types::Value as Sql;
use rusqlite::{Connection, params_from_iter};
use serde_json::json;

use crate::db;
use crate::error::{Error, Result};
use crate::features::moves::ImportReport;
use crate::features::moves::bundle::Checked;
use crate::service::fields::CONTENT_TABLES;
use crate::service::{ACTIONS, Actor, Change, ENTITY_TYPES, Service, W};

const VIA: &[&str] = &["web", "app", "api", "mcp", "cli", "system"];
const ROLES: &[&str] = &["owner", "admin", "member", "guest"];

fn columns(c: &Connection, schema: &str, table: &str) -> Result<Vec<String>> {
    let mut stmt = c.prepare(&format!("SELECT name FROM pragma_table_info('{table}', '{schema}')"))?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The columns both files have, in the target's order.
fn shared_columns(w: &W<'_>, src: &Connection, table: &str) -> Result<Vec<String>> {
    let theirs: BTreeSet<String> = columns(src, "main", table)?.into_iter().collect();
    Ok(columns(w.tx, "main", table)?.into_iter().filter(|c| theirs.contains(c)).collect())
}

/// Copies one table's rows. Returns how many.
fn copy_table(w: &W<'_>, src: &Connection, table: &str, extra: &[(&str, Sql)], order: &str) -> Result<usize> {
    let mut cols = shared_columns(w, src, table)?;
    cols.retain(|c| !extra.iter().any(|(n, _)| n == c) && c != "seq");
    if cols.is_empty() {
        return Ok(0);
    }
    let list: Vec<String> = cols.iter().map(|c| format!("\"{c}\"")).collect();
    let mut all = list.clone();
    all.extend(extra.iter().map(|(n, _)| format!("\"{n}\"")));
    let marks: Vec<String> = (1..=all.len()).map(|i| format!("?{i}")).collect();
    let insert = format!("INSERT INTO main.\"{table}\" ({}) VALUES ({})", all.join(", "), marks.join(", "));
    let mut ins = w.tx.prepare(&insert)?;
    let mut stmt = src.prepare(&format!("SELECT {} FROM \"{table}\" ORDER BY {order}", list.join(", ")))?;
    let mut rows = stmt.query([])?;
    let mut n = 0;
    while let Some(r) = rows.next()? {
        let mut values: Vec<Sql> = (0..cols.len()).map(|i| r.get::<_, Sql>(i)).collect::<rusqlite::Result<_>>()?;
        values.extend(extra.iter().map(|(_, v)| v.clone()));
        ins.execute(params_from_iter(values))?;
        n += 1;
    }
    Ok(n)
}

/// Rules a desktop file must keep, checked before anything is copied: one
/// workspace, exactly one owner, known roles, and a log whose events use
/// only the entity types, actions and channels this build knows.
pub(crate) fn check_source(src: &Connection) -> Result<(String, String, String)> {
    let refuse = |m: &str| Error::Refused(format!("This workspace file cannot be imported: {m}."));
    let ws: Vec<(String, String)> = {
        let mut s = src.prepare("SELECT id, name FROM workspace")?;
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let [(ws_id, ws_name)] = ws.as_slice() else {
        return Err(refuse(if ws.is_empty() { "it has no workspace" } else { "it has more than one workspace" }));
    };
    let owners: Vec<(String, String)> = {
        let mut s = src.prepare("SELECT id, name FROM user WHERE role = 'owner' AND deleted_at IS NULL")?;
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let [(owner_id, _)] = owners.as_slice() else {
        return Err(refuse(&format!("it has {} owners, not one", owners.len())));
    };
    let signing_in: i64 = src.query_row("SELECT count(*) FROM user WHERE can_sign_in <> 0", [], |r| r.get(0))?;
    if signing_in > 0 {
        return Err(refuse("a desktop workspace has no sign-in accounts, and this file has some"));
    }
    let mut s = src.prepare("SELECT DISTINCT role FROM user")?;
    for role in s.query_map([], |r| r.get::<_, String>(0))? {
        let role = role?;
        if !ROLES.contains(&role.as_str()) {
            return Err(refuse(&format!("a person has the unknown role {role}")));
        }
    }
    for table in CONTENT_TABLES {
        let other: i64 = src
            .query_row(&format!("SELECT count(*) FROM \"{table}\" WHERE workspace_id IS NOT ?1"), [ws_id], |r| r.get(0))
            .unwrap_or(0);
        if other > 0 {
            return Err(refuse(&format!("{table} rows belong to another workspace")));
        }
    }
    let mut s = src.prepare("SELECT DISTINCT entity_type, action, via FROM activity_event")?;
    for row in s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
        let (et, action, via) = row?;
        if !ENTITY_TYPES.contains(&et.as_str()) || !ACTIONS.contains(&action.as_str()) || !VIA.contains(&via.as_str()) {
            return Err(refuse(&format!("its log has an event this Crewline does not know ({et} {action} via {via})")));
        }
    }
    let bad_json: i64 =
        src.query_row("SELECT count(*) FROM activity_event WHERE json_valid(changes) = 0", [], |r| r.get(0))?;
    if bad_json > 0 {
        return Err(refuse("its log has events whose changes are not readable"));
    }
    Ok((ws_id.clone(), ws_name.clone(), owner_id.clone()))
}

/// The refusal both import routes give once the server holds a workspace.
pub const ALREADY_HAS_WORKSPACE: &str =
    "This server already has a workspace, so nothing was imported. Import into a fresh server.";

/// Does the target hold any content (a workspace, a person, a project...)?
/// Only content counts: a server may log its own settings or sign-in
/// bookkeeping before setup, and those never make it "already set up".
/// An owner always comes with a workspace and a user row, so this is also
/// "an owner exists" (plan, 9.3).
pub fn has_content(c: &Connection) -> Result<bool> {
    for table in CONTENT_TABLES {
        let found: bool = c.query_row(&format!("SELECT EXISTS (SELECT 1 FROM \"{table}\")"), [], |r| r.get(0))?;
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Imports the checked file into the service's empty workspace.
pub fn import(svc: &Service, actor: &Actor, checked: &Checked) -> Result<ImportReport> {
    let src = db::connect_untrusted(&checked.db)?;
    let (ws_id, ws_name, owner_id) = check_source(&src)?;
    let source_instance = checked.info.instance_id.clone();
    let source_moved = checked.lock.as_ref().is_some_and(|l| l.reason == crate::features::moves::LOCK_MOVED);
    svc.command(actor, None, move |w| {
        // Inside the write lock, so two imports can never both find it empty.
        if has_content(w.tx)? {
            return Err(Error::Refused(ALREADY_HAS_WORKSPACE.into()));
        }
        // Rows refer to each other (subtasks, leads, labels); check at commit.
        w.tx.execute_batch("PRAGMA defer_foreign_keys = ON")?;
        let mut counts = std::collections::BTreeMap::new();
        for table in CONTENT_TABLES {
            let n = copy_table(w, &src, table, &[], "created_at")?;
            counts.insert(*table, n);
        }
        let events = copy_table(
            w,
            &src,
            "activity_event",
            &[("imported_at", Sql::Text(w.at.clone())), ("import_batch_id", Sql::Text(w.batch_id.clone()))],
            "seq",
        )?;
        // The import's own record, on the server's instance.
        w.workspace_id = ws_id.clone();
        let server_instance: String =
            w.tx.query_row("SELECT instance_id FROM instance ORDER BY id LIMIT 1", [], |r| r.get(0))?;
        w.event(
            "instance",
            &server_instance,
            None,
            "imported",
            &[
                Change { field: "imported_from".into(), old: json!(null), new: json!(source_instance) },
                Change { field: "events".into(), old: json!(null), new: json!(events) },
            ],
        )?;
        let owner_name: Option<String> =
            w.tx.query_row("SELECT name FROM user WHERE id = ?1", [&owner_id], |r| r.get(0))?;
        let mut stmt = w.tx.prepare(
            "SELECT id FROM user WHERE can_sign_in = 0 AND deleted_at IS NULL AND role <> 'owner' ORDER BY created_at",
        )?;
        let people_without_sign_in: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ImportReport {
            people: counts.get("user").copied().unwrap_or(0),
            projects: counts.get("project").copied().unwrap_or(0),
            tasks: counts.get("task").copied().unwrap_or(0),
            events,
            workspace_name: ws_name,
            owner_id: Some(owner_id),
            owner_name,
            people_without_sign_in,
            import_batch_id: w.batch_id.clone(),
            source_instance_id: source_instance,
            source_moved,
        })
    })
}
