//! Connect, status and disconnect against a fake home (never the real one).

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::clients::fake_env;
use super::*;

#[derive(Default)]
pub(crate) struct FakeTokens {
    pub live: RefCell<BTreeMap<String, String>>,
    pub revoked: RefCell<Vec<String>>,
    pub fail_mint: bool,
}

impl Tokens for FakeTokens {
    fn mint(&self, label: &str) -> Result<(String, String), String> {
        if self.fail_mint {
            return Err("no".into());
        }
        let n = self.live.borrow().len() + self.revoked.borrow().len() + 1;
        let id = format!("tok{n}");
        self.live.borrow_mut().insert(id.clone(), label.to_string());
        Ok((id, format!("crw_{n:0>40}")))
    }
    fn revoke(&self, id: &str, _reason: &str) -> Result<(), String> {
        if self.live.borrow_mut().remove(id).is_some() {
            self.revoked.borrow_mut().push(id.to_string());
        }
        Ok(())
    }
    fn live(&self, id: &str) -> bool {
        self.live.borrow().contains_key(id)
    }
}

struct Fixture {
    _t: tempfile::TempDir,
    env: Env,
    target: Target,
}

fn fixture(os: Os) -> Fixture {
    let t = tempfile::tempdir().unwrap();
    let env = fake_env(os, t.path());
    std::fs::create_dir_all(&env.home).unwrap();
    let program = t.path().join("bin").join("teambrew");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, "").unwrap();
    let target = Target { program, data_dir: t.path().join("data dir"), team: None };
    Fixture { _t: t, env, target }
}

fn install(f: &Fixture, c: Client) {
    match c {
        Client::ClaudeCode => std::fs::write(f.env.claude_json(), "{\n  \"numStartups\": 3\n}\n").unwrap(),
        _ => std::fs::create_dir_all(c.config_path(&f.env).parent().unwrap()).unwrap(),
    }
}

fn read_json(c: Client, f: &Fixture) -> Value {
    let text = std::fs::read_to_string(c.config_path(&f.env)).unwrap();
    serde_json::from_str(&jsonc_strip(&text)).unwrap()
}

fn jsonc_strip(t: &str) -> String {
    // Our tests write strict JSON except the JSONC case, decoded via the scanner.
    let root = jsonc::parse(t, true).unwrap();
    jsonc::decode(t, &root, true).unwrap().to_string()
}

const NO_CLI: Options = Options { replace_foreign: false, dry_run: false, team_token: None, no_cli: true };

#[test]
fn not_installed_apps_are_not_found_and_refuse_to_connect() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    for s in status(&f.env, &f.target, &tokens, &NO_CLI) {
        assert_eq!(s.state, State::NotFound, "{:?}", s.id);
    }
    let e = connect(&f.env, Client::ClaudeDesktop, &f.target, &tokens, &NO_CLI).unwrap_err();
    assert_eq!(e.code, ErrorCode::NotInstalled);
    assert!(tokens.live.borrow().is_empty(), "no token made");
}

