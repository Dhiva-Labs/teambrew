//! The copy engine: keeps one team's offline copy current (SYNC.md, 7.3, 9.2
//! to 9.5). It runs inside the desktop app's own `teambrew serve --desktop`,
//! with or without a workspace of the app's own.
//!
//! [`TeamWorker::step`] is one turn of the loop:
//! 1. **Connect:** a verified hello (the transport's job, L1's at
//!    integration). A lower epoch, two claims, or another workspace at this
//!    address stops the worker; a higher epoch is remembered.
//! 2. **Credential:** the device token from its [`SecretStore`]. With none,
//!    the state is `signin_needed` and the copy stays readable.
//! 3. **Copy:** no replica, or one another build made: a snapshot.
//! 4. **Pull** until `more` is false.
//!
//! What a refusal does (plan, 2.8 "Why a device token is refused"):
//! - `revoked`, `copy_not_allowed`: [`TeamWorker::wipe`] deletes the token,
//!   the copy and its archives, after "Export pending changes" (empty in S1).
//!   A sign-in answered `copy_not_allowed` wipes too, so a copy kept through
//!   `expired` or `epoch_changed` never outlives the person's access.
//! - `expired`, `unauthorized`: sign in again; the copy stays.
//! - `epoch_changed`: sign in again; the next pull then answers `reset`,
//!   which archives the copy, rebuilds it and offers "Export what the server
//!   lost".
//! - pull `rebuild` (access changed): a fresh snapshot, nothing archived.
//!
//! [`TeamWorker::run`] loops `step` with the back-off and the 60 s poll; tests
//! call `step` directly, with no timers.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::archive;
use super::keyring::{SecretStore, TokenStorage};
use super::replica::{self, ReplicaMeta};
use super::settings::{ArchiveEntry, Choice, CopySettings, CopyState, LostSummary};
use super::transport::{Request, Transport, Unreachable};
use super::{Paths, remove_db};
use crate::api::{App, Mode, Recovery};
use crate::clock;
use crate::db::Store;
use crate::error::{Error, Result};
use crate::features::sync_s1::protocol::{
    self, Epoch, EpochOrder, ErrorBody, Hello, NoCopy, ProtocolRange, PullRequest, PullResponse, ResetWhy,
    SignInRequest, SignInResponse,
};
use crate::service::Service;

/// What the person types in the app's sign-in form (SYNC.md, 7.7).
#[derive(Clone, Debug)]
pub struct SignInForm {
    pub email: String,
    pub password: String,
    pub code: Option<String>,
    /// This computer's name, as the Devices pages show it.
    pub device_name: String,
    pub choice: Choice,
    pub token_storage: TokenStorage,
}

/// What the Settings panel, the copy view and the desktop shell show for
/// one team (the `sync.team` message, SYNC.md 7.3).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct TeamStatus {
    pub team_id: String,
    pub team: String,
    pub instance_id: String,
    pub choice: Choice,
    pub level: Option<protocol::Level>,
    pub state: CopyState,
    pub reachable: bool,
    /// "Offline copy as of `<time>`".
    pub as_of: Option<String>,
    pub message: Option<String>,
    pub why_not: Option<NoCopy>,
    pub lost: Option<LostSummary>,
    pub pending: u32,
    pub held: u32,
    pub failed: u32,
}

/// Why a sign-in did not give a token.
#[derive(Debug)]
pub enum SignInError {
    /// The team could not be reached.
    Unreachable(String),
    /// The authority refused: `bad_credentials`, `two_factor_required`,
    /// `bad_code`, `copy_not_allowed` (with the reason greyed in), ...
    Refused(ErrorBody),
    /// This computer refused (a sync folder, a stopped worker, a bad answer).
    Local(Error),
}

impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignInError::Unreachable(m) => write!(f, "Can't reach the team: {m}"),
            SignInError::Refused(b) => write!(f, "{} ({})", b.error, b.code),
            SignInError::Local(e) => write!(f, "{e}"),
        }
    }
}

impl From<Error> for SignInError {
    fn from(e: Error) -> SignInError {
        SignInError::Local(e)
    }
}

/// Where status changes go: the desktop shell's `sync.team` message
/// (`api::desktop::emit(status_message(st))` at integration).
pub type Notify = Arc<dyn Fn(&TeamStatus) + Send + Sync>;

