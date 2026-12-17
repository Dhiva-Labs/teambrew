//! The copy filter (plan, 2.8 and section 10; SYNC.md, 5.2) and the pull's
//! paging and cursor checks (SYNC.md, 6.8).

#[path = "sync-s1_support/mod.rs"]
mod support;

use std::collections::BTreeSet;

use crewline_core::features::sync_s1::authority::feed::{self, FEED_EVENT_TYPES, FEED_TABLES};
use crewline_core::features::sync_s1::authority::{self, epoch};
use crewline_core::features::sync_s1::client::settings::Choice;
use crewline_core::features::sync_s1::protocol::{
    At, Cursor, Epoch, PROTOCOL, PullRequest, PullResponse, ResetWhy, SnapshotLine,
};
use serde_json::{Value, json};
use support::{Authority, Device};

fn call(d: &Device, method: &str, path: &str, token: &str, body: Option<Value>) -> (u16, Vec<u8>) {
    let mut b = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("crewline-sync-protocol", PROTOCOL.to_string());
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    let body = body.map(|v| v.to_string()).unwrap_or_default();
    d.transport.raw(b.body(axum::body::Body::from(body)).unwrap())
}

fn snapshot_lines(d: &Device) -> Vec<SnapshotLine> {
    let (status, body) = call(d, "GET", "/api/sync/v1/snapshot", &d.token().unwrap(), None);
    assert_eq!(status, 200);
    body.split(|b| *b == b'\n').filter(|l| !l.is_empty()).map(|l| serde_json::from_slice(l).unwrap()).collect()
}

/// A workspace with something of everything, credential and access events
/// included.
fn busy_authority() -> (Authority, String) {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    a.rename_person(&ravi, "Ravi K");
    a.set_role(&ravi, "admin");
    let web = a.add_project("WEB", "Website");
    let t = a.add_task(&web, "One");
    a.update_task(&t, json!({ "title": "One, renamed" }));
    a.add_member(&web, &ravi, "editor");
    // Security events of every kind the log keeps.
    a.run(|w| {
        for et in ["credential", "session", "api_token", "invite", "reset_link", "feed_token", "two_factor"] {
            w.event(et, "0193f1c2-0000-7000-8000-00000000abcd", None, "created", &[])?;
        }
        Ok(())
    });
    (a, ravi)
}

#[test]
fn snapshot_holds_no_credential_rows_or_events() {
    let (a, _) = busy_authority();
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let lines = snapshot_lines(&d);
    let text: String = lines.iter().map(|l| serde_json::to_string(l).unwrap()).collect();
    assert!(!text.contains("@example.test"), "no email travels");
    assert!(!text.contains(&d.token().unwrap()));
    assert!(!text.contains(&authority::device::sha256_hex(&d.token().unwrap())), "no token hash travels");
    let mut tables = BTreeSet::new();
    let mut types = BTreeSet::new();
    for l in &lines {
        match l {
            SnapshotLine::Row { table, row } => {
                tables.insert(table.clone());
                let want: BTreeSet<&str> = feed::columns_of(1, table).unwrap().iter().copied().collect();
                let got: BTreeSet<&str> = row.keys().map(String::as_str).collect();
                assert_eq!(got, want, "{table}");
            }
            SnapshotLine::Event { event } => {
                types.insert(event["entity_type"].as_str().unwrap().to_string());
                assert!(!event.contains_key("client_op_id"));
                let want: BTreeSet<&str> = feed::event_fields(1).into_iter().collect();
                assert_eq!(event.keys().map(String::as_str).collect::<BTreeSet<_>>(), want);
                if event["entity_type"] == "user" {
                    for ch in event["changes"].as_array().unwrap() {
                        let f = ch["field"].as_str().unwrap();
                        assert!(["name", "colour", "timezone", "deleted_at"].contains(&f), "user event kept {f}");
                    }
                }
            }
            _ => {}
        }
    }
    for t in &tables {
        assert!(FEED_TABLES.iter().any(|(n, _)| n == t), "unlisted table {t} left the authority");
    }
    for t in &types {
        assert!(FEED_EVENT_TYPES.contains(&t.as_str()), "event type {t} left the authority");
    }
    assert!(!types.contains("user_access") && !types.contains("device") && !types.contains("session"));
    // The renamed person's user event travels, without the email change.
    assert!(types.contains("user"));
    // The copy on disk agrees: no device rows, no security events, no email.
    assert_eq!(d.copy_count("SELECT count(*) FROM device"), 0);
    assert_eq!(d.copy_count("SELECT count(*) FROM user WHERE email IS NOT NULL"), 0);
    assert_eq!(
        d.copy_count(
            "SELECT count(*) FROM activity_event WHERE entity_type NOT IN
             ('task','project','dependency','comment','baseline','label','holiday','membership','workspace','user')"
        ),
        0
    );
    assert_eq!(d.copy_count("SELECT count(*) FROM project WHERE next_task_number <> 1"), 0, "never sent");
}

#[test]
fn a_user_event_with_only_private_changes_is_dropped() {
    let (a, ravi) = busy_authority();
    let id = ravi.clone();
    a.run(move |w| support::set_user_field(w, &id, "email", json!("ravi@new.example.test")));
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@new.example.test", Choice::ReadOnly).unwrap();
    // The authority has ravi's email event; the copy has only the public ones.
    let all: i64 = a.read(move |c| {
        Ok(c.query_row(
            "SELECT count(*) FROM activity_event WHERE entity_type = 'user' AND entity_id = ?1",
            [&ravi],
            |r| r.get(0),
        )?)
    });
    let sent = d.copy_count("SELECT count(*) FROM activity_event WHERE entity_type = 'user'");
    assert!(all >= 3);
    // The owner's created event, Ravi's created event and his rename travel;
    // the two email-only events (the owner's and Ravi's) do not.
    assert_eq!(sent, 3, "user events in the copy");
}

