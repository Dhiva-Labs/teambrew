//! Desktop host backups and host restore (plan, 2.7 and 9.6):
//! - Local backups in `<hosted>/backups/` include `manifest.json`,
//!   `crewline.db`, `secrets.json`, and the LAN keys (`lan/ca.key.pem`,
//!   `lan/ca.cert.pem`, `lan/instance.key.pem`, `lan/tls.json`).
//! - Off-machine copies go to a user-chosen folder (USB drive, NAS share).
//!   Cloud-sync folders (Dropbox, OneDrive, Syncthing, Google Drive, iCloud,
//!   Nextcloud, pCloud) are refused because the archive carries secrets.
//!   Off-machine copies keep `crewline.db` readable and encrypt the secrets
//!   bundle (`secrets.enc`) with Argon2id + ChaCha20-Poly1305 under the
//!   passphrase set at Share.
//! - Retention: the last 14 daily backups (first of each day) plus the last
//!   5 taken at launch or stop.
//! - Restoring a host archive onto another desktop offers "The old computer
//!   is switched off or wiped" (keys kept, pins hold) vs "It was lost or
//!   stolen" (CA and instance key rotated, everyone signed out, owner stdio
//!   tokens revoked, Google link disconnected, fresh invite links).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::identity::InstanceKey;
use super::tls::{CaOptions, LAN_DIR, TlsManager, write_private};
use crate::clock;
use crate::config;
use crate::db::{self, Store, migrate};
use crate::error::{Error, Result, invalid};
use crate::features::server::{auth, crypto, secrets as ssecrets, service as sservice, store as sstore};
use crate::ops::{self, DataLock, backup, db_path, restore, upgrade};
use crate::service::{Actor, Service, Via};

pub const KEEP_DAILY: usize = 14;
pub const KEEP_SESSION: usize = 5;
pub const SETTING_OFF_MACHINE: &str = "off_machine_backup";
pub const SECRETS_KEY_OFF_MACHINE: &str = "off_machine_backup_kdf";
pub const SECRETS_ENC_FORMAT: &str = "teambrew-secrets-enc-v1";
pub const HOST_BACKUP_PREFIX: &str = "teambrew-host-";

/// Why a host backup was taken (determines retention bucket).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupTrigger {
    Daily,
    Launch,
    Stop,
    Manual,
    Share,
}

impl BackupTrigger {
    fn tag(self) -> &'static str {
        match self {
            BackupTrigger::Daily | BackupTrigger::Manual | BackupTrigger::Share => "daily",
            BackupTrigger::Launch => "launch",
            BackupTrigger::Stop => "stop",
        }
    }
}

/// Stored in `server_setting["off_machine_backup"]` (no secrets).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OffMachineSetting {
    pub folder: String,
    pub configured_at: String,
    #[serde(default)]
    pub last_copied_at: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

/// Stored in `<hosted>/secrets.json` under `other[SECRETS_KEY_OFF_MACHINE]`:
/// derived 32-byte encryption key + salt/params so automatic backups encrypt
/// without storing the plaintext passphrase.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DerivedBackupKey {
    salt_b64: String,
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
    key_b64: String,
}

/// What is encrypted inside `secrets.enc`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretsBundle {
    #[serde(default)]
    pub secrets_json: Option<String>,
    #[serde(default)]
    pub ca_key_pem: Option<String>,
    #[serde(default)]
    pub ca_cert_pem: Option<String>,
    #[serde(default)]
    pub instance_key_pem: Option<String>,
    #[serde(default)]
    pub tls_json: Option<String>,
}

/// On-disk envelope of `secrets.enc` inside an off-machine archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct EncryptedSecretsEnvelope {
    format: String,
    algorithm: String,
    salt_b64: String,
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
    nonce_b64: String,
    ciphertext_b64: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostBackupReport {
    pub local_path: PathBuf,
    pub off_machine_path: Option<PathBuf>,
    pub off_machine_error: Option<String>,
    pub bytes: u64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostBackupStatus {
    pub last_at: Option<String>,
    pub banner: bool,
    pub local_folder: String,
    pub off_machine: Option<OffMachineSetting>,
    pub reminder: bool,
}

fn kdf_params() -> (u32, u32, u32) {
    // 19 MiB, 2 iterations, 1 lane (Argon2id recommended minimum, fast enough for laptops & tests).
    (19 * 1024, 2, 1)
}

fn derive_key(passphrase: &str, salt: &[u8], m_cost: u32, t_cost: u32, p_cost: u32) -> Result<[u8; 32]> {
    let params = Params::new(m_cost, t_cost, p_cost, Some(32))
        .map_err(|e| Error::Refused(format!("invalid KDF parameters: {e}")))?;
    let a2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    a2.hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|e| Error::Refused(format!("could not derive backup key: {e}")))?;
    Ok(out)
}

