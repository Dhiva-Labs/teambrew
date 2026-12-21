//! Desktop host lifecycle and LAN box initialisation (plan, 2.6, 2.7, 9.6, D16, D17):
//! - "Share on my network": converts a local desktop workspace into a desktop
//!   host under `<data>/hosted/` using the 2.4 import code, carrying over the
//!   owner's Claude tokens as `stdio` tokens and archiving the old local file.
//! - "Move this team to a server": seals the host, signs a `moved-to` notice
//!   (`MOVED_TO_CONTEXT`, distinct from `HELLO_CONTEXT`), and writes a sealed
//!   archive carrying credentials, secrets, CA and instance key.
//! - "Make this local only again" & `teambrew export --to-desktop`: produces
//!   a clean desktop database with credentials stripped and history kept,
//!   optionally re-creating the owner's tokens as `stdio` (section 10).
//! - "Take a separate local copy": forks a new `instance_id` with all
//!   credentials and tokens stripped.
//! - Self-fencing & "This computer is the host" (D17).
//! - `teambrew init --lan`: always-on LAN box with built-in TLS and an
//!   IP-address `public_url`.

use std::fs::{self, File};
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::backup::{BackupTrigger, configure_off_machine, run_host_backup};
use super::identity::{Epoch, InstanceKey, MovedToNotice, ProofOutcome, SignedHello, check_proof};
use super::net::{ApprovedNetwork, NetSource, PUBLIC_NETWORK_MESSAGE, SystemNet};
use super::service as lan_svc;
use super::tls::{CaOptions, TlsManager};
use crate::clock;
use crate::config::{self, Storage};
use crate::db::{self, Store};
use crate::error::{Error, Result, invalid};
use crate::features::moves::{address, bundle};
use crate::features::server::{crypto, secrets as ssecrets, store as sstore};
use crate::ops::{self, DataLock, backup, db_path, upgrade};
use crate::service::{Actor, Service, Via};

pub const HOSTED_SUBDIR: &str = "hosted";
pub const SEALED_PREFIX: &str = "teambrew-sealed-";
pub const FORK_PREFIX: &str = "teambrew-copy-";
pub const SETTING_LAN_BOX: &str = "lan_box";
pub const SETTING_RETIRED_NOTICE: &str = "lan_retired_notice";

/// `<data>/hosted`.
pub fn hosted_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(HOSTED_SUBDIR)
}

