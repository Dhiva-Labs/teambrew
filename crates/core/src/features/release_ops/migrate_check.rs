//! `crewline migrate --check` (plan, 9.5: "rehearses an upgrade on a
//! copy"): says what the next start of this build would do to the workspace
//! file, by doing it to a copy. The file itself is never written, and no
//! `-wal` or `-shm` is made for it; see [`super::data::open_quietly`]. It
//! needs no lock, so it runs while the app is open too.
//!
//! The copy goes in a hidden `.migrate-check-<time>` folder in the data
//! folder (the same disk, whose free space was checked), and is removed when
//! the rehearsal ends. A run that was interrupted leaves its folder; the next
//! run removes it once it is [`SCRATCH_AGE`] old. When the disk has no room
//! for the upgrade's snapshot, nothing is copied: the verdict is
//! [`Verdict::NoSpace`], since the real upgrade would refuse too.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use rusqlite::Connection;
use serde::Serialize;

use super::data;
use crate::clock;
use crate::db::{self, migrate};
use crate::error::{Error, Result};
use crate::ops::{db_path, file_info, free_bytes, list_snapshots};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Nothing to do: the file is at this build's schema and checks out.
    UpToDate,
    /// The next start upgrades it, and the rehearsal passed.
    Upgrade,
    /// The file is from a newer Crewline; this build will refuse it and offer
    /// a snapshot instead.
    Newer,
    /// The upgrade, or the checks every start runs, would fail.
    Fails,
    /// The next start would refuse to upgrade: there is not enough free space
    /// for its snapshot. Nothing was rehearsed.
    NoSpace,
}

impl Verdict {
    /// Will the next start open the file? `crewline migrate --check` exits 0
    /// only then.
    pub fn goes_through(self) -> bool {
        matches!(self, Verdict::UpToDate | Verdict::Upgrade)
    }
}

/// A scratch folder left by an interrupted run is removed once it is this
/// old: one this recent may belong to a rehearsal running now.
pub const SCRATCH_AGE: Duration = Duration::from_secs(6 * 3600);
const SCRATCH_PREFIX: &str = ".migrate-check-";