/// Checks that `folder` is acceptable for off-machine host backups:
/// must not be inside a cloud-sync folder and must not be inside `data_dir`.
pub fn check_off_machine_folder(data_dir: &Path, folder: &Path) -> Result<PathBuf> {
    if folder.as_os_str().is_empty() {
        return Err(invalid("Choose a backup folder (such as a USB drive or NAS share)."));
    }
    if let Some(tool) = config::sync_folder(folder) {
        return Err(Error::Refused(format!(
            "{} is inside a {tool} folder. Host backups hold your team's keys and are refused in cloud-sync \
             folders. Choose a USB drive, external disk, or NAS share instead.",
            folder.display()
        )));
    }
    fs::create_dir_all(folder)?;
    if let Some(tool) = config::sync_folder(folder) {
        return Err(Error::Refused(format!(
            "{} is inside a {tool} folder. Host backups are refused in cloud-sync folders.",
            folder.display()
        )));
    }
    let canon_folder = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let canon_data = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if canon_folder.starts_with(&canon_data) {
        return Err(Error::Refused(
            "Choose a folder outside Teambrew's own data folder (a USB drive or NAS share).".into(),
        ));
    }
    // Check writable by creating and removing a tiny probe file.
    let probe = canon_folder.join(format!(".teambrew-probe-{}", clock::new_id()));
    File::create(&probe).map_err(|e| Error::Refused(format!("cannot write to {}: {e}", canon_folder.display())))?;
    let _ = fs::remove_file(&probe);
    Ok(canon_folder)
}

/// Configures the off-machine backup folder and its encryption passphrase.
/// Stores the derived key (never the raw passphrase) in `<hosted>/secrets.json`
/// and the folder path in `server_setting`.
pub fn configure_off_machine(
    data_dir: &Path,
    hosted_dir: &Path,
    svc: &Service,
    folder: &Path,
    passphrase: &str,
) -> Result<OffMachineSetting> {
    if passphrase.trim().len() < 8 {
        return Err(invalid("Use a backup passphrase of at least 8 characters."));
    }
    let canon = check_off_machine_folder(data_dir, folder)?;
    let salt = crypto::random_bytes(16);
    let (m_cost, t_cost, p_cost) = kdf_params();
    let key = derive_key(passphrase, &salt, m_cost, t_cost, p_cost)?;
    let derived =
        DerivedBackupKey { salt_b64: STANDARD.encode(&salt), m_cost, t_cost, p_cost, key_b64: STANDARD.encode(key) };
    let mut sec = ssecrets::load_or_create(hosted_dir)?;
    sec.other.insert(SECRETS_KEY_OFF_MACHINE.into(), serde_json::to_value(&derived)?);
    ssecrets::save(hosted_dir, &sec)?;

    let setting = OffMachineSetting {
        folder: canon.display().to_string(),
        configured_at: clock::now(),
        last_copied_at: None,
        last_error: None,
    };
    let val = serde_json::to_value(&setting)?;
    svc.store().write(|tx| sstore::set_setting(tx, SETTING_OFF_MACHINE, &val))?;
    Ok(setting)
}

/// Generates a readable passphrase for off-machine backups (4 groups of 5 base32 chars).
pub fn generate_passphrase() -> String {
    let bytes = crypto::random_bytes(15);
    let b32 = data_encoding::BASE32_NOPAD.encode(&bytes);
    b32.as_bytes().chunks(6).map(|c| std::str::from_utf8(c).unwrap_or("")).collect::<Vec<_>>().join("-")
}

/// Collects the secrets and LAN keys from `hosted_dir`.
pub fn collect_secrets_bundle(hosted_dir: &Path) -> SecretsBundle {
    let read_opt = |p: PathBuf| fs::read_to_string(p).ok();
    let lan = hosted_dir.join(LAN_DIR);
    SecretsBundle {
        secrets_json: read_opt(ssecrets::path(hosted_dir)),
        ca_key_pem: read_opt(lan.join("ca.key.pem")),
        ca_cert_pem: read_opt(lan.join("ca.cert.pem")),
        instance_key_pem: read_opt(lan.join("instance.key.pem")),
        tls_json: read_opt(lan.join("tls.json")),
    }
}

