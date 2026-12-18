//! Live updates reach the app for writes made by another process (plan,
//! sections 5 and 7; M3's "with the app open, an AI change shows within
//! about a second"): `crewline serve --desktop` keeps an SSE stream open
//! while a separate `crewline mcp` process creates a task over stdio, and
//! the stream carries the event within about a second.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const SECRET: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

struct Serve {
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    port: u16,
}

impl Drop for Serve {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
    }
}

fn serve(dir: &std::path::Path) -> Serve {
    let mut child = Command::new(env!("CARGO_BIN_EXE_crewline"))
        .args(["serve", "--desktop", "--data-dir"])
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{SECRET}").unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(ready["event"], "ready", "{line}");
    Serve { child, stdin: Some(stdin), port: ready["port"].as_u64().unwrap() as u16 }
}

/// One JSON request to the desktop listener, as its window sends it.
fn call(port: u16, method: &str, path: &str, body: Value) -> Value {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let body = body.to_string();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-Crewline-Launch: {SECRET}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = String::new();
    s.read_to_string(&mut buf).unwrap();
    let status: u16 = buf[9..12].parse().unwrap();
    let text = buf.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
    assert!((200..300).contains(&status), "{method} {path} -> {status} {text}");
    serde_json::from_str(text).unwrap_or(Value::Null)
}

/// Opens the live stream and sends each SSE event (`event`, `data`) on as
/// it arrives.
fn live(port: u16) -> mpsc::Receiver<(String, String, Instant)> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let req = format!(
        "GET /api/events/live HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Crewline-Launch: {SECRET}\r\nAccept: text/event-stream\r\n\r\n"
    );
    s.write_all(req.as_bytes()).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut r = BufReader::new(s);
        let (mut event, mut data) = (String::new(), String::new());
        let mut line = String::new();
        loop {
            line.clear();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let l = line.trim_end_matches(['\r', '\n']);
            if let Some(v) = l.strip_prefix("event:") {
                event = v.trim().to_string();
            } else if let Some(v) = l.strip_prefix("data:") {
                data.push_str(v.trim());
            } else if l.is_empty()
                && !event.is_empty()
                && tx.send((std::mem::take(&mut event), std::mem::take(&mut data), Instant::now())).is_err()
            {
                return;
            }
        }
    });
    rx
}

#[test]
fn a_write_from_crewline_mcp_reaches_an_open_window_within_about_a_second() {
    let dir = tempfile::tempdir().unwrap();
    let app = serve(dir.path());
    let port = app.port;
    call(port, "POST", "/api/setup", json!({ "your_name": "Asha Rao", "workspace_name": "Studio" }));
    call(port, "POST", "/api/projects", json!({ "key": "WEB", "name": "Website" }));
    let tok = call(
        port,
        "POST",
        "/api/ai/tokens",
        json!({ "name": "Claude Code", "access": "read_write", "channel": "stdio" }),
    );
    let secret = tok["secret"].as_str().unwrap().to_string();

    let events = live(port);
    let (first, _, _) = events.recv_timeout(Duration::from_secs(5)).expect("the stream says hello");
    assert_eq!(first, "hello");

    // Claude, as another process on the same data folder.
    let mut mcp = Command::new(env!("CARGO_BIN_EXE_crewline"))
        .args(["mcp", "--data-dir"])
        .arg(dir.path())
        .env("CREWLINE_TOKEN", &secret)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut to = mcp.stdin.take().unwrap();
    let mut from = BufReader::new(mcp.stdout.take().unwrap());
    let mut send = |v: Value| {
        writeln!(to, "{v}").unwrap();
        to.flush().unwrap();
    };
    let mut answer = |id: i64| -> Value {
        loop {
            let mut line = String::new();
            assert!(from.read_line(&mut line).unwrap() > 0, "crewline mcp closed its output");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    };
    send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                 "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } }));
    assert!(answer(1)["result"].is_object());
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                 "params": { "name": "create_task", "arguments": { "project": "WEB", "title": "Written by Claude" } } }));
    let r = answer(2);
    let done = Instant::now();
    assert_eq!(r["result"]["isError"], json!(false), "{r}");

    // The open window hears of it: the task's created event.
    let deadline = done + Duration::from_secs(3);
    let mut seen = None;
    while let Ok((event, data, at)) = events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if event != "change" {
            continue;
        }
        let c: Value = serde_json::from_str(&data).unwrap();
        if c["entity_type"] == "task" && c["action"] == "created" {
            seen = Some(at);
            break;
        }
    }
    let at = seen.expect("the stream carried the task crewline mcp created");
    let lag = at.saturating_duration_since(done);
    assert!(lag < Duration::from_millis(1500), "it took {lag:?}");

    drop(to);
    let _ = mcp.wait();
}