#[test]
fn connect_status_reconnect_disconnect_each_client() {
    for c in clients::ALL {
        let f = fixture(Os::Linux);
        let tokens = FakeTokens::default();
        install(&f, c);
        assert_eq!(status_of(&f.env, c, &f.target, &tokens, &NO_CLI).state, State::Available, "{c:?}");

        let out = connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
        assert!(out.changed && !out.used_cli);
        assert_eq!(out.entry.as_ref().unwrap()["env"][TOKEN_ENV], REDACTED, "never echoes the token");
        let v = read_json(c, &f);
        let container = c.format().container();
        let e = &v[container]["teambrew"];
        assert_eq!(e["command"], path_text(&f.target.program));
        assert_eq!(e["args"], json!(["mcp", "--data-dir", path_text(&f.target.data_dir)]));
        assert_eq!(e["env"][MARK], "local");
        assert_eq!(e["env"][TOKEN_ID], "tok1");
        assert!(e["env"][TOKEN_ENV].as_str().unwrap().starts_with("crw_"));
        assert_eq!(e.get("type").is_some(), c != Client::ClaudeDesktop, "{c:?}");
        assert_eq!(tokens.live.borrow()["tok1"], format!("{} on testbox", c.label()));
        if c == Client::ClaudeCode {
            assert_eq!(v["numStartups"], 3, "other keys kept");
            assert_eq!(out.skills.len(), 5);
            assert!(f.env.claude_skills().join("teambrew-reschedule/SKILL.md").is_file());
        }
        assert_eq!(status_of(&f.env, c, &f.target, &tokens, &NO_CLI).state, State::Connected, "{c:?}");

        // Revoked elsewhere (the tokens list): needs a reconnect.
        tokens.revoke("tok1", "test").unwrap();
        let s = status_of(&f.env, c, &f.target, &tokens, &NO_CLI);
        assert_eq!(s.state, State::NeedsReconnect);
        assert!(s.entry.unwrap().why.unwrap().contains("turned off"));

        // Reconnect: a new token, the old one revoked.
        connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
        assert_eq!(read_json(c, &f)[container]["teambrew"]["env"][TOKEN_ID], "tok2");
        assert_eq!(status_of(&f.env, c, &f.target, &tokens, &NO_CLI).state, State::Connected);
        assert!(!tokens.live("tok1"), "the replaced token is revoked");
        // Connecting a healthy one again changes nothing.
        let again = connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
        assert!(!again.changed);
        assert!(tokens.live("tok2"));

        let out = disconnect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
        assert!(out.changed);
        assert!(tokens.live.borrow().is_empty(), "every token revoked");
        let v = read_json(c, &f);
        assert!(v[container].get("teambrew").is_none());
        if c == Client::ClaudeCode {
            assert_eq!(v["numStartups"], 3);
            assert!(!f.env.claude_skills().join("teambrew-reschedule").exists());
        }
        assert_eq!(status_of(&f.env, c, &f.target, &tokens, &NO_CLI).state, State::Available);
        // The backup is the file as it was before Teambrew.
        let b = files::backup_path(&c.config_path(&f.env));
        if c == Client::ClaudeCode {
            assert_eq!(std::fs::read_to_string(b).unwrap(), "{\n  \"numStartups\": 3\n}\n");
        } else {
            assert!(!b.exists(), "there was no file to back up");
        }
    }
}

#[test]
fn a_foreign_entry_is_never_clobbered_without_asking() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    let c = Client::ClaudeDesktop;
    install(&f, c);
    let mine = "{\n  \"mcpServers\": {\n    \"teambrew\": {\"command\": \"/usr/bin/teambrew\", \"args\": [\"mcp\"]}\n  },\n  \"theme\": \"dark\"\n}\n";
    std::fs::write(c.config_path(&f.env), mine).unwrap();
    assert_eq!(status_of(&f.env, c, &f.target, &tokens, &NO_CLI).state, State::Foreign);
    let e = connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap_err();
    assert_eq!(e.code, ErrorCode::Foreign);
    assert_eq!(std::fs::read_to_string(c.config_path(&f.env)).unwrap(), mine);
    assert!(tokens.live.borrow().is_empty());
    // Disconnect leaves it alone too.
    let out = disconnect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
    assert!(!out.changed && out.notes[0].contains("not added by Teambrew"));
    assert_eq!(std::fs::read_to_string(c.config_path(&f.env)).unwrap(), mine);
    // With the person's yes it is replaced, and the rest of the file kept.
    let opts = Options { replace_foreign: true, ..NO_CLI };
    connect(&f.env, c, &f.target, &tokens, &opts).unwrap();
    let v = read_json(c, &f);
    assert_eq!(v["theme"], "dark");
    assert_eq!(v["mcpServers"]["teambrew"]["env"][MARK], "local");
    assert_eq!(std::fs::read_to_string(files::backup_path(&c.config_path(&f.env))).unwrap(), mine);
}

