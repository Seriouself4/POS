import { actions } from '../lib/actions';
import React, { useEffect, useState } from 'react';
import { closeCorte, getCorteSummary } from '../lib/ipc';
import { formatCents, parsePesosToCents } from '../lib/format';
import type { CorteSummaryDto } from '../types/pos';

interface CorteViewProps {
  cashierName: string;
  onNotify: (msg: string, isError?: boolean) => void;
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
    const countedCashCents = parsePesosToCents(countedInput);
    if (countedCashCents < 0) {
      onNotify('El efectivo contado no puede ser negativo.', true);
      return;
    }
    setSubmitting(true);
    try {
      const closed = await closeCorte({
        countedCashCents,
        notes: notes.trim() || null,
        cashierName,
      });
      onNotify(
        `Corte cerrado. Diferencia: ${formatCents(closed.differenceCents)}`,
      );
      await loadSummary(dateIso);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al cerrar el corte',
        true,
      );
    } finally {
      setSubmitting(false);
    }
  }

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
          <div className="grid-4">
            <div className="kpi-card">
              <div className="kpi-label">Fecha</div>
              <div className="kpi-value">{summary.date}</div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Ventas ({summary.salesCount})</div>
              <div className="kpi-value">{formatCents(summary.salesTotalCents)}</div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Efectivo</div>
              <div className="kpi-value">{formatCents(summary.cashCents)}</div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Tarjeta</div>
              <div className="kpi-value">{formatCents(summary.cardCents)}</div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Transferencia</div>
              <div className="kpi-value">{formatCents(summary.transferCents)}</div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">VALETODO</div>
              <div className="kpi-value">{formatCents(summary.voucherCents)}</div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Abonos Apartados</div>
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
            <div className="kpi-card">
              <div className="kpi-label">Efectivo Esperado en Caja</div>
              <div className="kpi-value" style={{ color: 'var(--accent-blue)' }}>
                {formatCents(summary.expectedDrawerCents)}
              </div>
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
        <form onSubmit={handleCloseCorte} className="row" style={{ alignItems: 'flex-end' }}>
          <div className="field">
            <label htmlFor="corte-counted">Efectivo contado en caja ($)</label>
            <input
              id="corte-counted"
              type="text"
              value={countedInput}
              onChange={(e) => setCountedInput(e.target.value)}
              style={{ width: 160 }}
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
          <button type="submit" className="btn btn-success" disabled={submitting}>
            {submitting ? 'Cerrando...' : 'Cerrar Corte'}
          </button>
        </form>
      </div>
    </div>
  );
};
