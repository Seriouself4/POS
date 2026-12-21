import React, { useEffect, useId } from 'react';
import { formatCents, formatLocalTime, paymentMethodLabel } from '../lib/format';
import {
  getPaymentMethodLabel,
  PaymentMethodIcon,
} from '../lib/paymentMethods';
import type { LayawayDetailDto, LayawayDto, PaymentMethod } from '../types/pos';

export interface LayawayDetailModalProps {
  open: boolean;
  detail: LayawayDetailDto | null;
  loading: boolean;
  error?: string | null;
  onClose: () => void;
  onRetry?: () => void;
}

export function getLayawayStatusBadge(layaway: LayawayDto): {
  label: string;
  className: string;
} {
  if (layaway.status === 'paid') {
    return {
      label: 'Liquidado',
      className: 'layaway-status-badge status-paid',
    };
  }
  if (layaway.status === 'cancelled') {
    if (layaway.closedReason === 'expired_return') {
      return {
        label: 'Devuelto a piso (>60 días)',
        className: 'layaway-status-badge status-expired-return',
      };
    }
    return {
      label: 'Cancelado',
      className: 'layaway-status-badge status-cancelled',
    };
  }
  if (layaway.isOverdue60d) {
    return {
      label: 'Vencido (>60 días)',
      className: 'layaway-status-badge status-overdue',
    };
  }
  return {
    label: 'Activo',
    className: 'layaway-status-badge status-open',
  };
}

function stockEffectLabel(effect?: string | null): string {
  switch (effect) {
    case 'reservation_released':
      return 'Reservación liberada (sin cambio en existencia física)';
    case 'restored_deducted_stock':
      return 'Existencia previamente descontada restaurada';
    case 'no_stock_change':
      return 'Sin movimiento de inventario';
    default:
      return effect ?? 'No registrado';
  }
}

function formatDateTimeLocal(iso?: string | null): string {
  if (!iso) return '—';
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  const datePart = date.toLocaleDateString('es-MX', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
  });
  const timePart = formatLocalTime(iso);
  return timePart ? `${datePart} ${timePart}` : datePart;
}

function displayMethodLabel(method: string): string {
  if (
    method === 'cash' ||
    method === 'card' ||
    method === 'transfer' ||
    method === 'voucher'
  ) {
    return method === 'voucher'
      ? 'VALETODO'
      : paymentMethodLabel(method as PaymentMethod);
  }
  return getPaymentMethodLabel(method);
}

