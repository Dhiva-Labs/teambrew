//! "Export pending changes" (docs/dev/SYNC.md, 9.7): every outbox command
//! not yet applied, every open hold (from the hold cache) and everything
//! under "Couldn't be applied", as JSON and a readable list. Offered before
//! any reset, sign-out, turning the copy off with anything pending, or a
//! revocation wipe, and from the "Changes to review" panel.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

use super::engine::TeamCopy;
use crate::clock;
use crate::error::Result;

#[derive(Clone, Debug, Serialize)]
pub struct PendingExport {
    pub json: Value,
    pub text: String,
}

impl PendingExport {
    /// True when there is nothing to save.
    pub fn is_empty(&self) -> bool {
        ["commands", "holds", "failed"].iter().all(|k| self.json[k].as_array().is_none_or(Vec::is_empty))
    }
}

pub fn export_pending(team: &TeamCopy) -> Result<PendingExport> {
    let commands: Vec<Value> = team
        .outbox
        .rows()?
        .into_iter()
        .map(|r| {
            json!({
                "client_op_id": r.client_op_id, "cmd": r.command.cmd, "cmd_v": r.command.cmd_v,
                "args": r.command.args, "base": r.command.base, "client_at": r.command.client_at,
                "state": r.state, "summary": r.summary, "local_error": r.local_error,
            })
        })
        .collect();
    let holds: Vec<Value> = team
        .outbox
        .cached_holds()?
        .into_iter()
        .filter(|h| h.resolved_at.is_none())
        .map(|h| serde_json::to_value(h).unwrap_or(Value::Null))
        .collect();
    let failed: Vec<Value> =
        team.outbox.failed(false)?.into_iter().map(|f| serde_json::to_value(f).unwrap_or(Value::Null)).collect();
    let mut text = format!(
        "Pending changes for {} (exported {})\nNothing here was sent to {}. Re-enter what matters, or send it from Teambrew.\n",
        team.team,
        clock::now(),
        team.team
    );
    text.push_str(&format!("\nWaiting to send ({}):\n", commands.len()));
    for c in &commands {
        text.push_str(&format!(
            "- {} (made {})\n",
            c["summary"].as_str().unwrap_or(""),
            c["client_at"].as_str().unwrap_or("")
        ));
    }
    text.push_str(&format!("\nNeeds your decision ({}):\n", holds.len()));
    for h in &holds {
        text.push_str(&format!("- {}\n", h["reason"].as_str().unwrap_or("")));
    }
    text.push_str(&format!("\nCouldn't be applied ({}):\n", failed.len()));
    for f in &failed {
        text.push_str(&format!("- {}: {}\n", f["summary"].as_str().unwrap_or(""), f["reason"].as_str().unwrap_or("")));
    }
    let json = json!({
        "team": team.team, "instance_id": team.paths.instance_id, "exported_at": clock::now(),
        "commands": commands, "holds": holds, "failed": failed,
    });
    Ok(PendingExport { json, text })
}

/// Writes `teambrew-<team>-pending-<stamp>.json` and `.txt` into `dir` (the
/// folder the save dialog chose).
pub fn write_export(dir: &Path, team: &TeamCopy) -> Result<(PathBuf, PathBuf)> {
    let e = export_pending(team)?;
    let safe: String = team.team.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
    let stem = format!("teambrew-{safe}-pending-{}", clock::stamp());
    let json_path = dir.join(format!("{stem}.json"));
    let text_path = dir.join(format!("{stem}.txt"));
    std::fs::write(&json_path, serde_json::to_vec_pretty(&e.json)?)?;
    std::fs::write(&text_path, e.text)?;
    Ok((json_path, text_path))
}
