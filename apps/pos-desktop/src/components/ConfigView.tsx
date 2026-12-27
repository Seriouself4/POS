import { actions } from '../lib/actions';
import { numericErrorMessage, parseSint, parseUint } from '../lib/numeric';
import { getTextScale, setTextScale, textScales } from '../lib/textScale';
import { NumericInput } from './NumericInput';
import React, { useEffect, useRef, useState } from 'react';
import {
  checkForUpdates,
  getUpdaterStatus,
  importHardwareProfile,
  importStoreCredentials,
  localPrinters,
  printLabelCalibrationTest,
  runRepairInstall,
  triggerSync,
  updateLabelPrinterConfig,
  updatePrinterConfig,
  updateSupervisorPin,
  updateSyncConfig,
  type UpdaterStatusDto,
} from '../lib/ipc';
import { protectedInvoke, useCan } from '../lib/session';
import type {
  LabelPrinterConfigDto,
  LocalPrinterInfoDto,
  StoreStatusDto,
} from '../types/pos';

const MANUAL_PRINTER_VALUE = '__MANUAL__';

function formatQueueOption(queue: LocalPrinterInfoDto): string {
  const roleLabel =
    queue.suggestedRole === 'receipt'
      ? 'Ticket'
      : queue.suggestedRole === 'label'
        ? 'Etiquetas'
        : null;
  const details = [queue.portName, roleLabel].filter(Boolean).join(' · ');
  const suffix = details ? ` (${details})` : '';
  return `${queue.name}${suffix}${queue.isDefault ? ' ★' : ''}`;
}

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

function formatUpdaterTimestamp(iso: string | null): string {
  if (!iso) return 'Sin verificar';
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString('es-MX', {
    dateStyle: 'short',
    timeStyle: 'short',
  });
}

function isOfflineUpdaterError(code: string | null, message: string | null): boolean {
  if (code && /offline|network|timeout|connect/i.test(code)) return true;
  if (message && /sin conexión|offline|network|timed?\s*out|econn|unreachable|connect/i.test(message)) {
    return true;
  }
  return false;
}