/// True when `data_dir` currently hosts a desktop-hosted team workspace.
pub fn is_hosted(data_dir: &Path) -> bool {
    let db = db_path(&hosted_dir(data_dir));
    if !db.exists() {
        return false;
    }
    db::connect_untrusted(&db)
        .ok()
        .and_then(|c| {
            let row: Option<(String, Option<String>, Option<String>)> = c
                .query_row("SELECT mode, hosted_by, lock FROM instance LIMIT 1", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()
                .ok()
                .flatten();
            row.map(|(m, h, lock)| {
                m == "server" && h.as_deref() == Some("desktop_app") && lock.as_deref() != Some("made_local")
            })
        })
        .unwrap_or(false)
}

/// Resolves which database file a desktop tool (`teambrew mcp`, desktop app)
/// should open for `data_dir`: `<data>/hosted/crewline.db` when actively
/// hosting, otherwise `<data>/crewline.db`.
pub fn active_desktop_db(data_dir: &Path) -> PathBuf {
    if is_hosted(data_dir) { db_path(&hosted_dir(data_dir)) } else { db_path(data_dir) }
}

/// Picks a free TCP port for the LAN listener: `requested`, or `DEFAULT_PORT`
/// (47300), or the first free port in `PORT_FALLBACK` (47301..=47309).
pub fn pick_port(requested: Option<u16>) -> Result<u16> {
    if let Some(p) = requested {
        if p == 0 {
            return Err(invalid("Port must be between 1 and 65535."));
        }
        if TcpListener::bind(("0.0.0.0", p)).is_ok() {
            return Ok(p);
        }
        return Err(Error::Refused(format!("Port {p} is already in use on this computer.")));
    }
    for p in std::iter::once(super::DEFAULT_PORT).chain(super::PORT_FALLBACK) {
        if TcpListener::bind(("0.0.0.0", p)).is_ok() {
            return Ok(p);
        }
    }
    Err(Error::Refused(format!(
        "Ports {} to {} are all in use on this computer.",
        super::DEFAULT_PORT,
        super::PORT_FALLBACK.end()
    )))
}

// ---------------------------------------------------------------------------
// Share on my network (2.7)

#[derive(Debug, Clone, Deserialize)]
pub struct ShareInput {
    pub email: String,
    pub password: String,
    /// Optional off-machine backup folder (USB drive or NAS share).
    #[serde(default)]
    pub backup_folder: Option<String>,
    /// Passphrase for encrypting secrets in off-machine backups.
    #[serde(default)]
    pub backup_passphrase: Option<String>,
    /// Optional explicit port (default: 47300, fallback 47301..=47309).
    #[serde(default)]
    pub port: Option<u16>,
    /// Optional label for the current network when approving it.
    #[serde(default)]
    pub network_label: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShareReport {
    pub hosted_dir: PathBuf,
    pub instance_id: String,
    pub workspace_name: String,
    pub owner_id: String,
    pub port: u16,
    pub ca_fingerprint: String,
    pub tokens_carried_over: usize,
    pub pending_invites: usize,
    pub old_file_backup: PathBuf,
    pub approved_network: Option<ApprovedNetwork>,
    pub off_machine_configured: bool,
}

/// Converts a desktop workspace in `data_dir` into a desktop host in
/// `<data>/hosted/` using the 2.4 import code:
/// 1. Refuses cloud-sync data dirs and Public networks.
/// 2. Validates email, password, and optional off-machine backup folder.
/// 3. Archives the old desktop DB as a backup archive in `<data>/backups/`.
/// 4. Runs the 2.4 import into `<data>/hosted/crewline.db` (`hosted_by = 'desktop_app'`).
/// 5. Sets the owner's email & Argon2id password, carries over the owner's
///    active Claude tokens with channel forced to `stdio`.
/// 6. Creates `secrets.json`, per-instance CA + leaf, Ed25519 instance key.
/// 7. Approves the current network, sets `sharing = 'on'`, takes an initial
///    host backup, and removes the old live `<data>/crewline.db`.
pub fn share_on_network(data_dir: &Path, input: &ShareInput, net_source: &dyn NetSource) -> Result<ShareReport> {
    config::prepare_data_dir(data_dir)?;
    let storage = Storage::inspect(data_dir);
    if let Some(tool) = storage.sync_tool {
        return Err(Error::Refused(format!(
            "This workspace is inside a {tool} folder. Move it out of {tool} before sharing on your network."
        )));
    }
    if net_source.is_public_network() {
        return Err(Error::Refused(PUBLIC_NETWORK_MESSAGE.into()));
    }
    let email = crate::features::moves::service::check_email(&input.email)?;
    crypto::check_password_rules(&input.password)?;

    let backup_folder = input.backup_folder.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    if let Some(folder) = &backup_folder {
        super::backup::check_off_machine_folder(data_dir, folder)?;
        if input.backup_passphrase.as_deref().map(str::trim).unwrap_or("").len() < 8 {
            return Err(invalid("Use a backup passphrase of at least 8 characters for off-machine backups."));
        }
    }

    let src_db = db_path(data_dir);
    if !src_db.exists() {
        return Err(Error::Refused("There is no local desktop workspace to share here.".into()));
    }
    {
        let c = db::connect(&src_db)?;
        upgrade::check_open_file(&c, "desktop")?;
        if let Some(lock) = crate::features::moves::lock_state(&c)? {
            return Err(Error::Refused(format!(
                "This workspace is locked ({}) and cannot be shared directly.",
                lock.reason
            )));
        }
    }

    let port = pick_port(input.port)?;

    // Read owner's active API tokens before conversion (hashes only; never raw secrets).
    let (owner_id_src, owner_tokens) = {
        let c = db::connect(&src_db)?;
        let oid: String = c
            .query_row("SELECT id FROM user WHERE role = 'owner' AND deleted_at IS NULL LIMIT 1", [], |r| r.get(0))
            .map_err(|_| Error::Refused("This workspace has no owner yet. Finish first launch first.".into()))?;
        let toks = lan_svc::read_active_tokens(&c, &oid)?;
        (oid, toks)
    };

    // Keep the old desktop file as a backup archive before touching anything.
    let old_backup = backup::backup(data_dir, None)?;

    // Prepare a clean `<data>/hosted/` folder (backing up any prior archived hosted DB if present).
    let hosted = hosted_dir(data_dir);
    if db_path(&hosted).exists() {
        let _ = backup::backup(&hosted, None);
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{suffix}", db_path(&hosted).display()));
        }
    }
    config::prepare_data_dir(&hosted)?;

    // Run the 2.4 import code into `<data>/hosted/`.
    let hosted_lock = DataLock::try_acquire(&hosted)?;
    let import_actor = Actor { user_id: Some(owner_id_src.clone()), via: Via::App, agent: None };
    let imported = crate::features::moves::import_desktop_as(&hosted_lock, &old_backup.path, &import_actor)?;
    let owner_id = imported.owner_id.clone().unwrap_or(owner_id_src);

    // Mark as desktop_app host, set epoch 1, port, host_user_id, approved network.
    let snap = net_source.snapshot().unwrap_or_default();
    let approved_network = snap.current_network().map(|mut n| {
        n.label = input.network_label.clone().filter(|s| !s.trim().is_empty());
        n.approved_at = Some(clock::now());
        n
    });

    {
        let c = db::connect(&db_path(&hosted))?;
        c.pragma_update(None, "synchronous", "FULL")?;
        c.execute(
            "UPDATE instance SET hosted_by = 'desktop_app', epoch_counter = max(epoch_counter, 1),
                                 epoch_nonce = coalesce(epoch_nonce, ?1), highest_epoch_seen = max(highest_epoch_seen, 1)
             WHERE id = 1",
            [Epoch::random_nonce()],
        )?;
        lan_svc::set_host_user(&c, &owner_id)?;
        lan_svc::set_port(&c, port)?;
        lan_svc::set_sharing(&c, lan_svc::Sharing::On, None)?;
        if let Some(net) = &approved_network {
            lan_svc::approve_network(&c, net)?;
        }
    }

    // Set owner email + Argon2id password and carry over owner's Claude tokens as `stdio`.
    let pw_hash = crypto::hash_password(&input.password)?;
    let store = Store::open(&db_path(&hosted))?;
    store.set_synchronous_full()?;
    let svc = Service::new(Arc::new(store));
    let actor = Actor { user_id: Some(owner_id.clone()), via: Via::App, agent: None };
    let oid_c = owner_id.clone();
    let email_c = email.clone();
    let hash_c = pw_hash.clone();
    svc.command(&actor, None, move |w| lan_svc::cmd_set_host_owner_credentials(w, &oid_c, &email_c, &hash_c))?;

    let tokens_carried_over = if owner_tokens.is_empty() {
        0
    } else {
        let toks = owner_tokens;
        svc.command(&actor, None, move |w| lan_svc::cmd_carry_over_stdio_tokens(w, &toks))?
    };

    // Create secrets.json, per-instance CA + leaf, and Ed25519 instance key.
    let _secrets = ssecrets::load_or_create(&hosted)?;
    let tls = TlsManager::open_or_create(&hosted, &CaOptions::default())?;
    let _key = InstanceKey::load_or_create(&hosted)?;

    // Optional off-machine backup configuration.
    let mut off_machine_configured = false;
    if let (Some(folder), Some(pass)) = (&backup_folder, input.backup_passphrase.as_deref()) {
        configure_off_machine(data_dir, &hosted, &svc, folder, pass)?;
        off_machine_configured = true;
    }

    // Take the initial host backup (and off-machine encrypted copy if configured).
    let _ = run_host_backup(&hosted, &svc, BackupTrigger::Share)?;

    let instance_id: String =
        svc.store().read(|c| Ok(c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?))?;

    // Remove the old local live file now that hosted/ and its backup archive are safely on disk.
    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", src_db.display()));
    }
    drop(hosted_lock);

    Ok(ShareReport {
        hosted_dir: hosted,
        instance_id,
        workspace_name: imported.workspace_name,
        owner_id,
        port,
        ca_fingerprint: tls.ca_pin().display(),
        tokens_carried_over,
        pending_invites: imported.people_without_sign_in.len(),
        old_file_backup: old_backup.path,
        approved_network,
        off_machine_configured,
    })
}

