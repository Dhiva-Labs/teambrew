//! The update check (plan, 9.5): once a day, one request for a small signed
//! file on GitHub Releases. It sends nothing about the install: no version,
//! no id, no cookie; a fixed User-Agent. No telemetry.
//!
//! - It runs on servers and the GitHub `.deb` (one build, [`Channel::Release`]).
//!   Snap and Store builds never run it: they update themselves.
//! - It is on by default where it runs, and can be switched off: in the app
//!   (`PUT /api/ops/update-check`), with `crewline update-check --off`, or
//!   with `CREWLINE_UPDATE_CHECK=off` in the environment, which wins.
//! - The file is verified with the release key embedded in the build
//!   ([`super::release_key`]) before anything in it is read. A build without
//!   a key never checks.
//! - It only ever tells: "Crewline 1.2.3 is out". There is no self-updater
//!   (plan, section 12).
//! - It waits until the workspace is set up, so the first request comes
//!   after the first-launch note (desktop) or setup (server) has shown the
//!   switch.
//!
//! The file (`crewline-release.json`, written by
//! `scripts/release-checksums.sh`):
//!
//! ```json
//! {"payload":"{\"kind\":\"crewline-release\",\"version\":\"1.2.3\",...}","signature":"<128 hex>"}
//! ```
//!
//! The signature is Ed25519 over [`CONTEXT`] followed by the payload string's
//! bytes, exactly as they are, so the same key's signature on `SHA256SUMS`
//! can never pass as one on this file.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::data;
use super::jobs::{Cx, Job, JobReport};
use super::release_key;
use super::when::{iso, parse_iso};
use crate::api::AppKind;
use crate::db::Store;
use crate::error::{Error, Result};
use crate::service::query;

/// Where the signed file is: the latest release's asset.
pub const UPDATE_URL: &str = "https://github.com/Dhiva-Labs/crewline/releases/latest/download/crewline-release.json";
/// The only place a notice may link to: this project's releases, as plain
/// path segments under it ([`notes_url_ok`]). A forged file, even one signed
/// with a leaked key, can't send people elsewhere.
pub const NOTES_PREFIX: &str = "https://github.com/Dhiva-Labs/crewline/releases";
/// What every signature on this file starts with.
pub const CONTEXT: &[u8] = b"crewline release metadata v1\n";
pub const KIND: &str = "crewline-release";
/// The file is small; anything bigger is refused unread.
pub const MAX_BYTES: u64 = 64 * 1024;
/// One request a day. After a failure, try again 3 hours later, then 6,
/// then 12, and from then on once a day, so a file that keeps failing never
/// makes more than one request a day for long.
pub const EVERY: chrono::Duration = chrono::Duration::hours(24);
pub const RETRY: chrono::Duration = chrono::Duration::hours(3);
/// How far past the check a file's signing time counts, so a file dated in
/// the future (a wrong clock, or a forged file) can't hold back later ones.
pub const FUTURE_SLACK: chrono::Duration = chrono::Duration::days(1);
/// One line on what the check does, for the first-launch note and setup.
pub const WHAT_IT_DOES: &str = "Once a day Crewline fetches a small signed file from GitHub Releases to see \
    whether a newer version is out. It sends nothing about this install.";

const ENABLED_KEY: &str = "update_check.enabled";
const STATE_KEY: &str = "update_check.state";

fn refused(m: impl Into<String>) -> Error {
    Error::Refused(m.into())
}

/// A release version: MAJOR.MINOR.PATCH with an optional pre-release, in
/// semver order. A leading `v` and build metadata (`+…`) are ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<String>,
}

impl FromStr for Version {
    type Err = Error;

