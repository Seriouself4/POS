import { actions } from '../lib/actions';
import React, { useEffect, useState } from 'react';
import { closeCorte, getCorteSummary } from '../lib/ipc';
import {
  formatCents,
  parseStrictPesosToCents,
  paymentMethodLabel,
} from '../lib/format';
import { PAYMENT_METHODS, PaymentMethodIcon } from '../lib/paymentMethods';
import { NumericInput } from './NumericInput';
import type { CorteSummaryDto, PaymentMethod } from '../types/pos';

interface CorteViewProps {
  cashierName: string;
  onNotify: (msg: string, isError?: boolean) => void;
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
}) => {
  const [dateIso, setDateIso] = useState('');
  const [summary, setSummary] = useState<CorteSummaryDto | null>(null);
  const [countedInput, setCountedInput] = useState('0.00');
  const [notes, setNotes] = useState('');
  const [submitting, setSubmitting] = useState(false);

  async function loadSummary(date?: string) {
    try {
      const res = await getCorteSummary({
        dateIso: date?.trim() ? date.trim() : null,
      });
      setSummary(res);
      setCountedInput((res.expectedDrawerCents / 100).toFixed(2));
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error cargando resumen de corte',
        true,
      );
    }
  }

  useEffect(() => {
    void loadSummary();
  }, []);

  async function handleCloseCorte(e: React.FormEvent) {
    e.preventDefault();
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
      await loadSummary(dateIso || summary.date);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al cerrar el corte',
        true,
      );
    } finally {
      setSubmitting(false);
    }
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
          <div className="row">
            <input
              type="date"
              aria-label="Fecha del corte"
              value={dateIso}
              onChange={(e) => {
                setDateIso(e.target.value);
                void loadSummary(e.target.value);
              }}
            />
            <button
              type="button"
              className="btn"
              onClick={() => void loadSummary(dateIso)}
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
              <div className="kpi-card corte-expected-card">
                <div className="kpi-label">Efectivo Esperado en Caja</div>
                <div
                  className="kpi-value"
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
    </div>
  );
};
