//! One-click Claude against a real workspace and a temp home (never the
//! real one): connect every app, check the status, use the token it wrote
//! over stdio, then disconnect and see the tokens revoked.

#[path = "ai_helpers.rs"]
mod helpers;

use std::path::Path;

use helpers::*;
use serde_json::{Value, json};
use teambrew_core::features::ai::connect::{self, Client, Env, Options, Os, ServiceTokens, State, Target};
use teambrew_core::service::Via;

fn fake_env(root: &Path) -> Env {
    let home = root.join("home");
    std::fs::create_dir_all(home.join(".config/Claude")).unwrap();
    std::fs::create_dir_all(home.join(".config/Code/User")).unwrap();
    std::fs::write(home.join(".claude.json"), "{\n  \"numStartups\": 7,\n  \"projects\": {}\n}\n").unwrap();
    Env {
        os: Os::Linux,
        home,
        appdata: None,
        xdg_config: None,
        claude_config_dir: None,
        path: vec![],
        hostname: "laptop".into(),
        probe_processes: false,
        system_bin: vec![],
    }
}

fn live_tokens(ws: &Ws) -> Vec<(String, bool)> {
    ws.svc
        .store()
        .read(|c| {
            let mut s = c.prepare("SELECT name, revoked_at IS NULL FROM api_token ORDER BY created_at")?;
            let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_status_and_disconnect_against_a_temp_home() {
    let ws = workspace();
    let root = tempfile::tempdir().unwrap();
    let env = fake_env(root.path());
    let program = root.path().join("teambrew");
    std::fs::write(&program, "").unwrap();
    let target = Target { program: program.clone(), data_dir: ws.dir.path().to_path_buf(), team: None };
    let uid = ws.owner.user_id.clone().unwrap();
    let tokens = ServiceTokens { svc: &ws.svc, user_id: uid, via: Via::App };
    let opts = Options { no_cli: true, ..Default::default() };

    let before: Vec<_> = connect::status(&env, &target, &tokens, &opts).into_iter().map(|s| (s.id, s.state)).collect();
    assert_eq!(
        before,
        vec![
            (Client::ClaudeDesktop, State::Available),
            (Client::ClaudeCode, State::Available),
            (Client::VsCode, State::Available),
            (Client::VsCodeInsiders, State::NotFound),
            (Client::VsCodium, State::NotFound),
        ]
    );
    for c in [Client::ClaudeDesktop, Client::ClaudeCode, Client::VsCode] {
        connect::connect(&env, c, &target, &tokens, &opts).unwrap();
    }
    for s in connect::status(&env, &target, &tokens, &opts).into_iter().take(3) {
        assert_eq!(s.state, State::Connected, "{:?}", s.id);
    }
    assert_eq!(
        live_tokens(&ws),
        vec![
            ("Claude Desktop on laptop".to_string(), true),
            ("Claude Code on laptop".to_string(), true),
            ("VS Code on laptop".to_string(), true),
        ]
    );

    // The token Claude Code got works over stdio, as Claude would use it.
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(env.claude_json()).unwrap()).unwrap();
    assert_eq!(cfg["numStartups"], 7);
    let secret = cfg["mcpServers"]["teambrew"]["env"]["TEAMBREW_TOKEN"].as_str().unwrap().to_string();
    let mut claude = StdioClient::start_dir(ws.dir.path(), Some(&secret)).await;
    claude.initialize("2025-06-18").await;
    assert!(claude.tool_names().await.len() > 10);
    let (_, is_error) = claude.tool("list_projects", json!({})).await;
    assert!(!is_error);

    // Revoked from the tokens list: that app needs a reconnect.
    let desktop_id: String = ws
        .svc
        .store()
        .read(|c| Ok(c.query_row("SELECT id FROM api_token WHERE name LIKE 'Claude Desktop%'", [], |r| r.get(0))?))
        .unwrap();
    ws.svc
        .command(&ws.owner, None, |w| teambrew_core::features::ai::service::revoke_token(w, &desktop_id, None, "test"))
        .unwrap();
    assert_eq!(connect::status_of(&env, Client::ClaudeDesktop, &target, &tokens, &opts).state, State::NeedsReconnect);

    for c in [Client::ClaudeDesktop, Client::ClaudeCode, Client::VsCode] {
        assert!(connect::disconnect(&env, c, &target, &tokens, &opts).unwrap().changed);
    }
    assert!(live_tokens(&ws).iter().all(|(_, live)| !live), "{:?}", live_tokens(&ws));
    let (_, is_error) = claude.tool("list_projects", json!({})).await;
    assert!(is_error, "the revoked token stops working at once");
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(env.claude_json()).unwrap()).unwrap();
    assert_eq!(cfg, json!({ "numStartups": 7, "projects": {}, "mcpServers": {} }));
    assert!(!env.claude_skills().join("teambrew-plan-a-project").exists());
}
