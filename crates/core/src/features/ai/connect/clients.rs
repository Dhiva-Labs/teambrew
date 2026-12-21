//! Which Claude apps this computer has, and where each keeps its MCP
//! servers. Every path is a pure function of [`Env`], so tests resolve the
//! Windows and macOS paths on Linux, and nothing reads the real home unless
//! [`Env::from_process`] is asked to.

use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Linux,
    Macos,
    Windows,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }
}

/// Where this person's apps keep their settings.
#[derive(Clone, Debug)]
pub struct Env {
    pub os: Os,
    pub home: PathBuf,
    /// %APPDATA% (Windows).
    pub appdata: Option<PathBuf>,
    /// $XDG_CONFIG_HOME (Linux); ~/.config without it.
    pub xdg_config: Option<PathBuf>,
    /// $CLAUDE_CONFIG_DIR: Claude Code keeps `.claude.json` and `skills/`
    /// there instead of the home folder when it is set.
    pub claude_config_dir: Option<PathBuf>,
    /// $PATH, split.
    pub path: Vec<PathBuf>,
    pub hostname: String,
    /// Look for running apps in /proc (off in tests).
    pub probe_processes: bool,
    /// Folders outside the home where `claude` may be when PATH is short
    /// (an app started from the desktop menu): /usr/local/bin and the like.
    pub system_bin: Vec<PathBuf>,
}

fn nonempty(v: Option<std::ffi::OsString>) -> Option<PathBuf> {
    v.filter(|s| !s.is_empty()).map(PathBuf::from)
}

impl Env {
    /// This process's environment. Inside a snap, HOME is the snap's own
    /// folder: the real one is SNAP_REAL_HOME.
    pub fn from_process() -> Option<Env> {
        let home = nonempty(std::env::var_os("SNAP_REAL_HOME"))
            .or_else(|| nonempty(std::env::var_os("HOME")))
            .or_else(|| nonempty(std::env::var_os("USERPROFILE")))?;
        let os = Os::current();
        // A snap's XDG_CONFIG_HOME is under the snap's HOME too.
        let in_snap = std::env::var_os("SNAP_REAL_HOME").is_some();
        Some(Env {
            os,
            appdata: nonempty(std::env::var_os("APPDATA")),
            xdg_config: if in_snap { None } else { nonempty(std::env::var_os("XDG_CONFIG_HOME")) },
            claude_config_dir: nonempty(std::env::var_os("CLAUDE_CONFIG_DIR")),
            path: std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default(),
            hostname: crate::platform::hostname().filter(|h| !h.is_empty()).unwrap_or_else(|| "this computer".into()),
            probe_processes: true,
            system_bin: match os {
                Os::Windows => vec![],
                Os::Macos => vec!["/usr/local/bin".into(), "/opt/homebrew/bin".into()],
                Os::Linux => vec!["/usr/local/bin".into()],
            },
            home,
        })
    }

    /// The folder apps keep their settings in: ~/.config, ~/Library/
    /// Application Support or %APPDATA%.
    pub fn app_config(&self) -> PathBuf {
        match self.os {
            Os::Linux => self.xdg_config.clone().unwrap_or_else(|| self.home.join(".config")),
            Os::Macos => self.home.join("Library").join("Application Support"),
            Os::Windows => self.appdata.clone().unwrap_or_else(|| self.home.join("AppData").join("Roaming")),
        }
    }

    /// Finds a program on PATH, as a shell would (no spawning).
    pub fn which(&self, name: &str) -> Option<PathBuf> {
        let names: Vec<String> = if self.os == Os::Windows {
            ["exe", "cmd", "bat"].iter().map(|e| format!("{name}.{e}")).collect()
        } else {
            vec![name.to_string()]
        };
        for dir in &self.path {
            for n in &names {
                let p = dir.join(n);
                if is_executable(&p) {
                    return Some(p);
                }
            }
        }
        None
    }

