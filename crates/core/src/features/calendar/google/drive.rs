//! Google Drive on a person's Google link (docs/GOOGLE.md).
//!
//! - Drive joins the link with incremental consent: the `drive.file` scope,
//!   which sees only the files Teambrew makes, never a broader Drive scope.
//! - Teambrew makes a folder "Teambrew – <workspace>" with Backups and
//!   Reports in it, once: found again by its stored id, else by the private
//!   tag Teambrew puts on it, before it ever makes another.
//! - Backups: after each daily (desktop) or nightly (server) backup, the
//!   newest archive goes to Drive, encrypted (`crypt`), without the secrets
//!   file and with every Google token taken out of the database copy. The
//!   last N stay; older ones go to Drive's trash.
//! - Reports and exports are saved in Reports. Every file Teambrew saves is
//!   recorded in `drive_file` (a logged drive_file event, never a token);
//!   "Refresh" marks the ones deleted or trashed in Drive.
//! - Disconnect Drive keeps the files in Drive. It revokes Teambrew's access
//!   only when Calendar is off too: Google's grant is one per account and
//!   client.
//!
//! Workspace backups are the owners' and admins' (from the Drive of the one
//! who turned them on); reports are each person's own, in their own Drive.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use super::http::{DriveFile, FOLDER_MIME, Google, q_lit};
use super::push::{self, Link};
use super::{GoogleState, crypt};
use crate::api::AppKind;
use crate::error::{Error, Result};
use crate::features::calendar::service::{self as cal, DRIVE_BACKUP_ROW, NewDriveFile};
use crate::ops::backup;
use crate::service::{Actor, CopyMode, Service, Via};

/// The tag on Teambrew's folders and backups (an appProperty, private to
/// Teambrew's client).
const TAG_FOLDER: &str = "crewline_folder";
const TAG_BACKUP: &str = "crewline_backup";
/// After a failed backup upload, the next try waits this long.
const RETRY_AFTER: chrono::Duration = chrono::Duration::minutes(30);
/// The largest backup Teambrew downloads from Drive.
const MAX_DOWNLOAD: u64 = 8 * 1024 * 1024 * 1024;
pub const BACKUP_SUFFIX: &str = ".tar.crwl";

fn system() -> Actor {
    Actor { user_id: None, via: Via::System, agent: None }
}

/// Drive is used only by the workspace's own copy: never an offline copy,
/// and never a workspace that moved away or is read-only here.
pub fn check_writable(svc: &Service) -> Result<()> {
    if svc.copy_mode() == CopyMode::Working {
        return Err(Error::Refused("Google Drive works on the team server, not in an offline copy.".into()));
    }
    let lock = svc.store().read(crate::features::moves::lock_state)?;
    if let Some(l) = lock {
        let msg = match l.reason.as_str() {
            crate::features::moves::LOCK_SUPERSEDED | crate::features::moves::LOCK_MADE_LOCAL => {
                "This copy of the workspace is read-only here, so it saves nothing to Google Drive.".to_string()
            }
            _ => crate::features::moves::moved_message(l.moved_to.as_deref(), false),
        };
        return Err(Error::Refused(msg));
    }
    Ok(())
}

/// The person's link with Drive on.
pub fn drive_link(c: &Connection, user_id: &str) -> Result<Option<Link>> {
    Ok(push::link_of_user(c, user_id)?.filter(|l| l.drive_on))
}

fn need_link(svc: &Service, user_id: &str) -> Result<Link> {
    let l = svc
        .store()
        .read(|c| drive_link(c, user_id))?
        .ok_or_else(|| Error::Refused("Google Drive is not connected.".into()))?;
    if l.status == "reconnect" {
        return Err(Error::Refused("Google no longer accepts Teambrew's access. Choose Reconnect Google.".into()));
    }
    Ok(l)
}

/// A person's Drive folders.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Folders {
    pub root: String,
    pub backups: String,
    pub reports: String,
}

#[derive(Debug, Default)]
struct DriveRow {
    folder_id: Option<String>,
    backups_folder_id: Option<String>,
    reports_folder_id: Option<String>,
    weekly_report: bool,
    last_weekly: Option<String>,
}

fn drive_row(c: &Connection, user_id: &str) -> Result<DriveRow> {
    Ok(c.query_row(
        "SELECT folder_id, backups_folder_id, reports_folder_id, weekly_report, last_weekly FROM google_drive WHERE user_id = ?1",
        [user_id],
        |r| {
            Ok(DriveRow {
                folder_id: r.get(0)?,
                backups_folder_id: r.get(1)?,
                reports_folder_id: r.get(2)?,
                weekly_report: r.get(3)?,
                last_weekly: r.get(4)?,
            })
        },
    )
    .optional()?
    .unwrap_or_default())
}