// ---------------------------------------------------------------------------
// Move this team to a server (sealed archive + signed moved-to notice, 2.6 & 9.6)

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetiredNotice {
    /// "moved" or "made_local"
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    /// Signed with `MOVED_TO_CONTEXT` when `reason == "moved"` and an address
    /// was given (or empty address). Distinct from `HELLO_CONTEXT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<MovedToNotice>,
    pub at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SealedArchiveReport {
    pub path: PathBuf,
    pub file_name: String,
    pub bytes: u64,
    pub sealed_seq: i64,
    pub sealed_at: String,
    pub moved_to: Option<String>,
    pub notice: RetiredNotice,
}

/// Manifest of a sealed archive (compatible with `ops::backup::Manifest`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedManifest {
    pub format: u32,
    pub created_at: String,
    pub crewline_version: String,
    pub file: ops::FileInfo,
    pub kind: String,
    pub sealed_seq: i64,
    pub moved_to: Option<String>,
}

/// Seals a desktop host for "Move this team to a server":
/// 1. Locks and seals `instance` (`sealed_at`, `sealed_seq`, `lock = 'moved'`).
/// 2. Signs a `MovedToNotice` with `MOVED_TO_CONTEXT` using the host's Ed25519
///    instance key and stores it in `server_setting[SETTING_RETIRED_NOTICE]`.
/// 3. Writes a sealed archive in `<hosted>/exports/` containing `manifest.json`,
///    `crewline.db`, `secrets.json`, and `lan/*` (so restoring onto an
///    `init --lan` box keeps the CA and instance key and preserves pins!).
///
/// Calling this again on an already-sealed host re-writes the identical sealed
/// archive.
pub fn seal_for_server_move(
    hosted_dir: &Path,
    svc: &Service,
    actor: &Actor,
    moved_to: Option<&str>,
) -> Result<SealedArchiveReport> {
    let moved_to = match moved_to.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => Some(address::parse(m)?.origin),
        None => None,
    };
    let m2 = moved_to.clone();
    let (sealed_seq, sealed_at) = svc.command(actor, None, move |w| lan_svc::cmd_seal(w, m2.as_deref()))?;

    let (instance_id, epoch, final_moved_to) = svc.store().read(|c| {
        let id: String = c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
        let ep = sstore::epoch(c)?;
        let mt: Option<String> = c.query_row("SELECT moved_to FROM instance LIMIT 1", [], |r| r.get(0))?;
        Ok((id, Epoch { counter: ep.counter.max(0) as u64, nonce: ep.nonce }, mt))
    })?;

    let key = InstanceKey::load_or_create(hosted_dir)?;
    let signed_notice = final_moved_to.as_deref().map(|addr| key.sign_moved_to(&instance_id, &epoch, addr));
    let retired = RetiredNotice {
        reason: "moved".into(),
        moved_to: final_moved_to.clone(),
        notice: signed_notice,
        at: sealed_at.clone(),
    };
    let val = serde_json::to_value(&retired)?;
    svc.store().write(|tx| sstore::set_setting(tx, SETTING_RETIRED_NOTICE, &val))?;

    // Write the sealed archive to `<hosted>/exports/`.
    let stamp = clock::stamp();
    let exports = hosted_dir.join("exports");
    fs::create_dir_all(&exports)?;
    let file_name = format!("{SEALED_PREFIX}{stamp}.tar");
    let dest = exports.join(&file_name);
    let tmp_db = exports.join(format!(".{SEALED_PREFIX}{stamp}.db.tmp"));
    let conn = db::connect(&db_path(hosted_dir))?;
    ops::vacuum_into(&conn, &tmp_db)?;
    let info = ops::file_info(&conn)?;
    drop(conn);

    let manifest = SealedManifest {
        format: 1,
        created_at: clock::now(),
        crewline_version: upgrade::VERSION.to_string(),
        file: info,
        kind: "sealed".into(),
        sealed_seq,
        moved_to: final_moved_to.clone(),
    };
    let tmp_tar = dest.with_extension("tar.tmp");
    let now = chrono::Utc::now().timestamp().max(0) as u64;
    let write_res = (|| -> Result<()> {
        let f = File::create(&tmp_tar)?;
        config::tighten_file(&tmp_tar)?;
        let mut tar = tar::Builder::new(f);
        let add = |tar: &mut tar::Builder<File>, name: &str, bytes: &[u8]| -> Result<()> {
            let mut h = tar::Header::new_gnu();
            h.set_size(bytes.len() as u64);
            h.set_mode(0o600);
            h.set_mtime(now);
            h.set_cksum();
            tar.append_data(&mut h, name, bytes)?;
            Ok(())
        };
        add(&mut tar, backup::MANIFEST, &serde_json::to_vec_pretty(&manifest)?)?;
        {
            let mut dbf = File::open(&tmp_db)?;
            let mut h = tar::Header::new_gnu();
            h.set_size(dbf.metadata()?.len());
            h.set_mode(0o600);
            h.set_mtime(now);
            h.set_cksum();
            tar.append_data(&mut h, backup::ARCHIVE_DB, &mut dbf)?;
        }
        let sec = ssecrets::path(hosted_dir);
        if sec.exists() {
            add(&mut tar, backup::ARCHIVE_SECRETS, &fs::read(&sec)?)?;
        }
        for rel in backup::ARCHIVE_LAN_FILES {
            let p = hosted_dir.join(rel);
            if p.exists() {
                add(&mut tar, rel, &fs::read(&p)?)?;
            }
        }
        tar.into_inner()?.sync_all()?;
        Ok(())
    })();
    let _ = fs::remove_file(&tmp_db);
    write_res?;
    fs::rename(&tmp_tar, &dest)?;
    ops::fsync_dir(&exports);
    let bytes = fs::metadata(&dest)?.len();

    Ok(SealedArchiveReport {
        path: dest,
        file_name,
        bytes,
        sealed_seq,
        sealed_at,
        moved_to: final_moved_to,
        notice: retired,
    })
}

