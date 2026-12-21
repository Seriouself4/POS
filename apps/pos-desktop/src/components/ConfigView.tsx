import { actions } from '../lib/actions';
import { getTextScale, setTextScale, textScales } from '../lib/textScale';
import React, { useEffect, useState } from 'react';
import {
  importStoreCredentials,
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
  onAccounts?: () => void;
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

export const ConfigView: React.FC<ConfigViewProps> = ({
  storeStatus,
  onStatusUpdated,
  onNotify, onAccounts,
}) => {
  const can = useCan();
  const canConfig = can('admin');
  const canPrinter = can('printer');
  const [textScale, updateTextScale] = useState(getTextScale);
  const [importingCreds, setImportingCreds] = useState(false);

  const [serverUrl, setServerUrl] = useState(storeStatus.serverUrl ?? '');
  const [syncTokenInput, setSyncTokenInput] = useState('');
  const [savingSync, setSavingSync] = useState(false);

  const [confirmPin, setConfirmPin] = useState('');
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

  async function handleCredentialsSelected(
    e: React.ChangeEvent<HTMLInputElement>,
  ) {
    if (!canConfig) return;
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
    if (!canConfig) return;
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
    if (confirmPin !== newPin) {
      onNotify("Los PIN no coinciden.", true);
      return;
    }
    setSavingPin(true);
    try {
      const updated = await updateSupervisorPin({
        confirmPin,
        newPin,
        supervisorName: supervisorName.trim() || null,
      });
      onStatusUpdated(updated);
      setConfirmPin('');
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
    if (!canPrinter) return;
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
    if (!canConfig) return;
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

  return (
    <div className="grid-2" style={{ alignItems: 'start' }}>
      {/* Store Status & Sync */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div className="panel">
          <div className="panel-header">
            <h2>Estado de Sucursal y Sincronización ({actions.F6})</h2>
            {canConfig && <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handleSync()}
              disabled={syncing}
            >
              {syncing ? 'Sincronizando...' : 'Sincronizar Ahora'}
            </button>}
          </div>

          <div className="grid-2">
            <div className="kpi-card">
              <div className="kpi-label">Sucursal</div>
              <div className="kpi-value" style={{ fontSize: 'calc(15px * var(--pos-text-scale, 1))' }}>
                {storeStatus.storeName} ({storeStatus.storeId})
              </div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Rol</div>
              <div className="kpi-value" style={{ fontSize: 'calc(15px * var(--pos-text-scale, 1))' }}>
                {storeStatus.role === 'master' ? 'Master' : 'Satélite'}
              </div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Servidor Sync</div>
              <div className="kpi-value" style={{ fontSize: 'calc(13px * var(--pos-text-scale, 1))' }}>
                {canConfig ? storeStatus.serverUrl || 'No configurado' : storeStatus.hasSyncToken ? 'Configurado' : 'Sin conexión configurada'}
              </div>
            </div>
          </div>

          <div style={{ marginTop: 8, fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
            Última sincronización: {storeStatus.lastSyncAt ?? 'Nunca'}
            {storeStatus.lastSyncError && (
              <div className="notice-error" style={{ marginTop: 6 }}>
                {canConfig ? `Último error de sync: ${storeStatus.lastSyncError}` : "Sincronización con aviso"}
              </div>
            )}
          </div>
        </div>

        <div className="panel">
          <div className="panel-header"><h2>Tamaño de texto</h2></div>
          <div className="field">
            <label htmlFor="cfg-text-scale">Tamaño de texto en este equipo</label>
            <select id="cfg-text-scale" value={textScale} onChange={e => {
              const value = Number(e.target.value);
              setTextScale(value);
              updateTextScale(value);
            }}>
              {textScales.map(scale => <option key={scale} value={scale}>{scale}%</option>)}
            </select>
          </div>
        </div>
      </div>

      {/* Right Column: Sync, Credentials, Supervisor PIN & Printer */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        {canConfig && <><div className="panel">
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
            <h2>PIN de supervisor</h2>
            {onAccounts && <button className="btn" type="button" onClick={onAccounts}>Creación de cuentas</button>}
          </div>
          <form
            onSubmit={handleUpdateSupervisorPin}
            style={{ display: 'flex', flexDirection: 'column', gap: 8 }}
          >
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
              <label htmlFor="cfg-confirm-pin">Confirmar nuevo PIN</label>
              <input
                id="cfg-confirm-pin"
                type="password"
                value={confirmPin}
                onChange={(e) => setConfirmPin(e.target.value)}
                placeholder="Repite el nuevo PIN"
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
              disabled={savingPin || newPin.length < 4 || confirmPin !== newPin}
            >
              {savingPin ? 'Actualizando...' : 'Actualizar PIN'}
            </button>
          </form>
        </div>

        </>}
        {canPrinter && <div className="panel">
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

            <label className="row" style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))' }}>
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
            </div>
          </form>
        </div>}
      </div>
    </div>
  );
};