/// A session with Drive for one person's link.
pub struct Session<'a> {
    svc: &'a Service,
    st: &'a GoogleState,
    pub link: Link,
    g: Google,
    token: String,
    instance_id: String,
    workspace: String,
}

impl<'a> Session<'a> {
    pub fn open(svc: &'a Service, st: &'a GoogleState, kind: AppKind, user_id: &str) -> Result<Session<'a>> {
        check_writable(svc)?;
        let link = need_link(svc, user_id)?;
        let (g, token) = push::access_for(svc, st, kind, &link)?;
        let (instance_id, workspace) = svc.store().read(|c| {
            Ok((
                crate::ops::file_info(c)?.instance_id.unwrap_or_default(),
                crate::service::query::workspace(c)?.map(|w| w.name).unwrap_or_default(),
            ))
        })?;
        Ok(Session { svc, st, link, g, token, instance_id, workspace })
    }

    fn fail(&self, e: super::http::GErr) -> Error {
        push::gerr(self.svc, self.st, &self.link.id, e)
    }

    /// A folder of Teambrew's, still there and not in the trash.
    fn usable(&self, id: Option<&str>) -> Result<Option<String>> {
        let Some(id) = id else { return Ok(None) };
        match self.g.drive_get(&self.token, id) {
            Ok(f) if !f.trashed => Ok(Some(f.id)),
            Ok(_) | Err(super::http::GErr::NotFound) => Ok(None),
            Err(e) => Err(self.fail(e)),
        }
    }

    fn find_or_make(&self, stored: Option<&str>, tag: &str, name: &str, parent: Option<&str>) -> Result<String> {
        if let Some(id) = self.usable(stored)? {
            return Ok(id);
        }
        let value = format!("{tag}:{}", self.instance_id);
        let mut q = format!(
            "mimeType = {} and trashed = false and appProperties has {{ key={} and value={} }}",
            q_lit(FOLDER_MIME),
            q_lit(TAG_FOLDER),
            q_lit(&value)
        );
        if let Some(p) = parent {
            q = format!("{} in parents and {q}", q_lit(p));
        }
        let found = self.g.drive_list(&self.token, &q).map_err(|e| self.fail(e))?;
        if let Some(f) = found.into_iter().next() {
            return Ok(f.id);
        }
        let f = self
            .g
            .drive_create_folder(&self.token, name, parent, json!({ TAG_FOLDER: value }))
            .map_err(|e| self.fail(e))?;
        Ok(f.id)
    }

    /// The folders, made once ("Teambrew – <workspace>", Backups, Reports),
    /// and recorded when they change.
    pub fn folders(&self, actor: &Actor) -> Result<Folders> {
        let uid = self.link.user_id.clone();
        let row = self.svc.store().read(|c| drive_row(c, &uid))?;
        let root =
            self.find_or_make(row.folder_id.as_deref(), "root", &format!("Teambrew – {}", self.workspace), None)?;
        // A new root (the old one was trashed or deleted) gets subfolders of
        // its own: the old ones went with it.
        let same_root = row.folder_id.as_deref() == Some(root.as_str());
        let keep = |id: &Option<String>| if same_root { id.clone() } else { None };
        let backups = self.find_or_make(keep(&row.backups_folder_id).as_deref(), "backups", "Backups", Some(&root))?;
        let reports = self.find_or_make(keep(&row.reports_folder_id).as_deref(), "reports", "Reports", Some(&root))?;
        let f = Folders { root, backups, reports };
        let same = row.folder_id.as_deref() == Some(f.root.as_str())
            && row.backups_folder_id.as_deref() == Some(f.backups.as_str())
            && row.reports_folder_id.as_deref() == Some(f.reports.as_str());
        if !same {
            let f2 = f.clone();
            self.svc
                .command(actor, None, move |w| cal::drive_folders_set(w, &uid, &f2.root, &f2.backups, &f2.reports))?;
        }
        Ok(f)
    }

    fn record(&self, actor: &Actor, kind: &str, file: &DriveFile) -> Result<SavedFile> {
        let nf = NewDriveFile {
            kind: kind.into(),
            name: file.name.clone(),
            drive_file_id: file.id.clone(),
            web_view_link: file.web_view_link.clone(),
            size: file.size,
            google_email: self.link.google_email.clone(),
            created_by: Some(self.link.user_id.clone()),
        };
        let id = self.svc.command(actor, None, |w| cal::drive_file_add(w, &nf))?;
        Ok(SavedFile {
            id,
            kind: nf.kind,
            name: nf.name,
            drive_file_id: nf.drive_file_id,
            web_view_link: nf.web_view_link,
            size: nf.size,
            google_email: nf.google_email,
            created_by: nf.created_by,
            deleted: false,
            created_at: crate::clock::now(),
        })
    }
}