    /// Where `claude` is: on PATH, or where its installers put it, for an
    /// app started from the desktop menu with a short PATH: ~/.local/bin,
    /// ~/.claude/local, ~/.npm-global/bin, the newest ~/.nvm node, the
    /// system folders, and %APPDATA%\\npm on Windows.
    pub fn find_claude(&self) -> Option<PathBuf> {
        if let Some(p) = self.which("claude") {
            return Some(p);
        }
        let mut dirs = vec![
            self.home.join(".local").join("bin"),
            self.home.join(".claude").join("local"),
            self.home.join(".npm-global").join("bin"),
        ];
        dirs.extend(newest_nvm_bin(&self.home));
        dirs.extend(self.system_bin.iter().cloned());
        if self.os == Os::Windows {
            dirs.push(self.app_config().join("npm"));
        }
        let probe = Env { path: dirs, ..self.clone() };
        probe.which("claude")
    }

    /// Claude Code's user config file.
    pub fn claude_json(&self) -> PathBuf {
        match &self.claude_config_dir {
            Some(d) => d.join(".claude.json"),
            None => self.home.join(".claude.json"),
        }
    }

    /// Claude Code's personal skills folder.
    pub fn claude_skills(&self) -> PathBuf {
        match &self.claude_config_dir {
            Some(d) => d.join("skills"),
            None => self.home.join(".claude").join("skills"),
        }
    }
}

/// `~/.nvm/versions/node/<newest>/bin`.
fn newest_nvm_bin(home: &Path) -> Option<PathBuf> {
    let root = home.join(".nvm").join("versions").join("node");
    let parse =
        |n: &str| -> Option<Vec<u64>> { n.trim_start_matches('v').split('.').map(|x| x.parse().ok()).collect() };
    std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            Some((parse(&name)?, e.path().join("bin")))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, p)| p)
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// A Claude app Teambrew can set up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Client {
    #[serde(rename = "claude-desktop")]
    ClaudeDesktop,
    #[serde(rename = "claude-code")]
    ClaudeCode,
    #[serde(rename = "vscode")]
    VsCode,
    #[serde(rename = "vscode-insiders")]
    VsCodeInsiders,
    #[serde(rename = "vscodium")]
    VsCodium,
}

/// How a client's file lists its servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// `mcpServers` of `{command, args, env}` (Claude Desktop).
    Desktop,
    /// `mcpServers` of `{type: "stdio", command, args, env}` (Claude Code).
    Code,
    /// `servers` of `{type: "stdio", command, args, env}` (VS Code, JSONC).
    VsCode,
}

impl Format {
    pub fn container(self) -> &'static str {
        match self {
            Format::Desktop | Format::Code => "mcpServers",
            Format::VsCode => "servers",
        }
    }
    pub fn jsonc(self) -> bool {
        self == Format::VsCode
    }
}

pub const ALL: [Client; 5] =
    [Client::ClaudeDesktop, Client::ClaudeCode, Client::VsCode, Client::VsCodeInsiders, Client::VsCodium];