    fn from_str(s: &str) -> Result<Version> {
        let bad = || Error::Invalid(format!("{s:?} is not a version like 1.2.3"));
        let s0 = s.trim().strip_prefix('v').unwrap_or(s.trim());
        let core_pre = s0.split('+').next().unwrap_or("");
        let (core, pre) = match core_pre.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (core_pre, None),
        };
        let nums: Vec<u64> = core
            .split('.')
            .map(|n| if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) { None } else { n.parse().ok() })
            .collect::<Option<_>>()
            .ok_or_else(bad)?;
        let &[major, minor, patch] = nums.as_slice() else { return Err(bad()) };
        let pre: Vec<String> = match pre {
            None => Vec::new(),
            Some(p) => {
                let ids: Vec<String> = p.split('.').map(str::to_string).collect();
                if ids.iter().any(|i| i.is_empty() || !i.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
                    return Err(bad());
                }
                ids
            }
        };
        Ok(Version { major, minor, patch, pre })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            write!(f, "-{}", self.pre.join("."))?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Version) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(o.major, o.minor, o.patch)).then_with(|| {
            match (self.pre.is_empty(), o.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&o.pre) {
                        let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(x), Ok(y)) => x.cmp(&y),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => a.cmp(b),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    self.pre.len().cmp(&o.pre.len())
                }
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Version) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// This program's version.
pub fn running() -> Version {
    crate::ops::upgrade::VERSION.parse().expect("the crate version is a version")
}

/// What the signed file says about the latest release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    #[serde(default)]
    pub published_at: Option<String>,
    /// The release notes, under [`NOTES_PREFIX`].
    #[serde(default)]
    pub notes_url: Option<String>,
    /// The release notes flag a security fix (plan, 9.7).
    #[serde(default)]
    pub security: bool,
}

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct Payload {
    kind: String,
    #[serde(flatten)]
    release: Release,
}

/// Checks the signed file with `key` and returns what it says. The signature
/// is checked before the payload is parsed.
pub fn verify(bytes: &[u8], key: &[u8; 32]) -> Result<Release> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(refused("the release file is too big"));
    }
    let env: Envelope =
        serde_json::from_slice(bytes).map_err(|e| refused(format!("the release file is not readable: {e}")))?;
    let sig = release_key::hex_decode(env.signature.trim())
        .filter(|s| s.len() == 64)
        .ok_or_else(|| refused("the release file's signature is not 64 bytes of hex"))?;
    let mut msg = CONTEXT.to_vec();
    msg.extend_from_slice(env.payload.as_bytes());
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(&msg, &sig)
        .map_err(|_| refused("the release file's signature does not match the release key"))?;
    let p: Payload = serde_json::from_str(&env.payload)
        .map_err(|e| refused(format!("the signed release payload is not readable: {e}")))?;
    if p.kind != KIND {
        return Err(refused(format!("the signed file is a {:?}, not a {KIND:?}", p.kind)));
    }
    let v: Version = p.release.version.parse()?;
    if let Some(u) = &p.release.notes_url
        && !notes_url_ok(u)
    {
        return Err(refused(format!("the release notes address is not under {NOTES_PREFIX}/")));
    }
    if let Some(t) = &p.release.published_at
        && parse_iso(t).is_none()
    {
        return Err(refused(format!("the release file's time {t:?} is not an ISO 8601 time")));
    }
    Ok(Release { version: v.to_string(), ..p.release })
}

/// Is this a link a notice may show? [`NOTES_PREFIX`] itself, or plain path
/// segments under it (letters, digits, `.`, `_`, `+`, `-`), none of them `.`
/// or `..`: no query, no fragment, no escapes, so a browser opens exactly
/// this project's releases.
pub fn notes_url_ok(u: &str) -> bool {
    let Some(rest) = u.strip_prefix(NOTES_PREFIX) else { return false };
    if rest.is_empty() {
        return true;
    }
    let Some(rest) = rest.strip_prefix('/') else { return false };
    rest.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
    })
}

/// What a verified release means for this program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    UpToDate,
    Available,
    /// Older than this program (a pre-release or newer build is running):
    /// never offered, since that would be a downgrade.
    Older,
}

/// The newest release file this install has accepted with this build's key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub version: Version,
    /// When that file says it was signed (`published_at`), at most
    /// [`FUTURE_SLACK`] past the check that accepted it.
    pub published_at: Option<DateTime<Utc>>,
}

