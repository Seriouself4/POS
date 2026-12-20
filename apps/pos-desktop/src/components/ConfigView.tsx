import React, { useEffect, useState } from 'react';
import {
  importSeedDatabase,
  importStoreCredentials,
  importStoreProfile,
  openCashDrawer,
  reprintLastReceipt,
  triggerSync,
  updatePrinterConfig,
  updateSupervisorPin,
  updateSyncConfig,
} from '../lib/ipc';
import { useCan } from '../lib/session';
import type { StoreStatusDto } from '../types/pos';

interface ConfigViewProps {
  storeStatus: StoreStatusDto;
  onStatusUpdated: (next: StoreStatusDto) => void;
  onNotify: (msg: string, isError?: boolean) => void;
}

async function readFileText(file: File): Promise<string> {
  if (typeof file.text === 'function') {
    return file.text();
  }
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ''));
    reader.onerror = () => reject(reader.error ?? new Error('Error leyendo archivo'));
    reader.readAsText(file);
  });
}

async function readFileBytesBase64(file: File): Promise<string> {
  const buf =
    typeof file.arrayBuffer === 'function'
      ? await file.arrayBuffer()
      : await new Promise<ArrayBuffer>((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve(reader.result as ArrayBuffer);
          reader.onerror = () =>
            reject(reader.error ?? new Error('Error leyendo archivo binario'));
          reader.readAsArrayBuffer(file);
        });
  const bytes = new Uint8Array(buf);
  const chunkSize = 0x8000;
  let binary = '';
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const chunk = bytes.subarray(i, i + chunkSize);
    binary += String.fromCharCode(...chunk);
  }
  return btoa(binary);
}