/// One team's copy on this computer.
pub struct TeamWorker {
    pub paths: Paths,
    transport: Arc<dyn Transport>,
    secrets: Arc<dyn SecretStore>,
    pub settings: CopySettings,
    failures: u32,
    view: Option<Arc<App>>,
    notify: Option<Notify>,
    s2: Option<Arc<crate::features::sync_s2::client::TeamCopy>>,
}

/// The engine's own failure inside a step: the authority answered an error.
struct Refusal {
    status: u16,
    body: ErrorBody,
}

enum StepError {
    Unreachable(String),
    Refused(Refusal),
    Local(Error),
}

impl From<Error> for StepError {
    fn from(e: Error) -> StepError {
        StepError::Local(e)
    }
}

impl From<Unreachable> for StepError {
    fn from(u: Unreachable) -> StepError {
        StepError::Unreachable(u.0)
    }
}

fn error_body(status: u16, body: &[u8]) -> ErrorBody {
    serde_json::from_slice(body).unwrap_or_else(|_| ErrorBody {
        error: format!("The team answered {status}."),
        code: if status == 503 { "unavailable".into() } else { "invalid".into() },
        extra: Default::default(),
    })
}

/// A connect failure counts after two tries (SYNC.md, 7.3).
const UNREACHABLE_AFTER: u32 = 2;
/// The poll while no poke arrives.
pub const POLL: Duration = Duration::from_secs(60);

