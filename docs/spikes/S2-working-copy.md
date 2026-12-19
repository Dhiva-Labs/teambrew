# Spike S2: the working copy

**Question (plan, S2 spike; docs/dev/SYNC.md, 12.4):** how much does the
working copy cost on a workspace of a few thousand tasks? Two moments
matter: the SQLite backup-API copy when the first offline command appears,
and the rebuild after a pull while commands are still pending. Online edits
never make one. Fallback if either is too slow: pause pulls while commands
are pending, and rebuild once after the push succeeds.

**Result: both are well under a second, so the planned design stays and the
fallback is not used.** At 10,000 tasks (30,000 events, a 35 MB copy) the
first offline command takes about 0.2 s and a rebuild with 100 pending
commands about 0.25 s. Each later offline command takes about 5 ms, most of
it the outbox's `synchronous = FULL` commit.

Run on 2026-12-18 on the ThinkPad (Intel Core Ultra 7 258V, 8 cores, Linux
7.0), release build, Rust 1.97.1, bundled SQLite.

## How it was measured

`crates/core/tests/sync-s2_spike.rs`, ignored by default:

```
TMPDIR=<a folder on the ext4 disk> \
  cargo test --release -p crewline-core --test sync-s2_spike -- --ignored --nocapture --test-threads=1
```

- The authority is seeded with N tasks in 10 projects. Each task has a
  200-character description, planned dates, and a create plus two edits, so
  the log holds 3 events per task.
- A device takes its confirmed copy. On this branch the copy comes from the
  test stand-in for S1's snapshot: a backup of the authority's file shaped
  as a replica.
- The device goes offline. Its first command builds the working copy with
  `rusqlite::backup` (`step(-1)`), runs the command, commits the outbox
  row (FULL), then commits the working copy. It then makes K more commands,
  one of them a create.
- The server changes a task and the device pulls (the stand-in rebuilds the
  confirmed copy). `TeamCopy::after_pull(true)` then rebuilds the working
  copy: a fresh backup, every outbox command replayed in order, and the
  swap.

The first run used `/tmp`, which is tmpfs on that machine. fsync is free
there, so those numbers are too kind. The runs below use the ext4 disk.

## Numbers (ext4, three runs)

| Tasks | Events | Copy size | Pending | First offline command | Later command (median) | Rebuild after a pull |
|---|---|---|---|---|---|---|
| 3,000 | 9,015 | 10.1 MB | 21 | 95, 101 ms | 5.0, 5.1 ms | 118, 119 ms |
| 10,000 | 30,015 | 35.3 MB | 101 | 172, 175, 200 ms | 5.0 to 5.3 ms | 218, 248, 254 ms |

- One 3,000-task run took 2.6 s for the first command and 3.8 s for the
  rebuild. Its seeding and the stand-in pull were slow in the same way, so
  the whole run was slowed by disk contention: other agents share that
  laptop for builds. It is left out of the table above, and it shows what a
  busy or slow disk can cost.
- On tmpfs the same runs took 6 and 16 ms for the first command, and 8 and
  24 ms for the rebuild. So the cost is mostly the disk writing the copy.

## Decision

- **Keep the plan's design.** The working copy is made by the backup API at
  the first pending command. It is rebuilt after every pull that changed
  anything while commands are pending, and discarded when the outbox
  empties. Pulls are not paused.
- **A rebuild runs at most once per pull.** The engine runs it only after a
  pull that ended with `more: false` and changed something. Pokes come at
  most every 250 ms and at most one pull is in flight (6.9), so a busy team
  cannot make it rebuild back to back.
- **When to revisit.** The cost grows with the file, about 7 ms per MB
  here. The fallback (pause pulls while commands are pending, rebuild once
  after the push) becomes worth it near 100,000 tasks, or on a slow disk
  where a rebuild passes about 2 s. Windows on a spinning disk is the case
  to measure in M5. The fallback is not built; the hook for it is
  `TeamCopy::after_pull`, which the engine calls after each pull.
