//! The conflict checks of docs/dev/SYNC.md, 12.7, that the "Done looks
//! like" tests don't reach: rule 5 (a delete of a task that changed since),
//! rule 8 (the `overwritten` notice), reverts from a copy, and a resolution
//! clicked twice.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::sync::{Arc, Barrier, Mutex};

use crewline_core::clock;
use crewline_core::features::sync_s2::client::Submitted;
use crewline_core::features::sync_s2::client::review::changes_to_review;
use crewline_core::features::sync_s2::hooks::{DeviceIdentity, Hooks, Team};
use crewline_core::features::sync_s2::protocol::{
    Command, HoldKind, PushCommand, PushRequest, Resolution, ResolveRequest, Status,
};
use crewline_core::features::sync_s2::service::fallback::FallbackTeam;
use crewline_core::features::team::RevertOutcome;
use crewline_core::service::W;
use serde_json::{Value, json};

/// The team slice as S2 calls it: comments as the fallback writes them,
/// reverts that report the conflicts a test plants, and notices recorded.
#[derive(Default)]
struct RecordingTeam {
    conflicts: Mutex<Vec<Value>>,
    notices: Mutex<Vec<(String, String, String, i64)>>,
}

impl Team for RecordingTeam {
    fn add_comment(&self, w: &mut W<'_>, id: &str, task_id: &str, body: &str) -> crewline_core::Result<()> {
        FallbackTeam.add_comment(w, id, task_id, body)
    }

    fn revert(&self, _w: &mut W<'_>, _event_id: &str, _batch: bool) -> crewline_core::Result<RevertOutcome> {
        let conflicts = self.conflicts.lock().unwrap().clone();
        Ok(RevertOutcome { reverted: conflicts.is_empty(), conflicts, ..Default::default() })
    }

    fn notify(
        &self,
        _w: &mut W<'_>,
        user_id: &str,
        kind: &str,
        task_id: &str,
        event_seq: i64,
    ) -> crewline_core::Result<()> {
        self.notices.lock().unwrap().push((user_id.into(), kind.into(), task_id.into(), event_seq));
        Ok(())
    }
}

fn with_team() -> (support::Auth, Arc<RecordingTeam>) {
    let team = Arc::new(RecordingTeam::default());
    let hooks = Hooks { team: team.clone(), ..Hooks::default() };
    (support::authority_with(hooks), team)
}

/// The id of the newest event on a task.
fn last_event(auth: &support::Auth, task: &str) -> (String, i64) {
    let t = task.to_string();
    auth.svc
        .store()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT id, seq FROM activity_event WHERE entity_id = ?1 ORDER BY seq DESC LIMIT 1",
                [&t],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap()
}

#[test]
fn a_delete_of_a_task_someone_changed_since_is_held() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("delete_task", json!({"id": t}));
    // Asha changes only text, so no guarded field differs (rule 4 passes).
    auth.edit(&auth.owner, &t, json!({"title": "Final copy"}));
    dev.offline(false);
    let r = dev.sync();
    assert_eq!((r.applied, r.held), (0, 1));
    let hold = changes_to_review(&dev.copy).unwrap().needs_decision.remove(0);
    assert_eq!(hold.kind, HoldKind::Field);
    assert_eq!(hold.reason, "WEB-1 changed since you deleted it.");
    assert_eq!(hold.items[0].field, "deleted_at");
    assert!(auth.row(&t)["deleted_at"].is_null());
    assert_eq!(auth.row(&t)["title"], "Final copy");
}

#[test]
fn my_own_offline_edit_does_not_hold_my_delete() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("update_task", json!({"id": t, "patch": {"title": "Renamed first"}}));
    dev.submit("delete_task", json!({"id": t}));
    dev.offline(false);
    let r = dev.sync();
    assert_eq!((r.applied, r.held, r.rejected), (2, 0, 0));
    assert!(!auth.row(&t)["deleted_at"].is_null());
}

