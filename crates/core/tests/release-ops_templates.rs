//! The install templates (plan, 9.2 and M4's "Templates"), the snap and the
//! release workflow: what each must hold, and `systemd-analyze verify` and
//! `security` on the unit where systemd is installed.

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The unit's `Key=value` lines, comments left out.
fn directives(unit: &str) -> Vec<(String, String)> {
    unit.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('['))
        .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .collect()
}

fn have(cmd: &str) -> bool {
    Command::new("sh").arg("-c").arg(format!("command -v {cmd}")).output().is_ok_and(|o| o.status.success())
}

#[test]
fn the_systemd_unit_is_hardened() {
    let unit = read("packaging/systemd/teambrew.service");
    let d = directives(&unit);
    let has = |k: &str, v: &str| d.iter().any(|(a, b)| a == k && b == v);
    for (k, v) in [
        ("User", "teambrew"),
        ("Group", "teambrew"),
        ("ExecStart", "/usr/bin/teambrew serve --data-dir /var/lib/teambrew"),
        ("StateDirectory", "teambrew"),
        ("StateDirectoryMode", "0700"),
        ("UMask", "0077"),
        ("NoNewPrivileges", "yes"),
        ("ProtectSystem", "strict"),
        ("ProtectHome", "yes"),
        ("PrivateTmp", "yes"),
        ("PrivateDevices", "yes"),
        ("ProtectKernelTunables", "yes"),
        ("ProtectKernelModules", "yes"),
        ("ProtectControlGroups", "yes"),
        ("RestrictSUIDSGID", "yes"),
        ("RestrictNamespaces", "yes"),
        ("LockPersonality", "yes"),
        ("MemoryDenyWriteExecute", "yes"),
        ("CapabilityBoundingSet", ""),
        ("AmbientCapabilities", ""),
        ("RestrictAddressFamilies", "AF_INET AF_INET6 AF_UNIX"),
        ("SystemCallFilter", "@system-service"),
        ("SystemCallArchitectures", "native"),
        ("Restart", "on-failure"),
    ] {
        assert!(has(k, v), "teambrew.service lacks {k}={v}");
    }
    // A fixed user, not DynamicUser: admin commands run as it (`sudo -u
    // teambrew teambrew ...`), and doctor checks the folder is its own.
    assert!(!d.iter().any(|(k, _)| k == "DynamicUser"));
    // The only writable place is the state directory.
    assert!(!d.iter().any(|(k, _)| k == "ReadWritePaths"));
    // The environment file names exactly the server's settings.
    let env = read("packaging/systemd/teambrew.env.example");
    for k in ["TEAMBREW_PUBLIC_URL=", "TEAMBREW_BIND=127.0.0.1:8080", "TEAMBREW_TRUSTED_PROXIES=127.0.0.1"] {
        assert!(env.contains(k), "teambrew.env.example lacks {k}");
    }
}

#[test]
fn systemd_analyze_accepts_the_unit() {
    if !have("systemd-analyze") {
        eprintln!("skipped: systemd-analyze is not installed");
        return;
    }
    // verify needs the program and the environment file to exist: point
    // them at stand-ins, nothing else changes.
    let t = tempfile::tempdir().unwrap();
    let envfile = t.path().join("teambrew.env");
    std::fs::write(&envfile, "TEAMBREW_PUBLIC_URL=https://plan.example.com\n").unwrap();
    let unit = read("packaging/systemd/teambrew.service")
        .replace("/usr/bin/teambrew", "/bin/true")
        .replace("/etc/teambrew/teambrew.env", &envfile.to_string_lossy());
    let path = t.path().join("teambrew.service");
    std::fs::write(&path, unit).unwrap();

    let out = Command::new("systemd-analyze").arg("verify").arg(&path).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "systemd-analyze verify: {text}");
    assert!(!text.contains("teambrew.service:"), "warnings about the unit: {text}");

    // The exposure score (0 is locked down, 10 is wide open). Offline mode
    // came with systemd 252; older versions skip this part.
    let out = Command::new("systemd-analyze").args(["security", "--offline=true"]).arg(&path).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if let Some(line) = text.lines().find(|l| l.contains("Overall exposure level")) {
        let score: f64 = line
            .split(':')
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("no score in {line:?}"));
        assert!(score <= 2.0, "exposure {score}: {line}");
    } else {
        eprintln!("systemd-analyze security --offline is not available here");
    }
}

