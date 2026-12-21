//! The `teambrew` subcommands of the ai slice (docs/dev/SLICES.md). Owned by
//! that slice; main.rs flattens them into the command list.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use serde_json::{Value, json};
use teambrew_core::config;
use teambrew_core::features::ai::{connect, mcp};
use teambrew_core::features::moves::teams;
use teambrew_core::features::sync_s1::client::bridge;
use teambrew_core::features::sync_s1::client::transport::{Request as SyncReq, Transport};
use teambrew_core::features::sync_s1::protocol::PROTOCOL;
use teambrew_core::features::sync_s1::wiring::{HttpsTransport, McpReply};

#[derive(Subcommand)]
pub enum Cmd {
    /// Serve this computer's workspace (or a joined team with `--team`) to
    /// Claude over MCP (stdio). The token comes from TEAMBREW_TOKEN; make one
    /// in the app under Settings, Connect Claude. Works with the app open or
    /// closed; never upgrades the workspace.
    Mcp {
        /// The data folder. Default: ~/.local/share/teambrew
        #[arg(long, env = "TEAMBREW_DATA_DIR")]
        data_dir: Option<PathBuf>,
        /// Joined team id or name (S1 bridge): forwards online to the team's
        /// `/mcp`, or reads the local offline copy read-only when unreachable.
        #[arg(long)]
        team: Option<String>,
    },
    /// Set up Claude apps on this computer to reach Teambrew.
    Connect {
        #[command(subcommand)]
        what: ConnectWhat,
    },
    /// Print the Claude Desktop extension's manifest.json (the same one the
    /// app's download uses); scripts/build-mcpb.sh packs it.
    #[command(hide = true)]
    McpbManifest,
}

#[derive(Subcommand)]
pub enum ConnectWhat {
    /// Add Teambrew to Claude Desktop, Claude Code (with its skills) and
    /// VS Code, each with a token of its own; or take it out again with
    /// --disconnect. With no app named, every one found is set up.
    Claude(ClaudeArgs),
}

#[derive(clap::Args)]
pub struct ClaudeArgs {
    /// Claude Desktop.
    #[arg(long)]
    desktop: bool,
    /// Claude Code (also its VS Code and JetBrains extensions).
    #[arg(long)]
    code: bool,
    /// VS Code's own MCP support (and VS Code Insiders, VSCodium).
    #[arg(long)]
    vscode: bool,
    /// Every Claude app found (the default).
    #[arg(long)]
    all: bool,
    /// A joined team (id or name) instead of this computer's workspace. Its
    /// token is one you make on the team: TEAMBREW_TOKEN, or asked for.
    #[arg(long)]
    team: Option<String>,
    /// Remove Teambrew's entries and skills, and revoke their tokens.
    #[arg(long)]
    disconnect: bool,
    /// Only show what is connected.
    #[arg(long, conflicts_with_all = ["disconnect", "dry_run"])]
    status: bool,
    /// Show what would change, and change nothing.
    #[arg(long)]
    dry_run: bool,
    /// Replace a `teambrew` entry that Teambrew did not add.
    #[arg(long)]
    replace: bool,
    /// Edit the files directly, without the `claude` command.
    #[arg(long)]
    no_cli: bool,
    #[arg(long)]
    json: bool,
    /// The data folder. Default: ~/.local/share/teambrew
    #[arg(long, env = "TEAMBREW_DATA_DIR")]
    data_dir: Option<PathBuf>,
}

/// Tokens for a team target: made on the team, never here.
struct NoTokens;