#[test]
fn an_overwritten_text_edit_tells_its_author() {
    let (auth, team) = with_team();
    let ravi = auth.add_person("Ravi");
    let mia = auth.add_person("Mia");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("update_task", json!({"id": t, "patch": {"title": "Ravi's title"}}));
    auth.edit(&mia, &t, json!({"title": "Mia's title"}));
    let (_, mia_seq) = last_event(&auth, &t);
    dev.offline(false);
    // Last write wins on text, by arrival; Mia hears about it.
    assert_eq!(dev.sync().applied, 1);
    assert_eq!(auth.row(&t)["title"], "Ravi's title");
    let notices = team.notices.lock().unwrap().clone();
    assert_eq!(notices, vec![(mia.clone(), "overwritten".to_string(), t.clone(), mia_seq)]);
    // A guarded-field change by someone else is not an overwrite of text,
    // and an edit nobody else touched tells nobody.
    auth.edit(&mia, &t, json!({"status": "in_progress"}));
    dev.submit("update_task", json!({"id": t, "patch": {"description": "Ravi's notes"}}));
    assert_eq!(team.notices.lock().unwrap().len(), 1);
}

#[test]
fn revert_from_copy_is_held_on_conflict() {
    let (auth, _team) = with_team();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({"planned_start": "2027-06-01", "planned_end": "2027-06-02"}));
    auth.edit(&ravi, &t, json!({"planned_start": "2027-06-08", "planned_end": "2027-06-09"}));
    let (event, _) = last_event(&auth, &t);
    let dev = support::device(&auth, &ravi, "A");
    // Asha moves it again; Ravi's History says "Revert" on his move.
    auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-15", "planned_end": "2027-06-16"}));
    let s = dev.submit("revert_event", json!({"event_id": event, "batch": false}));
    let Submitted::Held { hold, .. } = s else { panic!("{s:?}") };
    assert_eq!(hold.kind, HoldKind::Field);
    let start = hold.items.iter().find(|i| i.field == "planned_start").unwrap();
    assert_eq!((start.base.clone(), start.theirs.clone()), (json!("2027-06-08"), json!("2027-06-15")));
    assert!(hold.reason.starts_with("Can't revert: Asha Rao changed WEB-1's"), "{}", hold.reason);
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-15");
}

#[test]
fn revert_queued_offline_is_held_when_it_arrives() {
    let (auth, team) = with_team();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({"planned_start": "2027-06-01", "planned_end": "2027-06-02"}));
    auth.edit(&ravi, &t, json!({"planned_start": "2027-06-08", "planned_end": "2027-06-09"}));
    let (event, _) = last_event(&auth, &t);
    // The working copy runs reverts through the team slice too.
    let hooks = Hooks { team: team.clone(), ..Hooks::default() };
    let dev = support::device_with(&auth, &ravi, "A", tempfile::tempdir().unwrap(), None, hooks);
    dev.offline(true);
    let s = dev.submit("revert_event", json!({"event_id": event, "batch": false}));
    assert!(matches!(s, Submitted::Queued { .. }), "{s:?}");
    auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-15", "planned_end": "2027-06-16"}));
    dev.offline(false);
    let r = dev.sync();
    assert_eq!((r.applied, r.held), (0, 1));
    let hold = changes_to_review(&dev.copy).unwrap().needs_decision.remove(0);
    assert_eq!((hold.kind, hold.cmd.as_str()), (HoldKind::Field, "revert_event"));
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-15");
}

#[test]
fn a_revert_the_team_slice_finds_conflicts_in_is_held() {
    let (auth, team) = with_team();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    auth.edit(&ravi, &t, json!({"title": "Ravi's"}));
    let (event, _) = last_event(&auth, &t);
    let dev = support::device(&auth, &ravi, "A");
    // The bases match, but team::revert reports a conflict it checks itself.
    team.conflicts.lock().unwrap().push(json!({
        "entity_type": "task", "entity_id": t, "field": "title", "expected": "Ravi's", "current": "Another"
    }));
    let before = auth.count("SELECT count(*) FROM activity_event");
    let s = dev.submit("revert_event", json!({"event_id": event, "batch": false}));
    let Submitted::Held { hold, .. } = s else { panic!("{s:?}") };
    assert_eq!(hold.kind, HoldKind::Field);
    assert_eq!(hold.items.len(), 1);
    assert_eq!(hold.items[0].entity, format!("task:{t}"));
    assert_eq!((hold.items[0].base.clone(), hold.items[0].theirs.clone()), (json!("Ravi's"), json!("Another")));
    assert_eq!(auth.count("SELECT count(*) FROM activity_event"), before, "nothing was written");
    assert_eq!(hold.reason, "Can't revert: Someone changed WEB-1's title since.");
    // Tried again while that hold is open, it joins it (rule 2).
    let s = dev.submit("revert_event", json!({"event_id": event, "batch": false}));
    let Submitted::Held { hold: again, .. } = s else { panic!("{s:?}") };
    assert_eq!(again.group_id, hold.group_id);
    // Discarded, and with no conflicts left, it applies.
    dev.copy.resolve(&hold.id, &ResolveRequest { resolution: Resolution::Discard, confirm: None }).unwrap();
    team.conflicts.lock().unwrap().clear();
    let s = dev.submit("revert_event", json!({"event_id": event, "batch": false}));
    assert!(matches!(s, Submitted::Applied { .. }), "{s:?}");
}