/// A saved file, as the screens show it.
#[derive(Debug, Clone, Serialize)]
pub struct SavedFile {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub drive_file_id: String,
    pub web_view_link: Option<String>,
    pub size: Option<i64>,
    pub google_email: String,
    pub created_by: Option<String>,
    pub deleted: bool,
    pub created_at: String,
}

fn saved_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SavedFile> {
    Ok(SavedFile {
        id: r.get(0)?,
        kind: r.get(1)?,
        name: r.get(2)?,
        drive_file_id: r.get(3)?,
        web_view_link: r.get(4)?,
        size: r.get(5)?,
        google_email: r.get(6)?,
        created_by: r.get(7)?,
        deleted: r.get(8)?,
        created_at: r.get(9)?,
    })
}

const SAVED_COLS: &str =
    "id, kind, name, drive_file_id, web_view_link, size, google_email, created_by, deleted, created_at";

/// The files a person saved (reports and exports), and the workspace's
/// backups when `with_backups` (owners and admins), newest first.
pub fn saved_files(c: &Connection, user_id: &str, with_backups: bool) -> Result<Vec<SavedFile>> {
    let mut s = c.prepare(&format!(
        "SELECT {SAVED_COLS} FROM drive_file
          WHERE (created_by = ?1 AND kind IN ('report', 'export')) OR (?2 AND kind = 'backup')
          ORDER BY created_at DESC, name DESC LIMIT 500"
    ))?;
    Ok(s.query_map(params![user_id, with_backups], saved_row)?.collect::<rusqlite::Result<_>>()?)
}

// ---- Reports and exports ----

/// Saves a report or export in the person's Reports folder, and records it.
#[allow(clippy::too_many_arguments)]
pub fn save(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    actor: &Actor,
    file_kind: &str,
    name: &str,
    mime: &str,
    data: &[u8],
) -> Result<SavedFile> {
    let uid = actor.user_id.clone().ok_or_else(|| Error::Refused("Set up the workspace first".into()))?;
    let _one = st.drive_busy.lock().unwrap_or_else(|e| e.into_inner());
    let s = Session::open(svc, st, kind, &uid)?;
    let folders = s.folders(actor)?;
    let meta = json!({ "name": name, "parents": [folders.reports], "mimeType": mime });
    let f = s.g.drive_upload_small(&s.token, &meta, mime, data).map_err(|e| s.fail(e))?;
    s.record(actor, file_kind, &f)
}

/// "Refresh": which saved files are still in Drive. A file deleted or
/// trashed there is marked (a logged drive_file event); the answer is how
/// many were marked.
pub fn refresh(svc: &Service, st: &GoogleState, kind: AppKind, actor: &Actor, with_backups: bool) -> Result<usize> {
    let uid = actor.user_id.clone().ok_or_else(|| Error::Refused("Set up the workspace first".into()))?;
    let s = Session::open(svc, st, kind, &uid)?;
    let email = s.link.google_email.clone();
    let files: Vec<SavedFile> = svc.store().read(|c| saved_files(c, &uid, with_backups))?;
    let mut marked = 0;
    for f in files.into_iter().filter(|f| !f.deleted && f.google_email.eq_ignore_ascii_case(&email)) {
        let gone = match s.g.drive_get(&s.token, &f.drive_file_id) {
            Ok(d) => d.trashed,
            Err(super::http::GErr::NotFound) => true,
            Err(e) => return Err(s.fail(e)),
        };
        let at = crate::clock::now();
        let id = f.id.clone();
        svc.store().write(|tx| {
            tx.execute("UPDATE drive_file SET checked_at = ?1 WHERE id = ?2", params![at, id])?;
            Ok(())
        })?;
        if gone && svc.command(actor, None, |w| cal::drive_file_gone(w, &f.id, "in_drive"))? {
            marked += 1;
        }
    }
    Ok(marked)
}

// ---- Backups ----

