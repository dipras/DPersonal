import { useState } from 'react';
import { api, ApiError } from './api';
import { Spinner } from './icons';

export function Center({ children }: { children: React.ReactNode }) {
  return <div className="center"><div className="panel">{children}</div></div>;
}

export function NoLibraryScreen({ onRetry }: { onRetry: () => void }) {
  return (
    <Center>
      <h1>DPersonal</h1>
      <p className="muted">Set up the library on the laptop first.</p>
      <button className="btn" onClick={onRetry}>Check again</button>
    </Center>
  );
}

export function ErrorScreen({ onRetry }: { onRetry: () => void }) {
  return (
    <Center>
      <h1>DPersonal</h1>
      <p className="error">Cannot reach the laptop. Is the app running and are you on the same Wi-Fi?</p>
      <button className="btn" onClick={onRetry}>Retry</button>
    </Center>
  );
}

export function LoginScreen({ onLoggedIn }: { onLoggedIn: () => void }) {
  const [pw, setPw] = useState('');
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!pw || busy) return;
    setBusy(true); setErr('');
    try { await api.login(pw); setPw(''); onLoggedIn(); }
    catch (x) {
      if (x instanceof ApiError) {
        setErr(x.code === 'bad_password' ? 'Wrong password.'
          : x.code === 'rate_limited' ? (x.message || 'Too many attempts. Wait a minute.')
          : x.message);
      } else setErr('Something went wrong.');
    } finally { setBusy(false); }
  };

  return (
    <Center>
      <h1>DPersonal</h1>
      <p className="muted">Enter the password.</p>
      <form onSubmit={submit}>
        <input className="field" type="password" autoComplete="current-password" placeholder="Password"
          value={pw} onChange={(e) => setPw(e.target.value)} autoFocus />
        {err && <p className="error">{err}</p>}
        <button className="btn primary" disabled={busy || !pw}>{busy ? <Spinner /> : 'Log in'}</button>
      </form>
    </Center>
  );
}