/// Compares a verified release with this program and with the newest file
/// this install has already accepted. A file signed before that one is
/// refused: a replayed old file must not hide a newer release. A release
/// that was withdrawn and followed by a lower version signed later is not a
/// replay, so the later file is accepted. Files without a time are ordered
/// by version.
pub fn evaluate(
    found: &Version,
    published_at: Option<DateTime<Utc>>,
    running: &Version,
    seen: Option<&Seen>,
) -> Result<Verdict> {
    if let Some(s) = seen {
        let replay = match (published_at, s.published_at) {
            (Some(f), Some(h)) => f < h || (f == h && found < &s.version),
            _ => found < &s.version,
        };
        if replay {
            return Err(refused(format!(
                "refused the release file for {found}: the file for {}{} was already seen, so this is an older \
                 file played back",
                s.version,
                s.published_at.map(|t| format!(", signed {}", iso(t))).unwrap_or_default()
            )));
        }
    }
    Ok(match found.cmp(running) {
        Ordering::Less => Verdict::Older,
        Ordering::Equal => Verdict::UpToDate,
        Ordering::Greater => Verdict::Available,
    })
}

/// How this build was packaged, which decides whether it checks at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// GitHub `.deb`, the server package (PPA), the Docker image and the
    /// static binaries: release builds made with `CREWLINE_CHANNEL=release`.
    Release,
    /// The snap: it updates itself.
    Snap,
    /// The Microsoft Store: it updates Crewline itself.
    Store,
    /// Built from source, or a development build.
    Source,
}

impl Channel {
    /// From the build (`CREWLINE_CHANNEL` when compiled) and the environment
    /// (`SNAP` is set inside every snap, whatever the build said).
    pub fn detect() -> Channel {
        Channel::from_parts(option_env!("CREWLINE_CHANNEL"), std::env::var_os("SNAP").is_some_and(|v| !v.is_empty()))
    }

    pub fn from_parts(build: Option<&str>, in_snap: bool) -> Channel {
        if in_snap {
            return Channel::Snap;
        }
        match build.map(str::trim) {
            Some("release") => Channel::Release,
            Some("snap") => Channel::Snap,
            Some("store") => Channel::Store,
            _ => Channel::Source,
        }
    }
}

/// Whether this build may check, and with which key.
#[derive(Clone, Debug)]
pub struct Policy {
    pub channel: Channel,
    pub key: Option<[u8; 32]>,
}

impl Policy {
    pub fn from_build() -> Policy {
        Policy { channel: Channel::detect(), key: release_key::public_key() }
    }

    /// Why this build never checks, or None when it can.
    pub fn unavailable(&self) -> Option<&'static str> {
        match self.channel {
            Channel::Snap => Some("The snap updates itself, so there is no update check."),
            Channel::Store => Some("The Microsoft Store updates Crewline, so there is no update check."),
            _ if self.key.is_none() => Some("This build has no release key, so it does not check for updates."),
            _ => None,
        }
    }

    /// On by default for release builds (plan, 9.5); off for source builds
    /// until switched on.
    pub fn default_on(&self) -> bool {
        self.unavailable().is_none() && self.channel == Channel::Release
    }

    /// The switch: the environment wins, then the saved choice, then the
    /// default. Never on where the check is unavailable.
    pub fn enabled(&self, saved: Option<bool>, env: Option<&str>) -> bool {
        if self.unavailable().is_some() {
            return false;
        }
        match env.map(|e| e.trim().to_ascii_lowercase()).as_deref() {
            Some("0" | "off" | "false" | "no") => return false,
            Some("1" | "on" | "true" | "yes") => return true,
            _ => {}
        }
        saved.unwrap_or_else(|| self.default_on())
    }
}

fn env_switch() -> Option<String> {
    std::env::var("CREWLINE_UPDATE_CHECK").ok().filter(|v| !v.trim().is_empty())
}

/// The address checked: [`UPDATE_URL`], or `CREWLINE_UPDATE_URL` (https only)
/// for a mirror or a test.
pub fn update_url() -> String {
    std::env::var("CREWLINE_UPDATE_URL")
        .ok()
        .filter(|u| u.starts_with("https://"))
        .unwrap_or_else(|| UPDATE_URL.to_string())
}