/// The workspace's backups-to-Drive settings and last run.
#[derive(Debug, Clone, Default, Serialize)]
pub struct BackupSettings {
    pub user_id: Option<String>,
    pub keep: i64,
    pub last_uploaded: Option<String>,
    pub last_success_at: Option<String>,
    pub last_error: Option<String>,
    pub last_error_at: Option<String>,
    pub key_exported_at: Option<String>,
}

pub fn backup_settings(c: &Connection) -> Result<BackupSettings> {
    Ok(c.query_row(
        "SELECT user_id, keep, last_uploaded, last_success_at, last_error, last_error_at, key_exported_at
           FROM drive_backup WHERE id = ?1",
        [DRIVE_BACKUP_ROW],
        |r| {
            Ok(BackupSettings {
                user_id: r.get(0)?,
                keep: r.get(1)?,
                last_uploaded: r.get(2)?,
                last_success_at: r.get(3)?,
                last_error: r.get(4)?,
                last_error_at: r.get(5)?,
                key_exported_at: r.get(6)?,
            })
        },
    )
    .optional()?
    .unwrap_or(BackupSettings { keep: backup::KEEP_BACKUPS as i64, ..Default::default() }))
}

/// What one backup to Drive did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct BackupOutcome {
    /// The file uploaded, when one was.
    pub uploaded: Option<SavedFile>,
    /// Older backups moved to Drive's trash by the retention.
    pub trashed: usize,
    pub note: String,
}

/// The archive for Drive: the manifest and the database copy of a local
/// backup, with every Google refresh token taken out of the copy (and the
/// copy rewritten, so nothing of them is left in free pages). Never the
/// secrets file, never the LAN keys.
pub fn drive_archive(local: &Path, scratch: &Path) -> Result<PathBuf> {
    let db = scratch.join(backup::ARCHIVE_DB);
    let manifest = backup::extract(local, &db)?;
    {
        let conn = rusqlite::Connection::open(&db)?;
        conn.execute_batch(
            "PRAGMA journal_mode = DELETE;
             UPDATE google_link SET refresh_token = NULL;
             VACUUM;",
        )?;
    }
    let tar_path = scratch.join("drive.tar");
    let f = fs::File::create(&tar_path)?;
    crate::config::tighten_file(&tar_path)?;
    let mut tar = tar::Builder::new(f);
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    let body = serde_json::to_vec_pretty(&manifest)?;
    let mut h = tar::Header::new_gnu();
    h.set_size(body.len() as u64);
    h.set_mode(0o600);
    h.set_mtime(now);
    h.set_cksum();
    tar.append_data(&mut h, backup::MANIFEST, body.as_slice())?;
    let mut dbf = fs::File::open(&db)?;
    let mut h = tar::Header::new_gnu();
    h.set_size(dbf.metadata()?.len());
    h.set_mode(0o600);
    h.set_mtime(now);
    h.set_cksum();
    tar.append_data(&mut h, backup::ARCHIVE_DB, &mut dbf)?;
    tar.into_inner()?.sync_all()?;
    fs::remove_file(&db)?;
    Ok(tar_path)
}

/// A scratch folder in the data folder, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(dir: &Path, what: &str) -> Result<Scratch> {
        let p = dir.join(format!(".drive-{what}-{}", crate::clock::stamp()));
        fs::create_dir_all(&p)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o700));
        }
        Ok(Scratch(p))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn record_backup_run(svc: &Service, ok: Option<&str>, err: Option<&str>) -> Result<()> {
    let at = crate::clock::now();
    svc.store().write(|tx| {
        match ok {
            Some(name) => tx.execute(
                "UPDATE drive_backup SET last_uploaded = ?1, last_success_at = ?2, last_error = NULL, last_error_at = NULL WHERE id = ?3",
                params![name, at, DRIVE_BACKUP_ROW],
            )?,
            None => tx.execute(
                "UPDATE drive_backup SET last_error = ?1, last_error_at = ?2 WHERE id = ?3",
                params![err, at, DRIVE_BACKUP_ROW],
            )?,
        };
        Ok(())
    })
}

