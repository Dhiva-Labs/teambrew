//! One-click Claude: sets up every Claude app on this computer to reach
//! Teambrew, and undoes it. Shared by the desktop app's Settings → Claude
//! screen (`/api/ai/claude/...`, desktop only) and `teambrew connect claude`.
//!
//! For each client it writes one stdio server entry, `teambrew` (or
//! `teambrew-<team>` for a joined team), that runs this install's
//! `teambrew mcp` with a token of its own, so each can be revoked alone.
//! The entry's env marks it as Teambrew's (`TEAMBREW_CONNECT`); an entry of
//! that name without the mark is someone else's, and is replaced only when
//! the person says so. Claude Code also gets the plugin's five skills.
//!
//! Files: only [`clients::Client::config_path`], with a one-time
//! `<file>.teambrew-backup`, atomic writes and mode 0600 ([`files`]). The
//! token is never logged, and never put on a command line: `claude mcp
//! add-json` reads the entry from stdin.

pub mod clients;
pub mod files;
pub mod jsonc;
pub mod skills;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

pub use clients::{Client, Env, Format, Os};

/// The env key that marks an entry as Teambrew's; its value names the
/// target (`local`, or `team:<id>`).
pub const MARK: &str = "TEAMBREW_CONNECT";
/// The env key with the entry's token id (local entries), for revoking.
pub const TOKEN_ID: &str = "TEAMBREW_TOKEN_ID";
pub const TOKEN_ENV: &str = "TEAMBREW_TOKEN";
/// What a dry run shows in place of the token.
pub const REDACTED: &str = "<new token>";

const CLI_TIMEOUT: Duration = Duration::from_secs(30);

/// One connect or disconnect at a time (two would race on the same file).
static BUSY: Mutex<()> = Mutex::new(());

/// What an entry runs.
#[derive(Clone, Debug)]
pub struct Target {
    pub program: PathBuf,
    pub data_dir: PathBuf,
    pub team: Option<Team>,
}

#[derive(Clone, Debug)]
pub struct Team {
    pub id: String,
    pub name: String,
}

/// `Office Plan!` -> `office-plan`.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let mut s = s.trim_end_matches('-').to_string();
    // At most 40 characters, cut between words when it can be.
    if s.len() > 40 {
        s.truncate(40);
        if let Some(i) = s.rfind('-').filter(|i| *i >= 8) {
            s.truncate(i);
        }
        s = s.trim_end_matches('-').to_string();
    }
    if s.is_empty() { "team".into() } else { s }
}

impl Target {
    pub fn entry_name(&self) -> String {
        match &self.team {
            None => "teambrew".into(),
            Some(t) => format!("teambrew-{}", slug(&t.name)),
        }
    }

    pub fn mark(&self) -> String {
        match &self.team {
            None => "local".into(),
            Some(t) => format!("team:{}", t.id),
        }
    }

    pub fn args(&self) -> Vec<String> {
        let mut a = vec!["mcp".to_string(), "--data-dir".to_string(), path_text(&self.data_dir)];
        if let Some(t) = &self.team {
            a.push("--team".into());
            a.push(t.id.clone());
        }
        a
    }

    fn entry(&self, format: Format, token: &str, token_id: Option<&str>) -> Entry {
        let mut env = std::collections::BTreeMap::new();
        env.insert(TOKEN_ENV.to_string(), token.to_string());
        env.insert(MARK.to_string(), self.mark());
        if let Some(id) = token_id {
            env.insert(TOKEN_ID.to_string(), id.to_string());
        }
        Entry {
            kind: (format != Format::Desktop).then_some("stdio"),
            command: path_text(&self.program),
            args: self.args(),
            env,
        }
    }

    /// The token's name: "Claude Desktop on laptop" (at most 80 characters).
    pub fn token_label(&self, client: Client, host: &str) -> String {
        let mut s = format!("{} on {host}", client.label());
        if let Some(t) = &self.team {
            s = format!("{s} ({})", t.name);
        }
        if s.chars().count() > 80 {
            s = s.chars().take(79).collect::<String>() + "…";
        }
        s
    }
}

/// One server entry, in the order people expect to read it.
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    pub command: String,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
}

/// A path as an app reads it: on Windows without the `\\?\` prefix that
/// `canonicalize` adds (Claude and VS Code do not take it).
pub fn path_text(p: &Path) -> String {
    let s = p.display().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
        _ => s,
    }
}