#[test]
fn bad_json_is_a_problem_and_untouched() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    let c = Client::ClaudeDesktop;
    install(&f, c);
    std::fs::write(c.config_path(&f.env), "{ not json").unwrap();
    let s = status_of(&f.env, c, &f.target, &tokens, &NO_CLI);
    assert_eq!(s.state, State::Problem);
    assert!(s.problem.unwrap().contains("not valid JSON"));
    assert_eq!(connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap_err().code, ErrorCode::Unreadable);
    assert_eq!(std::fs::read_to_string(c.config_path(&f.env)).unwrap(), "{ not json");
}

#[cfg(unix)]
#[test]
fn a_failed_write_revokes_the_new_token() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    let c = Client::VsCode;
    install(&f, c);
    let dir = c.config_path(&f.env).parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    // Root ignores the mode; nothing to test then.
    if std::fs::write(dir.join("probe"), "").is_ok() {
        return;
    }
    let e = connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap_err();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(e.code, ErrorCode::WriteFailed);
    assert!(tokens.live.borrow().is_empty());
    assert_eq!(tokens.revoked.borrow().as_slice(), ["tok1"]);
}

#[test]
fn dry_run_changes_nothing_and_mints_nothing() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    install(&f, Client::ClaudeCode);
    let before = std::fs::read_to_string(f.env.claude_json()).unwrap();
    let opts = Options { dry_run: true, ..NO_CLI };
    let out = connect(&f.env, Client::ClaudeCode, &f.target, &tokens, &opts).unwrap();
    assert!(!out.changed && out.dry_run);
    assert_eq!(out.entry.unwrap()["env"][TOKEN_ENV], REDACTED);
    assert_eq!(out.skills.len(), 5);
    assert!(tokens.live.borrow().is_empty());
    assert_eq!(std::fs::read_to_string(f.env.claude_json()).unwrap(), before);
    assert!(!f.env.claude_skills().exists());
}

#[test]
fn teams_get_their_own_entry_with_the_bridge_and_keep_skills_shared() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    let c = Client::ClaudeCode;
    install(&f, c);
    let team = Target { team: Some(Team { id: "t-42".into(), name: "Northwind Office!".into() }), ..f.target.clone() };
    assert_eq!(team.entry_name(), "teambrew-northwind-office");
    // Signed out of the team (the window can't make a key): asks for one.
    let signed_out = FakeTokens { fail_mint: true, ..Default::default() };
    assert_eq!(connect(&f.env, c, &team, &signed_out, &NO_CLI).unwrap_err().code, ErrorCode::NeedsToken);
    let tok = &format!("{}{}", "crw_", "ab12".repeat(16));
    let opts = Options { team_token: Some(tok.into()), ..NO_CLI };
    connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
    connect(&f.env, c, &team, &tokens, &opts).unwrap();
    let v = read_json(c, &f);
    let e = &v["mcpServers"]["teambrew-northwind-office"];
    assert_eq!(e["args"], json!(["mcp", "--data-dir", path_text(&f.target.data_dir), "--team", "t-42"]));
    assert_eq!(e["env"][TOKEN_ENV], tok.as_str());
    assert_eq!(e["env"][MARK], "team:t-42");
    assert!(e["env"].get(TOKEN_ID).is_none());
    assert_eq!(tokens.live.borrow().len(), 1, "a team token is not made here");
    assert_eq!(status_of(&f.env, c, &team, &tokens, &NO_CLI).state, State::Connected);
    let s = status_of(&f.env, c, &f.target, &tokens, &NO_CLI);
    assert_eq!(s.other_entries, vec!["teambrew-northwind-office"]);

    // Disconnecting the local one keeps the skills for the team's entry.
    disconnect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
    assert!(f.env.claude_skills().join("teambrew-reschedule").exists());
    let out = disconnect(&f.env, c, &team, &tokens, &NO_CLI).unwrap();
    assert!(out.notes.iter().any(|n| n.contains("revoke it there")));
    assert!(!f.env.claude_skills().join("teambrew-reschedule").exists());
}

