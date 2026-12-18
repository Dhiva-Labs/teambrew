//! The full-text index behind `search_tasks` and `GET /api/ai/search`
//! (schema step 9): schema step 9 fills it from the tasks a workspace
//! already has, its triggers keep it in step with every write to `task`, and
//! search never returns a deleted task.

#[path = "ai_helpers.rs"]
mod helpers;

use crewline_core::db::migrate;
use crewline_core::features::ai::search::{self, Filter};
use crewline_core::service::{query, task};
use helpers::*;
use serde_json::json;

fn find(ws: &Ws, text: &str) -> Vec<String> {
    let f = Filter { text: Some(text.into()), include_done: true, ..Filter::default() };
    ws.svc.store().read(|c| search::search(c, &f, None, 0, 50)).unwrap().into_iter().map(|h| h.key).collect()
}

fn indexed(ws: &Ws, task_id: &str) -> i64 {
    ws.svc
        .store()
        .read(|c| Ok(c.query_row("SELECT count(*) FROM task_fts WHERE task_id = ?1", [task_id], |r| r.get(0))?))
        .unwrap()
}

#[test]
fn step_nine_indexes_the_tasks_a_workspace_already_has() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    task(&ws, &web, "Draft the homepage copy", json!({ "description": "Warm tone, short sentences" }));
    task(&ws, &web, "Choose fonts", json!({}));
    // Take the workspace back to schema 8, as a file from before this step,
    // then run step 9 the way an upgrade does.
    let path = ws.path();
    let mut conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TRIGGER task_fts_insert; DROP TRIGGER task_fts_update; DROP TRIGGER task_fts_delete;
         DROP TABLE task_fts; DROP TABLE pending_confirmation; DROP TABLE api_token;
         PRAGMA user_version = 8;",
    )
    .unwrap();
    migrate::apply(&mut conn, 9).unwrap();
    migrate::check_schema(&conn).unwrap();
    drop(conn);
    assert_eq!(find(&ws, "homepage"), vec!["WEB-1"]);
    assert_eq!(find(&ws, "warm"), vec!["WEB-1"]);
    assert_eq!(find(&ws, "fonts"), vec!["WEB-2"]);
}

#[test]
fn the_index_follows_every_write_and_skips_deleted_tasks() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let a = task(&ws, &web, "Book the photographer", json!({}));
    let b = task(&ws, &web, "Print the flyers", json!({ "description": "Two thousand, matte" }));
    assert_eq!(indexed(&ws, &a), 1);
    assert_eq!(find(&ws, "photographer"), vec!["WEB-1"]);

    // An edit to the description replaces the old words; other edits leave
    // the index alone.
    ws.svc
        .command(&ws.owner, None, |w| task::update(w, &b, &args(json!({ "description": "Five hundred, gloss" }))))
        .unwrap();
    assert!(find(&ws, "matte").is_empty());
    assert_eq!(find(&ws, "gloss"), vec!["WEB-2"]);
    ws.svc.command(&ws.owner, None, |w| task::update(w, &b, &args(json!({ "priority": "high" })))).unwrap();
    assert_eq!(indexed(&ws, &b), 1);

    // A soft delete keeps the row (so an undo finds it again), but search
    // never returns it.
    ws.svc.command(&ws.owner, None, |w| task::delete(w, &a)).unwrap();
    assert!(ws.svc.store().read(|c| query::task(c, "WEB-1")).is_ok_and(|t| t.deleted_at.is_some()));
    assert!(find(&ws, "photographer").is_empty());
    assert!(find(&ws, "WEB-1").is_empty(), "a typed key finds no deleted task");

    // A row removed outright (an import or a repair) leaves nothing behind.
    ws.svc.store().write(|tx| Ok(tx.execute("DELETE FROM task WHERE id = ?1", [&a])?)).unwrap();
    assert_eq!(indexed(&ws, &a), 0);
}
