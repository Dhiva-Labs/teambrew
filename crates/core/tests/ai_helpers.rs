#![allow(dead_code)]
//! Helpers for the ai slice's tests (included with #[path] by the other
//! ai_*.rs files): workspaces with projects, tokens, and scripted MCP
//! clients over a pipe (stdio) and over real HTTP.

#[path = "common/mod.rs"]
mod common;

use std::sync::Arc;

pub use common::{Ws, workspace};
use crewline_core::features::ai::mcp::{CrewlineMcp, serve_stdio};
use crewline_core::features::ai::service::{self as ai_service, NewToken};
use crewline_core::features::ai::tokens::{self, Channel};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, Via};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub fn project(ws: &Ws, key: &str, name: &str) -> String {
    ws.svc
        .command(&ws.owner, None, |w| {
            project::create(
                w,
                &NewProject { key: key.into(), name: name.into(), colour: None, description: None, status: None },
            )
        })
        .unwrap()
}

pub fn task(ws: &Ws, project_id: &str, title: &str, rest: Value) -> String {
    ws.svc
        .command(&ws.owner, None, |w| {
            task::create(
                w,
                project_id,
                &NewTask { title: title.into(), rest: rest.as_object().cloned().unwrap_or_default() },
            )
        })
        .unwrap()
}

/// Makes a token for the owner and returns the secret.
pub fn token(ws: &Ws, name: &str, access: &str, channel: Channel, projects: Option<Vec<String>>) -> String {
    let uid = ws.owner.user_id.clone().unwrap();
    token_for(ws, &uid, name, access, channel, projects)
}

/// Adds a person with a workspace role (`member`, `guest`, ...) and returns
/// their id. Raw SQL for test set-up, logged as the team and server slices
/// log it.
pub fn person_with_role(ws: &Ws, name: &str, role: &str) -> String {
    let id = crewline_core::clock::new_id();
    ws.svc
        .command(&ws.owner, None, |w| {
            w.tx.execute(
                "INSERT INTO user (id, workspace_id, name, colour, role, created_at, updated_at)
                 VALUES (?1, ?2, ?3, '#3b82f6', ?4, ?5, ?5)",
                rusqlite::params![id, w.workspace_id, name, role, w.at],
            )?;
            w.event("user", &id, None, "created", &[])?;
            w.event(
                "user_access",
                &id,
                None,
                "updated",
                &[crewline_core::service::Change { field: "role".into(), old: Value::Null, new: json!(role) }],
            )?;
            Ok(())
        })
        .unwrap();
    id
}

/// A project membership (`lead`, `editor`, `commenter`, `viewer`).
pub fn member_of(ws: &Ws, project_id: &str, user_id: &str, role: &str) {
    let id = crewline_core::clock::new_id();
    ws.svc
        .command(&ws.owner, None, |w| {
            w.tx.execute(
                "INSERT INTO membership (id, workspace_id, project_id, user_id, role, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                rusqlite::params![id, w.workspace_id, project_id, user_id, role, w.at],
            )?;
            w.event(
                "membership",
                &id,
                Some(project_id),
                "created",
                &[crewline_core::service::Change { field: "role".into(), old: Value::Null, new: json!(role) }],
            )?;
            Ok(())
        })
        .unwrap();
}

/// Makes a token for `user_id` and returns the secret.
pub fn token_for(
    ws: &Ws,
    uid: &str,
    name: &str,
    access: &str,
    channel: Channel,
    projects: Option<Vec<String>>,
) -> String {
    let secret = tokens::new_secret();
    let hash = tokens::hash(&secret);
    let input = NewToken {
        name: name.into(),
        access: Some(access.into()),
        channel: Some(channel.as_str().into()),
        projects,
        expires_in_days: None,
    };
    ws.svc
        .command(&ws.owner, None, |w| {
            ai_service::create_token(w, uid, &input, &hash, Channel::Stdio, &[Channel::Stdio, Channel::Http])
        })
        .unwrap();
    secret
}

pub fn token_id(ws: &Ws, secret: &str) -> String {
    let h = tokens::hash(secret);
    ws.svc
        .store()
        .read(|c| Ok(c.query_row("SELECT id FROM api_token WHERE token_hash = ?1", [h], |r| r.get(0))?))
        .unwrap()
}

/// Runs raw SQL in a command (for test set-up only: disabling a person
/// logs its user_access event like the team slice will).
pub fn disable_owner(ws: &Ws) {
    let uid = ws.owner.user_id.clone().unwrap();
    ws.svc
        .command(&ws.owner, None, |w| {
            w.tx.execute("UPDATE user SET disabled = 1 WHERE id = ?1", [&uid])?;
            w.event(
                "user_access",
                &uid,
                None,
                "updated",
                &[crewline_core::service::Change { field: "disabled".into(), old: json!(false), new: json!(true) }],
            )?;
            Ok(())
        })
        .unwrap();
}

