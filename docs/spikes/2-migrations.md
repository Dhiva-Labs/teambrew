# Spike 2: the migration library with our SQLite crate

**Question (plan, M0 day-one spike 2):** does the migration library work with
our SQLite crate? Fallback: write a small runner.

**Result: the library works only one rusqlite version behind, so M0 uses the
fallback, a small runner of our own** (`crates/core/src/db/migrate.rs`).

## What was tried (2026-12-17)

Library: `rusqlite_migration` 2.9.0, the latest. Our crate: `rusqlite` with
`bundled`, latest 0.44.0. The spike crate is `spikes/migration-lib/`.

1. **rusqlite 0.44.0 + rusqlite_migration 2.9.0: does not build.**
   rusqlite_migration 2.9.0 requires `rusqlite ^0.43`, which links
   `libsqlite3-sys 0.40`; rusqlite 0.44 links `libsqlite3-sys 0.41`. Cargo
   allows only one package linking `sqlite3`, so resolution fails:
   `package libsqlite3-sys links to the native library sqlite3, but it
   conflicts with a previous package`.
2. **rusqlite 0.43.0 + rusqlite_migration 2.9.0: works** (bundled SQLite
   3.54.1). Every check the plan needs passed:
   - Pending work is visible before it runs (`current_version`), so the
     snapshot (`VACUUM INTO`) can be written first.
   - A database newer than the program gives a typed error,
     `MigrationDefinition(DatabaseTooFarAhead)`, and leaves `user_version`
     alone.
   - It runs on our own connection (WAL, our pragmas), so it runs under our
     lock.
   - An `ADD COLUMN` migration kept the append-only trigger, the `seq` value
     and the UPDATE block.

## Decision

Adopting it would tie every rusqlite (and so every bundled SQLite) upgrade to
the library's release cadence; today that already means staying one release
behind. What it adds over a runner is small: `user_version` bookkeeping, one
transaction per step, and the too-far-ahead check. The snapshot, the lock,
the downgrade offer and the schema check are ours either way.

So M0 takes the plan's fallback: a runner of about 60 lines that applies each
pending step in its own `BEGIN IMMEDIATE` transaction and sets
`user_version` inside it. It is tested for: steps applied in order, a failed
step rolling back whole, a newer database refused with a typed error, and the
expected schema for any version (built by replaying the steps into an
in-memory database, which also drives the start-up schema check).

Revisit if the library starts tracking rusqlite releases promptly; the
switch would touch one file.
