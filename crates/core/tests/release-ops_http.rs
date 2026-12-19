//! `/api/ops/...` through the desktop listener: the update check's state and
//! switch, and the asking person's reminder switches.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use crewline_core::api::{self, App, Mode};
use crewline_core::config::Storage;
use serde_json::{Value, json};

const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Server {
    port: u16,
    _rt: tokio::runtime::Runtime,
}

fn serve(ws: common::Ws) -> (Server, tempfile::TempDir) {
    let common::Ws { dir, lock, svc, .. } = ws;
    serve_parts(dir, lock, svc)
}

fn serve_parts(
    dir: tempfile::TempDir,
    lock: crewline_core::ops::DataLock,
    svc: crewline_core::service::Service,
) -> (Server, tempfile::TempDir) {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let storage = Storage::inspect(dir.path());
    let app = Arc::new(App::new(Mode::Normal(Arc::new(svc)), port, SECRET.into(), Arc::new(lock), storage));
    rt.spawn(async move {
        axum::serve(listener, api::router(app)).await.unwrap();
    });
    (Server { port, _rt: rt }, dir)
}

fn call(s: &Server, method: &str, path: &str, body: Option<Value>, secret: bool) -> (u16, Value) {
    let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n", s.port);
    if secret {
        req.push_str(&format!("x-crewline-launch: {SECRET}\r\n"));
    }
    if method != "GET" {
        req.push_str(&format!("Origin: http://127.0.0.1:{}\r\nContent-Type: application/json\r\n", s.port));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    c.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    let status: u16 = out.split_whitespace().nth(1).unwrap().parse().unwrap();
    let text = out.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    (status, serde_json::from_str(text).unwrap_or(Value::Null))
}

#[test]
fn the_update_check_and_reminder_switches_over_http() {
    let ws = common::workspace();
    let owner = ws.owner.user_id.clone().unwrap();
    let path = ws.path();
    let (s, _dir) = serve(ws);

    assert_eq!(call(&s, "GET", "/api/ops/update-check", None, false).0, 401, "the launch secret is needed");
    let (code, st) = call(&s, "GET", "/api/ops/update-check", None, true);
    assert_eq!(code, 200, "{st}");
    // A test build has no release key: it never checks, and says why.
    assert_eq!(st["available"], json!(false));
    assert_eq!(st["enabled"], json!(false));
    assert!(st["reason"].as_str().unwrap().contains("no release key"));
    assert!(st["what_it_does"].as_str().unwrap().contains("sends nothing about this install"));
    let (code, e) = call(&s, "POST", "/api/ops/update-check", Some(json!({"enabled": true})), true);
    assert_eq!(code, 409, "{e}");

    let (code, p) = call(&s, "GET", "/api/ops/reminders", None, true);
    assert_eq!(code, 200, "{p}");
    assert_eq!(p["send_hour"], json!(8));
    let kinds: Vec<(&str, bool)> = p["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| (k["kind"].as_str().unwrap(), k["enabled"].as_bool().unwrap()))
        .collect();
    assert_eq!(kinds, vec![("due_tomorrow", true), ("overdue", true), ("digest", true)]);

    let (code, p) = call(&s, "PUT", "/api/ops/reminders", Some(json!({"overdue": false, "digest": false})), true);
    assert_eq!(code, 200, "{p}");
    assert_eq!(p["kinds"][1]["enabled"], json!(false));
    assert_eq!(p["kinds"][2]["enabled"], json!(false));
    let saved: i64 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT count(*) FROM notification_setting WHERE user_id = ?1 AND enabled = 0", [&owner], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(saved, 2);

    assert_eq!(call(&s, "POST", "/api/ops/reminders", Some(json!({"bogus": true})), true).0, 400);
    assert_eq!(call(&s, "POST", "/api/ops/reminders", Some(json!({"overdue": "no"})), true).0, 400);
}

/// The first-launch screen shows the update check's switch before there is
/// an owner (plan, 9.1), so the switch must not wait for setup.
#[test]
fn the_switch_answers_before_setup() {
    let dir = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(dir.path()).unwrap();
    let lock = crewline_core::ops::DataLock::try_acquire(dir.path()).unwrap();
    let store = match crewline_core::ops::upgrade::open_desktop(&lock).unwrap() {
        crewline_core::ops::upgrade::Opened::Ready { store, .. } => store,
        _ => panic!("a new file opens"),
    };
    let svc = crewline_core::service::Service::new(Arc::new(store));
    let (s, _dir) = serve_parts(dir, lock, svc);

    let (code, st) = call(&s, "GET", "/api/ops/update-check", None, true);
    assert_eq!(code, 200, "{st}");
    // A test build has no release key, so the switch is refused for that
    // reason only: not because nobody has set the workspace up yet.
    let (code, e) = call(&s, "POST", "/api/ops/update-check", Some(json!({"enabled": false})), true);
    assert_eq!(code, 409, "{e}");
    let msg = e.to_string();
    assert!(msg.contains("no release key"), "{msg}");
    assert!(!msg.contains("set up the workspace"), "{msg}");
}