/// Uploads the newest local backup to the Drive of the person who turned
/// backups on, then keeps the last N there. With `fresh`, a new local
/// backup is written first ("Back up to Drive now"); without, nothing
/// happens when the newest local backup is already in Drive.
pub fn backup_now(svc: &Service, st: &GoogleState, kind: AppKind, dir: &Path, fresh: bool) -> Result<BackupOutcome> {
    let _one = st.drive_busy.lock().unwrap_or_else(|e| e.into_inner());
    let settings = svc.store().read(backup_settings)?;
    let Some(uid) = settings.user_id.clone() else {
        return Err(Error::Refused("Backups to Google Drive are off.".into()));
    };
    let r = backup_inner(svc, st, kind, dir, &uid, &settings, fresh);
    match &r {
        Ok(o) if o.uploaded.is_some() => {
            record_backup_run(svc, o.uploaded.as_ref().map(|f| f.name.trim_end_matches(".crwl")), None)?
        }
        Ok(_) => {}
        Err(e) => {
            let msg = e.to_string();
            record_backup_run(svc, None, Some(&msg))?;
        }
    }
    r
}

fn backup_inner(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    dir: &Path,
    uid: &str,
    settings: &BackupSettings,
    fresh: bool,
) -> Result<BackupOutcome> {
    check_writable(svc)?;
    if fresh {
        backup::backup(dir, None)?;
    }
    let local =
        backup::last_backup(dir).ok_or_else(|| Error::Refused("There is no backup on this computer yet.".into()))?;
    let local_name = local.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if !fresh && settings.last_uploaded.as_deref() == Some(local_name.as_str()) {
        return Ok(BackupOutcome {
            note: "The newest backup is already in Google Drive.".into(),
            ..Default::default()
        });
    }
    let s = Session::open(svc, st, kind, uid)?;
    let actor = Actor { user_id: Some(uid.to_string()), via: Via::System, agent: None };
    let folders = s.folders(&actor)?;
    let scratch = Scratch::new(dir, "upload")?;
    let plain = drive_archive(&local, &scratch.0)?;
    let key = crypt::backup_key(dir)?;
    let name = format!("{local_name}{}", BACKUP_SUFFIX.trim_start_matches(".tar"));
    let enc = scratch.0.join(&name);
    crypt::encrypt_file(&key, &plain, &enc)?;
    fs::remove_file(&plain)?;
    let meta = json!({
        "name": name,
        "parents": [folders.backups],
        "mimeType": "application/octet-stream",
        "appProperties": { TAG_BACKUP: s.instance_id, "crewline_key": crypt::key_id(&key) },
        "description": "An encrypted Teambrew backup. Restore it from Teambrew: Settings, Calendar and Google Drive, Restore from Drive.",
    });
    let f = s.g.drive_upload_file(&s.token, &meta, "application/octet-stream", &enc).map_err(|e| s.fail(e))?;
    let saved = s.record(&system(), "backup", &f)?;
    let trashed = retention(&s, &folders, settings.keep.max(1) as usize)?;
    Ok(BackupOutcome { uploaded: Some(saved), trashed, note: format!("Uploaded {name}.") })
}

/// Keeps the newest `keep` backups of this workspace in Drive; older ones go
/// to Drive's trash (where they stay 30 days), and their records are marked.
fn retention(s: &Session<'_>, folders: &Folders, keep: usize) -> Result<usize> {
    let q = format!(
        "{} in parents and trashed = false and appProperties has {{ key={} and value={} }}",
        q_lit(&folders.backups),
        q_lit(TAG_BACKUP),
        q_lit(&s.instance_id)
    );
    let mut files = s.g.drive_list(&s.token, &q).map_err(|e| s.fail(e))?;
    files.retain(|f| crate::ops::backup::after_backup_prefix(&f.name).is_some() && f.name.ends_with(BACKUP_SUFFIX));
    files.sort_by(|a, b| b.name.cmp(&a.name));
    let mut n = 0;
    for f in files.into_iter().skip(keep) {
        s.g.drive_trash(&s.token, &f.id).map_err(|e| s.fail(e))?;
        n += 1;
        let row: Option<String> = s.svc.store().read(|c| {
            Ok(c.query_row("SELECT id FROM drive_file WHERE drive_file_id = ?1", [&f.id], |r| r.get(0)).optional()?)
        })?;
        if let Some(id) = row {
            s.svc.command(&system(), None, |w| cal::drive_file_gone(w, &id, "retention"))?;
        }
    }
    Ok(n)
}