#[test]
fn long_host_and_team_names_fit_a_token_name() {
    let f = fixture(Os::Linux);
    let team = Target { team: Some(Team { id: "x".into(), name: "A".repeat(200) }), ..f.target.clone() };
    let label = team.token_label(Client::VsCodeInsiders, &"h".repeat(120));
    assert_eq!(label.chars().count(), 80);
    assert!(team.entry_name().len() <= "teambrew-".len() + 40);
    assert_eq!(slug("  --Ünïcode  Team--  "), "n-code-team");
    assert_eq!(slug("!!!"), "team");
    assert_eq!(slug("Northwind Facilities and Workplace Operations"), "northwind-facilities-and-workplace");
}

#[test]
fn windows_entries_keep_backslashes_and_spaces() {
    let f = fixture(Os::Windows);
    let tokens = FakeTokens::default();
    let c = Client::ClaudeDesktop;
    install(&f, c);
    let target = Target {
        program: PathBuf::from(r"\\?\C:\Program Files\Teambrew\teambrew.exe"),
        data_dir: PathBuf::from(r"C:\Users\Asha Rao\AppData\Local\Teambrew"),
        team: None,
    };
    connect(&f.env, c, &target, &tokens, &NO_CLI).unwrap();
    let text = std::fs::read_to_string(c.config_path(&f.env)).unwrap();
    assert!(text.contains(r#""command": "C:\\Program Files\\Teambrew\\teambrew.exe""#), "{text}");
    let v = read_json(c, &f);
    assert_eq!(v["mcpServers"]["teambrew"]["args"][2], r"C:\Users\Asha Rao\AppData\Local\Teambrew");
    assert_eq!(path_text(Path::new(r"\\?\UNC\srv\share")), r"\\?\UNC\srv\share");
}

#[test]
fn moved_program_or_data_dir_needs_reconnect() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    let c = Client::ClaudeDesktop;
    install(&f, c);
    connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
    let moved = Target { program: f.target.program.with_file_name("teambrew-new"), ..f.target.clone() };
    let s = status_of(&f.env, c, &moved, &tokens, &NO_CLI);
    assert_eq!(s.state, State::NeedsReconnect);
    assert!(s.entry.unwrap().why.unwrap().contains("another copy"));
    let other_dir = Target { data_dir: f.target.data_dir.join("x"), ..f.target.clone() };
    assert!(status_of(&f.env, c, &other_dir, &tokens, &NO_CLI).entry.unwrap().why.unwrap().contains("data folder"));
}

#[test]
fn vscode_jsonc_keeps_comments() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    let c = Client::VsCode;
    install(&f, c);
    let text = "{\n  // my servers\n  \"servers\": {\n    \"git\": {\"type\": \"stdio\", \"command\": \"git-mcp\"},\n  },\n}\n";
    std::fs::write(c.config_path(&f.env), text).unwrap();
    connect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
    let after = std::fs::read_to_string(c.config_path(&f.env)).unwrap();
    assert!(after.contains("// my servers"));
    disconnect(&f.env, c, &f.target, &tokens, &NO_CLI).unwrap();
    let back = std::fs::read_to_string(c.config_path(&f.env)).unwrap();
    assert!(back.contains("// my servers") && back.contains("git-mcp") && !back.contains("teambrew"));
}

/// A `claude` that fails: Teambrew falls back to editing the file itself.
#[cfg(unix)]
#[test]
fn a_failing_claude_command_falls_back_to_a_direct_edit() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    let bin = f.env.home.parent().unwrap().join("fakebin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = bin.join("log");
    let script =
        format!("#!/bin/sh\necho \"$HOME|$*\" >> '{}'\ncat > /dev/null\necho nope >&2\nexit 1\n", log.display());
    std::fs::write(bin.join("claude"), script).unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    f.env.path = vec![bin.clone(), "/usr/bin".into(), "/bin".into()];
    let opts = Options { no_cli: false, ..NO_CLI };
    let s = status_of(&f.env, Client::ClaudeCode, &f.target, &tokens, &opts);
    assert!(s.installed && s.uses_cli);
    let out = connect(&f.env, Client::ClaudeCode, &f.target, &tokens, &opts).unwrap();
    assert!(!out.used_cli && out.notes[0].contains("failed (nope)"));
    let logged = std::fs::read_to_string(&log).unwrap();
    assert_eq!(logged.trim(), format!("{}|mcp add-json --scope user teambrew -", f.env.home.display()));
    assert!(!logged.contains("crw_"), "the token never goes on a command line");
    assert_eq!(read_json(Client::ClaudeCode, &f)["mcpServers"]["teambrew"]["env"][MARK], "local");
}