// ---------------------------------------------------------------------------
// Make this local only again (`teambrew export --to-desktop`) & Separate copy

#[derive(Debug, Clone, Serialize)]
pub struct TeammateImpact {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    pub role: String,
}

/// Lists the teammates who will lose access if this host is made local only.
pub fn local_only_impact(conn: &Connection) -> Result<Vec<TeammateImpact>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, email, role FROM user
          WHERE deleted_at IS NULL AND role <> 'owner' AND can_sign_in = 1
          ORDER BY name",
    )?;
    let rows = stmt
        .query_map([], |r| Ok(TeammateImpact { id: r.get(0)?, name: r.get(1)?, email: r.get(2)?, role: r.get(3)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, Serialize)]
pub struct ToDesktopReport {
    pub path: PathBuf,
    pub file_name: String,
    pub bytes: u64,
    pub events: i64,
    pub instance_id: String,
    pub tokens_preserved: usize,
}

/// Core exporter for `teambrew export --to-desktop`, "Make this local only
/// again", and "Take a separate local copy":
/// - Snapshots `src_db` into a clean desktop SQLite file.
/// - Strips every non-content table (credentials, sessions, invites, reset
///   links, server settings, API tokens, feed tokens, Google links, receipts).
/// - Resets `can_sign_in = 0` on all users (accounts become people without
///   sign-in), keeps all planning content and full activity history.
/// - Sets `mode = 'desktop'`, clears `hosted_by`, `lock`, `sealed_*`,
///   `sharing`, and assigns a fresh `instance_id` (when `new_instance_id`).
/// - Optionally re-creates the owner's active API tokens with `channel =
///   'stdio'` (section 10's named exception for "Make this local only again").
/// - VACUUMs so no deleted credentials remain in free pages.
pub fn export_db_to_desktop(
    src_db: &Path,
    dest_db: &Path,
    preserve_owner_stdio_tokens: bool,
    new_instance_id: bool,
) -> Result<(String, i64, usize)> {
    let src = db::connect(src_db)?;
    let owner_tokens = if preserve_owner_stdio_tokens {
        let oid: Option<String> = src
            .query_row("SELECT id FROM user WHERE role = 'owner' AND deleted_at IS NULL LIMIT 1", [], |r| r.get(0))
            .optional()?;
        match oid {
            Some(id) => lan_svc::read_active_tokens(&src, &id)?,
            None => vec![],
        }
    } else {
        vec![]
    };
    let tmp = dest_db.with_extension("desktop.tmp");
    let _ = fs::remove_file(&tmp);
    ops::vacuum_into(&src, &tmp)?;
    drop(src);

    let res = (|| -> Result<(String, i64, usize)> {
        let c = Connection::open(&tmp)?;
        c.pragma_update(None, "trusted_schema", "OFF")?;
        c.pragma_update(None, "foreign_keys", "OFF")?;
        let _ = bundle::strip(&c)?;
        lan_svc::clear_signin_on_export(&c)?;
        let iid = if new_instance_id {
            clock::new_id()
        } else {
            c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))
                .unwrap_or_else(|_| clock::new_id())
        };
        c.execute(
            "UPDATE instance SET mode = 'desktop', instance_id = ?1, hosted_by = NULL, host_user_id = NULL,
                                 sharing = 'off', sharing_paused_by = NULL, approved_networks = '[]',
                                 lan_port = NULL, lan_share_options = '{}',
                                 lock = NULL, moved_to = NULL, locked_at = NULL, lock_proof = NULL,
                                 sealed_at = NULL, sealed_seq = NULL,
                                 epoch_counter = 0, epoch_nonce = NULL, highest_epoch_seen = 0,
                                 advertise_name = 0
             WHERE id = 1",
            [&iid],
        )?;
        c.pragma_update(None, "foreign_keys", "ON")?;
        c.execute_batch("VACUUM")?;
        let _: String = c.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
        if !db::integrity_ok(&c, false)? {
            return Err(Error::Refused("Exported desktop workspace failed its integrity check.".into()));
        }
        let events: i64 = c.query_row("SELECT count(*) FROM activity_event", [], |r| r.get(0))?;
        drop(c);

        // If preserving owner's stdio tokens, insert them through Service::command so events are logged.
        let mut preserved = 0;
        if !owner_tokens.is_empty() {
            let store = Store::open(&tmp)?;
            let svc = Service::new(Arc::new(store));
            let oid = owner_tokens[0].user_id.clone();
            let actor = Actor { user_id: Some(oid), via: Via::App, agent: None };
            let toks = owner_tokens;
            preserved = svc.command(&actor, None, move |w| lan_svc::cmd_carry_over_stdio_tokens(w, &toks))?;
            drop(svc);
            let c2 = Connection::open(&tmp)?;
            let _: String = c2.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
        }
        Ok((iid, events, preserved))
    })();

    match res {
        Ok(ok) => {
            if let Some(p) = dest_db.parent() {
                fs::create_dir_all(p)?;
            }
            config::tighten_file(&tmp)?;
            fs::rename(&tmp, dest_db)?;
            for suffix in ["-wal", "-shm", "-journal"] {
                let _ = fs::remove_file(format!("{}{suffix}", tmp.display()));
            }
            Ok(ok)
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            for suffix in ["-wal", "-shm", "-journal"] {
                let _ = fs::remove_file(format!("{}{suffix}", tmp.display()));
            }
            Err(e)
        }
    }
}

