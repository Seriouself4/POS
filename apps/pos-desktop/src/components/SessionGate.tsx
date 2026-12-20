import React, { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Grants, protectedInvoke, routine, Session, setNonce } from '../lib/session';

export interface SignedIn {
  session: Session;
  logout: () => void;
  refresh: () => void;
}

export function SessionGate({ children }: { children: (props: SignedIn) => React.ReactNode }) {
  const [session, setSession] = useState<Session>();
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const request = useRef(0);
  const pending = useRef(false);
  const run = useCallback(async (command: string, args?: Record<string,string>) => {
    const status = command === 'cashier_status';
    if (pending.current) return;
    if (!status) { pending.current = true; setBusy(true); }
    const seq = ++request.current;
    setError('');
    try {
      const next = await (command === 'cashier_logout'
        ? protectedInvoke<Session>(command)
        : invoke<Session>(command, args));
      if (request.current !== seq) return;
      setNonce(next.nonce);
      setSession(next);
    } catch (err) {
      if (request.current !== seq) return;
      setError(String(err));
      if (status || command === 'cashier_logout') {
        setNonce(null); setSession(undefined);
      }
    } finally {
      if (!status) { pending.current = false; setBusy(false); }
    }
  }, []);
  const refresh = useCallback(() => void run('cashier_status'), [run]);
  useEffect(() => {
    refresh();
    return () => { request.current++; setNonce(null); };
  }, [refresh]);
  useEffect(() => {
    if (!session?.account) return;
    const timer = setInterval(refresh, 15000);
    window.addEventListener('focus', refresh);
    window.addEventListener('online', refresh);
    return () => {
      clearInterval(timer);
      window.removeEventListener('focus', refresh);
      window.removeEventListener('online', refresh);
    };
  }, [session?.account, refresh]);

  if (!session) return <div className="account-page">{error
    ? <div role="alert">{error} <button onClick={refresh}>Reintentar</button></div>
    : 'Verificando sesión…'}</div>;

  if (session.account) {
    const grants = session.account.grants.filter(g => !session.offline || routine.includes(g));
    return <Grants.Provider key={session.nonce} value={grants}>
      {children({session, refresh, logout: () => void run('cashier_logout')})}
    </Grants.Provider>;
  }
  const setup = session.bootstrap;
  return <div className="account-page">
    <form className="account-card" onSubmit={e => {
      e.preventDefault();
      const data = new FormData(e.currentTarget);
      void run(setup ? 'cashier_bootstrap' : 'cashier_login', {
        username:String(data.get('username')).trim(), password:String(data.get('password')),
      });
    }}>
      <h1>Boutique PDV</h1>
      <h2>{setup ? 'Crear administrador inicial' : 'Iniciar sesión'}</h2>
      <label>Usuario<input autoFocus name="username" autoComplete="username" required/></label>
      <label>Contraseña<input type="password" name="password" autoComplete={setup ? 'new-password' : 'current-password'} required/></label>
      {error && <div role="alert">{error}</div>}
      <button className="btn btn-primary" disabled={busy}>{setup ? 'Crear administrador' : 'Entrar'}</button>
      {!setup && <small>Sin conexión al servidor, puedes vender y gestionar apartados hasta 24 horas desde la última autorización en este equipo. Reconecta para renovar el acceso.</small>}
    </form>
  </div>;
}