#[test]
fn double_resolve_applies_once() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Launch", json!({"planned_start": "2027-06-01", "planned_end": "2027-06-02"}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_task", json!({"id": t, "planned_start": "2027-06-10", "planned_end": "2027-06-11"}));
    auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-20", "planned_end": "2027-06-21"}));
    dev.offline(false);
    assert_eq!(dev.sync().held, 1);
    let hold = auth.authority.holds(&ravi, true).unwrap().remove(0);
    let req = ResolveRequest { resolution: Resolution::ApplyMine, confirm: None };
    let first = dev.copy.resolve(&hold.id, &req).unwrap();
    assert!(!first.events.is_empty());
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-10");
    // The second click answers the stored resolution and runs nothing.
    let second = dev.copy.resolve(&hold.id, &req).unwrap();
    assert!(second.events.is_empty());
    assert_eq!(second.hold.resolution.as_deref(), Some("apply_mine"));
    let applied =
        auth.count(&format!("SELECT count(*) FROM activity_event WHERE client_op_id = 'hold-{}-apply'", hold.id));
    assert_eq!(applied as usize, first.events.len());
    // Even resolved another way, it stays as first settled.
    let third =
        dev.copy.resolve(&hold.id, &ResolveRequest { resolution: Resolution::KeepTheirs, confirm: None }).unwrap();
    assert_eq!(third.hold.resolution.as_deref(), Some("apply_mine"));
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-10");
}

#[test]
fn a_pushed_client_at_must_be_a_short_time() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let device =
        DeviceIdentity { device_id: clock::new_id(), user_id: ravi, name: "A".into(), level: "read_edit".into() };
    let push = |seq: i64, title: &str, at: Option<String>| {
        let mut cmd = Command::new("update_task", json!({"id": t, "patch": {"title": title}}));
        cmd.client_at = at;
        let pc = PushCommand { device_seq: seq, client_op_id: clock::new_id(), abandon: false, command: Some(cmd) };
        let req = PushRequest { client_id: "lineage-1".into(), commands: vec![pc] };
        auth.authority.push(&device, &req).unwrap().results.remove(0)
    };
    // Every event carries client_at, and every copy refuses a feed line over
    // 1 MiB: a long one would break the team's snapshot for good.
    for (seq, at) in [(1, "x".repeat(700_000)), (2, "yesterday".to_string()), (3, format!("{}   ", clock::now()))] {
        let r = push(seq, "Never", Some(at));
        assert_eq!(r.status, Status::Rejected, "{r:?}");
        assert_eq!(r.reason.as_deref(), Some("This change's time could not be read"));
    }
    assert_eq!(auth.row(&t)["title"], "Draft");
    assert_eq!(push(4, "Timed", Some(clock::now())).status, Status::Applied);
    assert_eq!(push(5, "Untimed", None).status, Status::Applied);
    assert_eq!(auth.row(&t)["title"], "Untimed");
    assert_eq!(auth.count("SELECT coalesce(max(length(client_at)), 0) FROM activity_event"), 24);
    // The rejections were recorded, so the queue behind them moved on.
    assert_eq!(auth.count("SELECT last_device_seq FROM sync_client"), 5);
}

