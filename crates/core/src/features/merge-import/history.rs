//! History for imported events (plan, M7): "imported by X, originally
//! recorded as Y", and "AI (imported)" for events an AI made. Reads only.
//!
//! An imported event keeps its original time, via and agent. Its actor is
//! the person the source author is here: their placeholder, or, once they
//! confirmed the match, the member. [`provenance`] answers, for any events,
//! which were imported and how to show them; [`task_history`] and
//! [`project_activity`] are `service::query`'s with that attached and the
//! author resolved to the confirmed member.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::error::Result;
use crate::service::{SERVER_ADMIN, query};

/// What History shows as the author of an imported event an AI made.
pub const AI_IMPORTED: &str = "AI (imported)";

#[derive(Clone, Debug, Serialize)]
pub struct Provenance {
    pub seq: i64,
    /// The id the first authority gave the event.
    pub origin_event_id: String,
    pub import_batch_id: String,
    pub imported_at: String,
    pub imported_by_id: Option<String>,
    pub imported_by_name: Option<String>,
    pub source_workspace: String,
    /// The author as the source recorded them.
    pub original_actor_name: String,
    /// Who the author is here now: the confirmed member, or the placeholder.
    pub actor_id: Option<String>,
    pub actor_name: Option<String>,
    pub ai: bool,
    pub agent: Option<String>,
    /// The author line: a name, or "AI (imported)".
    pub actor_label: String,
    /// "Imported by X, originally recorded as Y".
    pub note: String,
    /// The import was undone since (and no later import brought it back).
    pub undone: bool,
}

/// "Imported by X, originally recorded as Y".
pub fn note(imported_by: Option<&str>, original: &str) -> String {
    format!("Imported by {}, originally recorded as {original}", imported_by.unwrap_or("the system"))
}

/// The provenance of each imported event among `seqs`; events that were
/// not imported are left out.
pub fn provenance(c: &Connection, seqs: &[i64]) -> Result<HashMap<i64, Provenance>> {
    let list = serde_json::to_string(seqs)?;
    let mut stmt = c.prepare(
        "SELECT e.seq, e.origin_event_id, e.import_batch_id, coalesce(e.imported_at, b.imported_at), b.imported_by,
                ib.name, b.source_workspace_name, b.source_instance_id, e.actor_id, e.agent,
                b.undone_at IS NOT NULL
                  AND NOT EXISTS (SELECT 1 FROM import_restore r JOIN import_batch rb ON rb.id = r.import_batch_id
                                  WHERE r.undone_batch_id = b.id AND r.project_id = e.project_id AND rb.undone_at IS NULL)
         FROM activity_event e
         JOIN import_batch b ON b.id = e.import_batch_id
         LEFT JOIN user ib ON ib.id = b.imported_by
         WHERE e.seq IN (SELECT value FROM json_each(?1)) AND e.origin_event_id IS NOT NULL",
    )?;
    type RawRow = (
        i64,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
    );
    let rows: Vec<RawRow> = stmt
        .query_map([list], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = HashMap::new();
    for (seq, origin, batch, imported_at, by_id, by_name, source_ws, source, actor, agent, undone) in rows {
        // An import run as the server admin (the CLI) has no person row.
        let by_name = match by_id.as_deref() {
            Some(SERVER_ADMIN) => Some("Server admin".to_string()),
            _ => by_name,
        };
        let (original, actor_id) = match actor.as_deref() {
            None => ("the system".to_string(), None),
            Some(SERVER_ADMIN) => (format!("Server admin of {source_ws}"), Some(SERVER_ADMIN.to_string())),
            Some(a) => {
                let mapping: Option<(String, String, Option<String>)> = c
                    .query_row(
                        "SELECT source_name, status, match_user_id FROM import_person
                         WHERE source_instance_id = ?1 AND (placeholder_id = ?2 OR match_user_id = ?2)
                         ORDER BY placeholder_id = ?2 DESC, created_at DESC LIMIT 1",
                        [&source, a],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                match mapping {
                    Some((name, status, Some(m))) if status == "confirmed" => (name, Some(m)),
                    Some((name, _, _)) => (name, Some(a.to_string())),
                    None => (name_of(c, a)?.unwrap_or_else(|| "someone".into()), Some(a.to_string())),
                }
            }
        };
        let actor_name = match actor_id.as_deref() {
            Some(SERVER_ADMIN) => Some("Server admin".to_string()),
            Some(id) => name_of(c, id)?,
            None => None,
        };
        let ai = agent.is_some();
        let (actor_label, recorded) = match &agent {
            Some(a) => (AI_IMPORTED.to_string(), format!("AI ({a}) for {original}")),
            None => (actor_name.clone().unwrap_or_else(|| original.clone()), original.clone()),
        };
        let note = note(by_name.as_deref(), &recorded);
        out.insert(
            seq,
            Provenance {
                seq,
                origin_event_id: origin,
                import_batch_id: batch,
                imported_at,
                imported_by_id: by_id,
                imported_by_name: by_name,
                source_workspace: source_ws,
                original_actor_name: original,
                actor_id,
                actor_name,
                ai,
                agent,
                actor_label,
                note,
                undone,
            },
        );
    }
    Ok(out)
}

fn name_of(c: &Connection, id: &str) -> Result<Option<String>> {
    Ok(c.query_row("SELECT name FROM user WHERE id = ?1", [id], |r| r.get(0)).optional()?)
}

/// One History or Activity line, with its provenance when it was imported.
#[derive(Debug, Serialize)]
pub struct HistoryEntry {
    #[serde(flatten)]
    pub event: query::Event,
    pub imported: Option<Provenance>,
}

/// Attaches provenance, and shows an imported event's author as who they
/// are here now (the member, once they confirmed the match).
pub fn attach(c: &Connection, events: Vec<query::Event>) -> Result<Vec<HistoryEntry>> {
    let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
    let mut prov = provenance(c, &seqs)?;
    Ok(events
        .into_iter()
        .map(|mut event| {
            let imported = prov.remove(&event.seq);
            if let Some(p) = &imported {
                event.actor_id = p.actor_id.clone();
                event.actor_name = Some(p.actor_label.clone());
            }
            HistoryEntry { event, imported }
        })
        .collect())
}

/// A task's History, newest first, with provenance.
pub fn task_history(c: &Connection, task_id: &str) -> Result<Vec<HistoryEntry>> {
    attach(c, query::task_history(c, task_id)?)
}

/// A project's Activity feed, newest first, with provenance.
pub fn project_activity(
    c: &Connection,
    project_id: &str,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<HistoryEntry>> {
    attach(c, query::project_activity(c, project_id, before, limit)?)
}