/// The backups of this workspace in Drive, newest first (any install's of
/// this workspace, so a new computer can restore one).
pub fn list_backups(svc: &Service, st: &GoogleState, kind: AppKind, user_id: &str) -> Result<Vec<DriveFile>> {
    let s = Session::open(svc, st, kind, user_id)?;
    // By name, not by this install's id or folder: a new computer (a new
    // instance id, a new folder) must find the backups another one made.
    // drive.file shows only files Teambrew made; the tag check below keeps
    // only its backups.
    // Both names: backups made before the rename to Teambrew start with
    // crewline-backup-.
    let mut files = Vec::new();
    for prefix in [crate::ops::backup::BACKUP_PREFIX, crate::ops::backup::OLD_BACKUP_PREFIX] {
        let q = format!("name contains '{prefix}' and trashed = false");
        for f in s.g.drive_list(&s.token, &q).map_err(|e| s.fail(e))? {
            if !files.iter().any(|x: &DriveFile| x.id == f.id) {
                files.push(f);
            }
        }
    }
    // And whatever is in this install's own Backups folder.
    let row = svc.store().read(|c| drive_row(c, user_id))?;
    if let Some(folder) = row.backups_folder_id {
        let q = format!("{} in parents and trashed = false", q_lit(&folder));
        for f in s.g.drive_list(&s.token, &q).map_err(|e| s.fail(e))? {
            if !files.iter().any(|x| x.id == f.id) {
                files.push(f);
            }
        }
    }
    files.retain(|f| f.name.ends_with(BACKUP_SUFFIX) && f.app_properties.contains_key(TAG_BACKUP));
    files.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(files)
}

/// Downloads one backup from Drive and decrypts it into `dest` (a plain
/// backup archive, for the restore flow and its checks of hostile files).
/// `key` is a key from an exported key file; without it, this install's own.
#[allow(clippy::too_many_arguments)]
pub fn fetch_backup(
    svc: &Service,
    st: &GoogleState,
    kind: AppKind,
    dir: &Path,
    user_id: &str,
    file_id: &str,
    key: Option<[u8; 32]>,
    dest: &Path,
) -> Result<String> {
    let s = Session::open(svc, st, kind, user_id)?;
    let f = s.g.drive_get(&s.token, file_id).map_err(|e| s.fail(e))?;
    if f.trashed || !f.name.ends_with(BACKUP_SUFFIX) || !f.app_properties.contains_key(TAG_BACKUP) {
        return Err(Error::Refused("That is not one of Teambrew's backups in Google Drive.".into()));
    }
    let key = match key {
        Some(k) => k,
        None => crypt::backup_key(dir)?,
    };
    let scratch = Scratch::new(dir, "download")?;
    let enc = scratch.0.join("backup.crwl");
    s.g.drive_download(&s.token, file_id, &enc, MAX_DOWNLOAD).map_err(|e| s.fail(e))?;
    crypt::decrypt_file(&key, &enc, dest)?;
    Ok(f.name.trim_end_matches(BACKUP_SUFFIX).to_string() + ".tar")
}

// ---- Disconnect ----

/// Disconnect Google Drive: Drive turns off; the files and their records
/// stay. With Calendar off too, the whole link goes, as Disconnect does,
/// and Teambrew's access is revoked at Google. Backups that used this
/// person's Drive stop.
pub fn disconnect(svc: &Service, st: &GoogleState, kind: AppKind, actor: &Actor, user_id: &str) -> Result<String> {
    let _one = st.drive_busy.lock().unwrap_or_else(|e| e.into_inner());
    let l = svc
        .store()
        .read(|c| drive_link(c, user_id))?
        .ok_or_else(|| Error::Refused("Google Drive is not connected.".into()))?;
    let settings = svc.store().read(backup_settings)?;
    if settings.user_id.as_deref() == Some(user_id) {
        let keep = settings.keep;
        svc.command(actor, None, |w| cal::drive_backup_set(w, None, keep))?;
    }
    if l.calendar_on {
        svc.command(actor, None, |w| cal::link_drive_off(w, &l.id))?;
        Ok("Google Drive is disconnected. The files Teambrew saved stay in your Google Drive. Teambrew keeps its access for Google Calendar.".into())
    } else {
        let out = push::disconnect(svc, st, kind, actor, &l.id, "disconnected")?;
        if out.pending {
            return Ok("Teambrew couldn't reach Google, so it hasn't revoked its access yet; it does so as soon as Google answers. The files stay in your Google Drive.".into());
        }
        Ok("Google Drive is disconnected and Teambrew's access is revoked. The files Teambrew saved stay in your Google Drive.".into())
    }
}

// ---- The scheduler ----