impl connect::Tokens for NoTokens {
    fn mint(&self, _: &str) -> Result<(String, String), String> {
        Err("Tokens for this computer's workspace need it set up first.".into())
    }
    fn revoke(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn live(&self, _: &str) -> bool {
        false
    }
}

fn run_connect_claude(a: ClaudeArgs) -> anyhow::Result<ExitCode> {
    use connect::{Client, State};
    let dir = match &a.data_dir {
        Some(d) => d.clone(),
        None => config::default_data_dir()?,
    };
    let env = connect::Env::from_process().ok_or_else(|| anyhow::anyhow!("cannot tell where your home folder is"))?;
    let target = match &a.team {
        None => connect::local_target(&dir),
        Some(t) => connect::team_targets(&dir)
            .into_iter()
            .find(|(team, _)| team.id == *t || team.name.eq_ignore_ascii_case(t))
            .map(|(_, target)| target)
            .ok_or_else(|| anyhow::anyhow!("No joined team matching {t:?} in {}", dir.display()))?,
    };
    // This computer's workspace makes the tokens, as its owner.
    let (svc, problem) = mcp::open_for_stdio(&dir);
    let owner =
        svc.as_ref().and_then(|s| s.store().read(teambrew_core::service::query::owner).ok().flatten()).map(|o| o.id);
    let service_tokens = match (&svc, &owner) {
        (Some(s), Some(uid)) => {
            Some(connect::ServiceTokens { svc: s, user_id: uid.clone(), via: teambrew_core::service::Via::Cli })
        }
        _ => None,
    };
    if a.team.is_none() && service_tokens.is_none() {
        anyhow::bail!(
            "{}",
            problem.unwrap_or_else(|| "This workspace has no owner yet. Open the Teambrew app first.".into())
        );
    }
    let tokens: &dyn connect::Tokens = match &service_tokens {
        Some(t) => t,
        None => &NoTokens,
    };
    let mut picked: Vec<Client> = Vec::new();
    if a.desktop {
        picked.push(Client::ClaudeDesktop);
    }
    if a.code {
        picked.push(Client::ClaudeCode);
    }
    if a.vscode {
        picked.extend([Client::VsCode, Client::VsCodeInsiders, Client::VsCodium]);
    }
    let named = !picked.is_empty() && !a.all;
    if picked.is_empty() || a.all {
        picked = connect::clients::ALL.to_vec();
    }
    let mut opts =
        connect::Options { replace_foreign: a.replace, dry_run: a.dry_run, team_token: None, no_cli: a.no_cli };
    if a.team.is_some() && !a.disconnect && !a.status && !a.dry_run {
        opts.team_token = match std::env::var("TEAMBREW_TOKEN").ok().filter(|t| !t.trim().is_empty()) {
            Some(t) => Some(t),
            None => {
                eprint!("Paste a personal token from the team (its Settings, Claude, Personal tokens): ");
                std::io::stderr().flush()?;
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                Some(line.trim().to_string())
            }
        };
    }

    let mut results = Vec::new();
    let mut failed = false;
    for c in picked {
        let st = connect::status_of(&env, c, &target, tokens, &opts);
        if a.status {
            results.push(json!({ "client": c, "status": st }));
            continue;
        }
        // Apps that are not here: skipped unless named.
        if st.state == State::NotFound && !(a.disconnect && st.entry.is_some()) {
            // A named app that is not here is an error (VS Code: if no
            // variant of it is).
            let vscode_variant = matches!(c, Client::VsCode | Client::VsCodeInsiders | Client::VsCodium);
            if named && !vscode_variant {
                failed = true;
            }
            results.push(json!({ "client": c, "skipped": "not found", "status": st }));
            continue;
        }
        let r = if a.disconnect {
            connect::disconnect(&env, c, &target, tokens, &opts)
        } else {
            connect::connect(&env, c, &target, tokens, &opts)
        };
        match r {
            Ok(out) => results.push(json!({ "client": c, "ok": true, "outcome": out })),
            Err(e) => {
                failed = true;
                results.push(json!({ "client": c, "ok": false, "error": e }));
            }
        }
    }

    if named && a.vscode && !a.status {
        let any_vscode = results.iter().any(|r| {
            r.get("skipped").is_none()
                && matches!(r["client"].as_str(), Some("vscode" | "vscode-insiders" | "vscodium"))
        });
        failed |= !any_vscode;
    }
    if a.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "entry_name": target.entry_name(), "results": results }))?
        );
    } else {
        print_results(&a, &results);
    }
    Ok(if failed { ExitCode::from(1) } else { ExitCode::SUCCESS })
}