#[test]
fn the_proxy_snippets_pass_live_updates_through_unbuffered() {
    let nginx = read("packaging/nginx/teambrew.conf");
    assert!(nginx.contains("server 127.0.0.1:8080;"));
    assert!(nginx.contains("proxy_set_header X-Forwarded-For $remote_addr;"), "overwrite, never append");
    assert!(nginx.contains("proxy_set_header Host $host;"));
    let live = nginx.split("location ~ ^/(api/live|api/events/live|mcp)(/|$) {").nth(1).expect("a live location");
    let live = &live[..live.find('}').unwrap()];
    for d in ["proxy_buffering off;", "proxy_cache off;", "gzip off;", "proxy_read_timeout 1h;"] {
        assert!(live.contains(d), "the live location lacks {d}");
    }
    let signin = nginx.split("location ~ ^/api/auth/(signin|two-factor)$ {").nth(1).expect("a sign-in location");
    let signin = &signin[..signin.find('}').unwrap()];
    assert!(signin.contains("limit_req zone=teambrew_signin") && signin.contains("gzip off;"));

    let caddy = read("packaging/caddy/Caddyfile");
    assert!(caddy.contains("reverse_proxy 127.0.0.1:8080"));
    assert!(caddy.contains("flush_interval -1"));
    assert!(!caddy.lines().any(|l| l.trim_start().starts_with("encode")), "no compression");
}

#[test]
fn fail2ban_never_bans_anthropics_connector_addresses() {
    let jail = read("packaging/fail2ban/jail.d/teambrew.local");
    let ignore = jail.lines().find(|l| l.trim_start().starts_with("ignoreip")).expect("an ignoreip line");
    for range in ["160.79.104.0/21", "153.61.208.0/20", "127.0.0.1/8", "::1"] {
        assert!(ignore.split_whitespace().any(|w| w == range), "ignoreip lacks {range}: {ignore}");
    }
    assert!(jail.contains("https://platform.claude.com/docs/en/api/ip-addresses"), "cite the source");
    assert!(jail.contains("filter   = teambrew"));
    let filter = read("packaging/fail2ban/filter.d/teambrew.conf");
    assert!(filter.contains("POST /api/auth/(?:signin|two-factor)"));
    assert!(filter.contains("/mcp"));
    assert_eq!(filter.matches("<HOST>").count(), 2);
}