pub fn system() -> Actor {
    Actor { user_id: None, via: Via::System, agent: None }
}

/// A scripted MCP client talking to `serve_stdio` over in-memory pipes, as
/// Claude talks to `crewline mcp` over stdin and stdout. The server opens
/// the workspace file on its own, like the separate `crewline mcp` process.
pub struct StdioClient {
    write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    read: BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    next: i64,
}

impl StdioClient {
    pub async fn start(ws: &Ws, secret: Option<&str>) -> StdioClient {
        Self::start_dir(ws.dir.path(), secret).await
    }

    /// The server `crewline mcp --data-dir <dir>` runs.
    pub async fn start_dir(dir: &std::path::Path, secret: Option<&str>) -> StdioClient {
        Self::start_with(CrewlineMcp::stdio_dir(dir, secret.map(str::to_string))).await
    }

    pub async fn start_with(handler: CrewlineMcp) -> StdioClient {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        tokio::spawn(async move {
            let _ = serve_stdio(handler, sr, sw).await;
        });
        let (cr, cw) = tokio::io::split(client);
        StdioClient { write: cw, read: BufReader::new(cr), next: 1 }
    }

    pub async fn send(&mut self, msg: Value) {
        let mut line = msg.to_string();
        line.push('\n');
        self.write.write_all(line.as_bytes()).await.unwrap();
        self.write.flush().await.unwrap();
    }

    /// Sends a request and waits for its response.
    pub async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await;
        loop {
            let mut line = String::new();
            let n = tokio::time::timeout(std::time::Duration::from_secs(10), self.read.read_line(&mut line))
                .await
                .expect("no answer within 10 s")
                .unwrap();
            assert!(n > 0, "the server closed the pipe");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    /// The handshake of the revisions that have one.
    pub async fn initialize(&mut self, version: &str) -> Value {
        let r = self
            .request(
                "initialize",
                json!({ "protocolVersion": version, "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
            )
            .await;
        self.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
        r
    }

    /// Calls a tool: (text, is_error).
    pub async fn tool(&mut self, name: &str, args: Value) -> (String, bool) {
        let r = self.request("tools/call", json!({ "name": name, "arguments": args })).await;
        assert!(r.get("error").is_none(), "{name}: protocol error {r}");
        let text = r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();
        (text, r["result"]["isError"].as_bool().unwrap_or(false))
    }

    /// Calls a tool that must succeed, and parses its JSON answer.
    pub async fn ok(&mut self, name: &str, args: Value) -> Value {
        let (text, err) = self.tool(name, args.clone()).await;
        assert!(!err, "{name} {args} failed: {text}");
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("{name}: not JSON: {text}"))
    }

    pub async fn err(&mut self, name: &str, args: Value) -> String {
        let (text, err) = self.tool(name, args.clone()).await;
        assert!(err, "{name} {args} should fail, got {text}");
        text
    }

    pub async fn tool_names(&mut self) -> Vec<String> {
        let r = self.request("tools/list", json!({})).await;
        r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }
}

/// A second Service on the same file (another process's view).
pub fn other_service(ws: &Ws) -> Arc<Service> {
    Arc::new(Service::new(Arc::new(crewline_core::db::Store::open(&ws.path()).unwrap())))
}

pub fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

/// One HTTP/1.1 request over a fresh TCP connection, answered in full.
pub struct HttpAnswer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpAnswer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn json(&self) -> Value {
        // A JSON body, or the data line of a one-event SSE stream.
        if let Ok(v) = serde_json::from_str(&self.body) {
            return v;
        }
        for l in self.body.lines() {
            if let Some(d) = l.strip_prefix("data:")
                && let Ok(v) = serde_json::from_str(d.trim())
            {
                return v;
            }
        }
        panic!("not JSON: {} {}", self.status, self.body)
    }
}

pub async fn http(addr: &str, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> HttpAnswer {
    use tokio::io::AsyncReadExt;
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    let body = body.unwrap_or("");
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut raw)).await.unwrap().unwrap();
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status: u16 = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers: Vec<(String, String)> =
        lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect();
    let chunked =
        headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.eq_ignore_ascii_case("chunked"));
    let body = if chunked { dechunk(rest) } else { rest.to_string() };
    HttpAnswer { status, headers, body }
}

fn dechunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((size, after)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        out.push_str(&after[..n.min(after.len())]);
        rest = after.get(n + 2..).unwrap_or("");
    }
    out
}