impl Client {
    pub fn id(self) -> &'static str {
        match self {
            Client::ClaudeDesktop => "claude-desktop",
            Client::ClaudeCode => "claude-code",
            Client::VsCode => "vscode",
            Client::VsCodeInsiders => "vscode-insiders",
            Client::VsCodium => "vscodium",
        }
    }

    pub fn parse(s: &str) -> Option<Client> {
        ALL.into_iter().find(|c| c.id() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Client::ClaudeDesktop => "Claude Desktop",
            Client::ClaudeCode => "Claude Code",
            Client::VsCode => "VS Code",
            Client::VsCodeInsiders => "VS Code Insiders",
            Client::VsCodium => "VSCodium",
        }
    }

    pub fn format(self) -> Format {
        match self {
            Client::ClaudeDesktop => Format::Desktop,
            Client::ClaudeCode => Format::Code,
            _ => Format::VsCode,
        }
    }

    /// The app's own settings folder (its presence means it is installed),
    /// for the apps that have one.
    fn app_dir(self, env: &Env) -> Option<PathBuf> {
        let base = env.app_config();
        Some(match self {
            Client::ClaudeDesktop => base.join("Claude"),
            Client::ClaudeCode => return None,
            Client::VsCode => base.join("Code"),
            Client::VsCodeInsiders => base.join("Code - Insiders"),
            Client::VsCodium => base.join("VSCodium"),
        })
    }

    /// The one file Teambrew may write for this client.
    pub fn config_path(self, env: &Env) -> PathBuf {
        match self {
            Client::ClaudeDesktop => {
                self.app_dir(env).expect("Claude Desktop has a folder").join("claude_desktop_config.json")
            }
            Client::ClaudeCode => env.claude_json(),
            _ => self.app_dir(env).expect("VS Code has a folder").join("User").join("mcp.json"),
        }
    }

    /// Whether the app looks installed: its settings folder or file, or
    /// for Claude Code, `claude` on PATH or `~/.claude.json`.
    pub fn installed(self, env: &Env) -> bool {
        match self {
            Client::ClaudeCode => env.find_claude().is_some() || env.claude_json().is_file(),
            _ => self.config_path(env).is_file() || self.app_dir(env).is_some_and(|d| d.is_dir()),
        }
    }

    /// Where to get the app, for the "not found" state.
    pub fn get_url(self) -> &'static str {
        match self {
            Client::ClaudeDesktop => "https://claude.ai/download",
            Client::ClaudeCode => "https://docs.anthropic.com/en/docs/claude-code/setup",
            Client::VsCode | Client::VsCodeInsiders => "https://code.visualstudio.com/",
            Client::VsCodium => "https://vscodium.com/",
        }
    }

    /// The window to restart for a change to take effect.
    pub fn restart_hint(self) -> Option<&'static str> {
        match self {
            Client::ClaudeDesktop => Some("Quit and reopen Claude Desktop for the change to take effect."),
            Client::ClaudeCode => Some("Start a new Claude Code session for the change to take effect."),
            _ => Some("Reload the VS Code window (Developer: Reload Window) for the change to take effect."),
        }
    }

    /// Whether the app is running right now, where that is cheap to tell
    /// (Linux: /proc). None when it cannot be told.
    pub fn running(self, env: &Env) -> Option<bool> {
        if !env.probe_processes || env.os != Os::Linux || self == Client::ClaudeCode {
            return None;
        }
        let names: &[&str] = match self {
            Client::ClaudeDesktop => &["claude-desktop", "Claude"],
            Client::VsCode => &["code"],
            Client::VsCodeInsiders => &["code-insiders"],
            Client::VsCodium => &["codium"],
            Client::ClaudeCode => return None,
        };
        let rd = std::fs::read_dir("/proc").ok()?;
        for e in rd.flatten() {
            let name = e.file_name();
            if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(exe) = std::fs::read_link(e.path().join("exe"))
                && let Some(base) = exe.file_name().and_then(|b| b.to_str())
                && names.contains(&base)
            {
                return Some(true);
            }
        }
        Some(false)
    }
}