/// Encrypts a `SecretsBundle` with an already-derived key + KDF header.
fn encrypt_bundle(bundle: &SecretsBundle, derived: &DerivedBackupKey) -> Result<Vec<u8>> {
    let key_bytes = STANDARD
        .decode(&derived.key_b64)
        .map_err(|_| Error::Refused("stored off-machine backup key is invalid".into()))?;
    if key_bytes.len() != 32 {
        return Err(Error::Refused("stored off-machine backup key has wrong length".into()));
    }
    let nonce = crypto::random_bytes(12);
    let plain = serde_json::to_vec(bundle)?;
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key_bytes));
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce), plain.as_slice())
        .map_err(|_| Error::Refused("could not encrypt backup secrets".into()))?;
    let env = EncryptedSecretsEnvelope {
        format: SECRETS_ENC_FORMAT.into(),
        algorithm: "argon2id+chacha20poly1305".into(),
        salt_b64: derived.salt_b64.clone(),
        m_cost: derived.m_cost,
        t_cost: derived.t_cost,
        p_cost: derived.p_cost,
        nonce_b64: STANDARD.encode(&nonce),
        ciphertext_b64: STANDARD.encode(&ct),
    };
    Ok(serde_json::to_vec_pretty(&env)?)
}

/// Decrypts `secrets.enc` using the user's passphrase.
pub fn decrypt_secrets_enc(bytes: &[u8], passphrase: &str) -> Result<SecretsBundle> {
    let env: EncryptedSecretsEnvelope = serde_json::from_slice(bytes)
        .map_err(|e| Error::Refused(format!("the archive's encrypted secrets are not readable: {e}")))?;
    if env.format != SECRETS_ENC_FORMAT {
        return Err(Error::Refused(format!("unknown encrypted secrets format: {}", env.format)));
    }
    let salt = STANDARD.decode(&env.salt_b64).map_err(|_| Error::Refused("bad salt in secrets.enc".into()))?;
    let nonce = STANDARD.decode(&env.nonce_b64).map_err(|_| Error::Refused("bad nonce in secrets.enc".into()))?;
    let ct =
        STANDARD.decode(&env.ciphertext_b64).map_err(|_| Error::Refused("bad ciphertext in secrets.enc".into()))?;
    if nonce.len() != 12 {
        return Err(Error::Refused("bad nonce length in secrets.enc".into()));
    }
    let key = derive_key(passphrase, &salt, env.m_cost, env.t_cost, env.p_cost)?;
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
    let plain = cipher
        .decrypt(Nonce::from_slice(&nonce), ct.as_slice())
        .map_err(|_| Error::Refused("Wrong backup passphrase: the archive's secrets could not be decrypted.".into()))?;
    serde_json::from_slice(&plain).map_err(|e| Error::Refused(format!("decrypted secrets could not be parsed: {e}")))
}

fn append_bytes(tar: &mut tar::Builder<File>, name: &str, bytes: &[u8], now: u64) -> Result<()> {
    let mut h = tar::Header::new_gnu();
    h.set_size(bytes.len() as u64);
    h.set_mode(0o600);
    h.set_mtime(now);
    h.set_cksum();
    tar.append_data(&mut h, name, bytes)?;
    Ok(())
}

/// Writes a full host backup archive (with LAN keys + secrets) to `dest`.
/// When `encrypted_secrets` is `Some(bytes)`, writes `secrets.enc` instead of
/// plaintext `secrets.json` and `lan/*`.
pub fn write_host_archive(
    hosted_dir: &Path,
    dest: &Path,
    encrypted_secrets: Option<&[u8]>,
) -> Result<(backup::Manifest, u64)> {
    let src = db_path(hosted_dir);
    if !src.exists() {
        return Err(Error::NotFound("hosted workspace file"));
    }
    let conn = db::connect(&src)?;
    let info = ops::file_info(&conn)?;
    if info.schema > migrate::LATEST {
        return Err(migrate::newer(info.schema));
    }
    let folder = dest.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(folder)?;
    let stamp = clock::stamp();
    let copy = folder.join(format!(".teambrew-host-backup-{stamp}.db.tmp"));
    ops::vacuum_into(&conn, &copy)?;
    drop(conn);

    let manifest = backup::Manifest {
        format: 1,
        created_at: clock::now(),
        crewline_version: upgrade::VERSION.to_string(),
        file: info,
    };
    let tmp = dest.with_extension("tar.tmp");
    let now = Utc::now().timestamp().max(0) as u64;
    {
        let f = File::create(&tmp)?;
        config::tighten_file(&tmp)?;
        let mut tar = tar::Builder::new(f);
        append_bytes(&mut tar, backup::MANIFEST, &serde_json::to_vec_pretty(&manifest)?, now)?;
        {
            let mut dbf = File::open(&copy)?;
            let mut h = tar::Header::new_gnu();
            h.set_size(dbf.metadata()?.len());
            h.set_mode(0o600);
            h.set_mtime(now);
            h.set_cksum();
            tar.append_data(&mut h, backup::ARCHIVE_DB, &mut dbf)?;
        }
        match encrypted_secrets {
            Some(enc) => {
                append_bytes(&mut tar, backup::ARCHIVE_SECRETS_ENC, enc, now)?;
            }
            None => {
                let sec_path = ssecrets::path(hosted_dir);
                if sec_path.exists() {
                    append_bytes(&mut tar, backup::ARCHIVE_SECRETS, &fs::read(&sec_path)?, now)?;
                }
                for rel in backup::ARCHIVE_LAN_FILES {
                    let p = hosted_dir.join(rel);
                    if p.exists() {
                        append_bytes(&mut tar, rel, &fs::read(&p)?, now)?;
                    }
                }
            }
        }
        tar.into_inner()?.sync_all()?;
    }
    let _ = fs::remove_file(&copy);
    fs::rename(&tmp, dest)?;
    ops::fsync_dir(folder);
    let bytes = fs::metadata(dest)?.len();
    Ok((manifest, bytes))
}