/// One pass of the Drive worker: the newest local backup goes to Drive
/// when it isn't there yet, and weekly reports are saved on Mondays.
/// Errors are kept for the screens; nothing here panics.
pub fn tick(svc: &Service, st: &GoogleState, kind: AppKind, dir: &Path, today: chrono::NaiveDate) {
    if check_writable(svc).is_err() {
        return;
    }
    if let Ok(settings) = svc.store().read(backup_settings)
        && settings.user_id.is_some()
        && let Some(local) = backup::last_backup(dir)
    {
        let name = local.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let waiting = settings
            .last_error_at
            .as_deref()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .is_some_and(|t| chrono::Utc::now().signed_duration_since(t) < RETRY_AFTER);
        if settings.last_uploaded.as_deref() != Some(name.as_str())
            && !waiting
            && let Err(e) = backup_now(svc, st, kind, dir, false)
        {
            eprintln!("teambrew: google drive backup: {e}");
        }
    }
    if let Err(e) = weekly(svc, st, kind, today) {
        eprintln!("teambrew: google drive weekly report: {e}");
    }
}

/// The Monday of `day`'s week.
pub fn monday_of(day: chrono::NaiveDate) -> chrono::NaiveDate {
    use chrono::Datelike;
    day - chrono::Duration::days(day.weekday().num_days_from_monday() as i64)
}

