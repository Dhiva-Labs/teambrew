//! The `crewline` subcommands of the ai slice (docs/dev/SLICES.md). Owned by
//! that slice; main.rs flattens them into the command list.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use crewline_core::config;
use crewline_core::features::ai::mcp;
use crewline_core::features::moves::teams;
use crewline_core::features::sync_s1::client::bridge;
use crewline_core::features::sync_s1::client::transport::{Request as SyncReq, Transport};
use crewline_core::features::sync_s1::protocol::PROTOCOL;
use crewline_core::features::sync_s1::wiring::HttpsTransport;
use serde_json::{Value, json};

#[derive(Subcommand)]
pub enum Cmd {
    /// Serve this computer's workspace (or a joined team with `--team`) to
    /// Claude over MCP (stdio). The token comes from CREWLINE_TOKEN; make one
    /// in the app under Settings, Connect Claude. Works with the app open or
    /// closed; never upgrades the workspace.
    Mcp {
        /// The data folder. Default: ~/.local/share/crewline
        #[arg(long, env = "CREWLINE_DATA_DIR")]
        data_dir: Option<PathBuf>,
        /// Joined team id or name (S1 bridge): forwards online to the team's
        /// `/mcp`, or reads the local offline copy read-only when unreachable.
        #[arg(long)]
        team: Option<String>,
    },
    /// Print the Claude Desktop extension's manifest.json (the same one the
    /// app's download uses); scripts/build-mcpb.sh packs it.
    #[command(hide = true)]
    McpbManifest,
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::Mcp { data_dir, team } => {
            let dir = match data_dir {
                Some(d) => d,
                None => config::default_data_dir()?,
            };
            let token = std::env::var("CREWLINE_TOKEN").ok();
            if let Some(team_ref) = team {
                return run_team_bridge(&dir, &team_ref, token);
            }
            if token.as_deref().is_none_or(|t| t.trim().is_empty()) {
                eprintln!("crewline mcp: CREWLINE_TOKEN is not set; every call will say so");
            }
            // Every call looks at the workspace file again: one made, fixed
            // or restored after this starts is the one served.
            let handler = mcp::CrewlineMcp::stdio_dir(&dir, token);
            if let Some(p) = handler.problem() {
                // Claude gets this on every call until it is fixed.
                eprintln!("crewline mcp: {p}");
            }
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
            rt.block_on(mcp::serve_stdio(handler, tokio::io::stdin(), tokio::io::stdout()))?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::McpbManifest => {
            let m = crewline_core::features::ai::mcpb::manifest_json(None);
            println!("{}", serde_json::to_string_pretty(&m)?);
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// S1 `crewline mcp --team <id>`: speaks JSON-RPC MCP over stdio. Online,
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
            let payload = serde_json::to_vec(&fwd_req)?;
            let forward = SyncReq::post("/mcp", token.as_deref(), PROTOCOL, payload);
            if let Ok(res) = transport.send(forward) {
                if res.status == 200 {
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
                if !is_notification {
                    let msg = String::from_utf8_lossy(&res.body).to_string();
                    let err = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": msg } });
                    writeln!(stdout, "{err}")?;
                    stdout.flush()?;
                }
                continue;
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
                    "serverInfo": { "name": "crewline-offline-bridge", "version": crewline_core::ops::upgrade::VERSION }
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
                                && let Ok(p2) = crewline_core::features::sync_s2::client::Paths::new(dir, iid)
                                && p2.working().exists()
                                && let Ok(c) =
                                    crewline_core::features::sync_s2::client::engine::open_read(&p2.working())
                            {
                                let pending_note = if tool == "get_task" {
                                    args.get("id").and_then(Value::as_str).and_then(|tid| {
                                        let mut v =
                                            serde_json::to_value(crewline_core::service::query::task(&c, tid).ok()?)
                                                .ok()?;
                                        let ents =
                                            crewline_core::features::sync_s2::client::working::pending_entities(&c)
                                                .unwrap_or_default();
                                        crewline_core::features::sync_s2::client::mcp::mark_pending(&mut v, &ents);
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
