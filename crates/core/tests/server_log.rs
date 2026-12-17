//! The one-write-path rules for the server slice's commands (plan, section
//! 5): every content change they make (workspace, user, membership) is
//! described exactly by their events; access changes are user_access
//! events, never user updates; credential changes are logged under their
//! own entity types; and no secret, hash or token ever reaches the log.

mod server_util;

use std::collections::{BTreeMap, BTreeSet};

use crewline_core::features::server::roles::{ProjectRole, WsRole};
use crewline_core::features::server::service::{self, NewInvite, NewSession, OwnerInput};
use crewline_core::features::server::{crypto, serve};
use crewline_core::service::fields::{self, BOOKKEEPING, CONTENT_TABLES};
use crewline_core::service::{Actor, Service, Via};
use rusqlite::Connection;
use serde_json::{Map, Value};
use server_util::*;

type Snapshot = BTreeMap<(String, String), Map<String, Value>>;

fn snapshot(c: &Connection) -> Snapshot {
    let not_content = crewline_core::features::not_content_tables();
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut out = Snapshot::new();
    for t in &tables {
        if not_content.contains(&t.as_str()) {
            continue;
        }
        assert!(CONTENT_TABLES.contains(&t.as_str()), "table {t} is not classified");
        let cols = fields::logged_columns(t);
        let mut stmt = c.prepare(&format!("SELECT * FROM {t}")).unwrap();
        let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
        for n in &names {
            assert!(BOOKKEEPING.contains(&n.as_str()) || cols.iter().any(|c| c.name == n), "{t}.{n} unlogged");
        }
        let mut rows = stmt.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let id: String = r.get("id").unwrap();
            let mut m = Map::new();
            for col in &cols {
                let i = names.iter().position(|n| n == col.name).unwrap();
                m.insert(col.name.to_string(), fields::to_json(col.kind, r.get_ref(i).unwrap()));
            }
            out.insert((t.clone(), id), m);
        }
    }
    out
}

type Diff = BTreeSet<(String, String, String, String, String)>;

fn diff(before: &Snapshot, after: &Snapshot) -> Diff {
    let mut d = Diff::new();
    for (k, new) in after {
        let empty = Map::new();
        let old = before.get(k).unwrap_or(&empty);
        for (f, nv) in new {
            let ov = old.get(f).cloned().unwrap_or(Value::Null);
            if &ov != nv {
                d.insert((k.0.clone(), k.1.clone(), f.clone(), ov.to_string(), nv.to_string()));
            }
        }
    }
    for k in before.keys() {
        assert!(after.contains_key(k), "row {k:?} was hard-deleted");
    }
    d
}

/// The content diff a command's events describe: content entity types only
/// (credential, session, invite and reset events describe other tables).
fn described(c: &Connection, seqs: &[i64]) -> Diff {
    let mut d = Diff::new();
    for seq in seqs {
        let (et, eid, changes): (String, String, String) = c
            .query_row("SELECT entity_type, entity_id, changes FROM activity_event WHERE seq = ?1", [seq], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        let table = if et == "user_access" { "user".to_string() } else { et.clone() };
        if !CONTENT_TABLES.contains(&table.as_str()) {
            continue;
        }
        let changes: Vec<Value> = serde_json::from_str(&changes).unwrap();
        for ch in changes {
            d.insert((
                table.clone(),
                eid.clone(),
                ch["field"].as_str().unwrap().into(),
                ch["old"].to_string(),
                ch["new"].to_string(),
            ));
        }
    }
    d
}

struct Checker<'a> {
    svc: &'a Service,
    conn: Connection,
    actor: Actor,
}

impl Checker<'_> {
    fn run<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        name: &str,
        f: impl FnOnce(&mut crewline_core::service::W<'_>) -> crewline_core::Result<T>,
    ) -> T {
        let before = snapshot(&self.conn);
        let out = self.svc.command_outcome(&self.actor, None, f).unwrap_or_else(|e| panic!("{name}: {e}"));
        let after = snapshot(&self.conn);
        let d = diff(&before, &after);
        if !d.is_empty() {
            assert!(!out.events.is_empty(), "{name}: a write produced no event");
        }
        assert_eq!(described(&self.conn, &out.events), d, "{name}: events do not describe the change exactly");
        // Access fields only ever travel as user_access events.
        for seq in &out.events {
            let (et, action, changes): (String, String, String) = self
                .conn
                .query_row("SELECT entity_type, action, changes FROM activity_event WHERE seq = ?1", [seq], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .unwrap();
            if et == "user" && action == "updated" {
                for f in fields::ACCESS_FIELDS {
                    assert!(!changes.contains(&format!("\"field\":\"{f}\"")), "{name}: user updated names {f}");
                }
            }
        }
        out.value
    }
}

fn session() -> (String, NewSession) {
    let t = crypto::new_token();
    let s = NewSession {
        token_hash: crypto::sha256_hex(&t),
        device: "Firefox on Linux".into(),
        ip: Some("127.0.0.1".into()),
        stage: "full",
        expires_at: "2099-01-01T00:00:00.000Z".into(),
    };
    (t, s)
}