export const LayawayDetailModal: React.FC<LayawayDetailModalProps> = ({
  open,
  detail,
  loading,
  error = null,
  onClose,
  onRetry,
}) => {
  const titleId = useId();

  useEffect(() => {
    if (!open) return;
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    }
    window.addEventListener('keydown', handleKeyDown, true);
    return () => window.removeEventListener('keydown', handleKeyDown, true);
  }, [open, onClose]);

  if (!open) return null;

  const layaway = detail?.layaway ?? null;
  const badge = layaway ? getLayawayStatusBadge(layaway) : null;
  const isClosedWithoutSale = layaway?.status === 'cancelled';

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
    >
      <div className="modal-card layaway-detail-modal">
        <div className="panel-header">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <h2 id={titleId}>
              Ver prendas{layaway ? ` — ${layaway.folio}` : ''}
            </h2>
            {badge && <span className={badge.className}>{badge.label}</span>}
          </div>
          <button type="button" className="btn" onClick={onClose}>
            ESC Cerrar
          </button>
        </div>

        {loading && (
          <div className="layaway-detail-state">Cargando detalle del apartado...</div>
        )}

        {!loading && error && (
          <div className="layaway-modal-error" role="alert">
            <span>{error}</span>
            {onRetry && (
              <button
                type="button"
                className="btn"
                style={{ marginLeft: 8 }}
                onClick={onRetry}
              >
                Reintentar
              </button>
            )}
          </div>
        )}

        {!loading && !error && detail && layaway && (
          <div className="layaway-detail-body">
            {/* Customer snapshot & dates */}
            <div className="kpi-card layaway-detail-snapshot">
              <div className="grid-2">
                <div>
                  <div className="kpi-label">Cliente (snapshot histórico)</div>
                  <div style={{ fontWeight: 700 }}>{layaway.clientName}</div>
                  <div className="muted-note">
                    Tel: {layaway.clientPhone ?? 'Sin teléfono registrado'}
                  </div>
                  {detail.clientRecordDeleted && (
                    <div
                      className="layaway-info-banner"
                      data-testid="client-record-deleted-banner"
                    >
                      Registro de cliente eliminado tras liquidación; los datos
                      conservados provienen del apartado.
                    </div>
                  )}
                </div>
                <div>
                  <div className="kpi-label">Fechas y antigüedad</div>
                  <div>Apertura: {formatDateTimeLocal(layaway.createdAt)}</div>
                  <div>
                    Días transcurridos: <strong>{layaway.daysOpen}d</strong>
                  </div>
                  {detail.stockAlreadyDeducted && (
                    <div className="muted-note">
                      Inventario marcado como descontado previamente (migrado).
                    </div>
                  )}
                </div>
              </div>
            </div>

            {/* Totals */}
            <div className="grid-3">
              <div className="kpi-card">
                <div className="kpi-label">Total del apartado</div>
                <div className="kpi-value">{formatCents(layaway.totalCents)}</div>
              </div>
              <div className="kpi-card">
                <div className="kpi-label">Total abonado</div>
                <div className="kpi-value" style={{ color: 'var(--accent-green)' }}>
                  {formatCents(layaway.paidCents)}
                </div>
              </div>
              <div className="kpi-card">
                <div className="kpi-label">Saldo pendiente</div>
                <div className="kpi-value" style={{ color: 'var(--accent-blue)' }}>
                  {formatCents(layaway.balanceCents)}
                </div>
              </div>
            </div>

            {/* Closure audit block */}
            {(layaway.status !== 'open' ||
              layaway.closedReason ||
              layaway.closedAt ||
              layaway.closedByName ||
              layaway.closedStockEffect) && (
              <div
                className="kpi-card layaway-closure-audit"
                data-testid="layaway-closure-audit"
              >
                <div className="kpi-label" style={{ marginBottom: 4 }}>
                  Auditoría de cierre
                </div>
                <div className="grid-2">
                  <div>
                    <strong>Motivo / Estado:</strong> {badge?.label}
                  </div>
                  <div>
                    <strong>Cerrado por:</strong>{' '}
                    {layaway.closedByName ?? 'No registrado'}
                  </div>
                  <div>
                    <strong>Fecha de cierre:</strong>{' '}
                    {formatDateTimeLocal(layaway.closedAt)}
                  </div>
                  <div>
                    <strong>Efecto en inventario:</strong>{' '}
                    {stockEffectLabel(layaway.closedStockEffect)}
                  </div>
                </div>
                {isClosedWithoutSale && (
                  <div
                    className="layaway-no-refund-notice"
                    data-testid="no-auto-refund-notice"
                  >
                    Sin reembolso automático. Los pagos registrados se conservan
                    como evidencia para aclaraciones o reclamos.
                  </div>
                )}
              </div>
            )}

            {/* Honest missing-data banners */}
            {detail.missingItemsHistory && (
              <div
                className="layaway-warning-banner"
                role="status"
                data-testid="missing-items-banner"
              >
                Este apartado histórico no conserva el detalle de prendas
                (posible cuenta migrada sin ticket abierto). No se sustituye con
                datos actuales del catálogo.
              </div>
            )}
            {detail.missingVariantSnapshots && !detail.missingItemsHistory && (
              <div
                className="layaway-info-banner"
                role="status"
                data-testid="missing-variants-banner"
              >
                Algunas prendas no tienen snapshot histórico de talla/color. No
                se muestran valores actuales del catálogo para preservar la
                evidencia exacta.
              </div>
            )}

            {/* Saved items table */}
            <section>
              <h3 className="layaway-section-title">
                Prendas guardadas ({layaway.items.length})
              </h3>
              <div className="pos-table-wrap">
                <table className="pos-table">
                  <thead>
                    <tr>
                      <th>Código</th>
                      <th>Prenda</th>
                      <th>Talla</th>
                      <th>Color</th>
                      <th style={{ textAlign: 'center' }}>Cant.</th>
                      <th className="num">Precio unit.</th>
                      <th className="num">Subtotal</th>
                    </tr>
                  </thead>
                  <tbody>
                    {layaway.items.length === 0 ? (
                      <tr>
                        <td colSpan={7} className="empty-table-cell">
                          Sin líneas de prenda registradas en el historial.
                        </td>
                      </tr>
                    ) : (
                      layaway.items.map((item, idx) => (
                        <tr key={`${item.productId}-${item.barcode}-${idx}`}>
                          <td>{item.barcode || '—'}</td>
                          <td style={{ fontWeight: 600 }}>
                            {item.productName || 'Producto sin nombre guardado'}
                          </td>
                          <td>{item.sizeSnapshot || 'Sin dato'}</td>
                          <td>{item.colorSnapshot || 'Sin dato'}</td>
                          <td className="cant-col">{item.qty}</td>
                          <td className="num">
                            {formatCents(item.unitPriceCents)}
                          </td>
                          <td className="num">
                            {formatCents(item.qty * item.unitPriceCents)}
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </section>

            {/* Chronological payment timeline */}
            <section>
              <h3 className="layaway-section-title">
                Historial cronológico de pagos ({detail.payments.length})
              </h3>
              <div className="pos-table-wrap">
                <table className="pos-table">
                  <thead>
                    <tr>
                      <th>Fecha y hora</th>
                      <th>Método</th>
                      <th className="num">Aplicado</th>
                      <th className="num">Recibido</th>
                      <th className="num">Cambio</th>
                      <th>Referencia</th>
                      <th>Cajero</th>
                    </tr>
                  </thead>
                  <tbody>
                    {detail.payments.length === 0 ? (
                      <tr>
                        <td colSpan={7} className="empty-table-cell">
                          Sin pagos registrados en este apartado.
                        </td>
                      </tr>
                    ) : (
                      detail.payments.map((p) => {
                        const hasTender = p.tenderedCents > 0;
                        return (
                          <tr key={p.id}>
                            <td>{formatDateTimeLocal(p.paidAt)}</td>
                            <td>
                              <span
                                style={{
                                  display: 'inline-flex',
                                  alignItems: 'center',
                                  gap: 6,
                                }}
                              >
                                <PaymentMethodIcon method={p.method} size={15} />
                                <span>{displayMethodLabel(p.method)}</span>
                              </span>
                            </td>
                            <td className="num" style={{ fontWeight: 700 }}>
                              {formatCents(p.amountCents)}
                            </td>
                            <td className="num">
                              {hasTender ? formatCents(p.tenderedCents) : '—'}
                            </td>
                            <td className="num">
                              {hasTender ? formatCents(p.changeCents) : '—'}
                            </td>
                            <td>{p.reference || '—'}</td>
                            <td>{p.cashierName || '—'}</td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
            </section>
          </div>
        )}

        <div className="row" style={{ justifyContent: 'flex-end', marginTop: 10 }}>
          <button type="button" className="btn btn-primary" onClick={onClose}>
            Cerrar
          </button>
        </div>
      </div>
    </div>
  );
};