/// Runs a host backup into `<hosted>/backups/` and, if configured, an
/// encrypted-secrets copy into the off-machine folder. Applies the 14 daily
/// + 5 launch/stop retention policy to both folders.
pub fn run_host_backup(hosted_dir: &Path, svc: &Service, trigger: BackupTrigger) -> Result<HostBackupReport> {
    let stamp = clock::stamp();
    let tag = trigger.tag();
    let file_name = format!("{HOST_BACKUP_PREFIX}{tag}-{stamp}.tar");
    let local_folder = hosted_dir.join("backups");
    fs::create_dir_all(&local_folder)?;
    let local_path = local_folder.join(&file_name);
    let (manifest, bytes) = write_host_archive(hosted_dir, &local_path, None)?;
    prune_host_backups(&local_folder)?;

    let mut off_machine_path = None;
    let mut off_machine_error = None;
    if let Ok(Some(val)) = svc.store().read(|c| sstore::setting(c, SETTING_OFF_MACHINE))
        && let Ok(mut setting) = serde_json::from_value::<OffMachineSetting>(val)
    {
        let off_dir = PathBuf::from(&setting.folder);
        match write_off_machine_copy(hosted_dir, &off_dir, &file_name) {
            Ok(p) => {
                let _ = prune_host_backups(&off_dir);
                setting.last_copied_at = Some(clock::now());
                setting.last_error = None;
                off_machine_path = Some(p);
            }
            Err(e) => {
                setting.last_error = Some(e.to_string());
                off_machine_error = Some(e.to_string());
            }
        }
        if let Ok(v) = serde_json::to_value(&setting) {
            let _ = svc.store().write(|tx| sstore::set_setting(tx, SETTING_OFF_MACHINE, &v));
        }
    }

    Ok(HostBackupReport { local_path, off_machine_path, off_machine_error, bytes, created_at: manifest.created_at })
}

fn write_off_machine_copy(hosted_dir: &Path, off_dir: &Path, file_name: &str) -> Result<PathBuf> {
    if let Some(tool) = config::sync_folder(off_dir) {
        return Err(Error::Refused(format!("refused to copy host backup into {tool} folder {}", off_dir.display())));
    }
    let sec = ssecrets::load(hosted_dir)?;
    let derived: DerivedBackupKey = sec
        .other
        .get(SECRETS_KEY_OFF_MACHINE)
        .ok_or_else(|| Error::Refused("no off-machine backup encryption key configured".into()))
        .and_then(|v| serde_json::from_value(v.clone()).map_err(Into::into))?;
    let bundle = collect_secrets_bundle(hosted_dir);
    let enc = encrypt_bundle(&bundle, &derived)?;
    let dest = off_dir.join(file_name);
    write_host_archive(hosted_dir, &dest, Some(&enc))?;
    Ok(dest)
}

