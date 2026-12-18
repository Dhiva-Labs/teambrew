// The SMTP settings form, shared by setup's Step 3 and the admin page. The
// password goes to the server's secrets file and is never shown again.
import { useState } from 'react';
import { errorText, server, type Smtp } from './client';

export type SmtpBody = {
  host: string;
  port: number;
  security: string;
  username: string;
  password?: string;
  from_address: string;
  from_name: string;
};

export function EmailForm({ saved, passwordSet, testTo, saveLabel, onSave }: {
  saved: Smtp | null;
  passwordSet?: boolean;
  testTo: string;
  saveLabel: string;
  onSave: (body: SmtpBody) => Promise<void>;
}) {
  const [host, setHost] = useState(saved?.host ?? '');
  const [port, setPort] = useState(String(saved?.port ?? 587));
  const [security, setSecurity] = useState<string>(saved?.security ?? 'starttls');
  const [username, setUsername] = useState(saved?.username ?? '');
  const [password, setPassword] = useState('');
  const [from, setFrom] = useState(saved?.from_address ?? '');
  const [fromName, setFromName] = useState(saved?.from_name ?? 'Crewline');
  const [to, setTo] = useState(testTo);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  // The server keeps a saved password only for the same server and
  // username: change one of those and it has to be typed again.
  const moved = !!saved && (host.trim() !== saved.host || Number(port) !== saved.port
    || security !== saved.security || username.trim() !== (saved.username ?? ''));
  const retype = !!passwordSet && moved && username.trim() !== '';
  const body = (): SmtpBody => ({
    host,
    port: Number(port),
    security,
    username,
    from_address: from,
    from_name: fromName,
    ...(password ? { password } : {}),
  });
  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setMsg(null);
    try {
      await onSave(body());
      setPassword('');
      setMsg({ ok: true, text: 'Saved.' });
    } catch (err) {
      setMsg({ ok: false, text: errorText(err) });
    }
    setBusy(false);
  };
  const test = async () => {
    setBusy(true);
    setMsg(null);
    try {
      await server.put('/api/admin/email', body());
      setPassword('');
      await server.post('/api/admin/email/test', { to });
      setMsg({ ok: true, text: `Sent. Check the inbox of ${to}.` });
    } catch (err) {
      setMsg({ ok: false, text: errorText(err) });
    }
    setBusy(false);
  };
  return (
    <form onSubmit={save} className="srv-form" aria-label="Email settings">
      <div className="grid">
        <label className="field">
          <span>SMTP server</span>
          <input required value={host} onChange={(e) => setHost(e.target.value)} placeholder="smtp.example.com" />
        </label>
        <label className="field">
          <span>Port</span>
          <input required inputMode="numeric" value={port} onChange={(e) => setPort(e.target.value.replace(/\D/g, ''))} />
        </label>
        <label className="field">
          <span>Encryption</span>
          <select value={security} onChange={(e) => {
            setSecurity(e.target.value);
            if (e.target.value === 'tls' && port === '587') setPort('465');
            if (e.target.value === 'starttls' && port === '465') setPort('587');
          }}>
            <option value="starttls">STARTTLS (port 587)</option>
            <option value="tls">TLS (port 465)</option>
            <option value="none">None (a relay on this machine only)</option>
          </select>
        </label>
      </div>
      <div className="grid">
        <label className="field">
          <span>Username</span>
          <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" />
        </label>
        <label className="field">
          <span>Password</span>
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="new-password"
            required={retype} placeholder={passwordSet && !moved ? 'Saved; type to replace' : ''} />
        </label>
      </div>
      {retype && (
        <p className="srv-note">The saved password is kept only for the same server and username. Type it again.</p>
      )}
      <div className="grid">
        <label className="field">
          <span>Send from (address)</span>
          <input type="email" required value={from} onChange={(e) => setFrom(e.target.value)} placeholder="plan@example.com" />
        </label>
        <label className="field">
          <span>Send from (name)</span>
          <input value={fromName} onChange={(e) => setFromName(e.target.value)} />
        </label>
      </div>
      <div className="row wrap">
        <label className="field grow">
          <span>Send a test email to</span>
          <input type="email" value={to} onChange={(e) => setTo(e.target.value)} />
        </label>
        <button type="button" className="btn srv-end" onClick={test} disabled={busy || !to || !host || !from}>Send a test email</button>
      </div>
      {msg && <p className={msg.ok ? 'srv-note ok' : 'error-text'} role={msg.ok ? 'status' : 'alert'}>{msg.text}</p>}
      <button type="submit" className="btn primary" disabled={busy}>{saveLabel}</button>
    </form>
  );
}
