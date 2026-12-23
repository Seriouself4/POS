import { actions } from '../lib/actions';
import React, { useEffect, useRef, useState } from 'react';
import {
  completeExchange,
  completeProducts,
  previewExchange,
  searchProducts,
  verifyExchangePin,
} from '../lib/ipc';
import { formatCents, paymentMethodLabel } from '../lib/format';
import type {
  ExchangeItemInput,
  ExchangePreviewDto,
  ExchangeResultDto,
  PaymentMethod,
  ProductStockDto,
} from '../types/pos';
import { useTabCompletion } from '../hooks/useTabCompletion';
import { CompletionList, completionOptionId } from './CompletionList';
import { StockReadout } from './StockReadout';

interface ExchangeModalProps {
  open: boolean;
  onClose: () => void;
  cashierName: string;
  onNotify: (msg: string, isError?: boolean) => void;
  onExchangeCompleted: (result: ExchangeResultDto) => void;
}

interface ExchangeLine {
  product: ProductStockDto;
  qty: number;
}

export const ExchangeModal: React.FC<ExchangeModalProps> = ({
  open,
  onClose,
  cashierName,
  onNotify,
  onExchangeCompleted,
}) => {
  const [originalTicketId, setOriginalTicketId] = useState('');
  const [query, setQuery] = useState('');
  const [products, setProducts] = useState<ProductStockDto[]>([]);
  const [returnedLines, setReturnedLines] = useState<ExchangeLine[]>([]);
  const [replacementLines, setReplacementLines] = useState<ExchangeLine[]>([]);

  const [preview, setPreview] = useState<ExchangePreviewDto | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);

  const [pinInput, setPinInput] = useState('');
  const [verifiedPin, setVerifiedPin] = useState<string | null>(null);
  const [supervisorName, setSupervisorName] = useState<string | null>(null);
  const [verifyingPin, setVerifyingPin] = useState(false);

  const [extraMethod, setExtraMethod] = useState<PaymentMethod>('cash');
  const [submitting, setSubmitting] = useState(false);

  const prodSearchSeqRef = useRef(0);
  const prodTimerRef = useRef<number | null>(null);

  function clearProdTimer() {
    if (prodTimerRef.current !== null) {
      window.clearTimeout(prodTimerRef.current);
      prodTimerRef.current = null;
    }
  }

  function runProductSearch(q: string) {
    const reqId = ++prodSearchSeqRef.current;
    void searchProducts({ query: q.trim(), limit: 30 })
      .then((list) => {
        if (reqId === prodSearchSeqRef.current) setProducts(list);
      })
      .catch(() => {});
  }

  useEffect(() => {
    return () => {
      clearProdTimer();
    };
  }, []);

  useEffect(() => {
    if (!open) {
      clearProdTimer();
      prodSearchSeqRef.current += 1;
      return;
    }
    clearProdTimer();
    runProductSearch('');
  }, [open]);

  const revision = useRef(0);
  function clearApproval() {
    revision.current += 1;
    setVerifiedPin(null);
    setSupervisorName(null);
    setPinInput('');
  }
  useEffect(() => {
    if (!open) {
      clearApproval();
      setPreview(null);
      setOriginalTicketId('');
      setReturnedLines([]);
      setReplacementLines([]);
    }
  }, [open]);

  const exchangeCompletion = useTabCompletion<ProductStockDto>({
    query,
    fetchSuggestions: (q) => completeProducts(q, 'sale_search', 20),
    getCanonicalText: (p) => p.name,
    onFillText: (text) => {
      clearProdTimer();
      setQuery(text);
      runProductSearch(text);
    },
    onSelect: (p) => {
      clearProdTimer();
      prodSearchSeqRef.current += 1;
      setQuery(p.name);
      setProducts([p]);
    },
    isBarcodeField: true,
    enabled: open,
  });

  if (!open) return null;

  const hasTicket = originalTicketId.trim().length > 0;
  const requiresPinGate = preview?.requiresPin ?? false;
  const pinSatisfied = !requiresPinGate || verifiedPin !== null;

  function addLine(
    setter: React.Dispatch<React.SetStateAction<ExchangeLine[]>>,
    product: ProductStockDto,
  ) {
    clearApproval();
    setPreview(null);
    setter((prev) => {
      const existing = prev.find((l) => l.product.id === product.id);
      if (existing) {
        return prev.map((l) =>
          l.product.id === product.id ? { ...l, qty: l.qty + 1 } : l,
        );
      }
      return [...prev, { product, qty: 1 }];
    });
  }

  function removeLine(
    setter: React.Dispatch<React.SetStateAction<ExchangeLine[]>>,
    productId: string,
  ) {
    clearApproval();
    setPreview(null);
    setter((prev) => prev.filter((l) => l.product.id !== productId));
  }

  function toInputs(lines: ExchangeLine[]): ExchangeItemInput[] {
    return lines.map((l) => ({ productId: l.product.id, qty: l.qty }));
  }

  async function handlePreview() {
    if (returnedLines.length === 0) {
      onNotify('Agrega al menos una prenda devuelta para calcular el cambio.', true);
      return;
    }
    clearApproval();
    const requestedRevision = revision.current;
    setPreview(null);
    setLoadingPreview(true);
    try {
      const res = await previewExchange({
        input: {
          originalTicketId: originalTicketId.trim() || null,
          returnedItems: toInputs(returnedLines),
          replacementItems: toInputs(replacementLines),
        },
      });
      if (revision.current === requestedRevision) setPreview(res);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error calculando vista previa de cambio',
        true,
      );
    } finally {
      setLoadingPreview(false);
    }
  }

  async function handleVerifyPin() {
    if (!pinInput.trim()) {
      onNotify('Ingresa el PIN de supervisor.', true);
      return;
    }
    const requestedRevision = revision.current;
    setVerifyingPin(true);
    try {
      const res = await verifyExchangePin({ pin: pinInput.trim() });
      if (revision.current !== requestedRevision) return;
      if (res.valid) {
        setVerifiedPin(pinInput.trim());
        setSupervisorName(res.supervisorName ?? 'Supervisor');
      } else {
        setVerifiedPin(null);
        setSupervisorName(null);
        onNotify('PIN de supervisor inválido.', true);
      }
    } catch (err) {
      setVerifiedPin(null);
      setSupervisorName(null);
      onNotify(
        err instanceof Error ? err.message : 'Error verificando PIN',
        true,
      );
    } finally {
      setVerifyingPin(false);
    }
  }

  async function handleComplete(e: React.FormEvent) {
    e.preventDefault();
    if (!preview) {
      onNotify('Primero calcula la vista previa del cambio.', true);
      return;
    }
    if (requiresPinGate && !verifiedPin) {
      onNotify('Se requiere autorización con PIN de supervisor para cambio sin ticket.', true);
      return;
    }
    setSubmitting(true);
    try {
      const extraPayments =
        preview.netDueCents > 0
          ? [{ method: extraMethod, amountCents: preview.netDueCents }]
          : [];
      const res = await completeExchange({
        input: {
          originalTicketId: originalTicketId.trim() || null,
          supervisorPin: requiresPinGate ? verifiedPin : null,
          returnedItems: toInputs(returnedLines),
          replacementItems: toInputs(replacementLines),
          extraPayments,
          cashierName,
        },
      });
      onExchangeCompleted(res);
      onNotify(
        `Cambio completado (${res.folio ?? res.exchangeId}). Diferencia: ${formatCents(res.netDueCents)}`,
      );
      setOriginalTicketId('');
      setReturnedLines([]);
      setReplacementLines([]);
      setPreview(null);
      setPinInput('');
      setVerifiedPin(null);
      setSupervisorName(null);
      onClose();
    } catch (err) {
      clearApproval();
      onNotify(
        err instanceof Error ? err.message : 'Error completando el cambio',
        true,
      );
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="Cambio de Prenda">
      <div className="modal-card">
        <div className="panel-header">
          <h2>Cambio de Prenda ({actions.F9})</h2>
          <button type="button" className="btn" onClick={onClose}>
            ESC Cerrar
          </button>
        </div>

        <form onSubmit={handleComplete} style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div className="row">
            <div className="field" style={{ flex: 1 }}>
              <label htmlFor="exchange-ticket-id">
                Folio / ID de Ticket Original (dejar vacío para cambio sin ticket)
              </label>
              <input
                id="exchange-ticket-id"
                autoFocus
                type="text"
                value={originalTicketId}
                onChange={(e) => {
                  clearApproval();
                  setOriginalTicketId(e.target.value);
                  setPreview(null);
                }}
                placeholder="Ej. V-000123"
              />
            </div>
            <div className="field" style={{ flex: 1 }}>
              <label htmlFor="exchange-product-search">Buscar prenda</label>
              <div className="completion-anchor" style={{ position: 'relative' }}>
                <input
                  id="exchange-product-search"
                  type="text"
                  role="combobox"
                  aria-autocomplete="list"
                  aria-expanded={exchangeCompletion.isOpen}
                  aria-controls="exchange-product-completion"
                  aria-activedescendant={
                    exchangeCompletion.isOpen &&
                    exchangeCompletion.highlightedIdx >= 0
                      ? completionOptionId(
                          'exchange-product-completion',
                          exchangeCompletion.highlightedIdx,
                        )
                      : undefined
                  }
                  value={query}
                  onChange={(e) => {
                    const next = e.target.value;
                    setQuery(next);
                    clearProdTimer();
                    prodTimerRef.current = window.setTimeout(() => {
                      prodTimerRef.current = null;
                      runProductSearch(next);
                    }, 120);
                  }}
                  onFocus={exchangeCompletion.onFocus}
                  onKeyDown={(e) => {
                    exchangeCompletion.onKeyDown(e);
                    if (e.key === 'Enter' && !e.defaultPrevented) {
                      clearProdTimer();
                      runProductSearch(query);
                    }
                  }}
                  onBlur={exchangeCompletion.onBlur}
                  placeholder="Nombre, código, talla o color..."
                  style={{ width: '100%' }}
                />
                <CompletionList<ProductStockDto>
                  id="exchange-product-completion"
                  items={exchangeCompletion.items}
                  totalMatches={exchangeCompletion.totalMatches}
                  truncated={exchangeCompletion.truncated}
                  isOpen={exchangeCompletion.isOpen}
                  highlightedIdx={exchangeCompletion.highlightedIdx}
                  onHighlight={exchangeCompletion.setHighlightedIdx}
                  onSelect={(prod) => exchangeCompletion.selectItem(prod)}
                  getKey={(prod) => prod.id}
                  ariaLabel="Sugerencias de prendas para cambio"
                  renderItem={(prod) => (
                    <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8, width: '100%' }}>
                      <span>
                        <strong>{prod.name}</strong>{' '}
                        <span style={{ color: 'var(--text-muted)', fontSize: '0.9em' }}>
                          {prod.barcode} · {prod.size} / {prod.color}
                        </span>
                      </span>
                      <span style={{ fontWeight: 600, whiteSpace: 'nowrap' }}>
                        {formatCents(prod.priceCents)}
                      </span>
                    </div>
                  )}
                />
              </div>
            </div>
          </div>

          <div className="pos-table-wrap" style={{ maxHeight: 150 }}>
            <table className="pos-table">
              <thead>
                <tr>
                  <th>Prenda</th>
                  <th className="num">Precio</th>
                  <th>Stock</th>
                  <th>Agregar a</th>
                </tr>
              </thead>
              <tbody>
                {products.map((prod) => (
                  <tr key={prod.id}>
                    <td>
                      <div style={{ fontWeight: 600 }}>{prod.name}</div>
                      <div style={{ fontSize: 'calc(11px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                        {prod.size} / {prod.color}
                      </div>
                    </td>
                    <td className="num">{formatCents(prod.priceCents)}</td>
                    <td>
                      <StockReadout
                        stockQty={prod.stockQty}
                        stockKnown={prod.stockKnown}
                        apartadosQty={prod.apartadosQty}
                      />
                    </td>
                    <td>
                      <div className="row">
                        <button
                          type="button"
                          className="btn"
                          onClick={() => addLine(setReturnedLines, prod)}
                        >
                          + Devuelve
                        </button>
                        <button
                          type="button"
                          className="btn btn-primary"
                          onClick={() => addLine(setReplacementLines, prod)}
                        >
                          + Lleva
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>

          <div className="grid-2">
            <div className="panel">
              <div className="panel-header">
                <h2>Prendas Devueltas ({returnedLines.length})</h2>
              </div>
              {returnedLines.length === 0 ? (
                <div style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                  Ninguna prenda devuelta aún.
                </div>
              ) : (
                returnedLines.map((l) => (
                  <div key={l.product.id} className="row" style={{ justifyContent: 'space-between', marginBottom: 4 }}>
                    <span>
                      {l.qty}x {l.product.name} ({formatCents(l.product.priceCents)})
                    </span>
                    <button
                      type="button"
                      className="btn btn-danger"
                      onClick={() => removeLine(setReturnedLines, l.product.id)}
                    >
                      Quitar
                    </button>
                  </div>
                ))
              )}
            </div>

            <div className="panel">
              <div className="panel-header">
                <h2>Prendas de Reemplazo ({replacementLines.length})</h2>
              </div>
              {replacementLines.length === 0 ? (
                <div style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                  Ninguna prenda de reemplazo aún.
                </div>
              ) : (
                replacementLines.map((l) => (
                  <div key={l.product.id} className="row" style={{ justifyContent: 'space-between', marginBottom: 4 }}>
                    <span>
                      {l.qty}x {l.product.name} ({formatCents(l.product.priceCents)})
                    </span>
                    <button
                      type="button"
                      className="btn btn-danger"
                      onClick={() => removeLine(setReplacementLines, l.product.id)}
                    >
                      Quitar
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>

          <div className="row">
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handlePreview()}
              disabled={loadingPreview || returnedLines.length === 0}
            >
              {loadingPreview ? 'Calculando...' : 'Calcular Vista Previa'}
            </button>
          </div>

          {preview && (
            <div className="grid-3">
              <div className="kpi-card">
                <div className="kpi-label">Crédito por devolución</div>
                <div className="kpi-value">{formatCents(preview.returnCreditCents)}</div>
              </div>
              <div className="kpi-card">
                <div className="kpi-label">Total reemplazo</div>
                <div className="kpi-value">{formatCents(preview.replacementTotalCents)}</div>
              </div>
              <div className="kpi-card">
                <div className="kpi-label">Diferencia a pagar</div>
                <div className="kpi-value" style={{ color: 'var(--accent-blue)' }}>
                  {formatCents(preview.netDueCents)}
                </div>
              </div>
            </div>
          )}

          {requiresPinGate && (
            <div className="notice-readonly">
              <div style={{ marginBottom: 6 }}>
                {hasTicket
                  ? 'Este cambio requiere autorización con PIN de supervisor.'
                  : 'Cambio sin ticket requiere autorización con PIN de supervisor.'}
              </div>
              <div className="row">
                <input
                  type="password"
                  aria-label="PIN de supervisor"
                  value={pinInput}
                  onChange={(e) => {
                    revision.current += 1;
                    setPinInput(e.target.value);
                    setVerifiedPin(null);
                    setSupervisorName(null);
                  }}
                  placeholder="PIN supervisor"
                  style={{ width: 150 }}
                />
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => void handleVerifyPin()}
                  disabled={verifyingPin}
                >
                  {verifyingPin ? 'Verificando...' : 'Verificar PIN'}
                </button>
                {verifiedPin && (
                  <span className="notice-success" style={{ padding: '4px 8px' }}>
                    PIN autorizado: {supervisorName}
                  </span>
                )}
              </div>
            </div>
          )}

          {preview && preview.netDueCents > 0 && (
            <div className="field" style={{ maxWidth: 220 }}>
              <label htmlFor="exchange-extra-method">Método pago diferencia</label>
              <select
                id="exchange-extra-method"
                value={extraMethod}
                onChange={(e) => { clearApproval(); setExtraMethod(e.target.value as PaymentMethod); }}
              >
                <option value="cash">{paymentMethodLabel('cash')}</option>
                <option value="card">{paymentMethodLabel('card')}</option>
                <option value="transfer">{paymentMethodLabel('transfer')}</option>
              </select>
            </div>
          )}

          <div className="row" style={{ justifyContent: 'flex-end' }}>
            <button type="button" className="btn" onClick={onClose}>
              Cancelar
            </button>
            <button
              type="submit"
              className="btn btn-success"
              disabled={submitting || !preview || !pinSatisfied}
            >
              {submitting ? 'Procesando...' : 'Confirmar Cambio'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