impl TeamWorker {
    /// Opens the worker for `instance_id` in the data folder `dir`. A copy
    /// never lives in a Dropbox, OneDrive or Syncthing folder.
    pub fn open(
        dir: &Path,
        instance_id: &str,
        transport: Arc<dyn Transport>,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<TeamWorker> {
        let paths = Paths::new(dir, instance_id)?;
        let mut settings = CopySettings::load(&paths)?
            .unwrap_or_else(|| CopySettings { instance_id: instance_id.to_string(), ..Default::default() });
        if settings.kept_on.is_empty() {
            settings.kept_on = transport.kept_on();
        }
        Ok(TeamWorker { paths, transport, secrets, settings, failures: 0, view: None, notify: None, s2: None })
    }

    /// The copy view to close during swaps, refresh after pulls and stop on
    /// a wipe.
    pub fn set_view(&mut self, app: Arc<App>) {
        self.view = Some(app);
    }

    /// Attaches this team's S2 editable copy (`TeamCopy`) so push, pull,
    /// holds, reset, and wipe run in lockstep (SYNC.md 12.1).
    pub fn set_s2(&mut self, copy: Arc<crate::features::sync_s2::client::TeamCopy>) {
        self.s2 = Some(copy);
    }

    /// Where each status change goes (the desktop shell's `sync.team`).
    pub fn set_notify(&mut self, n: Notify) {
        self.notify = Some(n);
    }

    fn team(&self) -> String {
        if self.settings.team_name.is_empty() { "this team".into() } else { self.settings.team_name.clone() }
    }

    /// Saves the settings. The bridge's token check is written by another
    /// process (`teambrew mcp --team`), so the file's copy of it is kept.
    fn save(&mut self) -> Result<()> {
        if let Ok(Some(disk)) = CopySettings::load(&self.paths) {
            self.settings.bridge = disk.bridge;
        }
        self.settings.save(&self.paths)
    }

    /// The copy's status, read from the settings and the replica.
    pub fn status(&self) -> TeamStatus {
        let as_of = replica::peek_meta(&self.paths.replica()).map(|m| m.synced_at);
        let (pending, held, failed) = self
            .s2
            .as_ref()
            .and_then(|c| crate::features::sync_s2::client::review::changes_to_review(c).ok())
            .map(|r| {
                (
                    u32::try_from(r.pending.max(0)).unwrap_or(u32::MAX),
                    u32::try_from(r.needs_decision.len()).unwrap_or(u32::MAX),
                    u32::try_from(r.couldnt_apply.len()).unwrap_or(u32::MAX),
                )
            })
            .unwrap_or((0, 0, 0));
        TeamStatus {
            team_id: self.settings.team_id.clone(),
            team: self.team(),
            instance_id: self.settings.instance_id.clone(),
            choice: self.settings.choice,
            level: self.settings.level,
            state: self.settings.state,
            reachable: self.settings.reachable.unwrap_or(false),
            as_of,
            message: self.settings.message.clone(),
            why_not: self.settings.why_not,
            lost: self.settings.lost.clone(),
            pending,
            held,
            failed,
        }
    }

    fn emit(&self) {
        if let Some(n) = &self.notify {
            n(&self.status());
        }
    }

    // ------------------------------------------------------------- connect

    /// A verified hello, checked against what this computer has seen: the
    /// same instance, and no lower epoch (D17; SYNC.md, 9.1). Answers the
    /// protocol both sides speak.
    fn connect(&mut self) -> std::result::Result<(Hello, u32), StepError> {
        let hello = match self.transport.hello() {
            Ok(h) => h,
            Err(u) => {
                self.failures += 1;
                if self.failures >= UNREACHABLE_AFTER {
                    self.settings.reachable = Some(false);
                }
                return Err(u.into());
            }
        };
        self.failures = 0;
        self.settings.reachable = Some(true);
        if hello.instance_id != self.settings.instance_id {
            self.stop("This address now answers for a different workspace.");
            return Err(StepError::Local(Error::Refused("another workspace answers here".into())));
        }
        self.check_epoch(&hello.epoch)?;
        match protocol::negotiate(ProtocolRange::device(), hello.sync_protocols) {
            Ok(p) => Ok((hello, p)),
            Err(who) => {
                self.settings.state = CopyState::UpdateNeeded;
                self.settings.message = Some(match who {
                    protocol::Outdated::Device => "Update this app to keep the offline copy current.".into(),
                    protocol::Outdated::Authority => {
                        format!("Ask the owner to update Teambrew on {}.", self.settings.kept_on)
                    }
                });
                Err(StepError::Local(Error::Refused("no shared sync protocol".into())))
            }
        }
    }

    /// Refuses a lower epoch or a second history with the same counter, and
    /// remembers a higher one.
    fn check_epoch(&mut self, seen: &Epoch) -> std::result::Result<(), StepError> {
        match self.settings.max_epoch.as_ref().map(|m| seen.compare(m)) {
            None | Some(EpochOrder::Higher) => {
                self.settings.max_epoch = Some(seen.clone());
                Ok(())
            }
            Some(EpochOrder::Same) => Ok(()),
            Some(EpochOrder::Lower) => {
                let team = self.team();
                self.stop(&format!("This address is answering with an older copy of {team}."));
                Err(StepError::Local(Error::Refused("a lower epoch".into())))
            }
            Some(EpochOrder::Fork) => {
                let team = self.team();
                self.stop(&format!("Two computers claim {team}; the owner picks one."));
                Err(StepError::Local(Error::Refused("two histories".into())))
            }
        }
    }

    fn stop(&mut self, message: &str) {
        self.settings.state = CopyState::Stopped;
        self.settings.message = Some(message.to_string());
    }

    // ------------------------------------------------------------- sign-in

    /// Turns the copy on: hello, device sign-in (SYNC.md, 6.6), the token to
    /// its store, then the snapshot. A refusal greys the choices out with
    /// its reason.
    pub fn sign_in(&mut self, form: &SignInForm) -> std::result::Result<TeamStatus, SignInError> {
        if let Some(tool) = crate::config::sync_folder(&self.paths.dir) {
            return Err(SignInError::Local(Error::Refused(format!(
                "This data folder is inside a {tool} folder, so it can't keep an offline copy."
            ))));
        }
        let level = form.choice.level().ok_or_else(|| Error::Invalid("choose Read-only or Read and edit".into()))?;
        let (_, p) = match self.connect() {
            Ok(x) => x,
            Err(e) => {
                self.save()?;
                return Err(match e {
                    StepError::Unreachable(m) => SignInError::Unreachable(m),
                    StepError::Refused(r) => SignInError::Refused(r.body),
                    StepError::Local(e) => {
                        SignInError::Local(Error::Refused(self.settings.message.clone().unwrap_or(e.to_string())))
                    }
                });
            }
        };
        let req = SignInRequest {
            email: form.email.clone(),
            password: form.password.clone(),
            code: form.code.clone(),
            device_id: self.settings.device_id.clone(),
            name: form.device_name.clone(),
            app_version: crate::ops::upgrade::VERSION.to_string(),
            offline_level: level,
        };
        let was = (self.settings.choice, self.settings.token_storage);
        self.settings.choice = form.choice;
        self.settings.token_storage = form.token_storage;
        let res = self
            .transport
            .send(Request::post("/api/sync/v1/device/sign-in", None, p, serde_json::to_vec(&req).map_err(Error::from)?))
            .map_err(|u| SignInError::Unreachable(u.0))?;
        if res.status != 200 {
            let body = error_body(res.status, &res.body);
            // Handled as `revoked` (SYNC.md, 6.2 and 9.4) when it is the
            // copy's own person, so a copy kept through an `expired` or
            // `epoch_changed` answer goes too. Someone else refused here (a
            // guest trying this computer) leaves the copy as it was.
            let refused = body.extra.get("user_id").and_then(Value::as_str);
            let theirs = match (refused, self.settings.user_id.as_deref()) {
                (Some(r), Some(mine)) => r == mine,
                _ => true,
            };
            if body.code == "copy_not_allowed" && theirs {
                self.not_allowed(&body);
                self.emit();
            } else {
                if body.code == "copy_not_allowed" {
                    (self.settings.choice, self.settings.token_storage) = was;
                }
                self.save()?;
            }
            return Err(SignInError::Refused(body));
        }
        let out: SignInResponse = serde_json::from_slice(&res.body).map_err(Error::from)?;
        if out.instance_id != self.settings.instance_id {
            return Err(SignInError::Local(Error::Refused("the sign-in answered for another workspace".into())));
        }
        if let Err(e) = self.check_epoch(&out.epoch) {
            self.save()?;
            return Err(match e {
                StepError::Local(e) => SignInError::Local(e),
                _ => SignInError::Local(Error::Refused("a lower epoch".into())),
            });
        }
        if self.settings.user_id.as_deref().is_some_and(|u| u != out.user.id) {
            // Another person signed in on this computer. The copy, its
            // archives and the device row were the last person's: the row is
            // revoked with its own token (best effort) and the files go, so
            // nothing of theirs is served as the new person's.
            if let Ok(Some(old)) = self.secrets.get(&self.settings.instance_id) {
                let _ = self.transport.send(Request::post("/api/sync/v1/device/revoke", Some(&old), p, b"{}".to_vec()));
            }
            self.delete_copy();
        }
        self.secrets.set(&self.settings.instance_id, &out.token)?;
        self.settings.device_id = Some(out.device_id);
        self.settings.user_id = Some(out.user.id);
        self.settings.level = Some(out.level);
        self.settings.why_not = None;
        self.settings.message = None;
        self.settings.state = CopyState::Building;
        self.settings.last_contact_at = Some(clock::now());
        self.save()?;
        Ok(self.step())
    }

    // ------------------------------------------------------------- the loop

    /// One turn of the loop. Never fails: what went wrong is in the status.
    pub fn step(&mut self) -> TeamStatus {
        let out = self.step_inner();
        match out {
            Ok(()) => {}
            Err(StepError::Unreachable(_)) => {
                if let Some(s2) = &self.s2 {
                    s2.set_reachable(false);
                }
                // A copy another build made can't be served offline: it is
                // rebuilt, never migrated, at the next contact (9.6).
                if let Err(replica::OpenProblem::Rebuild(_)) = replica::open_read(&self.paths.replica()) {
                    self.settings.state = CopyState::RebuildOffline;
                    self.settings.message = Some("Connect once to rebuild your offline copy.".into());
                }
            }
            Err(StepError::Refused(r)) => self.refused(r),
            Err(StepError::Local(e)) => {
                if !matches!(self.settings.state, CopyState::Stopped | CopyState::UpdateNeeded | CopyState::Off) {
                    self.settings.message = Some(e.to_string());
                }
            }
        }
        if self.settings.choice != Choice::Off
            && let Err(e) = self.save()
        {
            eprintln!("teambrew: could not save the offline copy's settings: {e}");
        }
        self.emit();
        self.status()
    }

    fn step_inner(&mut self) -> std::result::Result<(), StepError> {
        if self.settings.choice == Choice::Off {
            return Ok(());
        }
        let (_, protocol) = self.connect()?;
        if let Some(s2) = &self.s2 {
            s2.set_reachable(true);
            if let Some(lvl) = self.settings.level {
                s2.set_level(lvl.as_str());
            }
        }
        let Some(token) = self.secrets.get(&self.settings.instance_id)? else {
            self.settings.state = CopyState::SigninNeeded;
            self.settings.message = Some(format!("Sign in to {} to refresh this offline copy.", self.team()));
            return Ok(());
        };
        // A copy of another protocol, instance or person is rebuilt, never
        // pulled into: its replica_meta would keep the old values.
        let need_snapshot = match replica::open_read(&self.paths.replica()) {
            Ok((_, m)) => {
                m.protocol != protocol
                    || m.instance_id != self.settings.instance_id
                    || self.settings.user_id.as_deref() != Some(m.user_id.as_str())
            }
            Err(_) => true,
        };
        if !need_snapshot && let Some(s2) = &self.s2 {
            let _ = s2.push_outbox();
        }
        if need_snapshot {
            self.settings.state = CopyState::Building;
            self.snapshot(&token, protocol)?;
        }
        self.pull(&token, protocol)?;
        if let Some(s2) = &self.s2 {
            if let Some(lvl) = self.settings.level {
                s2.set_level(lvl.as_str());
            }
            let _ = s2.after_pull(true);
            s2.refresh_holds();
        }
        self.settings.state = CopyState::Ready;
        self.settings.last_contact_at = Some(clock::now());
        self.compare_archive();
        if self.settings.lost.is_none() {
            self.settings.message = None;
        }
        Ok(())
    }

    /// What a refused call does (SYNC.md, 6.2 and 9.4).
    fn refused(&mut self, r: Refusal) {
        let team = self.team();
        match r.body.code.as_str() {
            "revoked" => self.wipe(&format!("This computer's offline copy of {team} was revoked.")),
            "copy_not_allowed" => self.not_allowed(&r.body),
            "expired" => {
                self.settings.state = CopyState::SigninNeeded;
                self.settings.message = Some("Sign in to refresh this offline copy.".into());
            }
            "unauthorized" | "bad_credentials" => {
                let _ = self.secrets.delete(&self.settings.instance_id);
                self.settings.state = CopyState::SigninNeeded;
                self.settings.message = Some(format!("Sign in to {team} again to refresh this offline copy."));
            }
            "epoch_changed" => {
                if let Some(e) = r.body.extra.get("epoch").and_then(|v| serde_json::from_value::<Epoch>(v.clone()).ok())
                {
                    let _ = self.check_epoch(&e);
                }
                let _ = self.secrets.delete(&self.settings.instance_id);
                self.settings.state = CopyState::SigninNeeded;
                self.settings.pending_reset = Some(ResetWhy::Epoch);
                self.settings.message =
                    Some(format!("{team} was restored from a backup. Sign in again to rebuild this offline copy."));
            }
            "update_needed" => {
                self.settings.state = CopyState::UpdateNeeded;
                self.settings.message = Some(r.body.error.clone());
            }
            _ if r.status == 429 || r.status == 503 => {}
            _ => self.settings.message = Some(r.body.error.clone()),
        }
    }

    /// A `copy_not_allowed` answer, from any call or a sign-in: the person
    /// may no longer keep a copy, so it goes as on `revoked` (SYNC.md, 9.4),
    /// and the choices are greyed out with the reason.
    fn not_allowed(&mut self, body: &ErrorBody) {
        let team = self.team();
        let reason: Option<NoCopy> = body.extra.get("reason").and_then(|v| serde_json::from_value(v.clone()).ok());
        let had_copy = self.paths.replica().exists()
            || !self.settings.archives.is_empty()
            || matches!(self.secrets.get(&self.settings.instance_id), Ok(Some(_)));
        let words = match reason {
            Some(NoCopy::Guest) if had_copy => {
                format!("You're now a guest in {team}, so this computer's copy was deleted.")
            }
            Some(NoCopy::Policy) => format!("Offline copies are turned off for {team}."),
            _ => body.error.clone(),
        };
        self.wipe(&words);
        self.settings.why_not = reason;
        let _ = self.save();
    }

    fn check_status(&self, status: u16, body: &[u8]) -> std::result::Result<(), StepError> {
        if status == 200 {
            return Ok(());
        }
        Err(StepError::Refused(Refusal { status, body: error_body(status, body) }))
    }

    // ------------------------------------------------------------- snapshot

    /// Downloads a snapshot into `.building`, then swaps it in.
    fn snapshot(&mut self, token: &str, protocol: u32) -> std::result::Result<ReplicaMeta, StepError> {
        let meta = self.download(token, protocol)?;
        self.swap_in()?;
        self.took(&meta);
        Ok(meta)
    }

    /// What a new copy says about the person and level.
    fn took(&mut self, meta: &ReplicaMeta) {
        self.settings.level = Some(meta.level);
        self.settings.user_id = Some(meta.user_id.clone());
    }

    /// Downloads a snapshot into `.building`, finished and checked, but not
    /// swapped in: the confirmed copy is untouched until [`Self::swap_in`].
    fn download(&mut self, token: &str, protocol: u32) -> std::result::Result<ReplicaMeta, StepError> {
        let device_id = self.settings.device_id.clone().unwrap_or_default();
        let mut builder = replica::Builder::create(&self.paths.building(), &device_id)?;
        self.paths.ensure_dirs()?;
        // A refusal's body is one JSON object with `error` and `code`; every
        // snapshot line has `type` instead.
        let mut refusal: Option<ErrorBody> = None;
        let mut first = true;
        let status =
            self.transport.send_lines(Request::get("/api/sync/v1/snapshot", Some(token), protocol), &mut |line| {
                if std::mem::take(&mut first)
                    && let Ok(b) = serde_json::from_slice::<ErrorBody>(line)
                {
                    refusal = Some(b);
                    return Ok(());
                }
                builder.line(line)
            })?;
        match status {
            Ok(200) if refusal.is_none() => {}
            Ok(s) => {
                drop(builder);
                let body = refusal.unwrap_or_else(|| error_body(s, b""));
                return Err(StepError::Refused(Refusal { status: s, body }));
            }
            Err(e) => return Err(e.into()),
        }
        if let Some(name) = builder.workspace_name() {
            self.settings.team_name = name;
        }
        Ok(builder.finish()?)
    }

    /// Swaps `.building` in, closing and reopening the copy view.
    fn swap_in(&mut self) -> Result<()> {
        let view = self.view.clone();
        let replica_path = self.paths.replica();
        let mut close = || {
            if let Some(app) = &view {
                set_mode(app, Mode::Recovery(refreshing()));
            }
        };
        let mut reopen = || {
            if let Some(app) = &view {
                reopen_view(app, &replica_path);
            }
        };
        replica::swap(&self.paths.building(), &self.paths.replica(), &mut close, &mut reopen)
    }

    // ------------------------------------------------------------- pull

    /// Pulls every page in one transaction; the cursor moves only after the
    /// last page (SYNC.md, 6.8).
    fn pull(&mut self, token: &str, protocol: u32) -> std::result::Result<(), StepError> {
        let mut puller = replica::Puller::begin(&self.paths.replica())?;
        let cursor = protocol::Cursor {
            instance_id: puller.meta.instance_id.clone(),
            epoch: puller.meta.epoch.clone(),
            seq: puller.meta.cursor_seq,
            event_id: puller.meta.cursor_event_id.clone(),
        };
        let mut after = protocol::At { seq: cursor.seq, event_id: cursor.event_id.clone() };
        loop {
            let req = PullRequest {
                cursor: cursor.clone(),
                after: after.clone(),
                access_version: puller.meta.access_version,
            };
            let res = self.transport.send(Request::post(
                "/api/sync/v1/pull",
                Some(token),
                protocol,
                serde_json::to_vec(&req).map_err(Error::from)?,
            ))?;
            self.check_status(res.status, &res.body)?;
            let answer: PullResponse = serde_json::from_slice(&res.body).map_err(Error::from)?;
            match answer {
                PullResponse::Rows(page) => {
                    if let Err(e) = puller.apply(&page, after.seq) {
                        drop(puller);
                        eprintln!("teambrew: rebuilding the offline copy: {e}");
                        self.snapshot(token, protocol)?;
                        return Ok(());
                    }
                    after = protocol::At { seq: page.to_seq, event_id: page.to_event_id.clone() };
                    if !page.more {
                        let meta = puller.commit(page.to_seq, page.to_event_id, page.level, page.access_version)?;
                        self.settings.level = Some(meta.level);
                        self.refresh_view(meta.cursor_seq);
                        return Ok(());
                    }
                }
                PullResponse::Reset { why, .. } => {
                    drop(puller);
                    return self.reset(why, token, protocol);
                }
                PullResponse::Rebuild { .. } => {
                    // Access changed: same history, new view of it. Nothing
                    // is archived (SYNC.md, 9.5).
                    drop(puller);
                    self.snapshot(token, protocol)?;
                    return Ok(());
                }
            }
        }
    }

    fn refresh_view(&self, seq: i64) {
        if let Some(app) = &self.view {
            let _ = app.live.send(seq);
        }
    }

    // ------------------------------------------------------------- reset

    /// A reset (SYNC.md, 9.2): build a fresh copy, archive the old one, swap
    /// the new one in, then compare the two for "Export what the server
    /// lost" ([`Self::compare_archive`], at the end of the step). Another
    /// workspace at this address stops the worker instead.
    ///
    /// The new copy downloads first, so a download that fails leaves the
    /// confirmed copy in place and readable (the next pull answers `reset`
    /// again). The archive is saved in the settings before the swap, so a
    /// crash between the two never orphans it.
    fn reset(&mut self, why: ResetWhy, token: &str, protocol: u32) -> std::result::Result<(), StepError> {
        if why == ResetWhy::Instance {
            self.stop("This address now answers for a different workspace.");
            return Err(StepError::Local(Error::Refused("another workspace answers here".into())));
        }
        // S2: drop working copy & renumber pending outbox under a fresh client_id before rebuild.
        if let Some(s2) = &self.s2 {
            let _ = s2.reset();
        }
        let meta = self.download(token, protocol)?;
        if let Some(app) = &self.view {
            set_mode(app, Mode::Recovery(refreshing()));
        }
        let archived = match archive::archive_copy(&self.paths) {
            Ok(a) => a,
            Err(e) => {
                let _ = remove_db(&self.paths.building());
                if let Some(app) = &self.view {
                    reopen_view(app, &self.paths.replica());
                }
                return Err(e.into());
            }
        };
        if let Some((file, epoch)) = archived {
            self.settings.archives.push(ArchiveEntry {
                file,
                epoch,
                archived_at: clock::now(),
                why,
                compare_pending: true,
            });
        }
        self.settings.pending_reset = None;
        self.save()?;
        self.swap_in()?;
        self.took(&meta);
        Ok(())
    }

    /// Compares the newest archive a reset left uncompared with the copy now
    /// in place (SYNC.md, 9.2 step 7), and offers "Export what the server
    /// lost" if anything is missing. Runs once a step has the new copy in,
    /// whether the reset's own swap or a later rebuild put it there.
    fn compare_archive(&mut self) {
        let Some(entry) = self.settings.archives.iter().rev().find(|a| a.compare_pending) else { return };
        let file = entry.file.clone();
        let team = self.team();
        match archive::export_lost(&self.paths.dir.join(&file), &self.paths.replica(), &team) {
            Ok(report) if report.is_empty() => self.settings.lost = None,
            Ok(report) => {
                self.settings.message = Some(format!(
                    "{team} was restored from an earlier copy. {} changes this computer had seen are not on {team} now.",
                    report.events.len()
                ));
                self.settings.lost =
                    Some(LostSummary { archive: file, events: report.events.len(), rows: report.rows.len() });
            }
            Err(e) => eprintln!("teambrew: could not compare the archived offline copy: {e}"),
        }
        for a in &mut self.settings.archives {
            a.compare_pending = false;
        }
    }

    /// "Export what the server lost" for the newest (or the named) archive,
    /// written under `parent` (the save dialog's folder).
    pub fn export_lost(&self, archive_file: Option<&str>, parent: &Path) -> Result<std::path::PathBuf> {
        let file = match archive_file {
            Some(f) => self
                .settings
                .archives
                .iter()
                .find(|a| a.file == f)
                .map(|a| a.file.clone())
                .ok_or(Error::NotFound("archive"))?,
            None => self.settings.archives.last().map(|a| a.file.clone()).ok_or(Error::NotFound("archive"))?,
        };
        let report = archive::export_lost(&self.paths.dir.join(&file), &self.paths.replica(), &self.team())?;
        archive::write_lost_export(&report, parent)
    }

    // ------------------------------------------------------------- wipe and off

    /// Revocation or loss of access (SYNC.md, 9.4): stop, offer "Export
    /// pending changes" (empty in S1), then delete the token, the copy and
    /// this team's archives, and set the choice to off. Advisory: a laptop
    /// that never reconnects keeps what it had.
    pub fn wipe(&mut self, message: &str) {
        let _ = self.secrets.delete(&self.settings.instance_id);
        self.delete_copy();
        self.settings.choice = Choice::Off;
        self.settings.level = None;
        self.settings.state = CopyState::Off;
        self.settings.message = Some(message.to_string());
        let _ = self.save();
    }

    /// Takes the copy away from the view, then deletes the replica, a
    /// half-built one, and this team's archives.
    fn delete_copy(&mut self) {
        if let Some(s2) = &self.s2 {
            let _ = s2.delete_files();
        }
        if let Some(app) = &self.view {
            set_mode(
                app,
                Mode::Recovery(Recovery { reason: "removed", file_schema: 0, program_schema: 0, offers: Vec::new() }),
            );
        }
        let _ = remove_db(&self.paths.replica());
        let _ = remove_db(&self.paths.building());
        let _ = archive::delete_archives(&self.paths);
        self.settings.archives.clear();
        self.settings.lost = None;
        self.settings.pending_reset = None;
    }

    /// Turns the copy off (SYNC.md, 7.7): revokes this device on the
    /// authority (best effort), then deletes the token, the copy and its
    /// archives.
    pub fn turn_off(&mut self) -> TeamStatus {
        if let Ok(Some(token)) = self.secrets.get(&self.settings.instance_id)
            && let Ok((_, p)) = self.connect()
        {
            let _ = self.transport.send(Request::post("/api/sync/v1/device/revoke", Some(&token), p, b"{}".to_vec()));
        }
        self.wipe("");
        self.settings.message = None;
        let _ = self.save();
        self.emit();
        self.status()
    }

    /// Runs the loop until `stop` is set: a step, then the 60 s poll (or a
    /// poke, through `nudge`), with back-off from 2 s to 5 minutes, ±20%
    /// jitter, while the team can't be reached.
    pub fn run(&mut self, stop: Arc<AtomicBool>, nudge: std::sync::mpsc::Receiver<()>) {
        let mut backoff = Duration::from_secs(2);
        while !stop.load(Ordering::SeqCst) {
            let st = self.step();
            let wait = if st.reachable || self.failures == 0 {
                backoff = Duration::from_secs(2);
                POLL
            } else {
                let w = jitter(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(300));
                w
            };
            match nudge.recv_timeout(wait) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }
}

fn jitter(d: Duration) -> Duration {
    use rand::Rng;
    let f: f64 = rand::thread_rng().gen_range(0.8..1.2);
    d.mul_f64(f)
}

fn refreshing() -> Recovery {
    Recovery { reason: "refreshing", file_schema: 0, program_schema: 0, offers: Vec::new() }
}

fn set_mode(app: &App, mode: Mode) {
    *app.mode.write().unwrap_or_else(|e| e.into_inner()) = mode;
}

/// Opens the replica for the copy view again after a swap.
pub fn reopen_view(app: &App, replica_path: &Path) {
    match Store::open(replica_path) {
        Ok(store) => {
            set_mode(app, Mode::Normal(Arc::new(Service::new(Arc::new(store)))));
            let _ = app.live.send(0);
        }
        Err(e) => eprintln!("teambrew: could not reopen the offline copy: {e}"),
    }
}

/// The JSON the desktop shell gets for a status change (`sync.team`).
pub fn status_message(st: &TeamStatus) -> Value {
    json!({
        "event": "sync.team", "team_id": st.team_id, "instance_id": st.instance_id, "reachable": st.reachable,
        "state": st.state, "as_of": st.as_of, "pending": st.pending, "held": st.held, "failed": st.failed,
    })
}