fn print_results(a: &ClaudeArgs, results: &[Value]) {
    for r in results {
        let label = r["status"]["label"].as_str().or(r["outcome"]["label"].as_str()).unwrap_or("?");
        let label = if label == "?" { r["client"].as_str().unwrap_or("?") } else { label };
        if a.status {
            let st = &r["status"];
            let state = st["state"].as_str().unwrap_or("?").replace('_', " ");
            let why =
                st["entry"]["why"].as_str().or(st["problem"].as_str()).map(|w| format!(" ({w})")).unwrap_or_default();
            println!("{label:<17} {state}{why}");
            continue;
        }
        if r.get("skipped").is_some() {
            println!("{label:<17} not found, skipped");
            continue;
        }
        if r["ok"] == false {
            println!("{label:<17} FAILED: {}", r["error"]["message"].as_str().unwrap_or("?"));
            continue;
        }
        let o = &r["outcome"];
        let path = o["config_path"].as_str().unwrap_or("");
        if a.dry_run {
            let verb = if a.disconnect { "would remove" } else { "would write" };
            println!("{label:<17} {verb} \"{}\" in {path}", o["entry_name"].as_str().unwrap_or(""));
            if !a.disconnect
                && let Ok(e) = serde_json::to_string_pretty(&o["entry"])
            {
                for line in e.lines() {
                    println!("                    {line}");
                }
            }
        } else if a.disconnect {
            println!(
                "{label:<17} {}",
                if o["changed"] == true { format!("disconnected ({path})") } else { "nothing to remove".into() }
            );
        } else if o["changed"] != true || o["entry"].is_null() {
            println!("{label:<17} already connected");
        } else {
            let how = if o["used_cli"] == true { "with claude mcp add-json" } else { "edited" };
            println!("{label:<17} connected ({how} {path})");
            if let Some(b) = o["backup"].as_str() {
                println!("                  backup of the old file: {b}");
            }
        }
        if let Some(skills) = o["skills"].as_array().filter(|s| !s.is_empty()) {
            let verb = if a.disconnect {
                "removed"
            } else if a.dry_run {
                "would install"
            } else {
                "installed"
            };
            println!(
                "                  skills {verb}: {}",
                skills.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
            );
        }
        for n in o["notes"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            println!("                  {n}");
        }
        if !a.dry_run
            && o["changed"] == true
            && let Some(h) = o["restart_hint"].as_str()
        {
            let running = if o["running"] == true { " It is running now." } else { "" };
            println!("                  {h}{running}");
        }
    }
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::Mcp { data_dir, team } => {
            let dir = match data_dir {
                Some(d) => d,
                None => config::default_data_dir()?,
            };
            let token = std::env::var("TEAMBREW_TOKEN").ok();
            if let Some(team_ref) = team {
                return run_team_bridge(&dir, &team_ref, token);
            }
            if token.as_deref().is_none_or(|t| t.trim().is_empty()) {
                eprintln!("teambrew mcp: TEAMBREW_TOKEN is not set; every call will say so");
            }
            // Every call looks at the workspace file again: one made, fixed
            // or restored after this starts is the one served.
            let handler = mcp::TeambrewMcp::stdio_dir(&dir, token);
            if let Some(p) = handler.problem() {
                // Claude gets this on every call until it is fixed.
                eprintln!("teambrew mcp: {p}");
            }
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
            rt.block_on(mcp::serve_stdio(handler, tokio::io::stdin(), tokio::io::stdout()))?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Connect { what: ConnectWhat::Claude(a) } => run_connect_claude(a),
        Cmd::McpbManifest => {
            let m = teambrew_core::features::ai::mcpb::manifest_json(None);
            println!("{}", serde_json::to_string_pretty(&m)?);
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Sends one message to the team's /mcp in this bridge's session, opening
/// one first (initialize, then notifications/initialized) when there is
/// none, and once more when the server no longer knows it (404).
fn forward(
    transport: &HttpsTransport,
    token: Option<&str>,
    session: &mut Option<String>,
    init_req: Option<&Value>,
    msg: &Value,
) -> Result<McpReply, teambrew_core::features::sync_s1::client::transport::Unreachable> {
    let is_init = msg.get("method").and_then(Value::as_str) == Some("initialize");
    for attempt in 0..2 {
        if !is_init && session.is_none() {
            let init = init_req.cloned().unwrap_or_else(|| {
                json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                    "protocolVersion": "2025-03-26", "capabilities": {},
                    "clientInfo": { "name": "teambrew-bridge", "version": teambrew_core::ops::upgrade::VERSION } } })
            });
            let r = transport.post_mcp(serde_json::to_vec(&init).unwrap_or_default(), token, None)?;
            if r.status != 200 {
                return Ok(r);
            }
            *session = r.session;
            let done = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
            transport.post_mcp(serde_json::to_vec(&done).unwrap_or_default(), token, session.as_deref())?;
        }
        let r = transport.post_mcp(serde_json::to_vec(msg).unwrap_or_default(), token, session.as_deref())?;
        if is_init {
            *session = r.session.clone();
        }
        if r.status == 404 && session.is_some() && !is_init && attempt == 0 {
            *session = None;
            continue;
        }
        return Ok(r);
    }
    unreachable!("the loop returns")
}