/// This install's `teambrew` at a path that lasts: a snap's revision
/// folder changes at every refresh, so a snap uses /snap/bin/teambrew.
pub fn stable_program(exe: &Path) -> PathBuf {
    let canon = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    if canon.starts_with("/snap/") {
        let bin = PathBuf::from("/snap/bin/teambrew");
        if bin.exists() {
            return bin;
        }
    }
    canon
}

/// Who makes and ends the per-client tokens.
pub trait Tokens {
    /// A new read-write stdio token: (id, secret).
    fn mint(&self, label: &str) -> Result<(String, String), String>;
    fn revoke(&self, id: &str, reason: &str) -> Result<(), String>;
    /// Whether the token is live (not revoked or expired).
    fn live(&self, id: &str) -> bool;
}

/// [`Tokens`] on a workspace: personal stdio tokens of `user_id`, made
/// and revoked in commands (logged as api_token events, never the secret).
pub struct ServiceTokens<'a> {
    pub svc: &'a crate::service::Service,
    pub user_id: String,
    pub via: crate::service::Via,
}

impl ServiceTokens<'_> {
    fn actor(&self) -> crate::service::Actor {
        crate::service::Actor { user_id: Some(self.user_id.clone()), via: self.via, agent: None }
    }
}

impl Tokens for ServiceTokens<'_> {
    fn mint(&self, label: &str) -> Result<(String, String), String> {
        use crate::features::ai::{service as ai_service, tokens as t};
        let secret = t::new_secret();
        let hash = t::hash(&secret);
        let input = ai_service::NewToken {
            name: label.to_string(),
            access: Some("read_write".into()),
            channel: Some("stdio".into()),
            projects: None,
            expires_in_days: None,
        };
        let uid = self.user_id.clone();
        let made = self
            .svc
            .command(&self.actor(), None, |w| {
                ai_service::create_token(w, &uid, &input, &hash, t::Channel::Stdio, &[t::Channel::Stdio])
            })
            .map_err(|e| e.to_string())?;
        Ok((made.id, secret))
    }

    fn revoke(&self, id: &str, reason: &str) -> Result<(), String> {
        let uid = self.user_id.clone();
        match self
            .svc
            .command(&self.actor(), None, |w| crate::features::ai::service::revoke_token(w, id, Some(&uid), reason))
        {
            Ok(()) | Err(crate::error::Error::NotFound(_)) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn live(&self, id: &str) -> bool {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.svc
            .store()
            .read(|c| {
                Ok(rusqlite::OptionalExtension::optional(c.query_row(
                    "SELECT 1 FROM api_token WHERE id = ?1 AND user_id = ?2 AND revoked_at IS NULL
                        AND (expires_at IS NULL OR expires_at > ?3)",
                    rusqlite::params![id, self.user_id, now],
                    |r| r.get::<_, i64>(0),
                ))?
                .is_some())
            })
            .unwrap_or(false)
    }
}

/// [`Tokens`] on a joined team: the desktop window makes and revokes them
/// with the team window's signed-in session (`api::window`, request
/// `claude.team`), as the person, with their rights on the team. Without a
/// window, or signed out of the team, `mint` says why and the person pastes
/// a key instead.
pub struct TeamTokens {
    pub team_id: String,
}

/// What the window may take to answer: a sign-in check and one request.
const TEAM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(25);

impl TeamTokens {
    fn ask(&self, op: &str, extra: Value) -> Result<Value, String> {
        let mut m = serde_json::Map::new();
        m.insert("op".into(), json!(op));
        m.insert("team_id".into(), json!(self.team_id));
        if let Value::Object(e) = extra {
            m.extend(e);
        }
        let r = crate::api::window::ask("claude.team", m, TEAM_TIMEOUT).map_err(|e| {
            if e == "no window" {
                "Teambrew can't make a key for the team from here. Paste one from the team instead.".to_string()
            } else {
                e
            }
        })?;
        if r.get("ok") == Some(&Value::Bool(true)) {
            Ok(r)
        } else {
            Err(match r.get("error").and_then(Value::as_str) {
                Some("not_signed_in") => "Sign in to the team first: open it, sign in, then connect again.".to_string(),
                Some(e) => e.to_string(),
                None => "The team did not make a key.".to_string(),
            })
        }
    }
}

impl Tokens for TeamTokens {
    fn mint(&self, label: &str) -> Result<(String, String), String> {
        let r = self.ask("mint", json!({ "name": label }))?;
        let secret = r.get("secret").and_then(Value::as_str).filter(|s| crate::features::ai::tokens::well_formed(s));
        let id = r.get("token_id").and_then(Value::as_str);
        match (id, secret) {
            (Some(id), Some(secret)) => Ok((id.to_string(), secret.to_string())),
            _ => Err("The team's answer had no key in it.".into()),
        }
    }
    fn revoke(&self, id: &str, _reason: &str) -> Result<(), String> {
        self.ask("revoke", json!({ "token_id": id })).map(|_| ())
    }
    fn live(&self, _id: &str) -> bool {
        // Checked by the team on every call; not from here.
        true
    }
}

/// Whether the desktop window can make team keys (so the screen offers
/// one click for teams, not a key to paste).
pub fn window_makes_team_keys() -> bool {
    crate::api::window::can("claude.team")
}

/// At app start: Claude Code's Teambrew skills from an older version are
/// refreshed, quietly and keeping the token, while Claude Code still has a
/// Teambrew entry. Returns the skills written, if any.
pub fn refresh_skills(env: &Env) -> Option<Vec<String>> {
    let dir = env.claude_skills();
    if skills::ours(&dir).is_empty() || skills::state(&dir, crate::ops::upgrade::VERSION).outdated.is_empty() {
        return None;
    }
    let read = read_config(Client::ClaudeCode, env).ok()?;
    if !entries(Client::ClaudeCode, read.text.as_deref()).iter().any(|(_, v)| mark_of(v).is_some()) {
        return None;
    }
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    skills::install(&dir, crate::ops::upgrade::VERSION).ok().map(|s| s.installed)
}

/// [`refresh_skills`] for this process's home, on its own thread.
pub fn refresh_skills_in_background() {
    std::thread::spawn(|| {
        if let Some(env) = Env::from_process()
            && let Some(done) = refresh_skills(&env)
        {
            eprintln!("teambrew: refreshed {} Teambrew skills for Claude Code", done.len());
        }
    });
}

/// The local target for a data folder, run by this program.
pub fn local_target(data_dir: &Path) -> Target {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("teambrew"));
    let data_dir = data_dir.canonicalize().unwrap_or_else(|_| data_dir.to_path_buf());
    Target { program: stable_program(&exe), data_dir, team: None }
}