/// `teambrew export --to-desktop`: writes a standalone desktop backup/bundle
/// archive (tar with `manifest.json` + `crewline.db`, mode = desktop, all
/// credentials stripped, history kept).
pub fn export_to_desktop_archive(
    src_dir: &Path,
    out: Option<&Path>,
    preserve_owner_stdio_tokens: bool,
    new_instance_id: bool,
    prefix: &str,
) -> Result<ToDesktopReport> {
    let src_db = if db_path(src_dir).exists() {
        db_path(src_dir)
    } else if db_path(&hosted_dir(src_dir)).exists() {
        db_path(&hosted_dir(src_dir))
    } else {
        return Err(Error::NotFound("workspace file"));
    };
    let stamp = clock::stamp();
    let folder = match out {
        Some(p) => p
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
        None => src_dir.join("exports"),
    };
    fs::create_dir_all(&folder)?;
    let dest = match out {
        Some(p) => p.to_path_buf(),
        None => folder.join(format!("{prefix}{stamp}.tar")),
    };
    let tmp_db = folder.join(format!(".{prefix}{stamp}.db.tmp"));
    let (iid, events, preserved) =
        export_db_to_desktop(&src_db, &tmp_db, preserve_owner_stdio_tokens, new_instance_id)?;

    let write_res = (|| -> Result<u64> {
        let info = ops::file_info(&db::connect_untrusted(&tmp_db)?)?;
        let manifest = backup::Manifest {
            format: 1,
            created_at: clock::now(),
            crewline_version: upgrade::VERSION.to_string(),
            file: info,
        };
        let tmp_tar = dest.with_extension("tar.tmp");
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        {
            let f = File::create(&tmp_tar)?;
            config::tighten_file(&tmp_tar)?;
            let mut tar = tar::Builder::new(f);
            let mbytes = serde_json::to_vec_pretty(&manifest)?;
            let mut h = tar::Header::new_gnu();
            h.set_size(mbytes.len() as u64);
            h.set_mode(0o600);
            h.set_mtime(now);
            h.set_cksum();
            tar.append_data(&mut h, backup::MANIFEST, mbytes.as_slice())?;
            let mut dbf = File::open(&tmp_db)?;
            let mut h = tar::Header::new_gnu();
            h.set_size(dbf.metadata()?.len());
            h.set_mode(0o600);
            h.set_mtime(now);
            h.set_cksum();
            tar.append_data(&mut h, backup::ARCHIVE_DB, &mut dbf)?;
            tar.into_inner()?.sync_all()?;
        }
        fs::rename(&tmp_tar, &dest)?;
        ops::fsync_dir(&folder);
        Ok(fs::metadata(&dest)?.len())
    })();
    let _ = fs::remove_file(&tmp_db);
    let bytes = write_res?;
    Ok(ToDesktopReport {
        file_name: dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        path: dest,
        bytes,
        events,
        instance_id: iid,
        tokens_preserved: preserved,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct MakeLocalReport {
    pub hosted_backup: PathBuf,
    pub desktop_db: PathBuf,
    pub tokens_preserved: usize,
    pub teammates_affected: Vec<TeammateImpact>,
    pub notice: RetiredNotice,
}

/// "Make this local only again" (plan 2.6):
/// 1. Lists teammates who lose access.
/// 2. Takes a backup archive of the hosted workspace.
/// 3. Converts hosted DB to a new local desktop DB at `<data>/crewline.db`
///    with credentials stripped, history kept, and owner's tokens re-created
///    with `channel = 'stdio'`.
/// 4. Marks hosted DB as `made_local` and stores a retired notice
///    ("This workspace is no longer shared").
pub fn make_local_only(data_dir: &Path, svc: &Service, actor: &Actor) -> Result<MakeLocalReport> {
    let hosted = hosted_dir(data_dir);
    let teammates_affected = svc.store().read(local_only_impact)?;
    let hosted_backup = run_host_backup(&hosted, svc, BackupTrigger::Stop)?.local_path;

    let desktop_db = db_path(data_dir);
    let (_, _, tokens_preserved) = export_db_to_desktop(&db_path(&hosted), &desktop_db, true, true)?;

    svc.command(actor, None, lan_svc::cmd_mark_made_local)?;
    let notice = RetiredNotice { reason: "made_local".into(), moved_to: None, notice: None, at: clock::now() };
    let val = serde_json::to_value(&notice)?;
    svc.store().write(|tx| sstore::set_setting(tx, SETTING_RETIRED_NOTICE, &val))?;

    Ok(MakeLocalReport { hosted_backup, desktop_db, tokens_preserved, teammates_affected, notice })
}

#[derive(Debug, Clone, Serialize)]
pub struct SeparateCopyReport {
    /// True when the fork became this computer's own local workspace (from a
    /// locked host); false when saved as a downloadable file (from a sharing
    /// host so sharing carries on).
    pub opened_locally: bool,
    pub instance_id: String,
    pub file_name: Option<String>,
    pub path: PathBuf,
    pub bytes: u64,
    pub previous_backup: Option<PathBuf>,
}

/// "Take a separate local copy" (plan 2.6):
/// A fork with a brand-new `instance_id` and every credential & token stripped
/// (Claude needs a new token from the fork's Connect Claude screen).
/// - From a locked/sealed/superseded desktop host: backs up the locked hosted
///   file, opens the fork as `<data>/crewline.db`, marks hosted as retired.
/// - From a sharing desktop host: writes a workspace archive to `<hosted>/exports/`
///   and sharing carries on uninterrupted.
pub fn separate_local_copy(data_dir: &Path, svc: &Service, actor: &Actor) -> Result<SeparateCopyReport> {
    let hosted = hosted_dir(data_dir);
    let locked = svc.store().read(crate::features::moves::lock_state)?.is_some();
    if locked {
        let prev = run_host_backup(&hosted, svc, BackupTrigger::Stop)?.local_path;
        let desktop_db = db_path(data_dir);
        let (iid, _, _) = export_db_to_desktop(&db_path(&hosted), &desktop_db, false, true)?;
        let _ = svc.command(actor, None, lan_svc::cmd_mark_made_local);
        let bytes = fs::metadata(&desktop_db)?.len();
        Ok(SeparateCopyReport {
            opened_locally: true,
            instance_id: iid,
            file_name: None,
            path: desktop_db,
            bytes,
            previous_backup: Some(prev),
        })
    } else {
        let rep = export_to_desktop_archive(&hosted, None, false, true, FORK_PREFIX)?;
        Ok(SeparateCopyReport {
            opened_locally: false,
            instance_id: rep.instance_id,
            file_name: Some(rep.file_name),
            path: rep.path,
            bytes: rep.bytes,
            previous_backup: None,
        })
    }
}

// ---------------------------------------------------------------------------
// Self-fencing & "This computer is the host" (2.7, D17)

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum FenceResult {
    /// Verified higher-epoch hello signed by our own key: stopped sharing & locked.
    Superseded { epoch: Epoch },
    /// Equal counter, different random part: two computers claim this team.
    TwoClaims { epoch: Epoch },
    /// Verified, but not newer than us.
    NotNewer,
    /// Invalid signature, wrong key, wrong instance_id, or wrong context: ignored!
    Ignored { reason: String },
}

/// Checks a signed hello shown by a client (or duplicate advertiser) against
/// this host's own Ed25519 instance key. Only a verified hello with a higher
/// epoch stops sharing and locks this host as `superseded`.
pub fn apply_fence(hosted_dir: &Path, svc: &Service, proof: &SignedHello) -> Result<FenceResult> {
    let key = InstanceKey::load(hosted_dir)?;
    let (own_id, own_epoch) = svc.store().read(|c| {
        let id: String = c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
        let ep = sstore::epoch(c)?;
        Ok((id, Epoch { counter: ep.counter.max(0) as u64, nonce: ep.nonce }))
    })?;
    match check_proof(&key.public_key(), &own_id, &own_epoch, proof) {
        ProofOutcome::Superseded(v) => {
            let proof_json = serde_json::to_string(proof)?;
            let counter = v.epoch.counter;
            let system = Actor { user_id: None, via: Via::System, agent: None };
            svc.command(&system, None, move |w| lan_svc::cmd_supersede(w, &proof_json, counter))?;
            Ok(FenceResult::Superseded { epoch: v.epoch })
        }
        ProofOutcome::TwoClaims => {
            let counter = proof.epoch.counter;
            svc.store().write(|tx| {
                lan_svc::saw_epoch(tx, counter)?;
                Ok(())
            })?;
            Ok(FenceResult::TwoClaims { epoch: proof.epoch.clone() })
        }
        ProofOutcome::NotNewer => Ok(FenceResult::NotNewer),
        ProofOutcome::Invalid(e) => Ok(FenceResult::Ignored { reason: e.to_string() }),
    }
}

/// "This computer is the host" (plan 2.7): bumps the epoch above both the
/// current counter and `highest_epoch_seen`, draws a new random nonce, and
/// clears a `superseded` lock when confirmed. Refuses on a sealed host.
pub fn claim_host(svc: &Service, actor: &Actor, confirm_unlock: bool) -> Result<Epoch> {
    svc.command(actor, None, move |w| lan_svc::cmd_claim_host(w, confirm_unlock))
}

// ---------------------------------------------------------------------------
// Always-on LAN box: `teambrew init --lan` (plan 2.2, 2.7)

#[derive(Debug, Clone, Serialize)]
pub struct InitLanReport {
    pub data_dir: PathBuf,
    pub public_url: String,
    pub ip: IpAddr,
    pub port: u16,
    pub ca_fingerprint: String,
    pub ca_sha256: String,
    pub instance_id: String,
    pub local_name: Option<String>,
}

/// Initialises an always-on Linux LAN box (`teambrew init --lan`):
/// - Picks a private IP (given `ip`, or the default interface's private IP).
/// - Picks a port (given `port`, or `DEFAULT_PORT` / fallback).
/// - Sets `public_url = https://<ip>:<port>` and `server_setting["lan_box"] = true`.
/// - Creates a server-mode database (`hosted_by = 'service'`), `secrets.json`,
///   per-instance name-constrained CA, leaf for `<ip>` and `<hostname>.local`,
///   and Ed25519 instance key.
pub fn init_lan_box(data_dir: &Path, ip: Option<IpAddr>, port: Option<u16>) -> Result<InitLanReport> {
    config::prepare_data_dir(data_dir)?;
    let chosen_ip = match ip {
        Some(a) => {
            super::listener::check_bind_ip(a, true)?;
            a
        }
        None => {
            let snap = SystemNet.snapshot().map_err(|e| Error::Refused(format!("could not read interfaces: {e}")))?;
            let gw_iface = snap.gateway.as_ref().map(|g| g.iface.as_str());
            // Prefer a private IPv4 on the default-route interface, then any up private non-loopback IP.
            let mut candidates: Vec<IpAddr> = Vec::new();
            for i in &snap.interfaces {
                if !i.up || i.kind == super::net::IfaceKind::Loopback {
                    continue;
                }
                if gw_iface.is_some_and(|g| g == i.name) {
                    for a in &i.addrs {
                        if super::net::is_private(a.ip, false) {
                            candidates.push(a.ip);
                        }
                    }
                }
            }
            if candidates.is_empty() {
                for i in &snap.interfaces {
                    if !i.up || i.kind == super::net::IfaceKind::Loopback {
                        continue;
                    }
                    for a in &i.addrs {
                        if super::net::is_private(a.ip, false) {
                            candidates.push(a.ip);
                        }
                    }
                }
            }
            candidates.iter().copied().find(|a| a.is_ipv4()).or_else(|| candidates.first().copied()).ok_or_else(
                || {
                    Error::Refused(
                        "No private network address was found on this machine. Pass --ip <private-ip>.".into(),
                    )
                },
            )?
        }
    };
    let chosen_port = pick_port(port)?;
    let url_host = super::join::url_host(&chosen_ip.to_string());
    let public_url = format!("https://{url_host}:{chosen_port}");

    let lock = DataLock::try_acquire(data_dir)?;
    let store = crate::features::server::open::open_server(&lock)?;
    let _secrets = ssecrets::load_or_create(data_dir)?;

    let local_name = super::tls::local_hostname();
    let tls = TlsManager::open_or_create(data_dir, &CaOptions::default())?;
    let mut leaf_names = vec![chosen_ip.to_string()];
    if let Some(n) = &local_name {
        leaf_names.push(n.clone());
    }
    tls.ensure_leaf(&leaf_names)?;
    let _key = InstanceKey::load_or_create(data_dir)?;

    let instance_id: String = store.write(|tx| {
        lan_svc::set_port(tx, chosen_port)?;
        sstore::set_setting(tx, "public_url", &json!(public_url))?;
        sstore::set_setting(tx, SETTING_LAN_BOX, &json!(true))?;
        sstore::set_setting(tx, "lan_box_ip", &json!(chosen_ip.to_string()))?;
        Ok(tx.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?)
    })?;
    drop(store);
    drop(lock);

    Ok(InitLanReport {
        data_dir: data_dir.to_path_buf(),
        public_url,
        ip: chosen_ip,
        port: chosen_port,
        ca_fingerprint: tls.ca_pin().display(),
        ca_sha256: tls.ca_pin().to_hex(),
        instance_id,
        local_name,
    })
}

/// Checks if a server data directory is configured as an `init --lan` box.
pub fn is_lan_box(conn: &Connection) -> bool {
    sstore::setting(conn, SETTING_LAN_BOX).ok().flatten().and_then(|v| v.as_bool()).unwrap_or(false)
}

/// Resolves the socket address a LAN box should bind to (its configured IP + port).
pub fn lan_box_bind(conn: &Connection, fallback: SocketAddr) -> SocketAddr {
    let ip = sstore::setting(conn, "lan_box_ip")
        .ok()
        .flatten()
        .and_then(|v| v.as_str().and_then(|s| s.parse::<IpAddr>().ok()));
    let port = lan_svc::load(conn).ok().and_then(|l| l.port);
    match (ip, port) {
        (Some(ip), Some(port)) => SocketAddr::new(ip, port),
        _ => fallback,
    }
}