#[cfg(test)]
pub(crate) fn fake_env(os: Os, root: &Path) -> Env {
    Env {
        os,
        home: root.join("home"),
        appdata: (os == Os::Windows).then(|| root.join("appdata")),
        xdg_config: None,
        claude_config_dir: None,
        path: vec![],
        hostname: "testbox".into(),
        probe_processes: false,
        system_bin: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_paths_follow_xdg_config_home() {
        let t = tempfile::tempdir().unwrap();
        let mut env = fake_env(Os::Linux, t.path());
        let h = t.path().join("home");
        assert_eq!(Client::ClaudeDesktop.config_path(&env), h.join(".config/Claude/claude_desktop_config.json"));
        assert_eq!(Client::VsCode.config_path(&env), h.join(".config/Code/User/mcp.json"));
        assert_eq!(Client::VsCodeInsiders.config_path(&env), h.join(".config/Code - Insiders/User/mcp.json"));
        assert_eq!(Client::VsCodium.config_path(&env), h.join(".config/VSCodium/User/mcp.json"));
        assert_eq!(Client::ClaudeCode.config_path(&env), h.join(".claude.json"));
        assert_eq!(env.claude_skills(), h.join(".claude/skills"));
        env.xdg_config = Some(t.path().join("xdg"));
        assert_eq!(Client::ClaudeDesktop.config_path(&env), t.path().join("xdg/Claude/claude_desktop_config.json"));
        env.claude_config_dir = Some(t.path().join("cc"));
        assert_eq!(Client::ClaudeCode.config_path(&env), t.path().join("cc/.claude.json"));
        assert_eq!(env.claude_skills(), t.path().join("cc/skills"));
    }

    #[test]
    fn macos_and_windows_paths() {
        let t = tempfile::tempdir().unwrap();
        let mac = fake_env(Os::Macos, t.path());
        let h = t.path().join("home");
        assert_eq!(
            Client::ClaudeDesktop.config_path(&mac),
            h.join("Library/Application Support/Claude/claude_desktop_config.json")
        );
        assert_eq!(Client::VsCode.config_path(&mac), h.join("Library/Application Support/Code/User/mcp.json"));
        let win = fake_env(Os::Windows, t.path());
        let a = t.path().join("appdata");
        assert_eq!(Client::ClaudeDesktop.config_path(&win), a.join("Claude").join("claude_desktop_config.json"));
        assert_eq!(Client::VsCode.config_path(&win), a.join("Code").join("User").join("mcp.json"));
        assert_eq!(Client::ClaudeCode.config_path(&win), h.join(".claude.json"));
    }

    #[test]
    fn detection_needs_the_app_folder_or_claude_on_path() {
        let t = tempfile::tempdir().unwrap();
        let mut env = fake_env(Os::Linux, t.path());
        for c in ALL {
            assert!(!c.installed(&env), "{c:?}");
        }
        std::fs::create_dir_all(env.app_config().join("Claude")).unwrap();
        std::fs::create_dir_all(env.app_config().join("Code/User")).unwrap();
        assert!(Client::ClaudeDesktop.installed(&env));
        assert!(Client::VsCode.installed(&env));
        assert!(!Client::VsCodium.installed(&env));
        // Claude Code: `claude` on PATH...
        let bin = t.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("claude"), "#!/bin/sh\n").unwrap();
        env.path = vec![bin.clone()];
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(!Client::ClaudeCode.installed(&env), "not executable yet");
            std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(Client::ClaudeCode.installed(&env));
        // ...or its config file.
        env.path.clear();
        assert!(!Client::ClaudeCode.installed(&env));
        std::fs::create_dir_all(&env.home).unwrap();
        std::fs::write(env.claude_json(), "{}").unwrap();
        assert!(Client::ClaudeCode.installed(&env));
    }

    #[cfg(unix)]
    #[test]
    fn claude_is_found_where_its_installers_put_it() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let env = fake_env(Os::Linux, t.path());
        assert_eq!(env.find_claude(), None);
        let put = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("claude"), "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(dir.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
            dir.join("claude")
        };
        let nvm = env.home.join(".nvm/versions/node");
        put(&nvm.join("v9.11.2/bin"));
        let newest = put(&nvm.join("v24.13.0/bin"));
        put(&nvm.join("v22.1.0/bin"));
        assert_eq!(env.find_claude(), Some(newest), "the newest node, by number");
        let local = put(&env.home.join(".claude/local"));
        assert_eq!(env.find_claude(), Some(local));
        let first = put(&env.home.join(".local/bin"));
        assert_eq!(env.find_claude(), Some(first.clone()));
        assert!(Client::ClaudeCode.installed(&env));
        // PATH comes first.
        let on_path = put(&t.path().join("p"));
        let env2 = Env { path: vec![t.path().join("p")], ..env.clone() };
        assert_eq!(env2.find_claude(), Some(on_path));
        let win = fake_env(Os::Windows, t.path());
        std::fs::create_dir_all(win.app_config().join("npm")).unwrap();
        std::fs::write(win.app_config().join("npm/claude.cmd"), "").unwrap();
        std::fs::set_permissions(win.app_config().join("npm/claude.cmd"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert_eq!(win.find_claude(), Some(win.app_config().join("npm/claude.cmd")));
    }

    #[test]
    fn ids_round_trip() {
        for c in ALL {
            assert_eq!(Client::parse(c.id()), Some(c));
            assert_eq!(serde_json::to_value(c).unwrap(), c.id());
        }
        assert_eq!(Client::parse("cursor"), None);
    }
}