#[test]
fn connecting_again_when_healthy_keeps_the_token_and_refreshes_skills() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    install(&f, Client::ClaudeCode);
    connect(&f.env, Client::ClaudeCode, &f.target, &tokens, &NO_CLI).unwrap();
    // An older version's skills (a Teambrew update).
    let marker = f.env.claude_skills().join("teambrew-reschedule").join(skills::MARKER_FILE);
    std::fs::write(&marker, "version=0.0.1\n").unwrap();
    let s = status_of(&f.env, Client::ClaudeCode, &f.target, &tokens, &NO_CLI);
    assert_eq!(s.state, State::NeedsReconnect);
    let out = connect(&f.env, Client::ClaudeCode, &f.target, &tokens, &NO_CLI).unwrap();
    assert!(out.changed && out.notes[0].contains("refreshed the skills"));
    assert_eq!(tokens.live.borrow().keys().collect::<Vec<_>>(), ["tok1"], "no new token");
    assert_eq!(status_of(&f.env, Client::ClaudeCode, &f.target, &tokens, &NO_CLI).state, State::Connected);
}

#[test]
fn app_start_refreshes_old_skills_only_while_connected() {
    let f = fixture(Os::Linux);
    let tokens = FakeTokens::default();
    install(&f, Client::ClaudeCode);
    assert_eq!(refresh_skills(&f.env), None, "nothing of ours yet");
    connect(&f.env, Client::ClaudeCode, &f.target, &tokens, &NO_CLI).unwrap();
    assert_eq!(refresh_skills(&f.env), None, "already current");
    let marker = f.env.claude_skills().join("teambrew-reschedule").join(skills::MARKER_FILE);
    std::fs::write(&marker, "version=0.0.1\n").unwrap();
    let before = std::fs::read_to_string(f.env.claude_json()).unwrap();
    assert_eq!(refresh_skills(&f.env).unwrap().len(), 5);
    assert_eq!(std::fs::read_to_string(f.env.claude_json()).unwrap(), before, "the entry and its token stay");
    assert_eq!(status_of(&f.env, Client::ClaudeCode, &f.target, &tokens, &NO_CLI).state, State::Connected);
    // Disconnected (skills left by hand, say): left alone.
    disconnect(&f.env, Client::ClaudeCode, &f.target, &tokens, &NO_CLI).unwrap();
    skills::install(&f.env.claude_skills(), "0.0.1").unwrap();
    assert_eq!(refresh_skills(&f.env), None);
}

#[test]
fn a_team_key_made_by_the_window_is_revoked_on_disconnect() {
    let f = fixture(Os::Linux);
    let team_tokens = FakeTokens::default();
    let c = Client::VsCode;
    install(&f, c);
    let team = Target { team: Some(Team { id: "t-1".into(), name: "Ops".into() }), ..f.target.clone() };
    connect(&f.env, c, &team, &team_tokens, &NO_CLI).unwrap();
    let v = read_json(c, &f);
    assert_eq!(v["servers"]["teambrew-ops"]["env"][TOKEN_ID], "tok1");
    assert_eq!(team_tokens.live.borrow()["tok1"], "VS Code on testbox (Ops)");
    // Connecting again while it works makes no second key.
    assert!(!connect(&f.env, c, &team, &team_tokens, &NO_CLI).unwrap().changed);
    let out = disconnect(&f.env, c, &team, &team_tokens, &NO_CLI).unwrap();
    assert!(out.changed && out.notes.is_empty());
    assert_eq!(team_tokens.revoked.borrow().as_slice(), ["tok1"]);
}