/// Fetches the signed file.
pub trait Fetcher: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>>;
}

/// The real fetch: https only, a fixed User-Agent, no cookies, a size cap.
pub struct HttpsFetcher;

impl Fetcher for HttpsFetcher {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        if !url.starts_with("https://") {
            return Err(refused("the update check uses https only"));
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(Duration::from_secs(20)))
            .max_redirects(5)
            .user_agent("Crewline update check")
            .build()
            .into();
        let mut res = agent.get(url).call().map_err(|e| refused(format!("could not fetch {url}: {e}")))?;
        res.body_mut()
            .with_config()
            .limit(MAX_BYTES)
            .read_to_vec()
            .map_err(|e| refused(format!("could not read the release file: {e}")))
    }
}

/// What the app, `doctor` and the CLI show.
#[derive(Clone, Debug, Serialize)]
pub struct Status {
    /// Can this build check at all?
    pub available: bool,
    /// Why not, when it can't.
    pub reason: Option<String>,
    pub channel: Channel,
    pub enabled: bool,
    /// The environment decides (`CREWLINE_UPDATE_CHECK`), so the switch is
    /// greyed out.
    pub set_by_environment: bool,
    pub running: String,
    pub last_checked_at: Option<String>,
    pub last_error: Option<String>,
    /// A newer release, when one is out.
    pub update: Option<Release>,
    pub what_it_does: &'static str,
}

fn state(c: &Connection) -> Result<Value> {
    Ok(if data::has_tables(c) { data::setting(c, STATE_KEY)?.unwrap_or_else(|| json!({})) } else { json!({}) })
}

fn saved_switch(c: &Connection) -> Result<Option<bool>> {
    Ok(if data::has_tables(c) { data::setting(c, ENABLED_KEY)?.and_then(|v| v.as_bool()) } else { None })
}

pub fn status(c: &Connection, policy: &Policy) -> Result<Status> {
    let st = state(c)?;
    let env = env_switch();
    let running = running();
    let update = st
        .get("latest")
        .and_then(|v| serde_json::from_value::<Release>(v.clone()).ok())
        .filter(|r| r.version.parse::<Version>().is_ok_and(|v| v > running));
    Ok(Status {
        available: policy.unavailable().is_none(),
        reason: policy.unavailable().map(str::to_string),
        channel: policy.channel,
        enabled: policy.enabled(saved_switch(c)?, env.as_deref()),
        set_by_environment: env.is_some() && policy.unavailable().is_none(),
        running: running.to_string(),
        last_checked_at: st["last_checked_at"].as_str().map(str::to_string),
        last_error: st["last_error"].as_str().map(str::to_string),
        update: if policy.unavailable().is_none() { update } else { None },
        what_it_does: WHAT_IT_DOES,
    })
}

/// Saves the switch.
pub fn set_enabled(store: &Store, policy: &Policy, on: bool, now: DateTime<Utc>) -> Result<()> {
    if let Some(why) = policy.unavailable() {
        return Err(refused(why));
    }
    store.write(|tx| data::set_setting(tx, ENABLED_KEY, &json!(on), &iso(now)))
}

/// May this person switch the check? An owner or admin. On a desktop before
/// setup there is no owner yet, and the window is the only one using the
/// app: the first-launch note shows the switch then (plan, 9.1), so the
/// window may. A team server always needs someone signed in. (The server
/// slice's role check replaces the lookup at integration.)
pub fn may_switch(c: &Connection, kind: AppKind, user_id: Option<&str>) -> Result<()> {
    let Some(uid) = user_id else {
        return match kind {
            AppKind::Desktop if query::owner(c)?.is_none() => Ok(()),
            AppKind::Desktop => Err(refused("Only the owner can change the update check.")),
            AppKind::Server => Err(refused("Sign in to change the update check.")),
        };
    };
    let role: Option<String> = rusqlite::OptionalExtension::optional(c.query_row(
        "SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0",
        [uid],
        |r| r.get(0),
    ))?;
    match role.as_deref() {
        Some("owner" | "admin") => Ok(()),
        _ => Err(refused("Only an owner or admin can change the update check.")),
    }
}

