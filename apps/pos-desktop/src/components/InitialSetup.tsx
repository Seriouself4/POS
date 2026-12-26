import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { protectedInvoke } from '../lib/session';

type EnrollmentSession = { session_id: string; blanco: boolean };
type Receipt = {
  store_id: string;
  store_code: string;
  store_name: string;
  revision: number;
  digest: string;
};

export function InitialSetup({ stage, refresh, logout }: {
  stage: string; refresh: () => void; logout: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [session, setSession] = useState<EnrollmentSession>();
  const [receipt, setReceipt] = useState<Receipt>();
  const [code, setCode] = useState('');
  const hardware = stage === 'hardware';

  useEffect(() => {
    if (hardware) return;
    let active = true;
    protectedInvoke<EnrollmentSession>('enrollment_session')
      .then(result => { if (active) setSession(result); })
      .catch(e => { if (active) setError(String(e)); });
    return () => { active = false; };
  }, [hardware]);

  async function run(action: () => Promise<unknown>) {
    setBusy(true);
    setError('');
    try {
      await action();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  return <div className="account-page">
    <section className="account-card">
      <h1>Configuración inicial</h1>
      {hardware && <>
        <p>Prueba local. Continúa con la impresora simulada.</p>
        <button disabled={busy} onClick={() => void run(async () => {
          await protectedInvoke('finish_setup');
          refresh();
        })}>Continuar con MOCK</button>
      </>}
      {session && !receipt && <form onSubmit={e => {
        e.preventDefault();
        void run(async () => {
          const result = await protectedInvoke<Receipt>('preview_enrollment', {
            code: code.trim().toLowerCase() || null,
          });
          setCode('');
          setReceipt(result);
        });
      }}>
        {session.blanco ? <p>Se detectó la base inicial de Blanco en este equipo.</p> : <>
          <p>Comparte este identificador con el administrador de Blanco.</p>
          <code style={{ overflowWrap: 'anywhere' }}>{session.session_id}</code>
          <label>Código de vinculación
            <input autoComplete="off" value={code} disabled={busy} maxLength={12}
              onChange={e => setCode(e.target.value)} />
          </label>
        </>}
        <button disabled={busy}>{session.blanco ? 'Verificar base de Blanco' : code.trim() ? 'Verificar código' : 'Reanudar vinculación'}</button>
      </form>}
      {receipt && <>
        <p>Confirma la sucursal antes de instalar la base inicial.</p>
        <strong>{receipt.store_name} ({receipt.store_code})</strong>
        <button disabled={busy} onClick={() => void run(async () => {
          await protectedInvoke('confirm_enrollment', { receipt });
          refresh();
        })}>Confirmar e instalar</button>
        <button disabled={busy} onClick={() => setReceipt(undefined)}>Volver</button>
      </>}
      {busy && <p role="status">Verificando la instalación…</p>}
      {error && <div role="alert">{error}</div>}
      <button disabled={busy} onClick={logout}>Cerrar sesión</button>
    </section>
  </div>;
}

export function RecoverConnection({ refresh }: {refresh: () => void}) {
  const [message, setMessage] = useState('');
  const [busy, setBusy] = useState(false);
  return <details>
    <summary>Recuperar conexión como administrador</summary>
    <p>Usa las credenciales del servidor verificado y una cuenta administradora. Antes del primer acceso en línea, usa el administrador inicial de este equipo.</p>
    <form onSubmit={async e => {
      e.preventDefault();
      const form = e.currentTarget;
      const data = new FormData(form);
      const file = data.get('file');
      if (!(file instanceof File) || file.size === 0) {
        setMessage('Selecciona el archivo de credenciales.');
        return;
      }
      setBusy(true);
      try {
        await invoke('recover_connection', {
          username: String(data.get('admin')).trim(), password: data.get('secret'),
          credentialsJson: await file.text(),
        });
        form.reset();
        setMessage('Conexión restablecida. Inicia sesión.');
        refresh();
      } catch (err) { setMessage(String(err)); }
      finally { setBusy(false); }
    }}>
      <label>Administrador<input name="admin" required/></label>
      <label>Contraseña de administrador<input name="secret" type="password" required/></label>
      <label>Credenciales actualizadas<input name="file" type="file" accept=".json" required/></label>
      <button disabled={busy}>Verificar y guardar conexión</button>
      {message && <div role="status">{message}</div>}
    </form>
  </details>;
}
