//! Finding tasks: full-text search over titles and descriptions (FTS5,
//! `task_fts` in schema step 9) plus filters. Used by the `search_tasks`
//! tool, `my_work`, `move_tasks` and `GET /api/ai/search`. Reads only.

use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Result;

/// What to look for. Every field is optional; dates are YYYY-MM-DD.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Filter {
    /// Words to find in titles and descriptions (every word must match; the
    /// last letters of a word may be left off). A task key such as WEB-12
    /// finds that task.
    pub text: Option<String>,
    /// A project id.
    pub project_id: Option<String>,
    /// A person id.
    pub assignee_id: Option<String>,
    /// Only tasks with nobody assigned.
    #[serde(default)]
    pub unassigned: bool,
    /// A status id of the task's project.
    pub status: Option<String>,
    /// A label name or id.
    pub label: Option<String>,
    /// Planned to start on or after this date.
    pub starts_after: Option<String>,
    /// Planned to start on or before this date.
    pub starts_before: Option<String>,
    /// Due (deadline, else planned end) on or before this date.
    pub due_before: Option<String>,
    /// Due on or after this date.
    pub due_after: Option<String>,
    /// Include finished tasks (off by default).
    #[serde(default)]
    pub include_done: bool,
    /// Only unfinished tasks past their deadline or planned end.
    #[serde(default)]
    pub overdue: bool,
    /// Explicit task ids (for moves by id).
    #[serde(default)]
    pub ids: Option<Vec<String>>,
    /// Sort by due date instead of list order (relevance wins with text).
    #[serde(default)]
    pub by_due: bool,
}

/// One task found.
#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub id: String,
    pub key: String,
    pub project_id: String,
    pub project_key: String,
    pub title: String,
    pub status: String,
    pub priority: String,
    pub assignee_id: Option<String>,
    pub assignee: Option<String>,
    pub planned_start: Option<String>,
    pub planned_end: Option<String>,
    pub deadline: Option<String>,
    pub completed_at: Option<String>,
    pub labels: Vec<String>,
    pub parent_id: Option<String>,
    pub milestone: bool,
    pub estimate_hours: Option<f64>,
    /// Where the words matched in the description, with the match in «».
    pub snippet: Option<String>,
}

/// Turns what someone typed into a safe FTS5 query: each word quoted (so
/// punctuation and FTS operators are plain text) with a prefix match, all
/// words required. None when nothing searchable is left.
pub fn fts_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split(|c: char| c.is_whitespace() || c == '"')
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .take(16)
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// A task key such as WEB-12, split into key and number.
pub fn parse_key(s: &str) -> Option<(String, i64)> {
    let s = s.trim();
    let (k, n) = s.rsplit_once('-')?;
    let n: i64 = n.parse().ok()?;
    let k = k.to_ascii_uppercase();
    (!k.is_empty() && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())).then_some((k, n))
}

pub fn today() -> String {
    chrono::Local::now().date_naive().format("%Y-%m-%d").to_string()
}