/// The teams this data folder has joined, as targets.
pub fn team_targets(data_dir: &Path) -> Vec<(crate::features::moves::teams::Team, Target)> {
    let base = local_target(data_dir);
    crate::features::moves::teams::list(data_dir)
        .unwrap_or_default()
        .into_iter()
        .map(|t| {
            let target = Target { team: Some(Team { id: t.id.clone(), name: t.name.clone() }), ..base.clone() };
            (t, target)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The app is not on this computer.
    NotFound,
    /// Found, and not connected.
    Available,
    Connected,
    /// Teambrew's entry is there, but its token was revoked, or it runs
    /// another copy of teambrew or another data folder.
    NeedsReconnect,
    /// An entry of Teambrew's name that Teambrew did not write.
    Foreign,
    /// The file could not be read (not JSON, a link).
    Problem,
}

#[derive(Clone, Debug, Serialize)]
pub struct EntryInfo {
    pub name: String,
    pub ours: bool,
    pub command: Option<String>,
    pub args: Vec<String>,
    /// Why it needs a reconnect, in plain words.
    pub why: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ClientStatus {
    pub id: Client,
    pub label: &'static str,
    pub installed: bool,
    pub state: State,
    pub config_path: String,
    pub entry: Option<EntryInfo>,
    /// Teambrew's other entries in this file (the other targets').
    pub other_entries: Vec<String>,
    pub problem: Option<String>,
    pub skills: Option<skills::SkillsState>,
    pub running: Option<bool>,
    pub restart_hint: Option<&'static str>,
    pub get_url: &'static str,
    /// Claude Code is set up with its own `claude mcp` command.
    pub uses_cli: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotInstalled,
    Foreign,
    Unreadable,
    WriteFailed,
    Token,
    NeedsToken,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConnectError {
    pub code: ErrorCode,
    pub message: String,
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn fail<T>(code: ErrorCode, message: impl Into<String>) -> Result<T, ConnectError> {
    Err(ConnectError { code, message: message.into() })
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Replace an entry of Teambrew's name that Teambrew did not write.
    pub replace_foreign: bool,
    /// Change nothing; say what would be written (token redacted).
    pub dry_run: bool,
    /// A team's own http token (a team target's token is made on the team).
    pub team_token: Option<String>,
    /// Use only direct edits, never the `claude` command.
    pub no_cli: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Outcome {
    pub id: Client,
    pub label: &'static str,
    pub entry_name: String,
    pub config_path: String,
    pub dry_run: bool,
    /// The entry written (dry run: with the token redacted). Never sent
    /// with the real token.
    pub entry: Option<Value>,
    pub changed: bool,
    pub backup: Option<String>,
    pub used_cli: bool,
    pub skills: Vec<String>,
    pub running: Option<bool>,
    pub restart_hint: Option<&'static str>,
    pub notes: Vec<String>,
}

fn redact(mut v: Value) -> Value {
    if let Some(t) = v.pointer_mut(&format!("/env/{TOKEN_ENV}")) {
        *t = json!(REDACTED);
    }
    v
}

struct Read {
    path: PathBuf,
    text: Option<String>,
}

fn read_config(client: Client, env: &Env) -> Result<Read, ConnectError> {
    let path = client.config_path(env);
    let text = files::read(&path).map_err(|m| ConnectError { code: ErrorCode::Unreadable, message: m })?;
    if let Some(t) = &text
        && !t.trim().is_empty()
        && let Err(e) = jsonc::parse(t, client.format().jsonc())
    {
        return fail(
            ErrorCode::Unreadable,
            format!("{} is not valid JSON ({e}), so Teambrew leaves it alone.", path.display()),
        );
    }
    Ok(Read { path, text })
}

/// Every entry in the file's server list, decoded.
fn entries(client: Client, text: Option<&str>) -> Vec<(String, Value)> {
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else { return vec![] };
    let f = client.format();
    let Ok(root) = jsonc::parse(text, f.jsonc()) else { return vec![] };
    let Some(c) = jsonc::find(&root, f.container()) else { return vec![] };
    let jsonc::Node::Object { members, .. } = &c.value else { return vec![] };
    members.iter().filter_map(|m| Some((m.key.clone(), jsonc::decode(text, &m.value, f.jsonc())?))).collect()
}

fn mark_of(v: &Value) -> Option<&str> {
    v.pointer(&format!("/env/{MARK}")).and_then(Value::as_str)
}

fn token_id_of(v: &Value) -> Option<&str> {
    v.pointer(&format!("/env/{TOKEN_ID}")).and_then(Value::as_str)
}

fn entry_info(target: &Target, v: &Value, tokens: &dyn Tokens, name: &str) -> EntryInfo {
    let ours = mark_of(v).is_some();
    let command = v.get("command").and_then(Value::as_str).map(str::to_string);
    let args: Vec<String> = v
        .get("args")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let why = if !ours {
        None
    } else if mark_of(v) != Some(target.mark().as_str()) {
        Some("It reaches a different workspace.".to_string())
    } else if target.team.is_none() && !token_id_of(v).is_some_and(|id| tokens.live(id)) {
        Some("Its access was turned off.".to_string())
    } else if command.as_deref() != Some(path_text(&target.program).as_str()) {
        Some(match &command {
            Some(c) if !Path::new(c).exists() => format!("It runs {c}, which is no longer there."),
            Some(c) => format!("It runs another copy of Teambrew ({c})."),
            None => "It has no program.".to_string(),
        })
    } else if args != target.args() {
        Some("It opens another data folder.".to_string())
    } else {
        None
    };
    EntryInfo { name: name.to_string(), ours, command, args, why }
}

fn claude_cli(env: &Env, client: Client, opts: &Options) -> Option<PathBuf> {
    // On Windows `claude` is a .cmd shim, and JSON through cmd.exe is
    // fragile: edit the file there instead.
    if client != Client::ClaudeCode || opts.no_cli || env.os == Os::Windows {
        return None;
    }
    env.find_claude()
}

/// The state of one client for one target.
pub fn status_of(env: &Env, client: Client, target: &Target, tokens: &dyn Tokens, opts: &Options) -> ClientStatus {
    let installed = client.installed(env);
    let name = target.entry_name();
    let mut st = ClientStatus {
        id: client,
        label: client.label(),
        installed,
        state: State::Available,
        config_path: path_text(&client.config_path(env)),
        entry: None,
        other_entries: vec![],
        problem: None,
        skills: None,
        running: None,
        restart_hint: client.restart_hint(),
        get_url: client.get_url(),
        uses_cli: claude_cli(env, client, opts).is_some(),
    };
    if client == Client::ClaudeCode {
        st.skills = Some(skills::state(&env.claude_skills(), crate::ops::upgrade::VERSION));
    }
    let read = match read_config(client, env) {
        Ok(r) => r,
        Err(e) => {
            st.state = if installed { State::Problem } else { State::NotFound };
            st.problem = Some(e.message);
            return st;
        }
    };
    let all = entries(client, read.text.as_deref());
    st.other_entries = all.iter().filter(|(n, v)| *n != name && mark_of(v).is_some()).map(|(n, _)| n.clone()).collect();
    if let Some((_, v)) = all.iter().rev().find(|(n, _)| *n == name) {
        let info = entry_info(target, v, tokens, &name);
        st.state = match (info.ours, &info.why) {
            (false, _) => State::Foreign,
            (true, None) => State::Connected,
            (true, Some(_)) => State::NeedsReconnect,
        };
        st.entry = Some(info);
    } else if !installed {
        st.state = State::NotFound;
    }
    if st.state == State::Connected
        && let Some(s) = &st.skills
        && !s.all_current()
        && target.team.is_none()
    {
        st.state = State::NeedsReconnect;
        if let Some(e) = st.entry.as_mut() {
            e.why = Some("Its skills are missing or from another version.".into());
        }
    }
    if installed {
        st.running = client.running(env);
    }
    st
}

pub fn status(env: &Env, target: &Target, tokens: &dyn Tokens, opts: &Options) -> Vec<ClientStatus> {
    clients::ALL.into_iter().map(|c| status_of(env, c, target, tokens, opts)).collect()
}

/// Runs `claude` with only the environment `env` names: never this
/// process's own HOME or CLAUDE_* settings. Ok(stdout) on exit 0.
fn run_claude(bin: &Path, env: &Env, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    let mut cmd = Command::new(bin);
    // Its own folder first: an npm-installed claude starts with
    // `#!/usr/bin/env node`, and node sits beside it (nvm).
    let mut path = bin.parent().map(|p| vec![p.to_path_buf()]).unwrap_or_default();
    path.extend(env.path.iter().cloned());
    cmd.args(args).env_clear().env("HOME", &env.home).env("PATH", std::env::join_paths(&path).unwrap_or_default());
    if let Some(x) = &env.xdg_config {
        cmd.env("XDG_CONFIG_HOME", x);
    }
    if let Some(d) = &env.claude_config_dir {
        cmd.env("CLAUDE_CONFIG_DIR", d);
    }
    for keep in ["LANG", "LC_ALL", "TMPDIR", "USER", "LOGNAME"] {
        if let Some(v) = std::env::var_os(keep) {
            cmd.env(keep, v);
        }
    }
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("could not run claude: {e}"))?;
    if let Some(s) = stdin
        && let Some(mut w) = child.stdin.take()
    {
        let _ = w.write_all(s.as_bytes());
    }
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > CLI_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("claude did not finish in time".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(text)
    } else {
        // claude's own message; it never echoes the entry back.
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { text.trim().to_string() } else { err })
    }
}

fn write_direct(client: Client, path: &Path, text: Option<&str>, name: &str, entry: &Entry) -> Result<(), String> {
    let f = client.format();
    let new =
        jsonc::set_member(text.unwrap_or(""), f.container(), name, entry, f.jsonc()).map_err(|e| e.to_string())?;
    files::write_atomic(path, &new)
}

fn remove_direct(client: Client, path: &Path, text: &str, name: &str) -> Result<bool, String> {
    let f = client.format();
    match jsonc::remove_member(text, f.container(), name, f.jsonc()).map_err(|e| e.to_string())? {
        Some(new) => files::write_atomic(path, &new).map(|_| true),
        None => Ok(false),
    }
}

/// Connects one client to `target`.
pub fn connect(
    env: &Env,
    client: Client,
    target: &Target,
    tokens: &dyn Tokens,
    opts: &Options,
) -> Result<Outcome, ConnectError> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    if !client.installed(env) {
        return fail(ErrorCode::NotInstalled, format!("{} is not on this computer.", client.label()));
    }
    let read = read_config(client, env)?;
    let name = target.entry_name();
    let existing = entries(client, read.text.as_deref()).into_iter().rev().find(|(n, _)| *n == name).map(|(_, v)| v);
    let old_token = match &existing {
        Some(v) if mark_of(v).is_none() && !opts.replace_foreign => {
            return fail(
                ErrorCode::Foreign,
                format!(
                    "{} already has a server called \"{name}\" that Teambrew did not add. Replace it to connect.",
                    client.label()
                ),
            );
        }
        Some(v) if mark_of(v) == Some(target.mark().as_str()) => token_id_of(v).map(str::to_string),
        _ => None,
    };

    let mut out = Outcome {
        id: client,
        label: client.label(),
        entry_name: name.clone(),
        config_path: path_text(&read.path),
        dry_run: opts.dry_run,
        entry: None,
        changed: false,
        backup: None,
        used_cli: false,
        skills: vec![],
        running: client.running(env),
        restart_hint: client.restart_hint(),
        notes: vec![],
    };

    // Already connected and working, with only Claude Code's skills out of
    // date (a Teambrew update): refresh the skills, keep the token.
    if opts.team_token.is_none()
        && !opts.dry_run
        && let Some(v) = &existing
        && entry_info(target, v, tokens, &name).ours
        && entry_info(target, v, tokens, &name).why.is_none()
    {
        if client == Client::ClaudeCode {
            let dir = env.claude_skills();
            let before = skills::state(&dir, crate::ops::upgrade::VERSION);
            if !before.all_current() {
                match skills::install(&dir, crate::ops::upgrade::VERSION) {
                    Ok(s) => {
                        out.skills = s.installed.iter().map(|n| skills::folder(n)).collect();
                        out.changed = true;
                        out.notes.push("Already connected; refreshed the skills.".into());
                    }
                    Err(m) => return fail(ErrorCode::WriteFailed, m),
                }
            }
        }
        return Ok(out);
    }

    // The token: a fresh one per client, made in this workspace, or on the
    // team through the team window's sign-in (`tokens`). A key the person
    // pasted is used as it is (and is theirs to revoke on the team).
    let pasted = opts.team_token.as_deref().map(str::trim).filter(|t| !t.is_empty());
    let (secret, new_id) = match (pasted, opts.dry_run) {
        (Some(t), _) if target.team.is_some() => {
            if !crate::features::ai::tokens::well_formed(t) {
                return fail(ErrorCode::NeedsToken, "That does not look like a Teambrew key.");
            }
            (t.to_string(), None)
        }
        (_, true) => (REDACTED.to_string(), Some("<new token id>".to_string())),
        (_, false) => match tokens.mint(&target.token_label(client, &env.hostname)) {
            Ok((id, secret)) => (secret, Some(id)),
            Err(m) if target.team.is_some() => return fail(ErrorCode::NeedsToken, m),
            Err(m) => return fail(ErrorCode::Token, m),
        },
    };
    let entry = target.entry(client.format(), &secret, new_id.as_deref());
    out.entry = Some(redact(serde_json::to_value(&entry).expect("an entry serializes")));
    if opts.dry_run {
        if client == Client::ClaudeCode && target.team.is_none() {
            out.skills = skills::SKILLS.iter().map(|(n, _)| skills::folder(n)).collect();
        }
        return Ok(out);
    }

    let undo_token = |why: &str| {
        if let Some(id) = &new_id {
            let _ = tokens.revoke(id, why);
        }
    };
    // The backup keeps the file as it was before Teambrew first changed it.
    let before_teambrew = !read.text.as_deref().unwrap_or("").contains(MARK);
    out.backup = match if before_teambrew { files::backup_once(&read.path) } else { Ok(None) } {
        Ok(b) => b.map(|p| path_text(&p)),
        Err(m) => {
            undo_token("connect failed");
            return fail(ErrorCode::WriteFailed, m);
        }
    };

    let mut written = false;
    if let Some(bin) = claude_cli(env, client, opts) {
        let json = serde_json::to_string(&entry).expect("an entry serializes");
        if existing.is_some() {
            let _ = run_claude(&bin, env, &["mcp", "remove", "--scope", "user", &name], None);
        }
        match run_claude(&bin, env, &["mcp", "add-json", "--scope", "user", &name, "-"], Some(&json)) {
            Ok(_) => {
                // Trust it only if the entry is really there.
                let after = files::read(&read.path).ok().flatten();
                written = entries(client, after.as_deref()).iter().any(|(n, v)| *n == name && mark_of(v).is_some());
                out.used_cli = written;
                if written {
                    // claude keeps the file's old mode; it holds a token.
                    let _ = crate::platform::set_mode(&read.path, 0o600);
                }
                if !written {
                    out.notes.push("claude mcp add-json did not save the entry; edited the file instead.".into());
                }
            }
            Err(m) => out.notes.push(format!(
                "claude mcp add-json failed ({}); edited the file instead.",
                m.replace(secret.as_str(), REDACTED)
            )),
        }
    }
    if !written {
        // Read again: the claude command may have changed the file.
        let text = files::read(&read.path).ok().flatten().or(read.text.clone());
        if let Err(m) = write_direct(client, &read.path, text.as_deref(), &name, &entry) {
            undo_token("connect failed");
            return fail(ErrorCode::WriteFailed, m);
        }
    }
    out.changed = true;
    if let Some(old) = old_token
        && Some(&old) != new_id.as_ref()
    {
        let _ = tokens.revoke(&old, &format!("replaced when {} was connected again", client.label()));
    }
    if client == Client::ClaudeCode {
        match skills::install(&env.claude_skills(), crate::ops::upgrade::VERSION) {
            Ok(s) => {
                out.skills = s.installed.iter().map(|n| skills::folder(n)).collect();
                if !s.foreign.is_empty() {
                    out.notes.push(format!(
                        "Left your own skill folders alone: {}.",
                        s.foreign.iter().map(|n| skills::folder(n)).collect::<Vec<_>>().join(", ")
                    ));
                }
            }
            Err(m) => out.notes.push(format!("The skills were not installed: {m}")),
        }
    }
    Ok(out)
}

/// Removes Teambrew's entry for `target` from one client, and revokes its
/// token. An entry Teambrew did not write is left alone. Claude Code's
/// skills go with the last of Teambrew's entries.
pub fn disconnect(
    env: &Env,
    client: Client,
    target: &Target,
    tokens: &dyn Tokens,
    opts: &Options,
) -> Result<Outcome, ConnectError> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let read = read_config(client, env)?;
    let name = target.entry_name();
    let all = entries(client, read.text.as_deref());
    let mine = all.iter().rev().find(|(n, v)| *n == name && mark_of(v).is_some()).map(|(_, v)| v.clone());
    let mut out = Outcome {
        id: client,
        label: client.label(),
        entry_name: name.clone(),
        config_path: path_text(&read.path),
        dry_run: opts.dry_run,
        entry: mine.clone().map(redact),
        changed: false,
        backup: None,
        used_cli: false,
        skills: vec![],
        running: client.running(env),
        restart_hint: client.restart_hint(),
        notes: vec![],
    };
    if mine.is_none() && all.iter().any(|(n, _)| *n == name) {
        out.notes.push(format!("The \"{name}\" server there was not added by Teambrew, so it was left alone."));
    }
    let others_left = all.iter().any(|(n, v)| *n != name && mark_of(v).is_some());
    let skills_dir = env.claude_skills();
    if opts.dry_run {
        if client == Client::ClaudeCode && !others_left {
            out.skills = skills::ours(&skills_dir).iter().map(|n| skills::folder(n)).collect();
        }
        return Ok(out);
    }
    if let Some(v) = &mine {
        let mut removed = false;
        if let Some(bin) = claude_cli(env, client, opts)
            && run_claude(&bin, env, &["mcp", "remove", "--scope", "user", &name], None).is_ok()
        {
            let after = files::read(&read.path).ok().flatten();
            removed = !entries(client, after.as_deref()).iter().any(|(n, _)| *n == name);
            out.used_cli = removed;
        }
        if !removed {
            let text = files::read(&read.path).ok().flatten().unwrap_or_default();
            remove_direct(client, &read.path, &text, &name)
                .map_err(|m| ConnectError { code: ErrorCode::WriteFailed, message: m })?;
        }
        out.changed = true;
        if let Some(id) = token_id_of(v) {
            let _ = tokens.revoke(id, &format!("disconnected from {}", client.label()));
        }
        if target.team.is_some() && token_id_of(v).is_none() {
            out.notes.push("The key you pasted stays on the team: revoke it there under Settings → Claude.".into());
        }
    }
    if client == Client::ClaudeCode && !others_left {
        out.skills = skills::remove(&skills_dir).iter().map(|n| skills::folder(n)).collect();
        out.changed |= !out.skills.is_empty();
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