/// Switches the check for this person, if they may, and says where it
/// stands now: `PUT /api/ops/update-check`.
pub fn switch_for(
    store: &Store,
    policy: &Policy,
    kind: AppKind,
    user_id: Option<&str>,
    on: bool,
    now: DateTime<Utc>,
) -> Result<Status> {
    store.read(|c| may_switch(c, kind, user_id))?;
    set_enabled(store, policy, on, now)?;
    store.read(|c| status(c, policy))
}

/// The newest file accepted with `key`. One accepted with another key (the
/// release key was replaced) counts for nothing.
fn seen(st: &Value, key: &[u8; 32]) -> Option<Seen> {
    let s = &st["seen"];
    if s["key"].as_str() != Some(release_key::hex_encode(key).as_str()) {
        return None;
    }
    Some(Seen {
        version: s["version"].as_str()?.parse().ok()?,
        published_at: s["published_at"].as_str().and_then(parse_iso),
    })
}

/// Checks now: fetch, verify, compare, remember. The outcome, or why not.
pub fn check_now(
    store: &Store,
    policy: &Policy,
    fetcher: &dyn Fetcher,
    url: &str,
    now: DateTime<Utc>,
) -> Result<(Verdict, Release)> {
    if let Some(why) = policy.unavailable() {
        return Err(refused(why));
    }
    let key = policy.key.expect("a key, when available");
    let at = iso(now);
    let outcome = (|| -> Result<(Verdict, Release, Seen)> {
        let bytes = fetcher.get(url)?;
        let release = verify(&bytes, &key)?;
        let found: Version = release.version.parse()?;
        let signed = release.published_at.as_deref().and_then(parse_iso);
        let before = seen(&store.read(state)?, &key);
        let verdict = evaluate(&found, signed, &running(), before.as_ref())?;
        // Remember this file. Its time counts at most a day past now.
        let capped = signed.map(|t| t.min(now + FUTURE_SLACK));
        let after = Seen { version: found, published_at: capped.max(before.and_then(|b| b.published_at)) };
        Ok((verdict, release, after))
    })();
    store.write(|tx| {
        let mut st = state(tx)?;
        st["last_attempt_at"] = json!(at);
        match &outcome {
            Ok((verdict, release, after)) => {
                st["last_checked_at"] = json!(at);
                st["last_error"] = Value::Null;
                st["failures"] = json!(0);
                st["seen"] = json!({
                    "version": after.version.to_string(),
                    "published_at": after.published_at.map(iso),
                    "key": release_key::hex_encode(&key),
                });
                st["latest"] = if *verdict == Verdict::Available { json!(release) } else { Value::Null };
            }
            Err(e) => {
                st["last_error"] = json!(e.to_string());
                st["failures"] = json!(st["failures"].as_u64().unwrap_or(0) + 1);
            }
        }
        data::set_setting(tx, STATE_KEY, &st, &at)
    })?;
    outcome.map(|(v, r, _)| (v, r))
}

/// How long to wait after the last attempt: a day after a good one; after
/// `failures` failed ones in a row, [`RETRY`] doubled each time, never more
/// than a day.
pub fn wait_after(failures: u64) -> chrono::Duration {
    if failures == 0 {
        return EVERY;
    }
    let doublings = (failures - 1).min(4) as i32;
    (RETRY * (1 << doublings)).min(EVERY)
}

/// Is a check due at `now`? See [`wait_after`].
pub fn due(c: &Connection, now: DateTime<Utc>) -> Result<bool> {
    let st = state(c)?;
    let Some(last) = st["last_attempt_at"].as_str().and_then(parse_iso) else { return Ok(true) };
    let failures = st["failures"].as_u64().unwrap_or(if st["last_error"].is_null() { 0 } else { 1 });
    Ok(now - last >= wait_after(failures) || last > now)
}