/// S1 `teambrew mcp --team <id>`: speaks JSON-RPC MCP over stdio. Online,
/// verifies the host's hello + forwards to `/mcp` over pinned TLS (recording
/// successful token checks for offline reads). Offline, serves read-only tool
/// calls from the local offline copy via `sync_s1::client::bridge::call_offline`.
fn run_team_bridge(dir: &Path, team_ref: &str, token: Option<String>) -> anyhow::Result<ExitCode> {
    let list = teams::list(dir)?;
    let team = list
        .into_iter()
        .find(|t| {
            t.id == team_ref || t.name.eq_ignore_ascii_case(team_ref) || t.instance_id.as_deref() == Some(team_ref)
        })
        .ok_or_else(|| anyhow::anyhow!("No joined team matching {team_ref:?} in {}", dir.display()))?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let transport = HttpsTransport::for_team(&team, rt.handle().clone())?;
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    // The team's /mcp session (Streamable HTTP), and the initialize that
    // opened it, to open a new one when the server forgets it (a restart)
    // or when Claude started while the team was offline.
    let mut session: Option<String> = None;
    let mut init_req: Option<Value> = None;

    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": -32700, "message": e.to_string() } });
                writeln!(stdout, "{err}")?;
                stdout.flush()?;
                continue;
            }
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let is_notification = req.get("id").is_none();

        // Try online first after verifying hello (strip offline-only `include_pending` arg).
        if let Ok(hello) = transport.hello() {
            let mut fwd_req = req.clone();
            if method == "tools/call"
                && let Some(args) = fwd_req.pointer_mut("/params/arguments").and_then(Value::as_object_mut)
            {
                args.remove("include_pending");
            }
            if method == "initialize" {
                session = None;
                init_req = Some(req.clone());
            }
            match forward(&transport, token.as_deref(), &mut session, init_req.as_ref(), &fwd_req) {
                Ok(res) if res.status == 200 || res.status == 202 => {
                    if let Some(tok) = token.as_deref()
                        && let Ok(who) = transport.send(SyncReq::get("/api/sync/v1/whoami", Some(tok), PROTOCOL))
                        && who.status == 200
                        && let Ok(v) = serde_json::from_slice::<Value>(&who.body)
                        && let Some(uid) = v["user_id"].as_str()
                    {
                        let _ = bridge::record_token_check(dir, &hello.instance_id, tok, uid);
                    }
                    if !is_notification && !res.body.is_empty() {
                        stdout.write_all(&res.body)?;
                        if !res.body.ends_with(b"\n") {
                            stdout.write_all(b"\n")?;
                        }
                        stdout.flush()?;
                    }
                    continue;
                }
                Ok(res) => {
                    if !is_notification {
                        let msg = String::from_utf8_lossy(&res.body).to_string();
                        let err = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": msg } });
                        writeln!(stdout, "{err}")?;
                        stdout.flush()?;
                    }
                    continue;
                }
                Err(_) => {}
            }
        }

        if is_notification {
            continue;
        }

        // Offline fallback: serve read-only tools from the local offline copy.
        let reply = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "teambrew-offline-bridge", "version": teambrew_core::ops::upgrade::VERSION }
                }
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        { "name": "list_projects", "description": "List projects (offline copy, read-only)" },
                        { "name": "get_project", "description": "Get project details (offline copy, read-only)" },
                        { "name": "search_tasks", "description": "Search tasks (offline copy, read-only)" },
                        { "name": "get_task", "description": "Get task details (offline copy, read-only)" },
                        { "name": "my_work", "description": "List your assigned tasks (offline copy, read-only)" },
                        { "name": "get_activity", "description": "Read activity feed (offline copy, read-only)" },
                        { "name": "get_timeline", "description": "Read project timeline (offline copy, read-only)" }
                    ]
                }
            }),
            "tools/call" => {
                let tool = req["params"]["name"].as_str().unwrap_or("");
                let mut args = req["params"]["arguments"].as_object().cloned().unwrap_or_default();
                let include_pending = args.remove("include_pending").and_then(|v| v.as_bool()).unwrap_or(false);
                let iid = team.instance_id.as_deref().unwrap_or("");
                if iid.is_empty() {
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "isError": true, "content": [{ "type": "text", "text": "Can't reach the team and no offline copy is set up." }] } })
                } else {
                    match bridge::call_offline(dir, iid, token.as_deref(), tool, &args) {
                        bridge::Answer::Ok { mut text, .. } => {
                            if include_pending
                                && let Ok(p2) = teambrew_core::features::sync_s2::client::Paths::new(dir, iid)
                                && p2.working().exists()
                                && let Ok(c) =
                                    teambrew_core::features::sync_s2::client::engine::open_read(&p2.working())
                            {
                                let pending_note = if tool == "get_task" {
                                    args.get("id").and_then(Value::as_str).and_then(|tid| {
                                        let mut v =
                                            serde_json::to_value(teambrew_core::service::query::task(&c, tid).ok()?)
                                                .ok()?;
                                        let ents =
                                            teambrew_core::features::sync_s2::client::working::pending_entities(&c)
                                                .unwrap_or_default();
                                        teambrew_core::features::sync_s2::client::mcp::mark_pending(&mut v, &ents);
                                        serde_json::to_string_pretty(&v).ok()
                                    })
                                } else {
                                    None
                                };
                                if let Some(extra) = pending_note {
                                    text = format!("{text}\n\n(Including pending offline edits)\n{extra}");
                                }
                            }
                            json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": text }] } })
                        }
                        bridge::Answer::Refused(msg) => {
                            json!({ "jsonrpc": "2.0", "id": id, "result": { "isError": true, "content": [{ "type": "text", "text": msg }] } })
                        }
                    }
                }
            }
            _ => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("Method {method} is not available offline.") } })
            }
        };
        writeln!(stdout, "{reply}")?;
        stdout.flush()?;
    }
    Ok(ExitCode::SUCCESS)
}
