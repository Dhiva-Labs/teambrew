// LAN sharing panel and desktop-host chooser actions (plan, 2.7 and L1).
import { useEffect, useState } from 'react';
import { api } from '../../api';
import { PageBack } from '../../components/bits';
import { linkProps } from '../../router';
import { useFetch, useStore } from '../../store';
import './styles.css';

export type ApprovedNetwork = {
  gateway_ip: string;
  gateway_mac: string;
  label?: string | null;
  approved_at?: string | null;
};

export type HostBackupStatus = {
  off_machine_folder?: string | null;
  last_local_at?: string | null;
  last_off_machine_at?: string | null;
  last_error?: string | null;
  local_count?: number;
  off_machine_count?: number;
};

export type LanStatus = {
  hosted: boolean;
  lan_box: boolean;
  desktop: boolean;
  instance_id?: string;
  hosted_dir?: string | null;
  sharing?: string;
  paused_by?: string | null;
  status?: { kind?: string; [k: string]: unknown } | string | null;
  port?: number;
  addresses?: string[];
  local_name?: string | null;
  address_url?: string | null;
  address_qr_svg?: string | null;
  ca_fingerprint?: string | null;
  ca_sha256?: string | null;
  has_team_ca?: boolean;
  approved_networks?: ApprovedNetwork[];
  current_network?: ApprovedNetwork | null;
  share_options?: { allow_cgnat: boolean; extra_interfaces: string[] };
  advertise_name?: boolean;
  left_out?: { iface: string; ip: string; reason: string }[];
  retired?: { reason: string; moved_to?: string | null } | null;
  told_apps?: number;
  teammates_count?: number;
  active_sessions?: number;
  backups?: HostBackupStatus | null;
  warnings?: string[];
  firewall_hint?: string;
  checklist?: string[];
};

type LanInviteReply = {
  link: string;
  qr_svg: string;
  ca_fingerprint: string;
};

type SealedMoveReply = {
  file_name?: string;
  path?: string;
  events?: number;
  google_disconnected?: number;
  google_waiting?: number;
};

function svgDataUrl(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

async function downloadWithAuth(url: string, filename: string) {
  const res = await fetch(url, { credentials: 'same-origin' });
  if (!res.ok) throw new Error(`Download failed (${res.status}).`);
  const blob = await res.blob();
  const objUrl = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = objUrl;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(objUrl), 5000);
}

function statusLabel(st: LanStatus): { label: string; active: boolean } {
  if (st.retired) return { label: 'Retired (answering notice only)', active: false };
  const s = st.status;
  if (s && typeof s === 'object') {
    if ('Sharing' in s) return { label: 'Sharing on your network', active: true };
    if ('Paused' in s) return { label: 'Paused', active: false };
    if ('UnapprovedNetwork' in s) return { label: 'Paused on an unapproved network', active: false };
    if ('NoPrivateNetwork' in s) return { label: 'Paused (no private network)', active: false };
    if ('Retired' in s) return { label: 'Retired', active: false };
  }
  if (st.sharing === 'on') return { label: 'Sharing on your network', active: true };
  if (st.sharing === 'paused') return { label: 'Paused', active: false };
  return { label: 'Not sharing', active: false };
}

/** Form inside "Where this workspace lives" to convert a local desktop workspace
 * into a desktop host (`POST /api/lan/share`). */