/// Removes the scratch folders of interrupted runs in `dir` whose newest
/// file is older than `older_than`. Returns how many.
pub fn sweep_scratch(dir: &Path, older_than: SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let mut n = 0;
    for e in entries.flatten() {
        if !e.file_name().to_string_lossy().starts_with(SCRATCH_PREFIX) || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let mut newest = e.metadata().and_then(|m| m.modified()).ok();
        if let Ok(inner) = std::fs::read_dir(e.path()) {
            for f in inner.flatten() {
                let t = f.metadata().and_then(|m| m.modified()).ok();
                newest = newest.max(t);
            }
        }
        if newest.is_some_and(|t| t < older_than) && std::fs::remove_dir_all(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

#[derive(Debug, Serialize)]
pub struct StepInfo {
    pub version: i64,
    pub name: &'static str,
    /// A comment-only step: it changes nothing but the version.
    pub empty: bool,
}

/// A snapshot `crewline restore --pre-upgrade` can go back to.
#[derive(Debug, Serialize)]
pub struct Offer {
    pub path: PathBuf,
    pub schema: i64,
    pub taken_at: String,
    /// This build can open it (its schema is not newer).
    pub restorable: bool,
}

#[derive(Debug, Serialize)]
pub struct Rehearsal {
    pub file: PathBuf,
    pub verdict: Verdict,
    pub mode: Option<String>,
    pub from: i64,
    pub to: i64,
    pub steps: Vec<StepInfo>,
    pub events: i64,
    pub head_seq: i64,
    /// The activity log came through the rehearsal byte for byte.
    pub log_kept: Option<bool>,
    pub took_ms: Option<u64>,
    /// The snapshot a real upgrade writes first, and the room it wants.
    pub space_needed: u64,
    pub free: Option<u64>,
    pub enough_space: bool,
    pub error: Option<String>,
    pub rollback: Vec<Offer>,
    /// What to do, in plain words.
    pub advice: Vec<String>,
}

fn mb(b: u64) -> u64 {
    b.div_ceil(1_048_576)
}

/// A digest of every row of the log, in seq order, over the columns step 1
/// made (later steps only add nullable columns).
fn log_digest(c: &Connection) -> Result<(i64, i64, Vec<u8>)> {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut stmt = c.prepare(
        "SELECT seq, id, workspace_id, project_id, at, actor_id, via, agent, entity_type, entity_id, action,
                changes, batch_id, client_op_id
         FROM activity_event ORDER BY seq",
    )?;
    let mut rows = stmt.query([])?;
    let (mut n, mut head) = (0i64, 0i64);
    while let Some(r) = rows.next()? {
        head = r.get(0)?;
        n += 1;
        ctx.update(&head.to_le_bytes());
        for i in 1..14 {
            let v: Option<String> = r.get(i)?;
            match v {
                Some(s) => {
                    ctx.update(&[1]);
                    ctx.update(&(s.len() as u64).to_le_bytes());
                    ctx.update(s.as_bytes());
                }
                None => ctx.update(&[0]),
            }
        }
    }
    Ok((n, head, ctx.finish().as_ref().to_vec()))
}

/// Rehearses the upgrade of the workspace in `dir`.
pub fn rehearse(dir: &Path) -> Result<Rehearsal> {
    rehearse_with(dir, free_bytes(dir))
}

/// [`rehearse`], with the free bytes beside the workspace given (None:
/// unknown).
pub fn rehearse_with(dir: &Path, free: Option<u64>) -> Result<Rehearsal> {
    let path = db_path(dir);
    if !path.exists() {
        return Err(Error::NotFound("workspace file"));
    }
    if let Some(t) = SystemTime::now().checked_sub(SCRATCH_AGE) {
        sweep_scratch(dir, t);
    }
    let conn = data::open_quietly(&path)?;
    let info = file_info(&conn)?;
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0)
        + std::fs::metadata(dir.join(format!("{}-wal", db::DB_FILE))).map(|m| m.len()).unwrap_or(0);
    // The same rule as ops::upgrade::snapshot_before_upgrade.
    let space_needed = size * 2 + 64 * 1024 * 1024;
    let rollback: Vec<Offer> = list_snapshots(dir)
        .into_iter()
        .filter(|s| s.kind == "pre-upgrade")
        .map(|s| Offer {
            restorable: s.info.schema >= 1 && s.info.schema <= migrate::LATEST,
            path: s.path,
            schema: s.info.schema,
            taken_at: s.taken_at,
        })
        .collect();
    let mut r = Rehearsal {
        file: path.clone(),
        verdict: Verdict::UpToDate,
        mode: info.mode.clone(),
        from: info.schema,
        to: migrate::LATEST,
        steps: Vec::new(),
        events: info.events,
        head_seq: info.head_seq,
        log_kept: None,
        took_ms: None,
        space_needed,
        free,
        enough_space: free.is_none_or(|f| f >= space_needed),
        error: None,
        rollback,
        advice: Vec::new(),
    };
    let restore_hint = r.rollback.iter().find(|o| o.restorable).map(|o| {
        format!(
            "`crewline restore --pre-upgrade` goes back to {} (schema {}, taken {}).",
            o.path.display(),
            o.schema,
            o.taken_at
        )
    });

    if !db::integrity_ok(&conn, false).unwrap_or(false) {
        r.verdict = Verdict::Fails;
        r.error = Some("the file failed its integrity check".into());
        r.advice.push("The app will not open this file. Restore a backup with `crewline restore <file>`.".into());
        return Ok(r);
    }
    let snapshot_first = match migrate::plan(&conn)? {
        migrate::Plan::Newer { file, program } => {
            r.verdict = Verdict::Newer;
            r.advice.push(format!(
                "This file is from a newer Crewline (schema {file}); this build knows schema {program}. \
                 It will not open it, and offers to restore a snapshot instead. Nothing is upgraded."
            ));
            r.advice.push(
                restore_hint
                    .clone()
                    .unwrap_or_else(|| "No snapshot this build can open is kept; install the newer build.".into()),
            );
            return Ok(r);
        }
        migrate::Plan::UpToDate => {
            let checks = migrate::check_schema(&conn).and_then(|_| migrate::check_log_triggers(&conn));
            if let Err(e) = checks {
                r.verdict = Verdict::Fails;
                r.error = Some(e.to_string());
                r.advice.push("The app will refuse this file at its next start. Restore a backup.".into());
            } else {
                r.advice.push(format!("Nothing to do: the file is at schema {} and checks out.", migrate::LATEST));
                if let Some(h) = restore_hint {
                    r.advice.push(format!("To undo the last upgrade: {h}"));
                }
            }
            return Ok(r);
        }
        // A file with no schema yet is set up without a snapshot.
        migrate::Plan::Empty => false,
        migrate::Plan::Upgrade { .. } => true,
    };

    r.verdict = Verdict::Upgrade;
    r.steps = migrate::STEPS
        .iter()
        .filter(|s| s.version > info.schema)
        .map(|s| StepInfo {
            version: s.version,
            name: s.name,
            empty: s.sql.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with("--")),
        })
        .collect();

    if snapshot_first && !r.enough_space {
        r.verdict = Verdict::NoSpace;
        r.error = Some("not enough free space for the upgrade's snapshot".into());
        r.advice.push(format!(
            "The next start would refuse to upgrade schema {} to {}: it wants {} MB free for its snapshot, and {} MB \
             are free. Free some space and run this again; nothing was rehearsed or copied.",
            r.from,
            r.to,
            mb(r.space_needed),
            r.free.map(mb).unwrap_or(0)
        ));
        return Ok(r);
    }

    let scratch = dir.join(format!("{SCRATCH_PREFIX}{}", clock::stamp()));
    std::fs::create_dir_all(&scratch)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o700))?;
    }
    let copy = scratch.join(db::DB_FILE);
    let outcome = (|| -> Result<(u64, bool)> {
        conn.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;
        let mut c = db::connect(&copy)?;
        if info.schema > 0 {
            // What every start checks before it upgrades.
            migrate::check_schema(&c)?;
            migrate::check_log_triggers(&c)?;
        }
        let before = log_digest(&c)?;
        let t0 = Instant::now();
        migrate::apply(&mut c, migrate::LATEST)?;
        let took = t0.elapsed().as_millis() as u64;
        migrate::check_schema(&c)?;
        migrate::check_log_triggers(&c)?;
        if !db::integrity_ok(&c, true)? {
            return Err(Error::Refused("the upgraded copy failed its integrity check".into()));
        }
        let after = log_digest(&c)?;
        Ok((took, before == after))
    })();
    drop(conn);
    let _ = std::fs::remove_dir_all(&scratch);

    match outcome {
        Ok((took, kept)) => {
            r.took_ms = Some(took);
            r.log_kept = Some(kept);
            let real = r.steps.iter().filter(|s| !s.empty).count();
            r.advice.push(format!(
                "The next start upgrades schema {} to {} ({} step{}, {real} with changes), after writing a \
                 snapshot to snapshots/. On a copy it took {took} ms, and the {} events of the log came \
                 through {}.",
                r.from,
                r.to,
                r.steps.len(),
                if r.steps.len() == 1 { "" } else { "s" },
                r.events,
                if kept { "unchanged" } else { "CHANGED: do not upgrade, and report this" }
            ));
            if !kept {
                r.verdict = Verdict::Fails;
                r.error = Some("the activity log changed during the rehearsal".into());
            }
            r.advice.push("After the upgrade, `crewline restore --pre-upgrade` rolls it back to that snapshot.".into());
        }
        Err(e) => {
            r.verdict = Verdict::Fails;
            r.error = Some(e.to_string());
            r.advice.push(
                "The upgrade would stop here and leave the file as it is (each step is one transaction), \
                 so the app would not start. Stay on the version you have, and report the error."
                    .into(),
            );
        }
    }
    Ok(r)
}