export const ConfigView: React.FC<ConfigViewProps> = ({
  storeStatus,
  onStatusUpdated,
  onNotify,
}) => {
  const can = useCan();
  const canConfig = can('configuration');
  const canHistory = can('history');
  const [verifyingKeyHex, setVerifyingKeyHex] = useState('');
  const [pastedJson, setPastedJson] = useState('');
  const [importing, setImporting] = useState(false);
  const [importingDb, setImportingDb] = useState(false);
  const [importingCreds, setImportingCreds] = useState(false);

  const [serverUrl, setServerUrl] = useState(storeStatus.serverUrl ?? '');
  const [syncTokenInput, setSyncTokenInput] = useState('');
  const [savingSync, setSavingSync] = useState(false);

  const [currentPin, setCurrentPin] = useState('');
  const [newPin, setNewPin] = useState('');
  const [supervisorName, setSupervisorName] = useState('');
  const [savingPin, setSavingPin] = useState(false);

  const [printerName, setPrinterName] = useState(storeStatus.printerName ?? '');
  const [serialPort, setSerialPort] = useState('');
  const [cashDrawerEnabled, setCashDrawerEnabled] = useState(
    storeStatus.cashDrawerEnabled,
  );
  const [savingPrinter, setSavingPrinter] = useState(false);

  const [syncing, setSyncing] = useState(false);

  useEffect(() => {
    setPrinterName(storeStatus.printerName ?? '');
    setCashDrawerEnabled(storeStatus.cashDrawerEnabled);
    setServerUrl(storeStatus.serverUrl ?? '');
  }, [storeStatus]);

  async function runProfileImport(profileJson: string) {
    if (!profileJson.trim()) {
      onNotify('El contenido de store-profile.json está vacío.', true);
      return;
    }
    setImporting(true);
    try {
      const updated = await importStoreProfile({
        profileJson,
        verifyingKeyHex: verifyingKeyHex.trim() || undefined,
      });
      onStatusUpdated(updated);
      onNotify(
        `Perfil importado: ${updated.storeName} (${updated.role === 'master' ? 'Master' : 'Satélite'})`,
      );
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error importando store-profile.json',
        true,
      );
    } finally {
      setImporting(false);
    }
  }

  async function handleFileSelected(e: React.ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    if (!file) return;
    try {
      const text = await readFileText(file);
      await runProfileImport(text);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'No se pudo leer el archivo JSON',
        true,
      );
    } finally {
      e.target.value = '';
    }
  }

  async function handleSeedDbSelected(e: React.ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    if (!file) return;
    setImportingDb(true);
    try {
      const dbBase64 = await readFileBytesBase64(file);
      const updated = await importSeedDatabase({ dbBase64 });
      onStatusUpdated(updated);
      onNotify(`Base de datos importada: ${updated.storeName}`);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error importando base de datos .db',
        true,
      );
    } finally {
      setImportingDb(false);
      e.target.value = '';
    }
  }

  async function handleCredentialsSelected(
    e: React.ChangeEvent<HTMLInputElement>,
  ) {
    const file = e.target.files?.[0];
    if (!file) return;
    setImportingCreds(true);
    try {
      const credentialsJson = await readFileText(file);
      const updated = await importStoreCredentials({ credentialsJson });
      onStatusUpdated(updated);
      onNotify('Credenciales de sincronización importadas.');
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'Error importando store-credentials.json',
        true,
      );
    } finally {
      setImportingCreds(false);
      e.target.value = '';
    }
  }

  async function handleSaveSyncConfig(e: React.FormEvent) {
    e.preventDefault();
    setSavingSync(true);
    try {
      const updated = await updateSyncConfig({
        serverUrl: serverUrl.trim(),
        syncToken: syncTokenInput.trim() || null,
      });
      onStatusUpdated(updated);
      setSyncTokenInput('');
      onNotify('Configuración de sincronización guardada.');
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'Error guardando configuración de sincronización',
        true,
      );
    } finally {
      setSavingSync(false);
    }
  }

  async function handleUpdateSupervisorPin(e: React.FormEvent) {
    e.preventDefault();
    if (!canConfig) {
      onNotify('No tienes permiso para actualizar el PIN de supervisor.', true);
      return;
    }
    setSavingPin(true);
    try {
      const updated = await updateSupervisorPin({
        currentPin,
        newPin,
        supervisorName: supervisorName.trim() || null,
      });
      onStatusUpdated(updated);
      setCurrentPin('');
      setNewPin('');
      setSupervisorName('');
      onNotify('PIN de supervisor actualizado.');
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error actualizando PIN de supervisor',
        true,
      );
    } finally {
      setSavingPin(false);
    }
  }

  async function handleSavePrinter(e: React.FormEvent) {
    e.preventDefault();
    setSavingPrinter(true);
    try {
      const updated = await updatePrinterConfig({
        printerName: printerName.trim(),
        serialPort: serialPort.trim() || null,
        cashDrawerEnabled,
      });
      onStatusUpdated(updated);
      onNotify('Configuración de impresora y cajón guardada.');
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error guardando impresora',
        true,
      );
    } finally {
      setSavingPrinter(false);
    }
  }

  async function handleSync() {
    setSyncing(true);
    try {
      const res = await triggerSync();
      if (res.error) {
        onNotify(`Sincronización con aviso: ${res.error}`, true);
      } else {
        onNotify(
          `Sincronización completa: ${res.pushed} enviados, ${res.pulled} recibidos.`,
        );
      }
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al sincronizar',
        true,
      );
    } finally {
      setSyncing(false);
    }
  }

  async function handleDrawerTest() {
    if (!canHistory) {
      onNotify('No tienes permiso para abrir el cajón de dinero.', true);
      return;
    }
    try {
      const res = await openCashDrawer();
      onNotify(res.opened ? 'Cajón de dinero abierto.' : 'Cajón no disponible.', !res.opened);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Error abriendo cajón', true);
    }
  }

  async function handleReprintTest() {
    if (!canHistory) {
      onNotify('No tienes permiso para reimprimir tickets.', true);
      return;
    }
    try {
      const res = await reprintLastReceipt();
      onNotify(
        res.reprinted
          ? `Ticket reimpreso (${res.ticketId ?? 'último'}).`
          : 'No hay ticket reciente para reimprimir.',
        !res.reprinted,
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Error reimprimiendo ticket', true);
    }
  }

  return (
    <div className="grid-2" style={{ alignItems: 'start' }}>
      {/* Store Status & Sync */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div className="panel">
          <div className="panel-header">
            <h2>Estado de Sucursal y Sincronización (F8 Config)</h2>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handleSync()}
              disabled={syncing}
            >
              {syncing ? 'Sincronizando...' : 'Sincronizar Ahora'}
            </button>
          </div>

          <div className="grid-2">
            <div className="kpi-card">
              <div className="kpi-label">Sucursal</div>
              <div className="kpi-value" style={{ fontSize: 15 }}>
                {storeStatus.storeName} ({storeStatus.storeId})
              </div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Rol</div>
              <div className="kpi-value" style={{ fontSize: 15 }}>
                {storeStatus.role === 'master' ? 'Master' : 'Satélite'}
              </div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Servidor Sync</div>
              <div className="kpi-value" style={{ fontSize: 13 }}>
                {storeStatus.serverUrl ?? 'No configurado'}
              </div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Pendientes por enviar</div>
              <div className="kpi-value">{storeStatus.syncPendingCount}</div>
            </div>
          </div>

          <div style={{ marginTop: 8, fontSize: 12, color: 'var(--text-muted)' }}>
            Última sincronización: {storeStatus.lastSyncAt ?? 'Nunca'}
            {storeStatus.lastSyncError && (
              <div className="notice-error" style={{ marginTop: 6 }}>
                Último error de sync: {storeStatus.lastSyncError}
              </div>
            )}
          </div>
        </div>

        {/* 1-Click store-profile.json Import */}
        <div className="panel">
          <div className="panel-header">
            <h2>Importar Perfil de Sucursal (1 clic)</h2>
          </div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div className="field">
              <label htmlFor="cfg-verifying-key">
                Clave pública de verificación (opcional hex)
              </label>
              <input
                id="cfg-verifying-key"
                type="text"
                value={verifyingKeyHex}
                onChange={(e) => setVerifyingKeyHex(e.target.value)}
                placeholder="Dejar vacío para usar la clave integrada"
              />
            </div>

            <div className="field">
              <label htmlFor="cfg-profile-file">
                Seleccionar store-profile.json
              </label>
              <input
                id="cfg-profile-file"
                type="file"
                accept=".json,application/json"
                onChange={(e) => void handleFileSelected(e)}
                disabled={importing}
              />
            </div>

            <div className="field">
              <label htmlFor="cfg-profile-paste">
                O pegar JSON de store-profile.json
              </label>
              <textarea
                id="cfg-profile-paste"
                rows={4}
                value={pastedJson}
                onChange={(e) => setPastedJson(e.target.value)}
                placeholder='{"storeId":"...","role":"satellite",...}'
              />
            </div>

              <button
              type="button"
              className="btn btn-primary"
              disabled={importing || !pastedJson.trim()}
              onClick={() => void runProfileImport(pastedJson)}
            >
              {importing ? 'Importando...' : 'Importar JSON Pegado'}
            </button>
          </div>
        </div>

        {/* Seed DB Import */}
        <div className="panel">
          <div className="panel-header">
            <h2>Importar Base de Datos Inicial (.db)</h2>
          </div>
          <div className="field">
            <label htmlFor="cfg-seed-db-file">
              Seleccionar archivo .db / .sqlite3
            </label>
            <input
              id="cfg-seed-db-file"
              type="file"
              accept=".db,.sqlite,.sqlite3"
              onChange={(e) => void handleSeedDbSelected(e)}
              disabled={importingDb}
            />
          </div>
        </div>
      </div>

      {/* Right Column: Sync, Credentials, Supervisor PIN & Printer */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        {/* Credentials & Sync Config */}
        <div className="panel">
          <div className="panel-header">
            <h2>Credenciales y Servidor Sync</h2>
          </div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div className="field">
              <label htmlFor="cfg-credentials-file">
                Importar store-credentials.json
              </label>
              <input
                id="cfg-credentials-file"
                type="file"
                accept=".json,application/json"
                onChange={(e) => void handleCredentialsSelected(e)}
                disabled={importingCreds}
              />
            </div>

            <form
              onSubmit={handleSaveSyncConfig}
              style={{ display: 'flex', flexDirection: 'column', gap: 8 }}
            >
              <div className="field">
                <label htmlFor="cfg-server-url">URL del Servidor Master</label>
                <input
                  id="cfg-server-url"
                  type="text"
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  placeholder="https://100.64.0.1:8443"
                />
              </div>
              <div className="field">
                <label htmlFor="cfg-sync-token">
                  Token Sync ({storeStatus.hasSyncToken ? 'Configurado' : 'Sin token'})
                </label>
                <input
                  id="cfg-sync-token"
                  type="password"
                  value={syncTokenInput}
                  onChange={(e) => setSyncTokenInput(e.target.value)}
                  placeholder={
                    storeStatus.hasSyncToken
                      ? 'Dejar vacío para conservar el actual'
                      : 'Pegar token Bearer de la sucursal'
                  }
                />
              </div>
              <button
                type="submit"
                className="btn btn-primary"
                disabled={savingSync}
              >
                {savingSync ? 'Guardando...' : 'Guardar Sync'}
              </button>
            </form>
          </div>
        </div>

        {/* Supervisor PIN */}
        <div className="panel">
          <div className="panel-header">
            <h2>PIN de Supervisor (Cambios F9)</h2>
          </div>
          {!canConfig && (
            <div className="notice-readonly" style={{ marginBottom: 8 }}>
              Requiere permiso de configuración para cambiar el PIN de supervisor.
            </div>
          )}
          <form
            onSubmit={handleUpdateSupervisorPin}
            style={{ display: 'flex', flexDirection: 'column', gap: 8 }}
          >
            <div className="field">
              <label htmlFor="cfg-current-pin">PIN actual</label>
              <input
                id="cfg-current-pin"
                type="password"
                value={currentPin}
                onChange={(e) => setCurrentPin(e.target.value)}
                placeholder="PIN actual (inicial: 1234)"
                disabled={!canConfig}
              />
            </div>
            <div className="field">
              <label htmlFor="cfg-new-pin">Nuevo PIN (mínimo 4 caracteres)</label>
              <input
                id="cfg-new-pin"
                type="password"
                value={newPin}
                onChange={(e) => setNewPin(e.target.value)}
                placeholder="Nuevo PIN"
                disabled={!canConfig}
              />
            </div>
            <div className="field">
              <label htmlFor="cfg-supervisor-name">Nombre de supervisor (opcional)</label>
              <input
                id="cfg-supervisor-name"
                type="text"
                value={supervisorName}
                onChange={(e) => setSupervisorName(e.target.value)}
                placeholder="Ej. Gerente Turno"
                disabled={!canConfig}
              />
            </div>
            <button
              type="submit"
              className="btn btn-primary"
              disabled={!canConfig || savingPin || !currentPin || !newPin}
            >
              {savingPin ? 'Actualizando...' : 'Actualizar PIN'}
            </button>
          </form>
        </div>

        {/* Printer & Cash Drawer */}
        <div className="panel">
          <div className="panel-header">
            <h2>Impresora Térmica y Cajón de Dinero</h2>
          </div>

          <form
            onSubmit={handleSavePrinter}
            style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
          >
            <div className="field">
              <label htmlFor="cfg-printer-name">Nombre de impresora</label>
              <input
                id="cfg-printer-name"
                type="text"
                value={printerName}
                onChange={(e) => setPrinterName(e.target.value)}
                placeholder="Ej. EPSON-TM-T20"
              />
            </div>

            <div className="field">
              <label htmlFor="cfg-serial-port">Puerto serial / USB (opcional)</label>
              <input
                id="cfg-serial-port"
                type="text"
                value={serialPort}
                onChange={(e) => setSerialPort(e.target.value)}
                placeholder="Ej. /dev/usb/lp0 o COM3"
              />
            </div>

            <label className="row" style={{ fontSize: 12 }}>
              <input
                type="checkbox"
                checked={cashDrawerEnabled}
                onChange={(e) => setCashDrawerEnabled(e.target.checked)}
              />
              Habilitar apertura automática de cajón de dinero
            </label>

            <div className="row">
              <button
                type="submit"
                className="btn btn-success"
                disabled={savingPrinter}
              >
                {savingPrinter ? 'Guardando...' : 'Guardar Configuración'}
              </button>
              <button
                type="button"
                className="btn"
                disabled={!canHistory}
                onClick={() => void handleDrawerTest()}
              >
                F11 Abrir Cajón
              </button>
              <button
                type="button"
                className="btn"
                disabled={!canHistory}
                onClick={() => void handleReprintTest()}
              >
                Ctrl+P Reimprimir Ticket
              </button>
            </div>
            {!canHistory && (
              <div className="notice-readonly" style={{ fontSize: 12 }}>
                Abrir cajón y reimprimir ticket requieren permiso de historial, reimpresión y cajón.
              </div>
            )}
          </form>
        </div>
      </div>
    </div>
  );
};