/// The scheduler job.
pub struct UpdateCheckJob {
    pub policy: Policy,
    pub fetcher: Arc<dyn Fetcher>,
    pub url: String,
}

impl UpdateCheckJob {
    /// The check as this build was packaged.
    pub fn from_build() -> UpdateCheckJob {
        UpdateCheckJob { policy: Policy::from_build(), fetcher: Arc::new(HttpsFetcher), url: update_url() }
    }
}

impl Job for UpdateCheckJob {
    fn name(&self) -> &'static str {
        "update_check"
    }

    fn run(&self, cx: &Cx<'_>) -> Result<JobReport> {
        if let Some(why) = self.policy.unavailable() {
            return Ok(JobReport::note(0, why));
        }
        let (set_up, on, is_due) = cx.store.read(|c| {
            if !data::has_tables(c) {
                return Ok((true, false, false));
            }
            Ok((
                query::workspace(c)?.is_some(),
                self.policy.enabled(saved_switch(c)?, env_switch().as_deref()),
                due(c, cx.now)?,
            ))
        })?;
        if !set_up {
            return Ok(JobReport::note(0, "the workspace is not set up yet"));
        }
        if !on {
            return Ok(JobReport::note(0, "switched off"));
        }
        if !is_due {
            return Ok(JobReport::note(0, "checked within the day"));
        }
        let (verdict, release) = check_now(cx.store, &self.policy, self.fetcher.as_ref(), &self.url, cx.now)?;
        Ok(match verdict {
            Verdict::Available => JobReport::note(1, format!("Crewline {} is available", release.version)),
            _ => JobReport::note(0, "up to date"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    #[test]
    fn versions_order_like_semver() {
        assert!(v("1.2.3") < v("1.2.4"));
        assert!(v("1.10.0") > v("1.9.9"));
        assert!(v("1.0.0-beta.2") < v("1.0.0-beta.11"));
        assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
        assert!(v("1.0.0-rc.1") < v("1.0.0"));
        assert!(v("1.0.0-1") < v("1.0.0-a"));
        assert_eq!(v("v2.0.1+build.7"), v("2.0.1"));
        assert_eq!(v("1.2.3-rc.1").to_string(), "1.2.3-rc.1");
        for bad in ["1.2", "1.2.3.4", "1.x.3", "", "1.2.3-", "1.2.3-a..b", "01.2.3a"] {
            assert!(bad.parse::<Version>().is_err(), "{bad}");
        }
    }

    #[test]
    fn the_channel_decides_and_snap_always_wins() {
        assert_eq!(Channel::from_parts(Some("release"), false), Channel::Release);
        assert_eq!(Channel::from_parts(Some("release"), true), Channel::Snap);
        assert_eq!(Channel::from_parts(Some("store"), false), Channel::Store);
        assert_eq!(Channel::from_parts(None, false), Channel::Source);
        assert_eq!(Channel::from_parts(Some("anything"), false), Channel::Source);
    }

    #[test]
    fn the_switch() {
        let key = Some([7u8; 32]);
        let rel = Policy { channel: Channel::Release, key };
        assert!(rel.enabled(None, None), "on by default for release builds");
        assert!(!rel.enabled(Some(false), None));
        assert!(!rel.enabled(Some(true), Some("off")), "the environment wins");
        assert!(rel.enabled(Some(false), Some("on")));
        let src = Policy { channel: Channel::Source, key };
        assert!(!src.enabled(None, None), "off by default from source");
        assert!(src.enabled(Some(true), None));
        for p in [
            Policy { channel: Channel::Snap, key },
            Policy { channel: Channel::Store, key },
            Policy { channel: Channel::Release, key: None },
        ] {
            assert!(p.unavailable().is_some());
            assert!(!p.enabled(Some(true), Some("on")), "never where it can't run");
        }
    }

    fn t(s: &str) -> Option<DateTime<Utc>> {
        parse_iso(s)
    }

    #[test]
    fn evaluates_against_the_running_build_and_what_was_seen() {
        assert_eq!(evaluate(&v("1.2.0"), None, &v("1.2.0"), None).unwrap(), Verdict::UpToDate);
        assert_eq!(evaluate(&v("1.3.0"), None, &v("1.2.0"), None).unwrap(), Verdict::Available);
        assert_eq!(evaluate(&v("1.1.0"), None, &v("1.2.0"), None).unwrap(), Verdict::Older);
        // Without times, the version decides.
        let untimed = Seen { version: v("1.4.0"), published_at: None };
        assert!(evaluate(&v("1.3.0"), None, &v("1.2.0"), Some(&untimed)).is_err());
        assert_eq!(evaluate(&v("1.4.0"), None, &v("1.2.0"), Some(&untimed)).unwrap(), Verdict::Available);
        // With times, the signing time decides: an older file is a replay,
        // whatever its version; a lower version signed later is a withdrawal.
        let seen = Seen { version: v("1.4.0"), published_at: t("2027-03-02T10:00:00Z") };
        assert!(evaluate(&v("1.3.0"), t("2027-03-01T10:00:00Z"), &v("1.2.0"), Some(&seen)).is_err());
        assert!(evaluate(&v("1.5.0"), t("2027-03-01T10:00:00Z"), &v("1.2.0"), Some(&seen)).is_err());
        assert_eq!(
            evaluate(&v("1.3.3"), t("2027-03-05T10:00:00Z"), &v("1.2.0"), Some(&seen)).unwrap(),
            Verdict::Available
        );
        assert_eq!(
            evaluate(&v("1.4.0"), t("2027-03-02T10:00:00Z"), &v("1.2.0"), Some(&seen)).unwrap(),
            Verdict::Available,
            "the same file again"
        );
        assert!(evaluate(&v("1.3.9"), t("2027-03-02T10:00:00Z"), &v("1.2.0"), Some(&seen)).is_err());
    }

    #[test]
    fn failures_back_off_to_once_a_day() {
        let h = chrono::Duration::hours;
        assert_eq!(wait_after(0), h(24));
        assert_eq!(wait_after(1), h(3));
        assert_eq!(wait_after(2), h(6));
        assert_eq!(wait_after(3), h(12));
        assert_eq!(wait_after(4), h(24));
        assert_eq!(wait_after(1000), h(24));
    }

    #[test]
    fn notes_links_stay_under_the_projects_releases() {
        for good in [
            "https://github.com/Dhiva-Labs/crewline/releases",
            "https://github.com/Dhiva-Labs/crewline/releases/tag/v1.2.3",
            "https://github.com/Dhiva-Labs/crewline/releases/tag/v1.2.3-rc.1",
            "https://github.com/Dhiva-Labs/crewline/releases/latest",
        ] {
            assert!(notes_url_ok(good), "{good}");
        }
        for bad in [
            "https://github.com/Dhiva-Labs/crewline/../../evil/repo/releases",
            "https://github.com/Dhiva-Labs/crewline/releases/../../../evil/repo",
            "https://github.com/Dhiva-Labs/crewline/releases/./tag",
            "https://github.com/Dhiva-Labs/crewline/releases/%2e%2e/x",
            "https://github.com/Dhiva-Labs/crewline/issues/1",
            "https://github.com/Dhiva-Labs/crewline/pull/2",
            "https://github.com/Dhiva-Labs/crewline/releasesX",
            "https://github.com/Dhiva-Labs/crewline/releases/",
            "https://github.com/Dhiva-Labs/crewline/releases//x",
            "https://github.com/Dhiva-Labs/crewline/releases/tag/v1?x=1",
            "https://github.com/Dhiva-Labs/crewline/releases/tag/v1#x",
            "https://github.com/Dhiva-Labs/crewline/releases/tag\\x",
            "https://github.com/Dhiva-Labs/crewline/releases/tag v1",
            "http://github.com/Dhiva-Labs/crewline/releases",
            "https://github.com/Dhiva-Labs/crewline",
        ] {
            assert!(!notes_url_ok(bad), "{bad}");
        }
    }
}