#[test]
fn resolutions_at_the_same_time_settle_once() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let dev = support::device(&auth, &ravi, "A");
    for run in 0..40 {
        let t =
            auth.task(&web, &format!("T{run}"), json!({"planned_start": "2027-06-01", "planned_end": "2027-06-02"}));
        dev.sync();
        dev.offline(true);
        dev.submit("move_task", json!({"id": t, "planned_start": "2027-06-10", "planned_end": "2027-06-11"}));
        auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-20", "planned_end": "2027-06-21"}));
        dev.offline(false);
        assert_eq!(dev.sync().held, 1);
        let hold = auth.authority.holds(&ravi, true).unwrap().remove(0);
        // A browser and the device, at once.
        let barrier = Barrier::new(2);
        let resolve = |how: Resolution| {
            barrier.wait();
            auth.authority.resolve(&ravi, &hold.id, &ResolveRequest { resolution: how, confirm: None }).unwrap()
        };
        let (apply, discard) = std::thread::scope(|s| {
            let a = s.spawn(|| resolve(Resolution::ApplyMine));
            let d = s.spawn(|| resolve(Resolution::Discard));
            (a.join().unwrap(), d.join().unwrap())
        });
        let stored = auth.authority.holds(&ravi, false).unwrap().into_iter().find(|h| h.id == hold.id).unwrap();
        let moved = auth.row(&t)["planned_start"] == "2027-06-10";
        assert_eq!(moved, stored.resolution.as_deref() == Some("apply_mine"), "run {run}: {:?}", stored.resolution);
        assert_eq!(apply.hold.resolution, stored.resolution, "run {run}");
        assert_eq!(discard.hold.resolution, stored.resolution, "run {run}");
        assert_eq!(apply.events.is_empty(), !moved, "run {run}");
    }
}

/// The team slice refusing every notice, as team::notify could for a person
/// who left the workspace.
struct RefusingTeam;

impl Team for RefusingTeam {
    fn add_comment(&self, w: &mut W<'_>, id: &str, task_id: &str, body: &str) -> crewline_core::Result<()> {
        FallbackTeam.add_comment(w, id, task_id, body)
    }

    fn revert(&self, w: &mut W<'_>, event_id: &str, batch: bool) -> crewline_core::Result<RevertOutcome> {
        FallbackTeam.revert(w, event_id, batch)
    }

    fn notify(&self, _w: &mut W<'_>, _user: &str, _kind: &str, _task: &str, _seq: i64) -> crewline_core::Result<()> {
        Err(crewline_core::Error::Refused("that person is not in this workspace".into()))
    }
}

#[test]
fn a_notice_that_cannot_be_written_does_not_stop_the_edit() {
    let auth = support::authority_with(Hooks { team: Arc::new(RefusingTeam), ..Hooks::default() });
    let ravi = auth.add_person("Ravi");
    let mia = auth.add_person("Mia");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let u = auth.task(&web, "Next", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("update_task", json!({"id": t, "patch": {"title": "Ravi's title"}}));
    dev.submit("update_task", json!({"id": u, "patch": {"title": "Next, renamed"}}));
    auth.edit(&mia, &t, json!({"title": "Mia's title"}));
    dev.offline(false);
    let r = dev.sync();
    assert_eq!((r.applied, r.rejected), (2, 0), "{r:?}");
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(dev.copy.outbox.is_empty().unwrap());
    assert_eq!(auth.row(&t)["title"], "Ravi's title");
    assert_eq!(auth.row(&u)["title"], "Next, renamed");
}

#[test]
fn a_permanent_error_outside_the_run_rejects_only_that_command() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Launch", json!({"planned_start": "2027-06-01", "planned_end": "2027-06-02"}));
    let u = auth.task(&web, "Next", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_task", json!({"id": t, "planned_start": "2027-06-10", "planned_end": "2027-06-11"}));
    dev.submit("update_task", json!({"id": u, "patch": {"title": "Next, renamed"}}));
    auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-20", "planned_end": "2027-06-21"}));
    // The move is held, but its hold can't be written.
    auth.svc
        .store()
        .write(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER no_holds BEFORE INSERT ON sync_hold BEGIN SELECT RAISE(ABORT, 'no room for holds'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    dev.offline(false);
    let r = dev.sync();
    assert_eq!((r.rejected, r.applied), (1, 1), "{r:?}");
    assert!(r.error.is_none(), "{:?}", r.error);
    let failed = dev.copy.outbox.failed(false).unwrap();
    assert!(failed[0].reason.contains("no room for holds"), "{}", failed[0].reason);
    assert!(dev.copy.outbox.is_empty().unwrap());
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-20");
    assert_eq!(auth.row(&u)["title"], "Next, renamed");
    assert_eq!(auth.count("SELECT last_device_seq FROM sync_client"), 2);
}