/// Retention (plan 9.6): keep the last 14 daily backups (the first of each
/// day) plus the last 5 taken at launch or stop.
pub fn prune_host_backups(folder: &Path) -> Result<()> {
    let Ok(entries) = fs::read_dir(folder) else { return Ok(()) };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            (name.starts_with(HOST_BACKUP_PREFIX) && name.ends_with(".tar")).then(|| (name, e.path()))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut daily_by_day: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut session: Vec<PathBuf> = Vec::new();
    for (name, path) in &files {
        let rest = name.strip_prefix(HOST_BACKUP_PREFIX).unwrap_or("");
        let (kind, stamp) = rest.split_once('-').unwrap_or(("daily", rest));
        let day = stamp.get(..8).unwrap_or("").to_string();
        if kind == "launch" || kind == "stop" {
            session.push(path.clone());
        } else if !day.is_empty() {
            // Keep the newest backup of each day so a manual or later backup
            // taken the same day is never pruned immediately.
            daily_by_day.insert(day, path.clone());
        }
    }

    let mut keep: BTreeSet<PathBuf> = BTreeSet::new();
    let daily_list: Vec<PathBuf> = daily_by_day.into_values().collect();
    for p in daily_list.iter().rev().take(KEEP_DAILY) {
        keep.insert(p.clone());
    }
    for p in session.iter().rev().take(KEEP_SESSION) {
        keep.insert(p.clone());
    }
    for (_, path) in files {
        if !keep.contains(&path) {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

/// The newest host backup's timestamp (local `hosted/backups/`).
pub fn last_host_backup_time(hosted_dir: &Path) -> Option<DateTime<Utc>> {
    let mut times: Vec<DateTime<Utc>> = fs::read_dir(hosted_dir.join("backups"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let rest = name
                .strip_prefix(HOST_BACKUP_PREFIX)
                .and_then(|s| s.split_once('-').map(|(_, stamp)| stamp))
                .or_else(|| ops::backup::after_backup_prefix(&name))?
                .strip_suffix(".tar")?;
            auth::parse_iso(&ops::stamp_to_iso(rest))
        })
        .collect();
    times.sort();
    times.pop()
}

pub fn host_backup_status(hosted_dir: &Path, svc: &Service) -> HostBackupStatus {
    let last = last_host_backup_time(hosted_dir);
    let now = Utc::now();
    let banner = crate::features::server::backups::banner(now, last);
    let off = svc
        .store()
        .read(|c| sstore::setting(c, SETTING_OFF_MACHINE))
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value::<OffMachineSetting>(v).ok());
    HostBackupStatus {
        last_at: last.map(auth::iso),
        banner,
        local_folder: hosted_dir.join("backups").display().to_string(),
        reminder: off.is_none(),
        off_machine: off,
    }
}

// ---------------------------------------------------------------------------
// Extracting LAN keys & secrets from an archive (plain or encrypted)

#[derive(Debug)]
pub struct ArchiveSecretsInfo {
    pub has_plain_secrets: bool,
    pub has_encrypted_secrets: bool,
    pub has_lan_keys: bool,
}

/// Inspects which secrets entries an archive carries.
pub fn inspect_archive_secrets(archive: &Path) -> Result<ArchiveSecretsInfo> {
    let mut tar = tar::Archive::new(File::open(archive)?);
    let mut info = ArchiveSecretsInfo { has_plain_secrets: false, has_encrypted_secrets: false, has_lan_keys: false };
    for e in tar.entries()? {
        let e = e?;
        let name = e.path()?.to_string_lossy().to_string();
        match name.as_str() {
            backup::ARCHIVE_SECRETS => info.has_plain_secrets = true,
            backup::ARCHIVE_SECRETS_ENC => info.has_encrypted_secrets = true,
            n if backup::ARCHIVE_LAN_FILES.contains(&n) => info.has_lan_keys = true,
            _ => {}
        }
    }
    Ok(info)
}

/// Reads the secrets bundle out of an archive: either plain `secrets.json` +
/// `lan/*`, or `secrets.enc` decrypted with `passphrase`.
pub fn read_archive_secrets(archive: &Path, passphrase: Option<&str>) -> Result<Option<SecretsBundle>> {
    let mut tar = tar::Archive::new(File::open(archive)?);
    let mut plain = SecretsBundle {
        secrets_json: None,
        ca_key_pem: None,
        ca_cert_pem: None,
        instance_key_pem: None,
        tls_json: None,
    };
    let mut enc: Option<Vec<u8>> = None;
    let mut any_plain = false;
    for e in tar.entries()? {
        let mut e = e?;
        let name = e.path()?.to_string_lossy().to_string();
        let read_str = |entry: &mut tar::Entry<'_, File>| -> Result<String> {
            let mut s = String::new();
            entry.by_ref().take(1 << 20).read_to_string(&mut s)?;
            Ok(s)
        };
        match name.as_str() {
            backup::ARCHIVE_SECRETS => {
                plain.secrets_json = Some(read_str(&mut e)?);
                any_plain = true;
            }
            "lan/ca.key.pem" => {
                plain.ca_key_pem = Some(read_str(&mut e)?);
                any_plain = true;
            }
            "lan/ca.cert.pem" => {
                plain.ca_cert_pem = Some(read_str(&mut e)?);
                any_plain = true;
            }
            "lan/instance.key.pem" => {
                plain.instance_key_pem = Some(read_str(&mut e)?);
                any_plain = true;
            }
            "lan/tls.json" => {
                plain.tls_json = Some(read_str(&mut e)?);
                any_plain = true;
            }
            backup::ARCHIVE_SECRETS_ENC => {
                let mut v = Vec::new();
                e.by_ref().take(1 << 20).read_to_end(&mut v)?;
                enc = Some(v);
            }
            _ => {}
        }
    }
    if let Some(bytes) = enc {
        match passphrase {
            Some(p) if !p.is_empty() => return Ok(Some(decrypt_secrets_enc(&bytes, p)?)),
            _ => return Ok(None),
        }
    }
    Ok(any_plain.then_some(plain))
}

/// Writes `SecretsBundle` files into `target_dir` with 0600/0700 permissions.
pub fn write_secrets_bundle(target_dir: &Path, bundle: &SecretsBundle) -> Result<()> {
    if let Some(sec) = &bundle.secrets_json {
        let parsed: ssecrets::Secrets =
            serde_json::from_str(sec).map_err(|e| Error::Refused(format!("archive secrets.json is invalid: {e}")))?;
        ssecrets::save(target_dir, &parsed)?;
    }
    let has_lan = bundle.ca_key_pem.is_some()
        || bundle.ca_cert_pem.is_some()
        || bundle.instance_key_pem.is_some()
        || bundle.tls_json.is_some();
    if has_lan {
        let dir = super::tls::lan_dir(target_dir)?;
        if let Some(v) = &bundle.ca_key_pem {
            write_private(&dir.join("ca.key.pem"), v.as_bytes())?;
        }
        if let Some(v) = &bundle.ca_cert_pem {
            write_private(&dir.join("ca.cert.pem"), v.as_bytes())?;
        }
        if let Some(v) = &bundle.instance_key_pem {
            write_private(&dir.join("instance.key.pem"), v.as_bytes())?;
        }
        if let Some(v) = &bundle.tls_json {
            write_private(&dir.join("tls.json"), v.as_bytes())?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Restoring a host archive onto another desktop (plan 2.7 & 9.6)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostRestoreChoice {
    /// "The old computer is switched off or wiped": keep CA & instance key
    /// so teammates' pins hold.
    SwitchedOffOrWiped,
    /// "It was lost or stolen": rotate CA & instance key, sign everyone out,
    /// revoke owner's stdio tokens, disconnect owner's Google link, and make
    /// fresh invite links for teammates.
    LostOrStolen,
}

#[derive(Debug, Clone, Serialize)]
pub struct HostRestoreReport {
    pub workspace_name: String,
    pub epoch: super::identity::Epoch,
    pub choice: HostRestoreChoice,
    pub ca_fingerprint: String,
    pub keys_kept: bool,
    pub sessions_ended: usize,
    pub stdio_tokens_revoked: usize,
    pub previous_backup: Option<PathBuf>,
    /// Fresh invite tokens (one per active teammate) when `LostOrStolen` or
    /// restored without passphrase, so the owner can hand out new links.
    pub replacement_invites: Vec<ReplacementInvite>,
    /// True when restored without the passphrase for an encrypted archive
    /// (2FA, SMTP password and Google client secret were cleared).
    pub without_passphrase: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplacementInvite {
    pub user_id: String,
    pub user_name: String,
    pub email: Option<String>,
    pub invite_id: String,
    pub link: String,
}

/// Restores a host backup archive onto `data_dir` (into `<data>/hosted/`),
/// backing up any existing desktop or hosted workspace first.
pub fn restore_host_archive(
    data_dir: &Path,
    archive: &Path,
    choice: HostRestoreChoice,
    passphrase: Option<&str>,
    allow_without_passphrase: bool,
    epoch_above: Option<u64>,
) -> Result<HostRestoreReport> {
    config::prepare_data_dir(data_dir)?;
    let sec_info = inspect_archive_secrets(archive)?;
    if sec_info.has_encrypted_secrets && passphrase.is_none_or(str::is_empty) && !allow_without_passphrase {
        return Err(Error::Refused(
            "This backup's secrets are encrypted. Enter its passphrase, or choose \"Restore without passphrase\" \
             to keep the plan with a new team CA and instance key."
                .into(),
        ));
    }
    let bundle = read_archive_secrets(archive, passphrase)?;
    let without_passphrase = sec_info.has_encrypted_secrets && bundle.is_none();

    let hosted = data_dir.join("hosted");
    config::prepare_data_dir(&hosted)?;

    // Never silently overwrite an existing desktop or hosted workspace: back it up first.
    let mut previous_backup = None;
    let existing_desktop = db_path(data_dir);
    if existing_desktop.exists() {
        let rep = backup::backup(data_dir, None)?;
        previous_backup = Some(rep.path);
    }

    // Read existing hosted epoch floor before replacing.
    let existing_hosted_db = db_path(&hosted);
    let current_epoch = if existing_hosted_db.exists() {
        db::connect_untrusted(&existing_hosted_db).ok().and_then(|c| {
            let ec: i64 = c.query_row("SELECT epoch_counter FROM instance LIMIT 1", [], |r| r.get(0)).ok()?;
            let hs: i64 =
                c.query_row("SELECT coalesce(highest_epoch_seen, 0) FROM instance LIMIT 1", [], |r| r.get(0)).ok()?;
            Some(ec.max(hs))
        })
    } else {
        None
    };

    // Hostile-file validation via ops::restore::prepare_mode.
    let hosted_lock = DataLock::try_acquire(&hosted)?;
    let prepared = restore::prepare_mode(&hosted, restore::Source::File(archive.to_path_buf()), "server")?;
    let backup_epoch: i64 = db::connect_untrusted(prepared.candidate())
        .ok()
        .and_then(|c| c.query_row("SELECT epoch_counter FROM instance LIMIT 1", [], |r| r.get(0)).ok())
        .unwrap_or(0);
    let backup_highest: i64 = db::connect_untrusted(prepared.candidate())
        .ok()
        .and_then(|c| {
            c.query_row("SELECT coalesce(highest_epoch_seen, 0) FROM instance LIMIT 1", [], |r| r.get(0)).ok()
        })
        .unwrap_or(0);
    let res = restore::commit(&hosted_lock, prepared)?;
    if previous_backup.is_none() {
        previous_backup = res.previous_kept_as;
    }

    // Upgrade the restored DB to LATEST schema if needed and ensure hosted_by = desktop_app.
    let mut conn = db::connect(&db_path(&hosted))?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    if let migrate::Plan::Upgrade { to, .. } = migrate::plan(&conn)? {
        migrate::apply(&mut conn, to)?;
    }
    upgrade::check_open_file(&conn, "server")?;
    let floor = backup_epoch
        .max(backup_highest)
        .max(current_epoch.unwrap_or(0))
        .max(epoch_above.and_then(|e| i64::try_from(e).ok()).unwrap_or(0));
    let next_counter = floor + 1;
    let next_nonce = super::identity::Epoch::random_nonce();
    conn.execute(
        "UPDATE instance SET hosted_by = 'desktop_app', epoch_counter = ?1, epoch_nonce = ?2,
                             highest_epoch_seen = max(highest_epoch_seen, ?1),
                             lock = NULL, moved_to = NULL, locked_at = NULL, lock_proof = NULL,
                             sealed_at = NULL, sealed_seq = NULL,
                             sharing = 'on', sharing_paused_by = NULL
         WHERE id = 1",
        rusqlite::params![next_counter, next_nonce],
    )?;
    let instance_id: String = conn.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
    let workspace_name: String =
        conn.query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get(0)).unwrap_or_else(|_| "Teambrew".into());
    let owner_id: Option<String> = conn
        .query_row("SELECT id FROM user WHERE role = 'owner' AND deleted_at IS NULL LIMIT 1", [], |r| r.get(0))
        .ok();
    if let Some(oid) = &owner_id {
        super::service::set_host_user(&conn, oid)?;
    }
    let port = super::service::load(&conn)?.port.unwrap_or(super::DEFAULT_PORT);
    drop(conn);

    // Handle secrets and CA / instance keys based on choice and passphrase availability.
    let keep_keys = choice == HostRestoreChoice::SwitchedOffOrWiped && !without_passphrase;
    let (tls, _key) = if keep_keys {
        if let Some(b) = &bundle {
            write_secrets_bundle(&hosted, b)?;
        }
        let _ = ssecrets::load_or_create(&hosted)?;
        let tls = TlsManager::open_or_create(&hosted, &CaOptions::default())?;
        let key = InstanceKey::load_or_create(&hosted)?;
        (tls, key)
    } else {
        // Fresh secrets file, rotated CA & rotated instance key.
        if let Some(b) = &bundle
            && !without_passphrase
        {
            // Keep secrets.json (2FA key, SMTP) when LostOrStolen with passphrase,
            // only rotating CA and instance key.
            if let Some(sec) = &b.secrets_json
                && let Ok(parsed) = serde_json::from_str::<ssecrets::Secrets>(sec)
            {
                let _ = ssecrets::save(&hosted, &parsed);
            }
        } else {
            // Without passphrase: fresh secrets.json (old 2FA/SMTP cannot be decrypted).
            let _ = fs::remove_file(ssecrets::path(&hosted));
            let _ = ssecrets::load_or_create(&hosted)?;
        }
        let tls = TlsManager::create(&hosted, &CaOptions::default())?;
        let key = InstanceKey::rotate(&hosted)?;
        (tls, key)
    };

    let store = Store::open(&db_path(&hosted))?;
    store.set_synchronous_full()?;
    let svc = Service::new(std::sync::Arc::new(store));
    let actor = Actor { user_id: owner_id.clone(), via: Via::App, agent: None };

    let mut sessions_ended = 0usize;
    let mut stdio_tokens_revoked = 0usize;
    let mut replacement_invites = Vec::new();

    if without_passphrase {
        // Clear 2FA secrets (can't decrypt without old secrets.json), sign out everyone.
        sessions_ended = svc.command(&actor, None, sservice::sign_out_everyone)?;
        svc.command(&actor, None, |w| {
            let mut stmt = w.tx.prepare("SELECT user_id FROM credential WHERE totp_enabled_at IS NOT NULL")?;
            let ids: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            for uid in ids {
                let _ = sservice::clear_two_factor(w, &uid)?;
            }
            w.tx.execute("DELETE FROM google_client", [])?;
            Ok(())
        })?;
    }

    if choice == HostRestoreChoice::LostOrStolen {
        // Sign everyone out.
        sessions_ended = svc.command(&actor, None, sservice::sign_out_everyone)?;
        // Revoke the owner's stdio tokens (their plain values sat on the old computer).
        if let Some(oid) = &owner_id {
            let oid2 = oid.clone();
            stdio_tokens_revoked = svc.command(&actor, None, move |w| {
                let mut stmt = w.tx.prepare(
                    "SELECT id FROM api_token WHERE user_id = ?1 AND channel = 'stdio' AND revoked_at IS NULL",
                )?;
                let ids: Vec<String> = stmt.query_map([&oid2], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                let mut n = 0;
                for tid in ids {
                    crate::features::ai::service::revoke_token(
                        w,
                        &tid,
                        None,
                        "revoked after host reported lost or stolen",
                    )?;
                    n += 1;
                }
                // Clear owner's local Google link row (tokens were on the lost disk).
                w.tx.execute("DELETE FROM google_link WHERE user_id = ?1", [&oid2])?;
                Ok(n)
            })?;
        }
    }

    // When keys rotated (lost/stolen or without passphrase), generate fresh invite links
    // for every active non-owner teammate so they can pair with the new CA.
    if !keep_keys {
        let pin = tls.ca_pin();
        let local_name = super::tls::local_hostname();
        let host = local_name.clone().unwrap_or_else(|| "127.0.0.1".into());
        let teammates: Vec<(String, String, Option<String>, String)> = svc.store().read(|c| {
            let mut s = c.prepare(
                "SELECT id, name, email, role FROM user
                  WHERE deleted_at IS NULL AND disabled = 0 AND role <> 'owner' AND can_sign_in = 1
                  ORDER BY name",
            )?;
            let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        for (uid, uname, uemail, urole) in teammates {
            let tok = crypto::new_token();
            let expires = auth::iso(Utc::now() + chrono::Duration::days(auth::INVITE_DAYS));
            let role = crate::features::server::roles::WsRole::parse(&urole)
                .unwrap_or(crate::features::server::roles::WsRole::Member);
            let inv = sservice::NewInvite {
                token_hash: crypto::sha256_hex(&tok),
                role,
                projects: vec![],
                claims_user_id: Some(uid.clone()),
                email: uemail.clone(),
                name: Some(uname.clone()),
                expires_at: expires,
            };
            let inv_id = svc.command(&actor, None, move |w| sservice::create_invite(w, &inv))?;
            let link = super::join::InviteLink {
                host: host.clone(),
                port,
                token: tok,
                ca: pin,
                instance_id: instance_id.clone(),
                alt: vec![],
                local_name: local_name.clone(),
            }
            .to_url();
            replacement_invites.push(ReplacementInvite {
                user_id: uid,
                user_name: uname,
                email: uemail,
                invite_id: inv_id,
                link,
            });
        }
    }

    // Record the restore notice in server_setting.
    let epoch = super::identity::Epoch { counter: next_counter as u64, nonce: next_nonce };
    let notice = json!({
        "restored_at": clock::now(),
        "choice": choice,
        "epoch": epoch,
        "without_passphrase": without_passphrase,
    });
    let _ = svc.store().write(|tx| sstore::set_setting(tx, "restore_notice", &notice));

    // Remove the old local desktop DB now that hosted/ is active (it was backed up above).
    if existing_desktop.exists() {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{suffix}", existing_desktop.display()));
        }
    }
    drop(hosted_lock);

    Ok(HostRestoreReport {
        workspace_name,
        epoch,
        choice,
        ca_fingerprint: tls.ca_pin().display(),
        keys_kept: keep_keys,
        sessions_ended,
        stdio_tokens_revoked,
        previous_backup,
        replacement_invites,
        without_passphrase,
    })
}