/// The filter's patterns, run with Python's `re` (fail2ban's own engine)
/// over nginx "combined" lines. `<HOST>` stands for any address here.
#[test]
fn fail2ban_counts_sign_in_failures_with_or_without_a_query() {
    if !have("python3") {
        eprintln!("skipped: python3 is not installed");
        return;
    }
    let filter = read("packaging/fail2ban/filter.d/teambrew.conf");
    let mut regexes = Vec::new();
    let mut inside = false;
    for l in filter.lines() {
        if let Some(r) = l.strip_prefix("failregex = ") {
            regexes.push(r.trim().to_string());
            inside = true;
        } else if inside && l.starts_with(char::is_whitespace) && !l.trim().is_empty() {
            regexes.push(l.trim().to_string());
        } else {
            inside = false;
        }
    }
    assert_eq!(regexes.len(), 2, "{regexes:?}");
    let line = |req: &str, status: u16| {
        format!(r#"203.0.113.7 - - [18/Dec/2026:10:00:00 +0000] "{req}" {status} 52 "-" "curl/8.5""#)
    };
    let hits = [
        line("POST /api/auth/signin HTTP/1.1", 401),
        line("POST /api/auth/signin?x=1 HTTP/1.1", 401),
        line("POST /api/auth/signin? HTTP/1.1", 401),
        line("POST /api/auth/two-factor HTTP/2.0", 429),
        line("POST /api/auth/two-factor?a HTTP/2.0", 429),
        line("GET /mcp HTTP/1.1", 401),
        line("POST /mcp/sse?token=x HTTP/1.1", 401),
    ];
    let misses = [
        line("POST /api/auth/signin HTTP/1.1", 200),
        line("POST /api/auth/signin?x=1 HTTP/1.1", 204),
        line("GET /api/auth/signin HTTP/1.1", 401),
        line("POST /api/auth/signout HTTP/1.1", 401),
        line("POST /api/auth/signinx HTTP/1.1", 401),
        line("GET /mcpx HTTP/1.1", 401),
        line("GET /api/projects HTTP/1.1", 401),
    ];
    let lines: Vec<&String> = hits.iter().chain(misses.iter()).collect();
    let input = serde_json::json!({ "regexes": regexes, "lines": lines }).to_string();
    let script = r#"
import json, re, sys
d = json.load(sys.stdin)
rs = [re.compile(r.replace('<HOST>', r'(?P<host>\S+)')) for r in d['regexes']]
out = []
for l in d['lines']:
    m = [x for x in (r.search(l) for r in rs) if x]
    out.append(m[0].group('host') if m else None)
print(json.dumps(out))
"#;
    let mut child = Command::new("python3")
        .args(["-I", "-c", script])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let got: Vec<Option<String>> = serde_json::from_slice(&out.stdout).unwrap();
    for (l, g) in hits.iter().zip(&got) {
        assert_eq!(g.as_deref(), Some("203.0.113.7"), "should count: {l}");
    }
    for (l, g) in misses.iter().zip(&got[hits.len()..]) {
        assert_eq!(g, &None, "should not count: {l}");
    }
}

#[test]
fn the_snap_is_strict_and_keeps_data_in_snap_user_common() {
    let snap = read("packaging/snap/snapcraft.yaml");
    for want in [
        "name: teambrew",
        "base: core24",
        "confinement: strict",
        "TEAMBREW_DATA_DIR: $SNAP_USER_COMMON",
        "- network\n",
        "- network-bind\n",
        "interface: browser-support",
        "command: resources/teambrew",
    ] {
        assert!(snap.contains(want), "snapcraft.yaml lacks {want:?}");
    }
    assert!(!snap.contains("confinement: classic") && !snap.contains("devmode"));
    assert!(root().join("packaging/snap/gui/teambrew.desktop").exists());
    assert!(root().join("packaging/icons/512x512.png").exists());
}

#[test]
fn the_release_workflow_attests_and_never_holds_the_key() {
    let wf = read(".github/workflows/release.yml");
    assert!(wf.contains("actions/attest-build-provenance@"));
    assert!(wf.contains("./scripts/release-checksums.sh dist"));
    assert!(wf.contains("TEAMBREW_CHANNEL: release"));
    let code: Vec<&str> = wf.lines().filter(|l| !l.trim_start().starts_with('#')).collect();
    assert!(!code.iter().any(|l| l.contains("--key")), "signing happens offline");
    let secrets: Vec<&&str> = code.iter().filter(|l| l.contains("secrets.")).collect();
    assert!(secrets.is_empty(), "the release workflow reads a secret: {secrets:?}");
    // Every action is pinned to a commit, never a tag or branch that can
    // move under the release build.
    let uses: Vec<&str> =
        code.iter().filter_map(|l| l.trim_start().trim_start_matches("- ").strip_prefix("uses: ")).collect();
    assert!(uses.len() >= 6, "{uses:?}");
    for u in uses {
        let (_, rev) = u.split_once('@').unwrap_or_else(|| panic!("{u} names no revision"));
        let sha = rev.split_whitespace().next().unwrap();
        assert!(sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()), "{u} is not pinned to a commit");
    }
}

#[test]
fn the_scripts_parse() {
    for s in ["scripts/release-checksums.sh", "scripts/release-keygen.sh"] {
        let out = Command::new("bash").arg("-n").arg(root().join(s)).output().unwrap();
        assert!(out.status.success(), "{s}: {}", String::from_utf8_lossy(&out.stderr));
    }
}
