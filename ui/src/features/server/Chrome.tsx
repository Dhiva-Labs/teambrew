// The server's parts of the app shell: the Admin (or Account) link, and the
// banners an owner or admin needs to see. On the desktop they render
// nothing, because /api/auth/me answers only on a team server.
import { useCallback, useEffect, useState } from 'react';
import { Icon, icons } from '../../components/bits';
import { linkProps, type Route } from '../../router';
import { loadMe, server, useMe, when, type Overview } from './client';
import { compareEpoch, rememberEpoch, seenEpoch } from './epoch';

export function ServerNav({ route }: { route: Route }) {
  const me = useMe();
  if (!me) return null;
  return (
    <a {...linkProps('/admin')} className="nav-item" aria-current={route.name === 'settings' && route.section === 'access' ? 'page' : undefined}>
      <Icon d={icons.people} />
      {me.is_admin ? 'Admin' : 'My account'}
    </a>
  );
}

/** Watches the server's epoch: reloads after a restore, and blocks the
 * window if an older copy of the workspace answers. */
function EpochGuard() {
  const [older, setOlder] = useState<{ seen: number; now: number } | null>(null);
  const check = useCallback(async () => {
    try {
      const s = await server.status();
      const seen = seenEpoch(s.instance_id);
      const v = compareEpoch(seen, s.epoch);
      if (v === 'older' && seen) {
        setOlder({ seen: seen.counter, now: s.epoch.counter });
        return;
      }
      setOlder(null);
      rememberEpoch(s.instance_id, s.epoch);
      // A restore happened: what this window shows may be history the
      // server no longer has. Start again from the server's copy.
      if (v === 'newer') location.reload();
    } catch {
      // Offline or restarting: try again on the next tick.
    }
  }, []);
  useEffect(() => {
    check();
    const t = setInterval(check, 30_000);
    const onFocus = () => check();
    window.addEventListener('focus', onFocus);
    return () => {
      clearInterval(t);
      window.removeEventListener('focus', onFocus);
    };
  }, [check]);
  if (!older) return null;
  return (
    <div className="srv-block" role="alertdialog" aria-labelledby="h-older" aria-modal="true">
      <div className="panel setup">
        <h1 id="h-older">This is an older copy of the workspace</h1>
        <p>
          This browser has already seen a newer copy (epoch {older.seen}); the server now answers with epoch {older.now}.
          Someone may have started an old backup by mistake. Don't make changes here: ask your admin, who can check with{' '}
          <code>crewline doctor</code>.
        </p>
        <button type="button" className="btn" onClick={() => location.reload()}>Check again</button>
      </div>
    </div>
  );
}

export function ServerBanners() {
  const me = useMe();
  const [ov, setOv] = useState<Overview | null>(null);
  useEffect(() => {
    if (!me?.is_admin) return;
    server.get<Overview>('/api/admin/overview').then(setOv).catch(() => setOv(null));
  }, [me]);
  if (!me) return null;
  const setupOpen = me.user.role === 'owner' && !me.setup.completed_at;
  return (
    <>
      <EpochGuard />
      {setupOpen && (
        <div className="banner warn" role="status">
          <span className="grow">Setup isn't finished: step {me.setup.step} of 4.</span>
          <a className="btn small" {...linkProps('/setup-server')}>Finish setup</a>
        </div>
      )}
      {ov?.restore_notice && (
        <div className="banner error" role="alert">
          <span className="grow">
            This server was restored from a backup taken {when(ov.restore_notice.backup_time)}. Anything revoked,
            disabled or used after that is active again. Review it on the Admin page.
          </span>
          <a className="btn small" {...linkProps('/admin#people')}>Review</a>
        </div>
      )}
      {!me.is_admin && me.restored_from && (
        <div className="banner warn" role="status">
          This workspace was restored from a backup taken {when(me.restored_from)}. Changes made after that are lost.
        </div>
      )}
      {ov?.backups.banner && (
        <div className="banner error" role="alert">
          <span className="grow">
            No backup in the last 48 hours{ov.backups.last_at ? ` (the latest is from ${when(ov.backups.last_at)})` : ''}.
            {ov.backups.last_error ? ` The last try failed: ${ov.backups.last_error}` : ''}
          </span>
          <a className="btn small" {...linkProps('/admin#backups')}>Backups</a>
        </div>
      )}
      {ov?.insecure_http && (
        <div className="banner warn" role="status">
          This server runs on plain http: passwords and cookies cross the network unencrypted.
        </div>
      )}
      {me.two_factor_prompt && !setupOpen && (
        <div className="banner warn" role="status">
          <span className="grow">Protect this admin account: set up two-factor sign-in with an authenticator app.</span>
          <a className="btn small" {...linkProps('/admin#account')}>Set it up</a>
        </div>
      )}
    </>
  );
}

/** Refetches who is signed in (after changing one's own account). */
export function refreshMe() {
  return loadMe(true);
}
