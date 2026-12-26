import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  importSeedDatabase,
  importStoreProfile,
  inspectSetupState,
  installVerifiedPackage,
  type SetupStateDto,
} from '../lib/ipc';
import { protectedInvoke } from '../lib/session';

function databaseBytes(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const data = typeof reader.result === 'string' ? reader.result.split(',')[1] : undefined;
      if (!data) reject(new Error('No se pudo leer la base de datos.'));
      else resolve(data);
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

export function InitialSetup({ stage, refresh, logout }: {
  stage: string; refresh: () => void; logout: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [credentials, setCredentials] = useState<File>();
  const [setupState, setSetupState] = useState<SetupStateDto | null>(null);
  const hardware = stage === 'hardware';

  useEffect(() => {
    let active = true;
    inspectSetupState()
      .then((state) => {
        if (active) setSetupState(state);
      })
      .catch(() => {
        if (active) setSetupState(null);
      });
    return () => { active = false; };
  }, [stage]);

  async function run(action: () => Promise<unknown>) {
    setBusy(true);
    setError('');
    try {
      await action();
      refresh();
    } catch (e) {
      setError(String(e));
      refresh();
    } finally {
      setBusy(false);
    }
  }

  const pkg = !hardware ? setupState?.detected_package : null;
  const stagedLabel = setupState?.staged_store_name && setupState?.staged_store_code
    ? `Perfil verificado: ${setupState.staged_store_name} (${setupState.staged_store_code})`
    : 'Perfil verificado';

  return <div className="account-page">
    <section className="account-card">
      <h1>Configuración inicial</h1>
      <p>{hardware ? 'Prueba local. Carga solo los ajustes de impresora o continúa con MOCK. Los datos de la tienda se conservan.'
        : stage === 'staged' ? 'El perfil de esta sucursal ya está guardado. Carga la base de datos inicial o finaliza sin datos iniciales.'
        : 'Selecciona el perfil firmado de esta sucursal. Puedes cerrar la aplicación y continuar con el mismo administrador.'}</p>

      {stage === 'staged' && <strong>{stagedLabel}</strong>}

      {pkg && !pkg.valid && pkg.error && (
        <div role="alert">{pkg.error}</div>
      )}

      {pkg?.valid && (
        <div className="verified-package-card">
          <strong>Paquete verificado detectado</strong>
          <dl>
            <dt>Sucursal</dt><dd>{pkg.store_name}</dd>
            <dt>Código</dt><dd>{pkg.store_code}</dd>
            <dt>Rol</dt><dd>{pkg.store_role}</dd>
            <dt>Servidor Master</dt><dd>{pkg.master_api_url}</dd>
          </dl>
          <button
            disabled={busy}
            onClick={() => void run(() => installVerifiedPackage({
              packageDir: pkg.package_dir,
              expectedStoreCode: pkg.store_code,
            }))}
          >
            Instalar paquete verificado de {pkg.store_name}
          </button>
        </div>
      )}

      <details open={!pkg?.valid}>
        <summary>Elegir archivos manualmente</summary>
        <label>Perfil de la sucursal
          <input type="file" disabled={busy} accept=".json" onChange={e => {
            const file = e.target.files?.[0];
            e.target.value = '';
            if (file) void run(async () => importStoreProfile({profileJson: await file.text()}));
          }}/>
        </label>
        {stage === 'staged' && <>
          <label>Base de datos inicial de la sucursal
            <input type="file" disabled={busy} accept=".sqlite3,.sqlite,.db" onChange={e => {
              const file = e.target.files?.[0];
              e.target.value = '';
              if (file) void run(async () => importSeedDatabase({dbBase64: await databaseBytes(file)}));
            }}/>
          </label>
          <details><summary>Instalar una tienda sin datos iniciales</summary>
            <label>Credenciales de la sucursal
              <input type="file" accept=".json" onChange={e => setCredentials(e.target.files?.[0])}/>
            </label>
            <button disabled={busy || !credentials} onClick={() => void run(async () =>
              protectedInvoke('finish_setup', {credentialsJson: await credentials?.text()}))}>
              Finalizar sin base inicial
            </button>
          </details>
        </>}
      </details>

      {hardware && <button disabled={busy} onClick={() => void run(() => protectedInvoke('finish_setup'))}>Continuar con MOCK</button>}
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
