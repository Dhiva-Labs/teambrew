# Backups and restore

Plan: section 9.6. A copy on the same disk is not a backup: Teambrew writes
its backups next to the workspace, and **you** copy them somewhere else.

> **Pre-release.** The nightly server backup, the admin page's banner and
> the restore options for teams (`--epoch-above`, `--sign-out-everyone`,
> `--revoke-tokens`) belong to the server slice and are marked *(server
> slice)*. The desktop's daily backup at launch is built
> (`features::release_ops::desktop`) and runs once the integration wave
> starts it from the desktop app *(integration)*. Sharing from a desktop
> (`hosted/backups/`, the off-machine folder) comes with L1.

## What a backup is

`teambrew backup` writes one archive, `backups/teambrew-backup-<time>.tar`
(archives from before the rename, 0.3.0-pre.2, are named
`crewline-backup-<time>.tar`; they are still listed, restored and pruned):

- a consistent copy of the database (taken with `VACUUM INTO` while Teambrew
  runs), checked for integrity before it is kept
- a manifest: when, which Teambrew, the schema, the number of events
- on a server, the config and the secrets file too *(server slice)*. **The
  archive then holds secrets** (the SMTP password, the key for two-factor
  secrets, later the Google token key): keep it as carefully as the server.

Backups, the data folder and every file in it are readable only by their
owner (700 and 600).

## When backups are written

| Install | When | Kept |
|---|---|---|
| Desktop, kept on this computer *(integration)* | At launch, once a day (the first launch of each day; an app left open past midnight writes the next day's within minutes) | 14 |
| Server or LAN box *(server slice)* | Nightly, at `TEAMBREW_BACKUP_HOUR` (UTC); a missed night is caught up | 14 |
| Desktop host, sharing (L1) | At sharing start, each launch, every 24 hours, and at "Stop sharing and quit" | 14 daily + 5 |
| Any, by hand | `teambrew backup` (`--out FILE` writes elsewhere and keeps everything) | 14 in `backups/` |

The desktop's daily backup runs unattended, so it minds the disk: it starts
only when there is room for its copy and its archive (twice the workspace
file, plus 64 MB), a failed one is tried again 3 hours later rather than at
every tick, and a failed or interrupted one leaves nothing behind (what a
crash left in `backups/` is removed at the next backup).

`teambrew doctor` warns when the newest backup is more than 48 hours old or
the last daily backup failed, and checks that the backups folder is
writable and private. A server's admin page shows a red banner after 48
hours *(server slice)*.

## Copy them off the machine

Pick one; run it daily from cron or a systemd timer, after the backup hour.

**restic** (encrypted, deduplicated; any storage it supports):

```bash
export RESTIC_REPOSITORY=sftp:backup@nas.local:/srv/restic/teambrew
export RESTIC_PASSWORD_FILE=/root/.restic-teambrew
restic init                                      # once
restic backup /var/lib/teambrew/backups
restic forget --keep-daily 14 --keep-weekly 8 --keep-monthly 12 --prune
```

**rclone** (plain copies to a cloud bucket or another machine):

```bash
rclone copy /var/lib/teambrew/backups remote:teambrew-backups --max-age 48h
```

The desktop's backups are in `~/.local/share/teambrew/backups/` (the snap's
in `~/snap/teambrew/common/backups/`): include that folder in whatever backs
up your home folder. Keep the workspace itself out of Dropbox, OneDrive and
Syncthing folders: they can copy the database without its `-wal` file.
Copying the `backups/` folder with them is fine.

**Litestream** is an optional extra for a server that cannot lose a day: it
streams every change to S3-compatible storage and loses about a second on a
crash. Point it at `/var/lib/teambrew/crewline.db`. It does not replace the
archives, which also hold the config and secrets.

## Restore

Stop Teambrew first (the desktop app, or `sudo systemctl stop teambrew`).

```bash
teambrew restore backups/teambrew-backup-20261218T030000123Z.tar
teambrew restore --pre-upgrade          # undo the last upgrade (docs/UPGRADE.md)
```

On a server, run it as the service user: `sudo -u teambrew teambrew restore
… --data-dir /var/lib/teambrew`.

What restore does, in order:

1. Treats the file as hostile: integrity check with SQL in the file's schema
   switched off, the whole schema compared with what its version should be
   (unknown tables, views or triggers are refused), a version guard (a file
   from a newer Teambrew is refused), the log's append-only triggers, and the
   mode (a server's backup never opens as a desktop workspace, and the
   reverse). Snapshots of offline copies are refused.
2. Says what you lose: "This backup is from <time>. Changes after it are
   lost.", with the number of events that go. It asks you to type `yes`
   (`--yes` for scripts).
3. Keeps the current file as `snapshots/pre-restore-<time>.db` (the last
   three are kept), then swaps the files.
4. The next start migrates the restored file if it is older, with its own
   pre-upgrade snapshot.

A restore of a backup keeps passwords, two-factor and API tokens, so people
and Claude connections keep working, even on a new machine. On a server it
also raises the epoch, and the admin page offers "Sign everyone out now" and
"Revoke every API token and calendar link" *(server slice)*.

## The restore drill

Do this once after installing, and after each major upgrade:

1. Take last night's backup to a different machine (a spare VM will do).
2. Install the same Teambrew version there and restore the backup.
3. Sign in, check two-factor and send a test email (Admin, Email). On a
   desktop, open the app and check History on a recent change.
4. Run `teambrew doctor` there.

A backup you have never restored is a hope, not a backup.