/// Tasks matching `f`, limited to `scope` (project ids) when given, skipping
/// `offset` and returning at most `limit`. Deleted tasks and tasks in
/// deleted projects are never returned.
pub fn search(
    conn: &Connection,
    f: &Filter,
    scope: Option<&[String]>,
    offset: usize,
    limit: usize,
) -> Result<Vec<Hit>> {
    const COLS: &str = "SELECT t.id, p.key || '-' || t.number, t.project_id, p.key, t.title, t.status, t.priority,
                t.assignee_id, u.name, t.planned_start, t.planned_end, t.deadline, t.completed_at, t.labels, t.parent_id,
                t.milestone, t.estimate_hours, ";
    let mut sql = String::new();
    let mut params: Vec<Sql> = Vec::new();
    let fts = f.text.as_deref().and_then(fts_query);
    let key = f.text.as_deref().and_then(parse_key);
    if fts.is_some() || key.is_some() {
        // bm25() and snippet() work only straight on the FTS table, so the
        // text matches are materialised first; the typed key joins them.
        let mut parts = Vec::new();
        let mut with = Vec::new();
        if let Some(q) = &fts {
            params.push(Sql::Text(q.clone()));
            with.push(format!(
                "fts AS MATERIALIZED (SELECT task_id, bm25(task_fts, 0.0, 10.0, 1.0) AS rank,
                        snippet(task_fts, 2, '«', '»', '…', 12) AS snip
                   FROM task_fts WHERE task_fts MATCH ?{})",
                params.len()
            ));
            parts.push("SELECT task_id, rank, snip FROM fts".to_string());
        }
        if let Some((k, n)) = &key {
            params.push(Sql::Text(k.clone()));
            params.push(Sql::Integer(*n));
            parts.push(format!(
                "SELECT t2.id, -1e9, NULL FROM task t2 JOIN project p2 ON p2.id = t2.project_id
                  WHERE p2.key = ?{} AND t2.number = ?{}",
                params.len() - 1,
                params.len()
            ));
        }
        with.push(format!(
            "m AS (SELECT task_id, min(rank) AS rank, max(snip) AS snip FROM ({}) GROUP BY task_id)",
            parts.join(" UNION ALL ")
        ));
        sql.push_str(&format!("WITH {} ", with.join(", ")));
        sql.push_str(COLS);
        sql.push_str("m.snip FROM task t JOIN m ON m.task_id = t.id JOIN project p ON p.id = t.project_id LEFT JOIN user u ON u.id = t.assignee_id ");
    } else {
        sql.push_str(COLS);
        sql.push_str(
            "NULL FROM task t JOIN project p ON p.id = t.project_id LEFT JOIN user u ON u.id = t.assignee_id ",
        );
    }
    sql.push_str("WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL");
    let mut push = |cond: &str, v: Sql, sql: &mut String| {
        params.push(v);
        sql.push_str(&format!(" AND {}", cond.replace("?", &format!("?{}", params.len()))));
    };
    if let Some(ids) = scope {
        push("t.project_id IN (SELECT value FROM json_each(?))", Sql::Text(serde_json::to_string(ids)?), &mut sql);
    }
    if let Some(p) = &f.project_id {
        push("t.project_id = ?", Sql::Text(p.clone()), &mut sql);
    }
    if let Some(a) = &f.assignee_id {
        push("t.assignee_id = ?", Sql::Text(a.clone()), &mut sql);
    }
    if f.unassigned {
        sql.push_str(" AND t.assignee_id IS NULL");
    }
    if let Some(s) = &f.status {
        push("t.status = ?", Sql::Text(s.clone()), &mut sql);
    }
    if let Some(l) = &f.label {
        push(
            "EXISTS (SELECT 1 FROM json_each(t.labels) j JOIN label l ON l.id = j.value
                      WHERE l.id = ? OR lower(l.name) = lower(?))",
            Sql::Text(l.clone()),
            &mut sql,
        );
    }
    if let Some(d) = &f.starts_after {
        push("t.planned_start >= ?", Sql::Text(d.clone()), &mut sql);
    }
    if let Some(d) = &f.starts_before {
        push("t.planned_start <= ?", Sql::Text(d.clone()), &mut sql);
    }
    if let Some(d) = &f.due_before {
        push("coalesce(t.deadline, t.planned_end) <= ?", Sql::Text(d.clone()), &mut sql);
    }
    if let Some(d) = &f.due_after {
        push("coalesce(t.deadline, t.planned_end) >= ?", Sql::Text(d.clone()), &mut sql);
    }
    if let Some(ids) = &f.ids {
        push("t.id IN (SELECT value FROM json_each(?))", Sql::Text(serde_json::to_string(ids)?), &mut sql);
    }
    if f.overdue {
        push("coalesce(t.deadline, t.planned_end) < ?", Sql::Text(today()), &mut sql);
    }
    if !f.include_done || f.overdue {
        sql.push_str(" AND t.completed_at IS NULL");
    }
    if fts.is_some() || key.is_some() {
        sql.push_str(" ORDER BY m.rank, t.number");
    } else if f.by_due {
        sql.push_str(" ORDER BY coalesce(t.deadline, t.planned_end) IS NULL, coalesce(t.deadline, t.planned_end), p.key, t.number");
    } else {
        sql.push_str(" ORDER BY p.sort_key, t.sort_key, t.number");
    }
    params.push(Sql::Integer(limit as i64));
    params.push(Sql::Integer(offset as i64));
    sql.push_str(&format!(" LIMIT ?{} OFFSET ?{}", params.len() - 1, params.len()));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| {
        let labels: String = r.get(13)?;
        Ok(Hit {
            id: r.get(0)?,
            key: r.get(1)?,
            project_id: r.get(2)?,
            project_key: r.get(3)?,
            title: r.get(4)?,
            status: r.get(5)?,
            priority: r.get(6)?,
            assignee_id: r.get(7)?,
            assignee: r.get(8)?,
            planned_start: r.get(9)?,
            planned_end: r.get(10)?,
            deadline: r.get(11)?,
            completed_at: r.get(12)?,
            labels: serde_json::from_str::<Vec<String>>(&labels).unwrap_or_default(),
            parent_id: r.get(14)?,
            milestone: r.get::<_, i64>(15)? != 0,
            estimate_hours: r.get(16)?,
            snippet: r.get(17)?,
        })
    })?;
    let mut hits = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    // Label ids become names, for reading.
    for h in &mut hits {
        let mut names = Vec::new();
        for id in &h.labels {
            let n: Option<String> = conn.query_row("SELECT name FROM label WHERE id = ?1", [id], |r| r.get(0)).ok();
            names.push(n.unwrap_or_else(|| id.clone()));
        }
        h.labels = names;
    }
    Ok(hits)
}

/// The JSON a search answer gives over REST.
pub fn hits_json(hits: &[Hit]) -> Value {
    serde_json::to_value(hits).unwrap_or(Value::Null)
}