export function ShareOnNetworkForm({ onDone, onCancel }: { onDone: () => void; onCancel: () => void }) {
  const { refresh } = useStore();
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [networkLabel, setNetworkLabel] = useState('');
  const [backupFolder, setBackupFolder] = useState('');
  const [backupPassphrase, setBackupPassphrase] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const suggestPassphrase = async () => {
    try {
      const r = await api.get<{ passphrase: string }>('/api/lan/backup/passphrase');
      setBackupPassphrase(r.passphrase);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.post('/api/lan/share', {
        email: email.trim(),
        password,
        network_label: networkLabel.trim() || undefined,
        backup_folder: backupFolder.trim() || undefined,
        backup_passphrase: backupPassphrase.trim() || undefined,
      });
      refresh();
      onDone();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };

  return (
    <form className="panel form" onSubmit={submit} aria-labelledby="h-share-start">
      <h2 id="h-share-start">Share on my network</h2>
      <p className="muted">
        This computer becomes the team host while Crewline is open. Your current local file is kept as a backup archive,
        your stdio tokens stay working on this computer, and teammates sign in over your local network using this team's
        built-in certificate.
      </p>
      <label className="field">
        <span>Your email (team owner)</span>
        <input type="email" required value={email} onChange={(e) => setEmail(e.target.value)} placeholder="you@example.com" />
      </label>
      <label className="field">
        <span>Your password (at least 12 characters)</span>
        <input type="password" required minLength={12} value={password} onChange={(e) => setPassword(e.target.value)} />
      </label>
      <label className="field">
        <span>Name for this network (optional)</span>
        <input value={networkLabel} onChange={(e) => setNetworkLabel(e.target.value)} placeholder="Studio Wi-Fi" />
      </label>
      <details>
        <summary>Off-machine backup folder (optional — USB drive or NAS)</summary>
        <div className="form" style={{ marginTop: 10 }}>
          <label className="field">
            <span>Backup folder path</span>
            <input value={backupFolder} onChange={(e) => setBackupFolder(e.target.value)} placeholder="/mnt/backup/crewline" />
          </label>
          <label className="field">
            <span>Backup passphrase (encrypts secrets in off-machine backups)</span>
            <div className="lan-copy-row">
              <input value={backupPassphrase} onChange={(e) => setBackupPassphrase(e.target.value)} placeholder="Leave blank if no off-machine folder" />
              <button type="button" className="btn small" onClick={suggestPassphrase}>Suggest</button>
            </div>
          </label>
        </div>
      </details>
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="row end">
        <button type="button" className="btn" onClick={onCancel}>Cancel</button>
        <button type="submit" className="btn primary" disabled={busy}>
          {busy ? 'Starting sharing…' : 'Start sharing on my network'}
        </button>
      </div>
    </form>
  );
}

/** Network chooser actions shown in "Where this workspace lives" when this
 * desktop is actively hosting a team (`lanStatus.hosted === true`). */
export function HostedChooserRoutes({ status, onChanged }: { status: LanStatus; onChanged: () => void }) {
  const { refresh } = useStore();
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [moveAddr, setMoveAddr] = useState('');
  const [moved, setMoved] = useState<SealedMoveReply | null>(null);
  const [localImpact, setLocalImpact] = useState<string[] | null>(null);
  const [confirmLocal, setConfirmLocal] = useState(false);
  const [note, setNote] = useState<string | null>(null);

  const info = statusLabel(status);
  const run = async (key: string, fn: () => Promise<void>) => {
    setBusy(key);
    setError(null);
    setNote(null);
    try {
      await fn();
      refresh();
      onChanged();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };

  const askLocalOnly = async () => {
    setError(null);
    try {
      const r = await api.get<{ teammates: { name: string }[] }>('/api/lan/local-only-impact');
      setLocalImpact(r.teammates.map((t) => t.name));
      setConfirmLocal(true);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <>
      {error && <p className="error-text" role="alert">{error}</p>}
      {note && <p className="muted" role="status">{note}</p>}
      {moved && (
        <div className="lan-invite-out" role="status">
          <strong>Sealed archive ready</strong>
          <p className="muted small">
            This host is now retired and tells teammates where the team moved. Import the archive on your server.
          </p>
          {moved.file_name && (
            <div className="row">
              <button
                type="button"
                className="btn primary"
                onClick={() => downloadWithAuth(`/api/lan/exports/${encodeURIComponent(moved.file_name!)}`, moved.file_name!)}
              >
                Download {moved.file_name}
              </button>
            </div>
          )}
        </div>
      )}

      {status.retired ? (
        <section className="mv-route">
          <div className="mv-route-head"><h3>Stop answering</h3></div>
          <ul className="mv-consequences">
            <li>Closes the retired network listener that tells teammates this team moved or stopped sharing.</li>
          </ul>
          <div className="row">
            <button type="button" className="btn" disabled={busy !== null} onClick={() => run('stop', async () => {
              await api.post('/api/lan/stop-answering', {});
              setNote('Stopped answering on the network.');
            })}>Stop answering</button>
          </div>
        </section>
      ) : info.active ? (
        <section className="mv-route">
          <div className="mv-route-head"><h3>Pause sharing</h3></div>
          <ul className="mv-consequences">
            <li>Stops the local network listener immediately and keeps it paused across restarts.</li>
            <li>You keep working normally on this computer; teammates without an offline copy lose access until you resume.</li>
          </ul>
          <div className="row">
            <button type="button" className="btn" disabled={busy !== null} onClick={() => run('pause', async () => {
              await api.post('/api/lan/pause', {});
              setNote('Sharing paused.');
            })}>Pause sharing</button>
          </div>
        </section>
      ) : (
        <section className="mv-route">
          <div className="mv-route-head"><h3>Resume sharing</h3></div>
          <ul className="mv-consequences">
            <li>Starts the local network listener again on your approved private networks.</li>
          </ul>
          <div className="row">
            <button type="button" className="btn primary" disabled={busy !== null} onClick={() => run('resume', async () => {
              await api.post('/api/lan/resume', {});
              setNote('Sharing resumed.');
            })}>Resume sharing</button>
          </div>
        </section>
      )}

      <section className="mv-route">
        <div className="mv-route-head"><h3>Move this team to a server</h3></div>
        <ul className="mv-consequences">
          <li>Seals this host read-only, writes a sealed archive to import onto a team server, and tells teammates the new address.</li>
        </ul>
        <div className="lan-copy-row">
          <input value={moveAddr} onChange={(e) => setMoveAddr(e.target.value)} placeholder="https://plan.example.com (optional)" />
          <button type="button" className="btn primary" disabled={busy !== null} onClick={() => run('move', async () => {
            const r = await api.post<SealedMoveReply>('/api/lan/move-to-server', { moved_to: moveAddr.trim() || undefined });
            setMoved(r);
          })}>Move this team to a server</button>
        </div>
      </section>

      <section className="mv-route">
        <div className="mv-route-head"><h3>Make this local only again</h3></div>
        <ul className="mv-consequences">
          <li>Backs up the hosted workspace, converts it back to a single-person local file on this computer, and stops team sign-ins.</li>
        </ul>
        {confirmLocal ? (
          <div className="lan-invite-out">
            <p className="muted small">
              {localImpact && localImpact.length > 0
                ? `These teammates will lose access: ${localImpact.join(', ')}.`
                : 'No other teammates have sign-in accounts yet.'}
            </p>
            <div className="row">
              <button type="button" className="btn danger" disabled={busy !== null} onClick={() => run('local', async () => {
                await api.post('/api/lan/make-local', { confirm: true });
                setConfirmLocal(false);
                setNote('This workspace is local only again.');
              })}>Confirm make local only</button>
              <button type="button" className="btn" onClick={() => setConfirmLocal(false)}>Cancel</button>
            </div>
          </div>
        ) : (
          <div className="row">
            <button type="button" className="btn" disabled={busy !== null} onClick={askLocalOnly}>
              Make this local only again…
            </button>
          </div>
        )}
      </section>

      <section className="mv-route">
        <div className="mv-route-head"><h3>Take a separate local copy</h3></div>
        <ul className="mv-consequences">
          <li>Creates an independent local copy with a new workspace identity and all accounts and tokens stripped.</li>
        </ul>
        <div className="row">
          <button type="button" className="btn" disabled={busy !== null} onClick={() => run('copy', async () => {
            await api.post('/api/lan/separate-copy', {});
            setNote('Created a separate local copy.');
          })}>Take a separate local copy</button>
        </div>
      </section>
    </>
  );
}

/** Dedicated Sharing panel (`/settings/sharing`): status, invite link & QR,
 * CA fingerprint & Download team CA, approved networks, and host backups. */
export function SharingPage() {
  const { data: status, error } = useFetch<LanStatus>('/api/lan/status');
  const { refresh } = useStore();
  const [role, setRole] = useState<'member' | 'admin' | 'guest'>('member');
  const [inviteEmail, setInviteEmail] = useState('');
  const [inviteName, setInviteName] = useState('');
  const [invite, setInvite] = useState<LanInviteReply | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const [offFolder, setOffFolder] = useState('');
  const [offPass, setOffPass] = useState('');
  const [msg, setMsg] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (status?.backups?.off_machine_folder && !offFolder) {
      setOffFolder(status.backups.off_machine_folder);
    }
  }, [status?.backups?.off_machine_folder, offFolder]);

  const copy = async (text: string, label: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(label);
      window.setTimeout(() => setCopied(null), 2000);
    } catch {
      setErr('Could not copy to clipboard.');
    }
  };

  if (error) return <div className="view"><p className="error-text">{error}</p></div>;
  if (!status) return <div className="view"><p className="muted">Loading…</p></div>;

  const info = statusLabel(status);
  const canHost = status.hosted || status.lan_box;

  return (
    <div className="view settings-view">
      <PageBack to="/settings" label="Back to Settings" />
      <header className="page-header">
        <h1>Sharing on my network</h1>
        <p className="muted">
          <span className={`lan-status-chip ${info.active ? 'on' : 'paused'}`}>{info.label}</span>
        </p>
      </header>

      {err && <p className="error-text" role="alert">{err}</p>}
      {msg && <p className="muted" role="status">{msg}</p>}

      {!canHost ? (
        <section className="panel form">
          <h2>Not shared on your network</h2>
          <p className="muted">
            This workspace is currently kept only on this computer. To let teammates on your local network join while
            Crewline is open, start sharing from <a {...linkProps('/where')}>Where this workspace lives</a>.
          </p>
        </section>
      ) : (
        <>
          <section className="panel form" aria-labelledby="h-lan-addr">
            <h2 id="h-lan-addr">Network address &amp; certificate</h2>
            <dl className="facts">
              <dt>Port</dt><dd className="mono">{status.port}</dd>
              {status.addresses && status.addresses.length > 0 && (
                <><dt>Addresses</dt><dd className="mono">{status.addresses.join(', ')}</dd></>
              )}
              {status.local_name && (<><dt>Local name</dt><dd className="mono">{status.local_name}</dd></>)}
              {status.address_url && (<><dt>Address URL</dt><dd className="mono">{status.address_url}</dd></>)}
            </dl>
            {status.ca_fingerprint && (
              <div className="field">
                <span>Team CA fingerprint (SHA-256)</span>
                <div className="lan-fp">{status.ca_fingerprint}</div>
              </div>
            )}
            <div className="row wrap">
              {status.has_team_ca && (
                <button
                  type="button"
                  className="btn"
                  onClick={() => downloadWithAuth('/api/lan/ca.pem', 'crewline-team-ca.pem').catch((e) => setErr(String(e)))}
                >
                  Download team CA
                </button>
              )}
              {status.hosted && !status.retired && (
                info.active ? (
                  <button type="button" className="btn" disabled={busy} onClick={async () => {
                    setBusy(true); setErr(null);
                    try { await api.post('/api/lan/pause', {}); refresh(); setMsg('Sharing paused.'); }
                    catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
                    setBusy(false);
                  }}>Pause sharing</button>
                ) : (
                  <button type="button" className="btn primary" disabled={busy} onClick={async () => {
                    setBusy(true); setErr(null);
                    try { await api.post('/api/lan/resume', {}); refresh(); setMsg('Sharing resumed.'); }
                    catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
                    setBusy(false);
                  }}>Resume sharing</button>
                )
              )}
            </div>
          </section>

          <section className="panel form" aria-labelledby="h-lan-invite">
            <h2 id="h-lan-invite">Invite a teammate</h2>
            <p className="muted small">
              Creates a single-use invite link and QR code carrying this team's CA fingerprint.
            </p>
            <div className="row wrap">
              <label className="field">
                <span>Role</span>
                <select value={role} onChange={(e) => setRole(e.target.value as 'member' | 'admin' | 'guest')}>
                  <option value="member">Member</option>
                  <option value="admin">Admin</option>
                  <option value="guest">Guest</option>
                </select>
              </label>
              <label className="field">
                <span>Name (optional)</span>
                <input value={inviteName} onChange={(e) => setInviteName(e.target.value)} placeholder="Ravi" />
              </label>
              <label className="field">
                <span>Email (optional)</span>
                <input type="email" value={inviteEmail} onChange={(e) => setInviteEmail(e.target.value)} placeholder="ravi@example.com" />
              </label>
            </div>
            <div className="row">
              <button type="button" className="btn primary" disabled={busy} onClick={async () => {
                setBusy(true); setErr(null);
                try {
                  const r = await api.post<LanInviteReply>('/api/lan/invite', {
                    role,
                    name: inviteName.trim() || undefined,
                    email: inviteEmail.trim() || undefined,
                  });
                  setInvite(r);
                } catch (e) {
                  setErr(e instanceof Error ? e.message : String(e));
                }
                setBusy(false);
              }}>Create invite link &amp; QR</button>
            </div>
            {invite && (
              <div className="lan-invite-out" role="status">
                <div className="lan-copy-row">
                  <input readOnly value={invite.link} aria-label="LAN invite link" className="mono" />
                  <button type="button" className="btn small" onClick={() => copy(invite.link, 'invite')}>
                    {copied === 'invite' ? 'Copied' : 'Copy link'}
                  </button>
                </div>
                <div className="lan-qr">
                  <img src={svgDataUrl(invite.qr_svg)} alt="QR code for LAN invite link" />
                </div>
                <span className="muted small">CA fingerprint: <span className="mono">{invite.ca_fingerprint}</span></span>
              </div>
            )}
          </section>

          {status.hosted && (
            <section className="panel form" aria-labelledby="h-lan-nets">
              <h2 id="h-lan-nets">Approved networks</h2>
              <p className="muted small">
                Crewline shares only on approved private networks and pauses automatically on any other network.
              </p>
              {status.approved_networks && status.approved_networks.length > 0 ? (
                <ul className="lan-net-list">
                  {status.approved_networks.map((n) => (
                    <li key={`${n.gateway_ip}-${n.gateway_mac}`}>
                      <span>
                        <strong>{n.label || 'Approved network'}</strong>{' '}
                        <span className="mono muted small">{n.gateway_ip} ({n.gateway_mac})</span>
                      </span>
                      <button type="button" className="btn small" onClick={async () => {
                        setErr(null);
                        try {
                          await api.del('/api/lan/networks', { gateway_ip: n.gateway_ip, gateway_mac: n.gateway_mac });
                          refresh();
                        } catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
                      }}>Remove</button>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="muted small">No approved networks yet.</p>
              )}
              {status.current_network && (
                <div className="row">
                  <button type="button" className="btn" onClick={async () => {
                    setErr(null);
                    try { await api.post('/api/lan/networks/approve', {}); refresh(); setMsg('Approved current network.'); }
                    catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
                  }}>Share here too ({status.current_network.gateway_ip})</button>
                </div>
              )}
              <label className="check">
                <input
                  type="checkbox"
                  checked={status.advertise_name ?? true}
                  onChange={async (e) => {
                    try { await api.post('/api/lan/options', { advertise_name: e.target.checked }); refresh(); }
                    catch (err2) { setErr(err2 instanceof Error ? err2.message : String(err2)); }
                  }}
                />
                Advertise workspace name on local network discovery (mDNS)
              </label>
            </section>
          )}

          {status.hosted && (
            <section className="panel form" aria-labelledby="h-lan-backups">
              <h2 id="h-lan-backups">Host backups &amp; off-machine folder</h2>
              <dl className="facts">
                <dt>Local backups</dt><dd>{status.backups?.local_count ?? 0}</dd>
                <dt>Off-machine folder</dt>
                <dd className="mono">{status.backups?.off_machine_folder || 'Not set'}</dd>
                {status.backups?.last_error && (
                  <><dt>Last error</dt><dd className="error-text">{status.backups.last_error}</dd></>
                )}
              </dl>
              <div className="row">
                <button type="button" className="btn" disabled={busy} onClick={async () => {
                  setBusy(true); setErr(null);
                  try { await api.post('/api/lan/backup', {}); refresh(); setMsg('Host backup written.'); }
                  catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
                  setBusy(false);
                }}>Back up now</button>
              </div>
              <label className="field">
                <span>Off-machine backup folder (USB drive or NAS; not a cloud-sync folder)</span>
                <input value={offFolder} onChange={(e) => setOffFolder(e.target.value)} placeholder="/mnt/backup/crewline" />
              </label>
              <label className="field">
                <span>Passphrase</span>
                <div className="lan-copy-row">
                  <input value={offPass} onChange={(e) => setOffPass(e.target.value)} placeholder="Passphrase to encrypt secrets" />
                  <button type="button" className="btn small" onClick={async () => {
                    const r = await api.get<{ passphrase: string }>('/api/lan/backup/passphrase');
                    setOffPass(r.passphrase);
                  }}>Suggest</button>
                </div>
              </label>
              <div className="row">
                <button type="button" className="btn primary" disabled={busy || !offFolder.trim() || !offPass.trim()} onClick={async () => {
                  setBusy(true); setErr(null);
                  try {
                    await api.post('/api/lan/backup/off-machine', { folder: offFolder.trim(), passphrase: offPass.trim() });
                    refresh();
                    setMsg('Off-machine backup folder saved and backed up.');
                  } catch (e) { setErr(e instanceof Error ? e.message : String(e)); }
                  setBusy(false);
                }}>Save off-machine folder</button>
              </div>
            </section>
          )}

          {status.warnings && status.warnings.length > 0 && (
            <section className="panel form">
              <h2>Notices</h2>
              <ul>{status.warnings.map((w, i) => <li key={i}>{w}</li>)}</ul>
            </section>
          )}
        </>
      )}

      <p className="muted small">
        <a {...linkProps('/where')}>Where this workspace lives</a> · <a {...linkProps('/settings')}>Settings</a>
      </p>
    </div>
  );
}
