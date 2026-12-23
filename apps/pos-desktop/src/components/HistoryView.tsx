import React, { useEffect, useRef, useState } from 'react';
import { getSaleDetail, listSalesHistory } from '../lib/ipc';
import {
  formatCents,
  formatLocalTime,
  paymentMethodLabel,
  todayLocalIso,
} from '../lib/format';
import type { SaleDetailDto, SaleSummaryDto } from '../types/pos';

export interface HistoryViewProps {
  isOpen: boolean;
  onClose: () => void;
  onNotify: (text: string, isError?: boolean) => void;
}

export const HistoryView: React.FC<HistoryViewProps> = ({
  isOpen,
  onClose,
  onNotify,
}) => {
  const [selectedDate, setSelectedDate] = useState<string>(() => todayLocalIso());
  const [sales, setSales] = useState<SaleSummaryDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [selectedTicketId, setSelectedTicketId] = useState<string | null>(null);
  const [selectedDetail, setSelectedDetail] = useState<SaleDetailDto | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);

  const listContainerRef = useRef<HTMLDivElement | null>(null);
  const rowRefs = useRef<Map<string, HTMLTableRowElement>>(new Map());
  const detailRequestSeqRef = useRef(0);

  async function loadHistory(dateIso: string) {
    setLoading(true);
    detailRequestSeqRef.current += 1;
    setDetailLoading(false);
    try {
      const list = await listSalesHistory({
        dateIso,
        includeArchive: false,
        limit: 500,
      });
      setSales(list);
      setSelectedTicketId(null);
      setSelectedDetail(null);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error cargando historial de ventas',
        true,
      );
    } finally {
      setLoading(false);
    }
  }

  async function handleSelectSale(ticketId: string) {
    const requestSeq = ++detailRequestSeqRef.current;
    setSelectedTicketId(ticketId);
    setDetailLoading(true);
    try {
      const detail = await getSaleDetail({ ticketId });
      if (requestSeq !== detailRequestSeqRef.current) return;
      setSelectedDetail(detail);
    } catch (err) {
      if (requestSeq !== detailRequestSeqRef.current) return;
      setSelectedDetail(null);
      onNotify(
        err instanceof Error ? err.message : 'Error cargando detalle de venta',
        true,
      );
    } finally {
      if (requestSeq === detailRequestSeqRef.current) {
        setDetailLoading(false);
      }
    }
  }

  function handleModalKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    if (
      e.target instanceof HTMLElement &&
      ['INPUT', 'SELECT', 'TEXTAREA'].includes(e.target.tagName)
    ) {
      return;
    }
    if (sales.length === 0) return;
    e.preventDefault();
    const currentIdx = sales.findIndex((s) => s.ticketId === selectedTicketId);
    const nextIdx =
      e.key === 'ArrowDown'
        ? currentIdx < 0
          ? 0
          : Math.min(currentIdx + 1, sales.length - 1)
        : currentIdx < 0
          ? sales.length - 1
          : Math.max(currentIdx - 1, 0);
    const nextSale = sales[nextIdx];
    if (!nextSale) return;
    void handleSelectSale(nextSale.ticketId);
    rowRefs.current.get(nextSale.ticketId)?.scrollIntoView?.({ block: 'nearest' });
  }

  useEffect(() => {
    if (!isOpen) return;
    listContainerRef.current?.focus();
  }, [isOpen]);

  useEffect(() => {
    if (!isOpen) return;
    void loadHistory(selectedDate);
  }, [isOpen, selectedDate]);

  if (!isOpen) {
    return null;
  }

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Historial de Ventas del Día"
    >
      <div className="modal-card wide" onKeyDown={handleModalKeyDown}>
        <div className="panel-header">
          <h2>Historial de Ventas del Día</h2>
          <div className="row">
            <input
              type="date"
              aria-label="Fecha del historial"
              value={selectedDate}
              onChange={(e) => setSelectedDate(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  listContainerRef.current?.focus();
                }
              }}
            />
            <button
              type="button"
              className="btn"
              onClick={() => void loadHistory(selectedDate)}
              disabled={loading}
            >
              Actualizar
            </button>
            <button type="button" className="btn" onClick={onClose}>
              Cerrar
            </button>
          </div>
        </div>

        <div className="history-modal-grid">
          <div
            ref={listContainerRef}
            tabIndex={0}
            className="pos-table-wrap history-list-wrap"
            aria-label="Lista de ventas del día"
            style={{ maxHeight: 420 }}
          >
            <table className="pos-table">
              <thead>
                <tr>
                  <th>Hora</th>
                  <th>Folio</th>
                  <th className="num">Prendas</th>
                  <th className="num">Total</th>
                </tr>
              </thead>
              <tbody>
                {sales.length === 0 ? (
                  <tr>
                    <td
                      colSpan={4}
                      style={{
                        textAlign: 'center',
                        color: 'var(--text-muted)',
                        padding: 16,
                      }}
                    >
                      No hay ventas registradas para esta fecha.
                    </td>
                  </tr>
                ) : (
                  sales.map((sale) => (
                    <tr
                      key={sale.ticketId}
                      ref={(el) => {
                        if (el) {
                          rowRefs.current.set(sale.ticketId, el);
                        } else {
                          rowRefs.current.delete(sale.ticketId);
                        }
                      }}
                      className={
                        selectedTicketId === sale.ticketId ? 'selected' : ''
                      }
                      style={{ cursor: 'pointer' }}
                      onClick={() => void handleSelectSale(sale.ticketId)}
                    >
                      <td>{formatLocalTime(sale.createdAt)}</td>
                      <td style={{ fontWeight: 700 }}>{sale.folio}</td>
                      <td className="num">{sale.itemCount}</td>
                      <td className="num" style={{ fontWeight: 700 }}>
                        {formatCents(sale.totalCents)}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>

          <div
            className="panel"
            style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
          >
            {detailLoading ? (
              <div style={{ color: 'var(--text-muted)' }}>
                Cargando detalle...
              </div>
            ) : selectedDetail ? (
              <>
                <div className="kpi-card">
                  <div className="kpi-label">Detalle de Venta</div>
                  <div style={{ fontWeight: 700, fontSize: 'calc(15px * var(--pos-text-scale, 1))' }}>
                    Folio: {selectedDetail.folio}
                  </div>
                  <div
                    style={{
                      fontSize: 'calc(12px * var(--pos-text-scale, 1))',
                      color: 'var(--text-muted)',
                      marginTop: 4,
                    }}
                  >
                    Hora: {formatLocalTime(selectedDetail.createdAt)} · Cajero:{' '}
                    {selectedDetail.cashierName}
                  </div>
                </div>

                <div className="pos-table-wrap" style={{ maxHeight: 220 }}>
                  <table className="pos-table">
                    <thead>
                      <tr>
                        <th>Prenda</th>
                        <th className="num">Cant.</th>
                        <th className="num">Precio</th>
                        <th className="num">Importe</th>
                      </tr>
                    </thead>
                    <tbody>
                      {selectedDetail.items.map((item) => (
                        <tr key={`${item.productId}-${item.barcode}`}>
                          <td>{item.name}</td>
                          <td className="num">{item.qty}</td>
                          <td className="num">
                            {formatCents(item.unitPriceCents)}
                          </td>
                          <td className="num">
                            {formatCents(item.lineTotalCents)}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>

                <div className="kpi-card">
                  <div className="kpi-label" style={{ marginBottom: 4 }}>
                    Desglose de Pagos
                  </div>
                  <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
                    {selectedDetail.payments.map((payment, idx) => (
                      <div
                        key={`${payment.method}-${idx}`}
                        style={{
                          display: 'flex',
                          justifyContent: 'space-between',
                          fontSize: 'calc(12px * var(--pos-text-scale, 1))',
                        }}
                      >
                        <span>
                          {paymentMethodLabel(payment.method)}
                          {payment.reference ? ` · Ref: ${payment.reference}` : ''}
                        </span>
                        <strong style={{ fontVariantNumeric: 'tabular-nums' }}>
                          {formatCents(payment.amountCents)}
                        </strong>
                      </div>
                    ))}
                  </div>
                  <div
                    style={{
                      display: 'flex',
                      justifyContent: 'space-between',
                      marginTop: 6,
                      paddingTop: 6,
                      borderTop: '1px solid var(--border)',
                      fontWeight: 700,
                    }}
                  >
                    <span>Total</span>
                    <span>{formatCents(selectedDetail.totalCents)}</span>
                  </div>
                </div>
              </>
            ) : (
              <div style={{ color: 'var(--text-muted)' }}>
                Selecciona una venta de la lista para ver el detalle.
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
