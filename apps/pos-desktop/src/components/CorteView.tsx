import { actions } from '../lib/actions';
import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  closeCorte,
  getCorteSummary,
  getStoreStatus,
  listStores,
  recordNextShiftFloat,
} from '../lib/ipc';
import {
  formatCents,
  parseStrictPesosToCents,
  paymentMethodLabel,
} from '../lib/format';
import { PAYMENT_METHODS, PaymentMethodIcon } from '../lib/paymentMethods';
import { NumericInput } from './NumericInput';
import type { CorteSummaryDto, PaymentMethod } from '../types/pos';

export interface CorteViewProps {
  cashierName: string;
  onNotify: (msg: string, isError?: boolean) => void;
  isAdmin?: boolean;
  localStoreId?: string | null;
  localStoreName?: string | null;
  stores?: Array<{ id: string; name: string }>;
  pendingFondoCorte?: { corteId: string; date: string } | null;
  onCorteClosed?: (corteId: string, date: string) => void;
  onPendingFondoResolved?: () => void;
}

function getMethodTotals(summary: CorteSummaryDto, method: PaymentMethod) {
  switch (method) {
    case 'cash': {
      const salesCents = summary.cashCents;
      const layawayCents = summary.layawayCashCents ?? 0;
      const totalCents = summary.totalCashCents ?? salesCents + layawayCents;
      return { salesCents, layawayCents, totalCents };
    }
    case 'card': {
      const salesCents = summary.cardCents;
      const layawayCents = summary.layawayCardCents ?? 0;
      const totalCents = summary.totalCardCents ?? salesCents + layawayCents;
      return { salesCents, layawayCents, totalCents };
    }
    case 'transfer': {
      const salesCents = summary.transferCents;
      const layawayCents = summary.layawayTransferCents ?? 0;
      const totalCents = summary.totalTransferCents ?? salesCents + layawayCents;
      return { salesCents, layawayCents, totalCents };
    }
    case 'voucher': {
      const salesCents = summary.voucherCents;
      const layawayCents = summary.layawayVoucherCents ?? 0;
      const totalCents = summary.totalVoucherCents ?? salesCents + layawayCents;
      return { salesCents, layawayCents, totalCents };
    }
  }
}

