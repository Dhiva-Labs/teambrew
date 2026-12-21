//! `teambrew serve --desktop` as the window runs it (plan, D7 and section
//! 10): the secret arrives on stdin, the listener refuses anything without
//! it, checks Host and Origin, and the program exits when stdin closes.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn get(port: u16, method: &str, path: &str, headers: &[(&str, String)]) -> u16 {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: 2\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n{}");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = String::new();
    s.read_to_string(&mut buf).unwrap();
    buf[9..12].parse().unwrap()
}

#[test]
fn the_desktop_listener_answers_only_its_window_and_stops_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_teambrew"))
        .args(["serve", "--desktop", "--data-dir"])
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{SECRET}").unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ready["event"], "ready", "{line}");
    let port = ready["port"].as_u64().unwrap() as u16;
    let host = ("Host", format!("127.0.0.1:{port}"));
    let secret = ("X-Crewline-Launch", SECRET.to_string());
    let origin = ("Origin", format!("http://127.0.0.1:{port}"));

    // The secret is never on the command line.
    let cmdline = std::fs::read(format!("/proc/{}/cmdline", child.id())).unwrap();
    assert!(!String::from_utf8_lossy(&cmdline).contains(SECRET));

    assert_eq!(get(port, "GET", "/healthz", std::slice::from_ref(&host)), 200, "open route");
    assert_eq!(get(port, "GET", "/api/instance", std::slice::from_ref(&host)), 200, "open route");
    assert_eq!(get(port, "GET", "/api/state", std::slice::from_ref(&host)), 401, "no secret");
    assert_eq!(get(port, "GET", "/", std::slice::from_ref(&host)), 401, "no secret, page");
    let wrong = ("X-Crewline-Launch", SECRET.replace('0', "1"));
    assert_eq!(get(port, "GET", "/api/state", &[host.clone(), wrong]), 401, "wrong secret");
    assert_eq!(
        get(port, "GET", "/api/state", &[("Host", format!("localhost:{port}")), secret.clone()]),
        421,
        "rebinding"
    );
    assert_eq!(
        get(port, "GET", "/api/state", &[host.clone(), secret.clone(), ("Origin", "http://evil.example".into())]),
        403,
        "foreign origin"
    );
    assert_eq!(get(port, "POST", "/api/setup", &[host.clone(), secret.clone()]), 403, "a change without Origin");
    assert_eq!(get(port, "GET", "/api/state", &[host.clone(), secret.clone()]), 200);
    assert_eq!(get(port, "GET", "/api/state", &[host.clone(), secret.clone(), origin]), 200);

    // Closing stdin (the window going away) stops the program.
    drop(stdin);
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "still running 5 s after stdin closed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!dir.path().join("serve.json").exists());
}

#[test]
fn a_second_copy_on_the_same_data_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let start = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_teambrew"))
            .args(["serve", "--desktop", "--data-dir"])
            .arg(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = c.stdin.take().unwrap();
        writeln!(stdin, "{SECRET}").unwrap();
        let mut line = String::new();
        BufReader::new(c.stdout.take().unwrap()).read_line(&mut line).unwrap();
        (c, stdin, line)
    };
    let (mut first, first_in, l1) = start();
    assert!(l1.contains("\"ready\""), "{l1}");
    let (mut second, _in2, l2) = start();
    assert!(l2.contains("\"error\"") && l2.contains("already running"), "{l2}");
    assert_eq!(second.wait().unwrap().code(), Some(2));
    drop(first_in);
    first.wait().unwrap();
}
