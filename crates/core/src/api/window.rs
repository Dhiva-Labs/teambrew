//! Requests from `teambrew serve --desktop` (or `--hosted`) to the desktop
//! window's own process, which only it can answer: for example, making a
//! Claude token on a joined team with the team window's signed-in session.
//!
//! The channel is the process's own pipes: a request goes out as one JSON
//! line on stdout (`{"event": <kind>, "id": ..., ...}`), and the answer comes
//! back as one JSON line on stdin (`{"event": "reply", "id": ..., ...}`).
//! Only the window that started this process can write to its stdin. The
//! window first says what it can do (`{"event": "window.hello", "can":
//! [...]}`); without that (tests, a plain `serve --desktop`), [`ask`]
//! answers at once that nobody is there.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Read};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

#[derive(Default)]
struct Window {
    can: Mutex<HashSet<String>>,
    pending: Mutex<HashMap<String, mpsc::Sender<Value>>>,
}

fn window() -> &'static Window {
    static W: OnceLock<Window> = OnceLock::new();
    W.get_or_init(Window::default)
}

/// One line the window wrote on stdin.
pub fn handle_line(line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { return };
    match v.get("event").and_then(Value::as_str) {
        Some("window.hello") => {
            let can: HashSet<String> = v
                .get("can")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            *window().can.lock().unwrap_or_else(|e| e.into_inner()) = can;
        }
        Some("reply") => {
            let Some(id) = v.get("id").and_then(Value::as_str) else { return };
            let tx = window().pending.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            if let Some(tx) = tx {
                let _ = tx.send(v);
            }
        }
        _ => {}
    }
}

/// Reads the window's lines from stdin until it closes (the window is
/// gone). Call after the launch secret's line was read.
pub fn read_stdin_until_closed() {
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        // Long lines are not ours: cap what one line may hold.
        match (&mut lock).take(64 * 1024).read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => handle_line(&line),
        }
    }
}

/// Whether the window said it can answer `kind`.
pub fn can(kind: &str) -> bool {
    window().can.lock().unwrap_or_else(|e| e.into_inner()).contains(kind)
}

/// Asks the window and waits for its answer. Err when no window can
/// answer `kind`, or it did not in time.
pub fn ask(kind: &str, mut payload: serde_json::Map<String, Value>, timeout: Duration) -> Result<Value, String> {
    if !can(kind) {
        return Err("no window".into());
    }
    let id = crate::features::ai::tokens::random_hex(12);
    let (tx, rx) = mpsc::channel();
    window().pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), tx);
    payload.insert("event".into(), json!(kind));
    payload.insert("id".into(), json!(id));
    super::desktop::emit(Value::Object(payload));
    let r = rx.recv_timeout(timeout).map_err(|_| "the window did not answer in time".to_string());
    window().pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_hello_nobody_answers() {
        assert!(!can("test.nobody"));
        assert_eq!(ask("test.nobody", Default::default(), Duration::from_millis(10)).unwrap_err(), "no window");
    }

    #[test]
    fn a_reply_reaches_its_request() {
        handle_line(r#"{"event":"window.hello","can":["test.echo"]}"#);
        assert!(can("test.echo"));
        let t = std::thread::spawn(|| ask("test.echo", Default::default(), Duration::from_secs(5)));
        // Wait for the request to be pending, then answer it.
        let id = loop {
            if let Some(id) = window().pending.lock().unwrap().keys().next().cloned() {
                break id;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        handle_line("not json");
        handle_line(&format!(r#"{{"event":"reply","id":"{id}","ok":true}}"#));
        assert_eq!(t.join().unwrap().unwrap()["ok"], true);
    }
}