#[test]
fn every_server_command_is_logged_exactly_and_without_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let app = serve::open_app(dir.path(), crewline_core::features::server::config::ServerConfig::loopback(PORT), false)
        .unwrap();
    let svc = app.service().unwrap();
    let conn = Connection::open(dir.path().join("crewline.db")).unwrap();
    let system = Actor { user_id: None, via: Via::Web, agent: None };
    let ck = Checker { svc: &svc, conn, actor: system };
    let mut secrets: Vec<String> = Vec::new();

    let pw = crypto::hash_password(PASSWORD).unwrap();
    secrets.push(pw.clone());
    let (t1, s1) = session();
    secrets.extend([t1.clone(), s1.token_hash.clone()]);
    let owner = ck.run("create owner", |w| {
        service::create_owner(
            w,
            &OwnerInput {
                name: "Asha Rao".into(),
                email: "asha@example.com".into(),
                password_hash: pw.clone(),
                timezone: Some("Europe/London".into()),
                session: Some(s1),
            },
        )
        .map(|o| o.user_id)
    });
    let ck = Checker { actor: Actor { user_id: Some(owner.clone()), via: Via::Web, agent: None }, ..ck };
    ck.run("workspace", |w| service::update_workspace(w, "Northwind", "Europe/London", "1,2,3,4"));
    let project = ck.run("project", |w| {
        crewline_core::service::project::create(
            w,
            &serde_json::from_value(serde_json::json!({ "name": "Web", "key": "WEB" })).unwrap(),
        )
    });

    let inv_token = crypto::new_token();
    secrets.extend([inv_token.clone(), crypto::sha256_hex(&inv_token)]);
    let grants = vec![crewline_core::features::server::store::ProjectGrant {
        project_id: project.clone(),
        role: "editor".into(),
    }];
    let inv = NewInvite {
        token_hash: crypto::sha256_hex(&inv_token),
        role: WsRole::Member,
        projects: grants,
        claims_user_id: None,
        email: Some("ben@example.com".into()),
        name: None,
        expires_at: "2099-01-01T00:00:00.000Z".into(),
    };
    ck.run("invite", |w| service::create_invite(w, &inv));
    let pw2 = crypto::hash_password("another long password").unwrap();
    secrets.push(pw2.clone());
    let (t2, s2) = session();
    secrets.extend([t2, s2.token_hash.clone()]);
    let h = crypto::sha256_hex(&inv_token);
    let (ben, _) = ck.run("accept invite", |w| {
        service::accept_invite(
            w,
            &h,
            &service::Acceptance {
                name: "Ben".into(),
                email: "ben@example.com".into(),
                password_hash: pw2.clone(),
                session: s2,
            },
        )
    });
    ck.run("role", |w| service::set_role(w, &ben, WsRole::Guest));
    ck.run("membership to viewer", |w| service::set_membership(w, &project, &ben, Some(ProjectRole::Viewer)));
    ck.run("membership removed", |w| service::set_membership(w, &project, &ben, None));
    ck.run("membership back", |w| service::set_membership(w, &project, &ben, Some(ProjectRole::Commenter)));
    ck.run("disable", |w| service::set_disabled(w, &ben, true));
    ck.run("enable", |w| service::set_disabled(w, &ben, false));
    let reset = crypto::new_token();
    secrets.extend([reset.clone(), crypto::sha256_hex(&reset)]);
    let rh = crypto::sha256_hex(&reset);
    ck.run("reset link", |w| service::create_reset_link(w, &ben, &rh, true, "2099-01-01T00:00:00.000Z", None));
    let pw3 = crypto::hash_password("third long password").unwrap();
    secrets.push(pw3.clone());
    ck.run("use reset", |w| service::use_reset_link(w, &rh, &pw3));
    let sealed = "v1:c2VhbGVkIHNlY3JldCBmb3IgdGVzdHM=";
    secrets.push(sealed.into());
    ck.run("start 2fa", |w| service::start_two_factor(w, &owner, sealed));
    let codes: Vec<String> = crypto::new_recovery_codes().iter().map(|c| crypto::recovery_hash(c)).collect();
    secrets.extend(codes.clone());
    ck.run("enable 2fa", |w| service::enable_two_factor(w, &owner, 1, &codes));
    ck.run("clear 2fa", |w| service::clear_two_factor(w, &owner));
    ck.run("sign out everyone", service::sign_out_everyone);

    // Every entity type used is one of the credential types or content.
    let types: Vec<String> = {
        let mut st = ck.conn.prepare("SELECT DISTINCT entity_type FROM activity_event").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    for t in ["credential", "session", "invite", "reset_link", "two_factor", "user_access", "membership"] {
        assert!(types.contains(&t.to_string()), "{t} in {types:?}");
    }
    // No secret, hash or token anywhere in the log.
    let log: Vec<String> = {
        let mut st = ck.conn.prepare("SELECT changes FROM activity_event").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    let all = log.join("\n");
    for s in &secrets {
        assert!(!all.contains(s.as_str()), "a secret reached the log");
    }
    assert!(!all.contains("$argon2"));
    // And no op receipt holds one either (commands return ids only).
    let receipts: i64 = ck.conn.query_row("SELECT count(*) FROM op_receipt", [], |r| r.get(0)).unwrap();
    assert_eq!(receipts, 0);
}

#[test]
fn the_server_tables_are_not_content() {
    let nc = crewline_core::features::not_content_tables();
    for t in ["credential", "session", "invite", "reset_link", "server_setting"] {
        assert!(nc.contains(&t), "{t}");
    }
}
