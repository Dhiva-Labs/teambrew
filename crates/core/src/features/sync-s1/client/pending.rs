//! "Export pending changes" (plan, 2.8; SYNC.md, 9.7): offered before any
//! reset, sign-out, turning a copy off or a revocation wipe. In S1 there is
//! no outbox, so the export holds no commands; S2 fills `commands`, `holds`
//! and `failed` from the outbox and the hold cache.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::clock;
use crate::error::Result;

/// The export's JSON for one team.
pub fn export_json(team: &str, instance_id: &str) -> Value {
    json!({
        "team": team, "instance_id": instance_id, "exported_at": clock::now(),
        "commands": [], "holds": [], "failed": [],
    })
}

/// Writes `teambrew-<team>-pending-<stamp>.json` and a readable `.txt`
/// beside it, under `parent` (the save dialog's folder).
pub fn export_pending(team: &str, instance_id: &str, parent: &Path) -> Result<(PathBuf, PathBuf)> {
    let safe: String =
        team.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).take(40).collect();
    let stem = format!("teambrew-{safe}-pending-{}", clock::stamp());
    let json_path = parent.join(format!("{stem}.json"));
    let txt_path = parent.join(format!("{stem}.txt"));
    std::fs::write(&json_path, serde_json::to_vec_pretty(&export_json(team, instance_id))?)?;
    std::fs::write(
        &txt_path,
        format!("Pending changes for {team}\n\nNothing is waiting to be sent from this computer.\n"),
    )?;
    Ok((json_path, txt_path))
}