/// The weekly Done report (last Monday to Sunday), saved once a week, on
/// the first pass on or after Monday, for everyone who turned it on.
pub fn weekly(svc: &Service, st: &GoogleState, kind: AppKind, today: chrono::NaiveDate) -> Result<usize> {
    let monday = monday_of(today);
    let due: Vec<String> = svc.store().read(|c| {
        let mut s = c.prepare(
            "SELECT d.user_id FROM google_drive d JOIN google_link l ON l.user_id = d.user_id
               JOIN user u ON u.id = d.user_id
              WHERE d.weekly_report = 1 AND l.drive_on = 1 AND l.status != 'reconnect'
                AND u.deleted_at IS NULL AND u.disabled = 0 AND u.role != 'guest'
                AND (d.last_weekly IS NULL OR d.last_weekly < ?1)",
        )?;
        Ok(s.query_map([monday.to_string()], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    })?;
    let mut n = 0;
    for uid in due {
        let from = (monday - chrono::Duration::days(7)).to_string();
        let to = (monday - chrono::Duration::days(1)).to_string();
        let actor = Actor { user_id: Some(uid.clone()), via: Via::System, agent: None };
        // Each person's weekly report counts what their own Reports may,
        // and is saved only for someone whose access takes in exports.
        let report = svc.store().read(|c| {
            use crate::features::server::roles::{self, Area};
            if roles::check_area(c, Some(&uid), Area::Exports).is_err() {
                return Ok(None);
            }
            let reach = roles::actor_reach_in(c, Some(&uid), Area::Reports)?;
            crate::features::calendar::report::done_report_in(c, &from, &to, today, &reach).map(Some)
        })?;
        let Some(report) = report else { continue };
        let html = crate::features::calendar::report::done_html(&report);
        let csv = crate::features::calendar::report::done_csv(&report)?;
        let base = format!("teambrew-done-{from}-to-{to}");
        let r = save(svc, st, kind, &actor, "report", &format!("{base}.html"), "text/html", html.as_bytes())
            .and_then(|_| save(svc, st, kind, &actor, "report", &format!("{base}.csv"), "text/csv", csv.as_bytes()));
        let at = monday.to_string();
        let err = r.as_ref().err().map(|e| e.to_string());
        svc.store().write(|tx| {
            if err.is_none() {
                tx.execute(
                    "UPDATE google_drive SET last_weekly = ?1, last_error = NULL WHERE user_id = ?2",
                    params![at, uid],
                )?;
            } else {
                tx.execute("UPDATE google_drive SET last_error = ?1 WHERE user_id = ?2", params![err, uid])?;
            }
            Ok(())
        })?;
        if r.is_ok() {
            n += 1;
        }
    }
    Ok(n)
}

/// Turns the weekly report on or off; turned on, the first one is next
/// Monday's (last week's is not saved at once).
pub fn set_weekly(svc: &Service, actor: &Actor, on: bool, today: chrono::NaiveDate) -> Result<()> {
    let uid = actor.user_id.clone().ok_or_else(|| Error::Refused("Set up the workspace first".into()))?;
    check_writable(svc)?;
    svc.store()
        .read(|c| drive_link(c, &uid))?
        .ok_or_else(|| Error::Refused("Google Drive is not connected.".into()))?;
    let u2 = uid.clone();
    svc.command(actor, None, move |w| cal::drive_weekly_set(w, &u2, on))?;
    if on {
        let monday = monday_of(today).to_string();
        svc.store().write(|tx| {
            tx.execute(
                "UPDATE google_drive SET last_weekly = ?1 WHERE user_id = ?2 AND (last_weekly IS NULL OR last_weekly < ?1)",
                params![monday, uid],
            )?;
            Ok(())
        })?;
    }
    Ok(())
}

/// Starts the Drive worker for this app (once): backups after each local
/// backup, and the weekly reports. Its own task, so a long upload never
/// holds up Google Calendar.
pub fn start(app: &std::sync::Arc<crate::api::App>) {
    let st = &app.slices.calendar.google;
    if st.drive_worker_started.swap(true, Ordering::SeqCst) {
        return;
    }
    if tokio::runtime::Handle::try_current().is_err() {
        st.drive_worker_started.store(false, Ordering::SeqCst);
        return;
    }
    // A weak handle: the worker never keeps the app (and its data-folder
    // lock) alive; it stops once the app is gone.
    let weak = std::sync::Arc::downgrade(app);
    tokio::spawn(async move {
        loop {
            let Some(app) = weak.upgrade() else { return };
            let poll = app.slices.calendar.google.timing().poll;
            if let Some(svc) = app.service() {
                let kind = app.kind;
                let weak2 = std::sync::Arc::downgrade(&app);
                let _ = tokio::task::spawn_blocking(move || {
                    let Some(app) = weak2.upgrade() else { return };
                    let dir = super::data_dir(svc.store());
                    let tz = svc.store().read(crate::service::query::workspace).ok().flatten().map(|w| w.timezone);
                    let zone = crate::features::release_ops::when::person_zone(None, tz.as_deref());
                    let today = chrono::Utc::now().with_timezone(&zone).date_naive();
                    tick(&svc, &app.slices.calendar.google, kind, &dir, today);
                })
                .await;
            }
            drop(app);
            tokio::time::sleep(poll).await;
        }
    });
}

/// Who may run the workspace's backups to Drive: its owners and admins.
pub fn may_back_up(c: &Connection, actor: &Actor) -> Result<()> {
    use crate::features::server::roles::{WsRole, check_workspace};
    check_workspace(c, actor, WsRole::Admin)
}

/// A JSON summary of a person's Drive, for the screens.
pub fn status(c: &Connection, actor: &Actor, kind: AppKind) -> Result<Value> {
    let uid = actor.user_id.clone().unwrap_or_default();
    let link = push::link_of_user(c, &uid)?;
    let row = drive_row(c, &uid)?;
    let admin = may_back_up(c, actor).is_ok();
    let settings = backup_settings(c)?;
    let backup_email: Option<String> = match &settings.user_id {
        Some(u) => {
            c.query_row("SELECT google_email FROM google_link WHERE user_id = ?1", [u], |r| r.get(0)).optional()?
        }
        None => None,
    };
    let backup_name: Option<String> = match &settings.user_id {
        Some(u) => c.query_row("SELECT name FROM user WHERE id = ?1", [u], |r| r.get(0)).optional()?,
        None => None,
    };
    let last_error: Option<String> = c
        .query_row("SELECT last_error FROM google_drive WHERE user_id = ?1", [&uid], |r| r.get(0))
        .optional()?
        .flatten();
    Ok(json!({
        "mode": if kind == AppKind::Server { "server" } else { "desktop" },
        "connected": link.as_ref().is_some_and(|l| l.drive_on),
        "link": link.as_ref().map(|l| json!({
            "google_email": l.google_email,
            "status": l.status,
            "calendar_on": l.calendar_on,
            "drive_on": l.drive_on,
        })),
        "folder_url": row.folder_id.as_ref().map(|id| format!("https://drive.google.com/drive/folders/{id}")),
        "weekly_report": row.weekly_report,
        "last_weekly": row.last_weekly,
        "last_error": last_error,
        "can_back_up": admin,
        "backup": admin.then(|| json!({
            "on": settings.user_id.is_some(),
            "mine": settings.user_id.as_deref() == Some(uid.as_str()),
            "by": backup_name,
            "google_email": backup_email,
            "keep": settings.keep,
            "last_uploaded": settings.last_uploaded,
            "last_success_at": settings.last_success_at,
            "last_error": settings.last_error,
            "last_error_at": settings.last_error_at,
            "key_exported_at": settings.key_exported_at,
        })),
    }))
}