function formatUpdaterStatusText(status: UpdaterStatusDto | null): string {
  if (!status) return 'Estado de actualización no disponible.';
  switch (status.state) {
    case 'disabled_unsigned':
      return 'Instalación sin firma verificada';
    case 'checking':
      return 'Buscando actualización…';
    case 'downloading':
      return 'Descargando actualización…';
    case 'applying':
      return 'Aplicando actualización…';
    case 'ready':
      return status.available_version
        ? `Actualización lista (v${status.available_version}). Cierra sesión para instalar.`
        : 'Actualización lista. Cierra sesión para instalar.';
    case 'up_to_date':
      return 'Al día.';
    case 'error':
      return isOfflineUpdaterError(status.error_code, status.error_message)
        ? 'Sin conexión. Puedes seguir vendiendo.'
        : status.error_message || 'No se pudo verificar la actualización.';
    default:
      return 'Listo para verificar.';
  }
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

  const [queues, setQueues] = useState<LocalPrinterInfoDto[]>([]);
  const [queuesLoaded, setQueuesLoaded] = useState(false);
  const [loadingQueues, setLoadingQueues] = useState(false);
  const [queuesError, setQueuesError] = useState<string | null>(null);
  const [printerName, setPrinterName] = useState(storeStatus.printerName ?? '');
  const [receiptManualMode, setReceiptManualMode] = useState(false);
  const [serialPort, setSerialPort] = useState(storeStatus.serialPort ?? '');
  const [paperWidth, setPaperWidth] = useState(
    storeStatus.paperWidth === 'mm58' ? 'mm58' : 'mm80',
  );
  const [paperWidthHint, setPaperWidthHint] = useState<string | null>(null);
  const [columnsOverride, setColumnsOverride] = useState(
    storeStatus.columnsOverride != null
      ? String(storeStatus.columnsOverride)
      : '',
  );
  const [cashDrawerEnabled, setCashDrawerEnabled] = useState(
    storeStatus.cashDrawerEnabled,
  );
  const [savingPrinter, setSavingPrinter] = useState(false);
  const [importingHardware, setImportingHardware] = useState(false);
  const [hardwareNotice, setHardwareNotice] = useState<{
    text: string;
    isError: boolean;
  } | null>(null);

  const [labelPrinterName, setLabelPrinterName] = useState(
    storeStatus.labelPrinter?.labelPrinterName ?? '',
  );
  const [labelManualMode, setLabelManualMode] = useState(false);
  const [labelWidthDots, setLabelWidthDots] = useState(
    String(storeStatus.labelPrinter?.widthDots ?? 400),
  );
  const [labelHeightDots, setLabelHeightDots] = useState(
    String(storeStatus.labelPrinter?.heightDots ?? 200),
  );
  const [labelGapDots, setLabelGapDots] = useState(
    String(storeStatus.labelPrinter?.gapDots ?? 24),
  );
  const [labelXOffsetDots, setLabelXOffsetDots] = useState(
    String(storeStatus.labelPrinter?.xOffsetDots ?? 0),
  );
  const [labelYOffsetDots, setLabelYOffsetDots] = useState(
    String(storeStatus.labelPrinter?.yOffsetDots ?? 0),
  );
  const [labelRotation, setLabelRotation] = useState(
    String(storeStatus.labelPrinter?.rotation ?? 2),
  );
  const [labelDarkness, setLabelDarkness] = useState(
    String(storeStatus.labelPrinter?.darkness ?? 10),
  );
  const [savingLabelPrinter, setSavingLabelPrinter] = useState(false);
  const [testingLabelPrinter, setTestingLabelPrinter] = useState(false);

  const [syncing, setSyncing] = useState(false);

  const [updaterStatus, setUpdaterStatus] = useState<UpdaterStatusDto | null>(null);
  const [updaterBusy, setUpdaterBusy] = useState<'checking' | 'repairing' | null>(null);
  const [updaterNotice, setUpdaterNotice] = useState<{ text: string; isError: boolean } | null>(null);
  const [confirmRepair, setConfirmRepair] = useState(false);
  const updaterBusyRef = useRef<'checking' | 'repairing' | null>(null);

  useEffect(() => {
    let cancelled = false;
    Promise.resolve(getUpdaterStatus())
      .then((next) => {
        if (!cancelled && next) setUpdaterStatus(next);
      })
      .catch(() => {
        // Ignore unavailable updater status in config panel
      });
    return () => {
      cancelled = true;
    };
  }, []);

  async function handleCheckForUpdates() {
    if (updaterBusyRef.current) return;
    updaterBusyRef.current = 'checking';
    setUpdaterBusy('checking');
    setUpdaterNotice(null);
    try {
      const next = await checkForUpdates();
      setUpdaterStatus(next);
      if (next.state === 'error') {
        const text = formatUpdaterStatusText(next);
        setUpdaterNotice({ text, isError: true });
      } else if (next.state === 'ready' && next.available_version) {
        setUpdaterNotice({
          text: `Actualización lista (v${next.available_version}). Cierra sesión para instalar.`,
          isError: false,
        });
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      const text = isOfflineUpdaterError(null, msg)
        ? 'Sin conexión. Puedes seguir vendiendo.'
        : msg;
      setUpdaterNotice({ text, isError: true });
    } finally {
      updaterBusyRef.current = null;
      setUpdaterBusy(null);
    }
  }

  async function handleConfirmRepair() {
    if (updaterBusyRef.current) return;
    updaterBusyRef.current = 'repairing';
    setUpdaterBusy('repairing');
    setUpdaterNotice(null);
    try {
      const next = await runRepairInstall();
      setUpdaterStatus(next);
      setConfirmRepair(false);
      if (next.state === 'error') {
        const text = next.error_message || 'No se pudo iniciar la reparación.';
        setUpdaterNotice({ text, isError: true });
        onNotify(text, true);
      } else {
        const text = 'Reparación iniciada. El POS se reiniciará al terminar.';
        setUpdaterNotice({ text, isError: false });
        onNotify(text);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setUpdaterNotice({ text: msg, isError: true });
      onNotify(msg, true);
    } finally {
      updaterBusyRef.current = null;
      setUpdaterBusy(null);
    }
  }

  async function loadLocalPrinters(notifyOnError: boolean) {
    setLoadingQueues(true);
    setQueuesError(null);
    try {
      const detected = await localPrinters();
      const list = Array.isArray(detected) ? detected : [];
      setQueues(list);
      setQueuesLoaded(true);
      if (notifyOnError && !list.length) {
        onNotify('No se detectaron impresoras locales.', true);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setQueuesError(msg);
      if (notifyOnError) onNotify(msg, true);
    } finally {
      setLoadingQueues(false);
    }
  }

  useEffect(() => {
    if (!canPrinter) return;
    let cancelled = false;
    setLoadingQueues(true);
    setQueuesError(null);
    Promise.resolve()
      .then(() => localPrinters())
      .then((detected) => {
        if (cancelled) return;
        const list = Array.isArray(detected) ? detected : [];
        setQueues(list);
        setQueuesLoaded(true);
      })
      .catch((err) => {
        if (cancelled) return;
        const msg = err instanceof Error ? err.message : String(err);
        setQueuesError(msg);
      })
      .finally(() => {
        if (!cancelled) setLoadingQueues(false);
      });
    return () => {
      cancelled = true;
    };
  }, [canPrinter]);

  useEffect(() => {
    setPrinterName(storeStatus.printerName ?? '');
    setSerialPort(storeStatus.serialPort ?? '');
    setPaperWidth(storeStatus.paperWidth === 'mm58' ? 'mm58' : 'mm80');
    setPaperWidthHint(null);
    setColumnsOverride(
      storeStatus.columnsOverride != null
        ? String(storeStatus.columnsOverride)
        : '',
    );
    setCashDrawerEnabled(storeStatus.cashDrawerEnabled);
    setServerUrl(storeStatus.serverUrl ?? '');
    if (storeStatus.labelPrinter) {
      setLabelPrinterName(storeStatus.labelPrinter.labelPrinterName ?? '');
      setLabelWidthDots(String(storeStatus.labelPrinter.widthDots));
      setLabelHeightDots(String(storeStatus.labelPrinter.heightDots));
      setLabelGapDots(String(storeStatus.labelPrinter.gapDots));
      setLabelXOffsetDots(String(storeStatus.labelPrinter.xOffsetDots));
      setLabelYOffsetDots(String(storeStatus.labelPrinter.yOffsetDots));
      setLabelRotation(String(storeStatus.labelPrinter.rotation));
      setLabelDarkness(String(storeStatus.labelPrinter.darkness));
    }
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

  async function handleHardwareProfileSelected(
    e: React.ChangeEvent<HTMLInputElement>,
  ) {
    if (!canPrinter) return;
    const file = e.target.files?.[0];
    if (!file) return;
    setImportingHardware(true);
    setHardwareNotice(null);
    try {
      const profileJson = await readFileText(file);
      const updated = await importHardwareProfile({ profileJson });
      onStatusUpdated(updated);
      const text = 'Perfil de hardware importado.';
      setHardwareNotice({ text, isError: false });
      onNotify(text);
    } catch (err) {
      const text =
        err instanceof Error
          ? err.message
          : 'Error importando perfil de hardware';
      setHardwareNotice({ text, isError: true });
      onNotify(text, true);
    } finally {
      setImportingHardware(false);
      e.target.value = '';
    }
  }

  async function handleSavePrinter(e: React.FormEvent) {
    e.preventDefault();
    if (!canPrinter) return;
    let parsedColumns: number | null = null;
    const trimmedCols = columnsOverride.trim();
    if (trimmedCols !== '') {
      const cols = parseUint(trimmedCols, { min: 24, max: 64 });
      if (!cols.ok) {
        onNotify(
          numericErrorMessage(cols.reason, 'Columnas personalizadas', '24–64'),
          true,
        );
        return;
      }
      parsedColumns = cols.value;
    }
    setSavingPrinter(true);
    try {
      const updated = await updatePrinterConfig({
        printerName: printerName.trim(),
        serialPort: serialPort.trim() || null,
        cashDrawerEnabled,
        paperWidth: paperWidth === 'mm58' ? 'mm58' : 'mm80',
        columnsOverride: parsedColumns,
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

  async function handleSaveLabelPrinter(e: React.FormEvent) {
    e.preventDefault();
    if (!canPrinter) return;

    const width = parseUint(labelWidthDots, { min: 200, max: 832 });
    if (!width.ok) {
      onNotify(
        numericErrorMessage(width.reason, 'Ancho de etiqueta', '200–832 dots'),
        true,
      );
      return;
    }
    const height = parseUint(labelHeightDots, { min: 100, max: 800 });
    if (!height.ok) {
      onNotify(
        numericErrorMessage(height.reason, 'Alto de etiqueta', '100–800 dots'),
        true,
      );
      return;
    }
    const gap = parseUint(labelGapDots, { min: 0, max: 100 });
    if (!gap.ok) {
      onNotify(
        numericErrorMessage(
          gap.reason,
          'Separación de etiqueta',
          '0–100 dots',
        ),
        true,
      );
      return;
    }
    const xOffset = parseSint(labelXOffsetDots, { min: -100, max: 100 });
    if (!xOffset.ok) {
      onNotify(
        numericErrorMessage(
          xOffset.reason,
          'Desplazamiento X',
          '-100–100 dots',
        ),
        true,
      );
      return;
    }
    const yOffset = parseSint(labelYOffsetDots, { min: -100, max: 100 });
    if (!yOffset.ok) {
      onNotify(
        numericErrorMessage(
          yOffset.reason,
          'Desplazamiento Y',
          '-100–100 dots',
        ),
        true,
      );
      return;
    }
    const rotation = parseUint(labelRotation, { min: 0, max: 3 });
    if (!rotation.ok) {
      onNotify(numericErrorMessage(rotation.reason, 'Rotación', '0–3'), true);
      return;
    }
    const darkness = parseUint(labelDarkness, { min: 0, max: 15 });
    if (!darkness.ok) {
      onNotify(numericErrorMessage(darkness.reason, 'Densidad', '0–15'), true);
      return;
    }

    setSavingLabelPrinter(true);
    try {
      const config: LabelPrinterConfigDto = {
        labelPrinterName: labelPrinterName.trim(),
        widthDots: width.value,
        heightDots: height.value,
        gapDots: gap.value,
        xOffsetDots: xOffset.value,
        yOffsetDots: yOffset.value,
        rotation: rotation.value,
        darkness: darkness.value,
      };
      const updated = await updateLabelPrinterConfig({ config });
      onStatusUpdated(updated);
      onNotify('Configuración de impresora de etiquetas guardada.');
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'Error guardando impresora de etiquetas',
        true,
      );
    } finally {
      setSavingLabelPrinter(false);
    }
  }

  async function handleTestLabelPrinter() {
    if (!canPrinter) return;
    setTestingLabelPrinter(true);
    try {
      await printLabelCalibrationTest();
      onNotify('Etiqueta de prueba de calibración enviada.');
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'Error enviando prueba de calibración',
        true,
      );
    } finally {
      setTestingLabelPrinter(false);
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
    <div className="config-layout-grid">
      {/* Store Status & Sync */}
      <div className="config-col">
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

          <div className="config-fields-grid">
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
            <div className="row">
              <select id="cfg-text-scale" value={textScale} onChange={e => {
                const value = Number(e.target.value);
                setTextScale(value);
                updateTextScale(value);
              }}>
                {textScales.map(scale => <option key={scale} value={scale}>{scale}%</option>)}
              </select>
              <button
                type="button"
                className="btn"
                onClick={() => {
                  setTextScale(100);
                  updateTextScale(100);
                }}
              >
                Restablecer (100%)
              </button>
            </div>
          </div>
        </div>

        <div className="panel" aria-label="Actualizaciones del POS">
          <div className="panel-header">
            <h2>Actualizaciones del POS</h2>
          </div>

          <div className="config-fields-grid">
            <div className="kpi-card">
              <div className="kpi-label">Versión instalada</div>
              <div className="kpi-value" style={{ fontSize: 'calc(14px * var(--pos-text-scale, 1))' }}>
                {updaterStatus ? `v${updaterStatus.current_version}` : '—'}
              </div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Versión disponible</div>
              <div className="kpi-value" style={{ fontSize: 'calc(14px * var(--pos-text-scale, 1))' }}>
                {updaterStatus?.available_version
                  ? `v${updaterStatus.available_version}`
                  : updaterStatus?.state === 'up_to_date'
                    ? 'Al día'
                    : '—'}
              </div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Última verificación</div>
              <div className="kpi-value" style={{ fontSize: 'calc(13px * var(--pos-text-scale, 1))' }}>
                {formatUpdaterTimestamp(updaterStatus?.last_checked_at ?? null)}
              </div>
            </div>
          </div>

          <div style={{ marginTop: 8, fontSize: 'calc(12px * var(--pos-text-scale, 1))' }}>
            {updaterNotice ? (
              <div
                role={updaterNotice.isError ? 'alert' : 'status'}
                className={updaterNotice.isError ? 'notice-error' : 'notice-success'}
              >
                {updaterNotice.text}
              </div>
            ) : updaterStatus?.state === 'error' ? (
              <div role="alert" className="notice-error">
                {formatUpdaterStatusText(updaterStatus)}
              </div>
            ) : updaterStatus?.state === 'disabled_unsigned' ? (
              <div className="notice-readonly">
                {formatUpdaterStatusText(updaterStatus)}
              </div>
            ) : (
              <span style={{ color: 'var(--text-muted)' }}>
                {formatUpdaterStatusText(updaterStatus)}
              </span>
            )}
          </div>

          <div className="row" style={{ marginTop: 10 }}>
            <button
              type="button"
              className="btn btn-primary"
              disabled={
                updaterBusy !== null ||
                updaterStatus?.state === 'checking' ||
                updaterStatus?.state === 'downloading' ||
                updaterStatus?.state === 'applying'
              }
              onClick={() => void handleCheckForUpdates()}
            >
              {updaterBusy === 'checking' || updaterStatus?.state === 'checking'
                ? 'Buscando…'
                : 'Buscar actualización'}
            </button>
            <button
              type="button"
              className="btn"
              disabled={
                !updaterStatus?.repair_available ||
                updaterBusy !== null ||
                updaterStatus?.state === 'applying'
              }
              onClick={() => setConfirmRepair(true)}
            >
              Reparar instalación
            </button>
          </div>

          {confirmRepair && (
            <div
              className="notice-readonly"
              role="region"
              aria-label="Confirmar reparación"
              style={{ marginTop: 10, display: 'flex', flexDirection: 'column', gap: 8 }}
            >
              <div>
                La reparación se ejecuta de forma segura con caja cerrada y sesión cerrada. ¿Deseas continuar?
              </div>
              <div className="row">
                <button
                  type="button"
                  className="btn btn-danger"
                  disabled={updaterBusy !== null}
                  onClick={() => void handleConfirmRepair()}
                >
                  {updaterBusy === 'repairing' ? 'Reparando…' : 'Confirmar reparación'}
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={updaterBusy !== null}
                  onClick={() => setConfirmRepair(false)}
                >
                  Cancelar
                </button>
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Right Column: Sync, Credentials, Supervisor PIN & Printer */}
      <div className="config-col">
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
        {canPrinter && <>
        <div className="panel">
          <div className="panel-header">
            <h2>Impresora Térmica y Cajón de Dinero</h2>
            <button
              type="button"
              className="btn"
              disabled={loadingQueues}
              onClick={() => void loadLocalPrinters(true)}
            >
              {loadingQueues ? 'Buscando...' : 'Actualizar impresoras'}
            </button>
          </div>

          <div
            style={{
              marginBottom: 8,
              fontSize: 'calc(12px * var(--pos-text-scale, 1))',
              color: queuesError ? 'var(--danger, #b91c1c)' : 'var(--text-muted)',
            }}
          >
            {loadingQueues
              ? 'Buscando impresoras locales...'
              : queuesError
                ? `No se pudieron listar impresoras: ${queuesError}`
                : queuesLoaded
                  ? `${queues.length} ${queues.length === 1 ? 'impresora detectada' : 'impresoras detectadas'}`
                  : 'Listo para detectar impresoras.'}
          </div>

          <form
            onSubmit={handleSavePrinter}
            style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
          >
            <div className="field">
              <label htmlFor="cfg-printer-name">Nombre de impresora</label>
              <select
                id="cfg-printer-name"
                value={receiptManualMode ? MANUAL_PRINTER_VALUE : printerName}
                onChange={(e) => {
                  const value = e.target.value;
                  if (value === MANUAL_PRINTER_VALUE) {
                    setReceiptManualMode(true);
                    setPaperWidthHint(null);
                    return;
                  }
                  setReceiptManualMode(false);
                  setPrinterName(value);
                  const matched = queues.find((q) => q.name === value);
                  if (
                    matched?.suggestedPaperWidth === 'mm58' ||
                    matched?.suggestedPaperWidth === 'mm80'
                  ) {
                    setPaperWidth(matched.suggestedPaperWidth);
                    setPaperWidthHint(
                      matched.suggestedPaperWidth === 'mm58'
                        ? 'Sugerido: 58 mm según el nombre de la impresora; puedes cambiarlo manualmente.'
                        : 'Sugerido: 80 mm según el nombre de la impresora; puedes cambiarlo manualmente.',
                    );
                  } else {
                    setPaperWidthHint(null);
                  }
                }}
              >
                <option value="">Seleccionar impresora...</option>
                {queues.map((queue) => (
                  <option key={queue.name} value={queue.name}>
                    {formatQueueOption(queue)}
                  </option>
                ))}
                {printerName &&
                  printerName !== 'MOCK' &&
                  !queues.some((q) => q.name === printerName) && (
                    <option value={printerName}>
                      {printerName} (guardada / sin conexión)
                    </option>
                  )}
                <option value="MOCK">MOCK (simulada)</option>
                <option value={MANUAL_PRINTER_VALUE}>
                  Otro (escribir manualmente)...
                </option>
              </select>
              {receiptManualMode && (
                <input
                  id="cfg-printer-name-manual"
                  type="text"
                  aria-label="Nombre manual de impresora de tickets"
                  value={printerName}
                  onChange={(e) => setPrinterName(e.target.value)}
                  placeholder="Ej. EPSON-TM-T20"
                  style={{ marginTop: 6 }}
                />
              )}
            </div>

            <div className="config-fields-grid">
              <div className="field">
                <label htmlFor="cfg-paper-width">Ancho de papel</label>
                <select
                  id="cfg-paper-width"
                  value={paperWidth}
                  onChange={(e) => {
                    setPaperWidth(e.target.value === 'mm58' ? 'mm58' : 'mm80');
                    setPaperWidthHint(null);
                  }}
                >
                  <option value="mm80">80 mm — 48 columnas</option>
                  <option value="mm58">58 mm — 32 columnas</option>
                </select>
                {paperWidthHint && (
                  <div
                    role="status"
                    style={{
                      marginTop: 4,
                      fontSize: 'calc(11px * var(--pos-text-scale, 1))',
                      color: 'var(--text-muted)',
                    }}
                  >
                    {paperWidthHint}
                  </div>
                )}
              </div>
              <div className="field">
                <label htmlFor="cfg-columns-override">
                  Columnas personalizadas (24–64, opcional)
                </label>
                <NumericInput
                  id="cfg-columns-override"
                  kind="uint"
                  value={columnsOverride}
                  onValueChange={setColumnsOverride}
                  placeholder="Automático"
                />
              </div>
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
              <button type="button" className="btn" disabled={savingPrinter}
                onClick={async () => {
                  try {
                    await protectedInvoke('test_receipt_printer');
                    onNotify('Prueba enviada a la impresora guardada.');
                  } catch (e) { onNotify(String(e), true); }
                }}>Probar impresora guardada</button>
            </div>
          </form>

          <div
            className="field"
            style={{
              marginTop: 12,
              paddingTop: 10,
              borderTop: '1px solid var(--border, #e5e7eb)',
            }}
          >
            <label htmlFor="cfg-hardware-profile-file">
              Importar perfil de hardware (.json)
            </label>
            <input
              id="cfg-hardware-profile-file"
              type="file"
              accept=".json,application/json"
              onChange={(e) => void handleHardwareProfileSelected(e)}
              disabled={importingHardware}
            />
            {hardwareNotice && (
              <div
                role={hardwareNotice.isError ? 'alert' : 'status'}
                className={
                  hardwareNotice.isError ? 'notice-error' : 'notice-success'
                }
                style={{ marginTop: 6 }}
              >
                {hardwareNotice.text}
              </div>
            )}
          </div>
        </div>

        <div className="panel">
          <div className="panel-header">
            <h2>Impresora de etiquetas (50×25 mm)</h2>
          </div>

          <form
            onSubmit={handleSaveLabelPrinter}
            style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
          >
            <div className="field">
              <label htmlFor="cfg-label-printer-name">
                Nombre de impresora de etiquetas
              </label>
              <select
                id="cfg-label-printer-name"
                value={
                  labelManualMode ? MANUAL_PRINTER_VALUE : labelPrinterName
                }
                onChange={(e) => {
                  const value = e.target.value;
                  if (value === MANUAL_PRINTER_VALUE) {
                    setLabelManualMode(true);
                    return;
                  }
                  setLabelManualMode(false);
                  setLabelPrinterName(value);
                }}
              >
                <option value="">Seleccionar impresora...</option>
                {queues.map((queue) => (
                  <option key={queue.name} value={queue.name}>
                    {formatQueueOption(queue)}
                  </option>
                ))}
                {labelPrinterName &&
                  labelPrinterName !== 'MOCK' &&
                  !queues.some((q) => q.name === labelPrinterName) && (
                    <option value={labelPrinterName}>
                      {labelPrinterName} (guardada / sin conexión)
                    </option>
                  )}
                <option value="MOCK">MOCK (simulada)</option>
                <option value={MANUAL_PRINTER_VALUE}>
                  Otro (escribir manualmente)...
                </option>
              </select>
              {labelManualMode && (
                <input
                  id="cfg-label-printer-name-manual"
                  type="text"
                  aria-label="Nombre manual de impresora de etiquetas"
                  value={labelPrinterName}
                  onChange={(e) => setLabelPrinterName(e.target.value)}
                  placeholder="Ej. ZEBRA-LP2824"
                  style={{ marginTop: 6 }}
                />
              )}
            </div>

            <div className="config-fields-grid">
              <div className="field">
                <label htmlFor="cfg-label-width-dots">Ancho (200–832 puntos)</label>
                <NumericInput
                  id="cfg-label-width-dots"
                  kind="uint"
                  value={labelWidthDots}
                  onValueChange={setLabelWidthDots}
                />
              </div>
              <div className="field">
                <label htmlFor="cfg-label-height-dots">Alto (100–800 puntos)</label>
                <NumericInput
                  id="cfg-label-height-dots"
                  kind="uint"
                  value={labelHeightDots}
                  onValueChange={setLabelHeightDots}
                />
              </div>
              <div className="field">
                <label htmlFor="cfg-label-gap-dots">Separación (0–100 puntos)</label>
                <NumericInput
                  id="cfg-label-gap-dots"
                  kind="uint"
                  value={labelGapDots}
                  onValueChange={setLabelGapDots}
                />
              </div>
            </div>

            <div className="config-fields-grid">
              <div className="field">
                <label htmlFor="cfg-label-x-offset">
                  Desplazamiento X (-100–100 puntos)
                </label>
                <NumericInput
                  id="cfg-label-x-offset"
                  kind="sint"
                  value={labelXOffsetDots}
                  onValueChange={setLabelXOffsetDots}
                />
              </div>
              <div className="field">
                <label htmlFor="cfg-label-y-offset">
                  Desplazamiento Y (-100–100 puntos)
                </label>
                <NumericInput
                  id="cfg-label-y-offset"
                  kind="sint"
                  value={labelYOffsetDots}
                  onValueChange={setLabelYOffsetDots}
                />
              </div>
            </div>
            <div
              style={{
                fontSize: 'calc(11px * var(--pos-text-scale, 1))',
                color: 'var(--text-muted)',
              }}
            >
              R2: -X mueve a la izquierda (lejos del borde derecho); +Y mueve hacia abajo (lejos del borde superior). Imprime etiqueta de calibración para verificar el marco.
            </div>

            <div className="config-fields-grid">
              <div className="field">
                <label htmlFor="cfg-label-rotation">Rotación</label>
                <select
                  id="cfg-label-rotation"
                  value={labelRotation}
                  onChange={(e) => setLabelRotation(e.target.value)}
                >
                  <option value="0">0°</option>
                  <option value="1">90°</option>
                  <option value="2">180°</option>
                  <option value="3">270°</option>
                </select>
              </div>
              <div className="field">
                <label htmlFor="cfg-label-darkness">Densidad (0–15)</label>
                <NumericInput
                  id="cfg-label-darkness"
                  kind="uint"
                  value={labelDarkness}
                  onValueChange={setLabelDarkness}
                />
              </div>
            </div>

            <div className="row">
              <button
                type="submit"
                className="btn btn-success"
                disabled={savingLabelPrinter}
              >
                {savingLabelPrinter
                  ? 'Guardando...'
                  : 'Guardar impresora de etiquetas'}
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => void handleTestLabelPrinter()}
                disabled={testingLabelPrinter}
              >
                {testingLabelPrinter ? 'Enviando...' : 'Probar calibración'}
              </button>
            </div>
          </form>
        </div>
        </>}
      </div>
    </div>
  );
};
