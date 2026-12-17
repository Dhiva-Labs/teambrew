# M0 day-one spikes

| Spike | Result | Fallback used |
|---|---|---|
| [1. The secret header on every request, live updates and new windows](1-desktop-header.md) | Passes: 20 of 20 requests carried it, including EventSource and a `window.open` window | No |
| [2. The migration library with our SQLite crate](2-migrations.md) | rusqlite_migration works only one rusqlite release behind (0.43; it cannot build with 0.44) | Yes: a small runner of our own |
| [3. Static SQLite on x86_64 and arm64](3-static-sqlite.md) | x86_64 passes here (gcc fallback flags, no musl-gcc); arm64 is in CI on a native runner but has not run | Not yet decided for arm64 |

## Later spikes

| Spike | Result | Fallback used |
|---|---|---|
| [S2. The working copy: backup-API copy and rebuild cost](S2-working-copy.md) | At 10,000 tasks (35 MB): first offline command about 0.2 s, rebuild with 100 pending about 0.25 s, each later command about 5 ms | No: pulls stay on while commands are pending |