#[test]
fn pages_end_on_seq_boundaries_with_at_most_page_size_rows() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let (_, meta) = d.copy();
    let mut ids = Vec::new();
    for i in 0..10 {
        ids.push(a.add_task(&web, &format!("Task {i}")));
    }
    a.update_task(&ids[0], json!({ "title": "Task 0 again" }));
    authority::settings(&a.app).set_page_size(3);
    let cursor = Cursor {
        instance_id: meta.instance_id.clone(),
        epoch: meta.epoch.clone(),
        seq: meta.cursor_seq,
        event_id: meta.cursor_event_id.clone(),
    };
    let mut after = At { seq: cursor.seq, event_id: cursor.event_id.clone() };
    let mut pages = 0;
    let mut rows_seen = 0;
    loop {
        let req = PullRequest { cursor: cursor.clone(), after: after.clone(), access_version: meta.access_version };
        let (status, body) =
            call(&d, "POST", "/api/sync/v1/pull", &d.token().unwrap(), Some(serde_json::to_value(&req).unwrap()));
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let PullResponse::Rows(p) = serde_json::from_slice(&body).unwrap() else { panic!("rows") };
        pages += 1;
        assert_eq!(p.from_seq, after.seq);
        assert!(p.to_seq - p.from_seq <= 3, "a page spans at most page-size seqs");
        let n: usize = p.rows.values().map(Vec::len).sum();
        assert!(n <= 3);
        rows_seen += n;
        for rows in p.rows.values() {
            for r in rows {
                let s = r["row_seq"].as_i64().unwrap();
                assert!(s > p.from_seq && s <= p.to_seq, "row_seq {s} inside ({}, {}]", p.from_seq, p.to_seq);
            }
        }
        for e in &p.events {
            let s = e["seq"].as_i64().unwrap();
            assert!(s > p.from_seq && s <= p.to_seq);
        }
        let id_at = a.read(move |c| epoch::event_id_at(c, p.to_seq));
        assert_eq!(p.to_event_id, id_at, "a page ends on a seq with its event id");
        after = At { seq: p.to_seq, event_id: p.to_event_id };
        if !p.more {
            break;
        }
    }
    assert_eq!(pages, 4, "11 events in pages of 3");
    assert_eq!(rows_seen, 10, "task 0 travels once, at its newest row_seq");

    // The engine applies all four pages in one transaction.
    let st = d.step();
    assert_eq!(d.copy_count("SELECT count(*) FROM task"), 10);
    assert_eq!(st.state, crewline_core::features::sync_s1::client::settings::CopyState::Ready);
    let (c, m) = d.copy();
    let title: String = c.query_row("SELECT title FROM task WHERE id = ?1", [&ids[0]], |r| r.get(0)).unwrap();
    assert_eq!(title, "Task 0 again");
    assert_eq!(m.cursor_seq, a.read(epoch::head).seq);
}

#[test]
fn cursor_checks_give_each_reset_why() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let (_, meta) = d.copy();
    let token = d.token().unwrap();
    let good = Cursor {
        instance_id: meta.instance_id.clone(),
        epoch: meta.epoch.clone(),
        seq: meta.cursor_seq,
        event_id: meta.cursor_event_id.clone(),
    };
    let pull = |cursor: Cursor, access_version: i64| -> PullResponse {
        let after = At { seq: cursor.seq, event_id: cursor.event_id.clone() };
        let req = PullRequest { cursor, after, access_version };
        let (status, body) = call(&d, "POST", "/api/sync/v1/pull", &token, Some(serde_json::to_value(&req).unwrap()));
        assert_eq!(status, 200);
        serde_json::from_slice(&body).unwrap()
    };
    let why = |r: PullResponse| match r {
        PullResponse::Reset { why, .. } => Some(why),
        _ => None,
    };
    assert!(matches!(pull(good.clone(), meta.access_version), PullResponse::Rows(_)));
    let other = Cursor { instance_id: crewline_core::clock::new_id(), ..good.clone() };
    assert_eq!(why(pull(other, meta.access_version)), Some(ResetWhy::Instance));
    let epoch = Cursor { epoch: Epoch { counter: 9, nonce: "zz".into() }, ..good.clone() };
    assert_eq!(why(pull(epoch, meta.access_version)), Some(ResetWhy::Epoch));
    let past = Cursor { seq: good.seq + 100, ..good.clone() };
    assert_eq!(why(pull(past, meta.access_version)), Some(ResetWhy::PastHead));
    let mismatch = Cursor { event_id: Some(crewline_core::clock::new_id()), ..good.clone() };
    assert_eq!(why(pull(mismatch, meta.access_version)), Some(ResetWhy::EventMismatch));
    assert!(matches!(pull(good, meta.access_version + 1), PullResponse::Rebuild { .. }));
}

#[test]
fn no_token_and_bad_tokens_are_refused() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    for token in ["", "crwd_short", "not-a-token", &authority::device::new_token()] {
        let (status, body) = call(&d, "GET", "/api/sync/v1/snapshot", token, None);
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status, 401, "{token}: {v}");
        assert_eq!(v["code"], json!("unauthorized"));
    }
}
