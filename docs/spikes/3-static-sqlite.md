# Spike 3: static builds of SQLite on x86_64 and arm64

**Question (plan, M0 day-one spike 3):** do static builds with the bundled
SQLite work on x86_64 and arm64, on native runners? Fallback: ship an
architecture from its native runner only.

**Result: x86_64 passes on this machine. arm64 is set up for a native
GitHub runner but has not run, because nothing has been pushed.**

## x86_64 (run here, 2026-12-17)

- Target `x86_64-unknown-linux-musl`, rusqlite 0.44.0 with `bundled`
  (SQLite 3.55.0).
- This machine has no `musl-gcc`. With none, the `cc` crate stops:
  `failed to find tool "x86_64-linux-musl-gcc"`.
- Using the system gcc 15 for the SQLite C code failed to link at first:
  glibc's headers turn `open`, `stat`, `pread`, … into `open64`, `stat64`,
  … (and add fortify wrappers), which musl does not have.
- It builds and runs with gcc and these flags for the SQLite build only:
  `-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=0 -std=gnu17 -fno-stack-protector -DSQLITE_DISABLE_LFS`
  (`SQLITE_DISABLE_LFS` is safe on 64-bit targets, where `off_t` is already
  64-bit). `scripts/build-static.sh` uses them only when no musl compiler
  is found.
- Result: `static-pie linked`, 6.3 MB stripped with the UI embedded. It
  opens a WAL database, passes every start check, and runs inside the `.deb`
  (`docs/M0.md`).

The test spike is in `spikes/static-sqlite/`.

## arm64 (not run)

- `.github/workflows/ci.yml` builds on `ubuntu-24.04-arm`, a native runner,
  with `musl-tools` installed, so the gcc fallback is not used there. The
  job also starts the binary on a WAL database and builds the arm64 `.deb`.
- This machine cannot build arm64: the `aarch64-unknown-linux-musl` Rust
  target is installed, but there is no aarch64 C compiler for the SQLite
  code, and no qemu to run the result.
- **Next step:** push the repository to a private GitHub repo and read the
  first CI run. If the arm64 job fails, the plan's fallback applies: ship
  arm64 from its native runner only.

## Note on CI

Every CI job in the workflow has been written but **none has run**. CI also
installs WebKit's system libraries (`--with-deps`), which this machine lacks.