export const CorteView: React.FC<CorteViewProps> = ({
  cashierName,
  onNotify,
  isAdmin = false,
  localStoreId,
  localStoreName,
  stores,
  pendingFondoCorte,
  onCorteClosed,
  onPendingFondoResolved,
}) => {
  const [dateIso, setDateIso] = useState('');
  const [summary, setSummary] = useState<CorteSummaryDto | null>(null);
  const [countedInput, setCountedInput] = useState('0.00');
  const [notes, setNotes] = useState('');
  const [submitting, setSubmitting] = useState(false);

  const [fetchedStores, setFetchedStores] = useState<
    Array<{ id: string; name: string }>
  >([]);
  const [detectedLocalStoreId, setDetectedLocalStoreId] = useState<
    string | null
  >(null);
  const [detectedLocalStoreName, setDetectedLocalStoreName] = useState<
    string | null
  >(null);
  const [selectedStoreId, setSelectedStoreId] = useState(localStoreId ?? '');

  const [localPendingFondo, setLocalPendingFondo] = useState<{
    corteId: string;
    date: string;
  } | null>(null);
  const [fondoInput, setFondoInput] = useState('0.00');
  const [fondoError, setFondoError] = useState<string | null>(null);
  const [fondoSubmitting, setFondoSubmitting] = useState(false);

  const summaryReqIdRef = useRef(0);
  const fondoInputRef = useRef<HTMLInputElement | null>(null);

  const effectiveLocalStoreId = localStoreId ?? detectedLocalStoreId;
  const effectiveLocalStoreName = localStoreName ?? detectedLocalStoreName;

  const availableStores = useMemo(() => {
    const base = stores ?? fetchedStores;
    if (
      effectiveLocalStoreId &&
      !base.some((s) => s.id === effectiveLocalStoreId)
    ) {
      return [
        {
          id: effectiveLocalStoreId,
          name: effectiveLocalStoreName ?? 'Sucursal local',
        },
        ...base,
      ];
    }
    return base;
  }, [stores, fetchedStores, effectiveLocalStoreId, effectiveLocalStoreName]);

  const activePendingFondo = pendingFondoCorte ?? localPendingFondo;

  const isRemoteStore = Boolean(
    isAdmin &&
      selectedStoreId &&
      effectiveLocalStoreId &&
      selectedStoreId !== effectiveLocalStoreId,
  );

  useEffect(() => {
    if (!isAdmin) return;
    let active = true;
    if (stores === undefined) {
      Promise.resolve(listStores())
        .then((list) => {
          if (active && Array.isArray(list)) {
            setFetchedStores(list.map((s) => ({ id: s.id, name: s.name })));
          }
        })
        .catch(() => {
          // Offline or unavailable: keep local store view clean.
        });
    }
    if (!localStoreId) {
      Promise.resolve(getStoreStatus())
        .then((status) => {
          if (active && status?.storeId) {
            setDetectedLocalStoreId(status.storeId);
            setDetectedLocalStoreName(status.storeName ?? null);
          }
        })
        .catch(() => {
          // Ignore status lookup failures.
        });
    }
    return () => {
      active = false;
    };
  }, [isAdmin, stores, localStoreId]);

  useEffect(() => {
    if (!isAdmin) return;
    if (selectedStoreId) return;
    if (effectiveLocalStoreId) {
      setSelectedStoreId(effectiveLocalStoreId);
    } else if (availableStores.length > 0) {
      setSelectedStoreId(availableStores[0].id);
    }
  }, [isAdmin, selectedStoreId, effectiveLocalStoreId, availableStores]);

  useEffect(() => {
    if (activePendingFondo) {
      setFondoError(null);
      fondoInputRef.current?.focus();
    }
  }, [activePendingFondo?.corteId, activePendingFondo?.date]);

  async function loadSummary(date?: string, storeId?: string) {
    const reqId = ++summaryReqIdRef.current;
    try {
      const targetStoreId = storeId?.trim() || undefined;
      const args: { dateIso?: string | null; storeId?: string | null } = {
        dateIso: date?.trim() ? date.trim() : null,
      };
      if (targetStoreId) {
        args.storeId = targetStoreId;
      }
      const res = await getCorteSummary(args);
      if (reqId !== summaryReqIdRef.current) return;
      setSummary(res);
      setCountedInput((res.expectedDrawerCents / 100).toFixed(2));
    } catch (err) {
      if (reqId !== summaryReqIdRef.current) return;
      onNotify(
        err instanceof Error ? err.message : 'Error cargando resumen de corte',
        true,
      );
    }
  }

  useEffect(() => {
    void loadSummary(undefined, selectedStoreId || undefined);
  }, []);

  async function handleCloseCorte(e: React.FormEvent) {
    e.preventDefault();
    if (isRemoteStore) return;
    if (!summary) {
      onNotify('Espera a que cargue el resumen de corte antes de cerrar.', true);
      return;
    }
    const countedCashCents = parseStrictPesosToCents(countedInput);
    if (countedCashCents === null) {
      onNotify(
        'Efectivo contado en caja: ingresa un monto numérico válido (0.00–9999999.99).',
        true,
      );
      return;
    }
    setSubmitting(true);
    try {
      const closed = await closeCorte({
        countedCashCents,
        notes: notes.trim() || null,
        cashierName,
        dateIso: summary.date,
      });
      onNotify(
        `Corte cerrado. Diferencia: ${formatCents(closed.differenceCents)}`,
      );
      onCorteClosed?.(closed.id, summary.date);
      setFondoInput('0.00');
      setFondoError(null);
      setLocalPendingFondo({ corteId: closed.id, date: summary.date });
      await loadSummary(dateIso || summary.date, selectedStoreId || undefined);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al cerrar el corte',
        true,
      );
    } finally {
      setSubmitting(false);
    }
  }

  async function handleSaveFondo(e: React.FormEvent) {
    e.preventDefault();
    if (!activePendingFondo) return;
    const cents = parseStrictPesosToCents(fondoInput);
    if (cents === null || cents < 0) {
      setFondoError(
        'Ingresa un monto numérico válido igual o mayor a $0.00 (0.00–9999999.99).',
      );
      return;
    }
    setFondoError(null);
    setFondoSubmitting(true);
    try {
      await recordNextShiftFloat({
        sourceCorteId: activePendingFondo.corteId,
        sourceCorteDate: activePendingFondo.date,
        openingCashCents: cents,
      });
      setLocalPendingFondo(null);
      onPendingFondoResolved?.();
      onNotify(`Fondo de caja registrado: ${formatCents(cents)}`);
      await loadSummary(
        dateIso || activePendingFondo.date,
        selectedStoreId || undefined,
      );
    } catch (err) {
      setFondoError(
        err instanceof Error
          ? err.message
          : 'Error al guardar el fondo de caja',
      );
    } finally {
      setFondoSubmitting(false);
    }
  }

  function handleSkipFondo() {
    if (!isAdmin) return;
    setFondoError(null);
    setLocalPendingFondo(null);
    onPendingFondoResolved?.();
  }

  const combinedReceiptsCents = summary
    ? (summary.combinedReceiptsCents ??
      summary.salesTotalCents + summary.layawayDepositsCents)
    : 0;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      <div className="panel">
        <div className="panel-header">
          <h2>Corte de Caja ({actions.F5})</h2>
          <div className="row" style={{ alignItems: 'flex-end' }}>
            {isAdmin && availableStores.length > 0 && (
              <div className="field">
                <label htmlFor="corte-store-select">Sucursal</label>
                <select
                  id="corte-store-select"
                  aria-label="Sucursal"
                  value={selectedStoreId}
                  onChange={(e) => {
                    const nextStoreId = e.target.value;
                    setSelectedStoreId(nextStoreId);
                    void loadSummary(dateIso, nextStoreId);
                  }}
                >
                  {availableStores.map((store) => (
                    <option key={store.id} value={store.id}>
                      {effectiveLocalStoreId &&
                      store.id === effectiveLocalStoreId
                        ? `${store.name} (Local)`
                        : store.name}
                    </option>
                  ))}
                </select>
              </div>
            )}
            <div className="field">
              <label htmlFor="corte-date-input">Fecha del corte</label>
              <input
                id="corte-date-input"
                type="date"
                aria-label="Fecha del corte"
                value={dateIso}
                onChange={(e) => {
                  setDateIso(e.target.value);
                  void loadSummary(
                    e.target.value,
                    selectedStoreId || undefined,
                  );
                }}
              />
            </div>
            <button
              type="button"
              className="btn"
              onClick={() =>
                void loadSummary(dateIso, selectedStoreId || undefined)
              }
            >
              Actualizar
            </button>
          </div>
        </div>

        {summary ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div className="kpi-card corte-combined-card">
              <div className="kpi-label">
                Total cobrado (Ventas + Apartados)
              </div>
              <div className="kpi-value corte-combined-value">
                {formatCents(combinedReceiptsCents)}
              </div>
              <div className="corte-combined-subtitle">
                Incluye ventas completadas y cobros de apartados del día.
                Excluye diferencias de cambios.
              </div>
            </div>

            <div className="grid-4 corte-summary-grid">
              <div className="kpi-card">
                <div className="kpi-label">Fecha</div>
                <div className="kpi-value">{summary.date}</div>
              </div>
              <div className="kpi-card">
                <div className="kpi-label">Ventas ({summary.salesCount})</div>
                <div className="kpi-value">
                  {formatCents(summary.salesTotalCents)}
                </div>
              </div>
              <div className="kpi-card">
                <div className="kpi-label">Cobros de Apartados</div>
                <div className="kpi-value">
                  {formatCents(summary.layawayDepositsCents)}
                </div>
              </div>
              <div className="kpi-card">
                <div className="kpi-label">Neto Cambios</div>
                <div className="kpi-value">
                  {formatCents(summary.exchangesNetCents)}
                </div>
              </div>
              <div
                className="kpi-card"
                data-testid="corte-opening-cash-card"
              >
                <div className="kpi-label">Fondo de caja inicial</div>
                <div className="kpi-value" data-testid="corte-opening-cash">
                  {formatCents(summary.openingCashCents ?? 0)}
                </div>
              </div>
              <div
                className="kpi-card corte-expected-card"
                data-testid="corte-expected-drawer-card"
              >
                <div className="kpi-label">Efectivo Esperado en Caja</div>
                <div
                  className="kpi-value"
                  data-testid="corte-expected-drawer"
                  style={{ color: 'var(--accent-blue)' }}
                >
                  {formatCents(summary.expectedDrawerCents)}
                </div>
              </div>
            </div>

            <div
              className="grid-4 corte-method-grid"
              role="region"
              aria-label="Cobros por método de pago"
            >
              {PAYMENT_METHODS.map((method) => {
                const { salesCents, layawayCents, totalCents } =
                  getMethodTotals(summary, method);
                const label = paymentMethodLabel(method);
                return (
                  <div
                    key={method}
                    className="kpi-card corte-method-card"
                    data-testid={`corte-method-${method}`}
                  >
                    <div className="kpi-label corte-method-header">
                      <PaymentMethodIcon method={method} size={16} />
                      <span>{label}</span>
                    </div>
                    <div className="corte-method-scope">Todos los cobros</div>
                    <div className="kpi-value">{formatCents(totalCents)}</div>
                    <div className="corte-method-breakdown">
                      <span>Ventas: {formatCents(salesCents)}</span>
                      <span>Apartados: {formatCents(layawayCents)}</span>
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        ) : (
          <div style={{ color: 'var(--text-muted)' }}>Cargando resumen...</div>
        )}
      </div>

      {!isRemoteStore && (
        <div className="panel">
          <div className="panel-header">
            <h2>Cerrar Corte del Día</h2>
          </div>
          <form
            onSubmit={handleCloseCorte}
            className="row"
            style={{ alignItems: 'flex-end' }}
          >
            <div className="field">
              <label htmlFor="corte-counted">Efectivo contado en caja ($)</label>
              <NumericInput
                id="corte-counted"
                kind="money"
                value={countedInput}
                onValueChange={setCountedInput}
                style={{ width: '16ch' }}
              />
            </div>
            <div className="field" style={{ flex: 1, minWidth: 220 }}>
              <label htmlFor="corte-notes">Notas / Observaciones</label>
              <input
                id="corte-notes"
                type="text"
                value={notes}
                onChange={(e) => setNotes(e.target.value)}
                placeholder="Ej. Turno vespertino sin novedades"
              />
            </div>
            <button
              type="submit"
              className="btn btn-success"
              disabled={submitting || !summary}
            >
              {submitting ? 'Cerrando...' : 'Cerrar Corte'}
            </button>
          </form>
        </div>
      )}

      {activePendingFondo && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="fondo-modal-title"
          onKeyDown={(e) => {
            if (e.key === 'Escape' && isAdmin && !fondoSubmitting) {
              handleSkipFondo();
            }
          }}
        >
          <div className="modal-card narrow">
            <div className="panel-header">
              <h2 id="fondo-modal-title">Fondo de caja</h2>
            </div>
            <form onSubmit={handleSaveFondo} className="discount-modal-body">
              <p style={{ margin: 0 }}>
                {isAdmin
                  ? 'El corte de caja se cerró correctamente. Puedes capturar el Fondo de caja para la próxima apertura o continuar y registrarlo más tarde.'
                  : 'El corte de caja se cerró correctamente. Registra el efectivo que quedará como Fondo de caja para la próxima apertura (se permite $0.00).'}
              </p>

              <div className="field">
                <label htmlFor="fondo-caja-input">
                  Fondo de caja para mañana ($ MXN)
                </label>
                <div className="row">
                  <NumericInput
                    ref={fondoInputRef}
                    id="fondo-caja-input"
                    kind="money"
                    value={fondoInput}
                    onValueChange={(val) => {
                      setFondoInput(val);
                      if (fondoError) setFondoError(null);
                    }}
                    style={{ flex: 1 }}
                  />
                  <button
                    type="button"
                    className="btn"
                    onClick={() => {
                      setFondoInput('0.00');
                      setFondoError(null);
                    }}
                    disabled={fondoSubmitting}
                  >
                    Usar $0.00
                  </button>
                </div>
                <span className="muted-note">
                  Se permite $0.00 o cualquier monto mayor o igual a cero.
                </span>
              </div>

              {fondoError && (
                <div className="layaway-modal-error" role="alert">
                  {fondoError}
                </div>
              )}

              {isAdmin ? (
                <div className="layaway-info-banner">
                  Permiso de administrador: puedes omitir este paso por ahora y
                  continuar sin bloquear el cierre.
                </div>
              ) : (
                <div className="layaway-warning-banner">
                  Debes registrar el Fondo de caja antes de cerrar la aplicación
                  o cerrar sesión.
                </div>
              )}

              <div className="discount-modal-footer">
                {isAdmin && (
                  <button
                    type="button"
                    className="btn"
                    onClick={handleSkipFondo}
                    disabled={fondoSubmitting}
                  >
                    Omitir por ahora
                  </button>
                )}
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={fondoSubmitting}
                >
                  {fondoSubmitting ? 'Guardando...' : 'Guardar fondo de caja'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
};
