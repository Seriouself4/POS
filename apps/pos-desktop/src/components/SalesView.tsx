import { actions } from '../lib/actions';
import { useCan } from '../lib/session';
import React, { useEffect, useRef, useState } from 'react';
import { createSale, quickAddZeroStock, searchProducts } from '../lib/ipc';
import { formatCents, parsePesosToCents, paymentMethodLabel } from '../lib/format';
import type {
  CartLine,
  PaymentInput,
  PaymentMethod,
  ProductStockDto,
  SaleReceiptDto,
} from '../types/pos';
import { HistoryView } from './HistoryView';
import { StockReadout } from './StockReadout';

/**
 * TEMPORARY FLAG: Allows quick-adding positive stock when scanning or clicking
 * a zero-stock garment during a POS sale. Remove once inventory counts stabilize.
 */
export const TEMP_ALLOW_ZERO_STOCK_QUICK_ADD = true;

const PAYMENT_METHODS: PaymentMethod[] = ['cash', 'card', 'transfer', 'voucher'];

function isCaretMovingInsideInput(
  el: Element | null,
  key: 'ArrowLeft' | 'ArrowRight',
): boolean {
  if (!(el instanceof HTMLInputElement)) return false;
  const textTypes = new Set(['text', 'search', 'tel', 'url', 'password']);
  if (!textTypes.has(el.type)) return false;
  const val = el.value;
  if (val.length === 0) return false;
  const start = el.selectionStart;
  const end = el.selectionEnd;
  if (start === null || end === null) return false;
  const spansAll = start === 0 && end === val.length;
  if (spansAll) return false;
  if (key === 'ArrowLeft' && start === 0 && end === 0) return false;
  if (key === 'ArrowRight' && start === val.length && end === val.length) {
    return false;
  }
  return true;
}

export interface SalesViewProps {
  searchInputRef: React.RefObject<HTMLInputElement | null>;
  cart: CartLine[];
  selectedCartIdx: number;
  onSelectCartIdx: (idx: number) => void;
  onAddProduct: (product: ProductStockDto, qty?: number) => void;
  onIncrementSelected: () => void;
  onRemoveSelected: () => void;
  onClearCart: () => void;
  checkoutOpen: boolean;
  onOpenCheckout: () => void;
  onCloseCheckout: () => void;
  onOpenExchange: () => void;
  onReprintLast: () => void;
  historyOpen: boolean;
  onSetHistoryOpen: (open: boolean) => void;
  cashierName: string;
  onNotify: (msg: string, isError?: boolean) => void;
  onSaleCompleted: (receipt: SaleReceiptDto) => void;
}

export const SalesView: React.FC<SalesViewProps> = ({
  searchInputRef,
  cart,
  selectedCartIdx,
  onSelectCartIdx,
  onAddProduct,
  onIncrementSelected,
  onRemoveSelected,
  onClearCart,
  checkoutOpen,
  onOpenCheckout,
  onCloseCheckout,
  onOpenExchange,
  onReprintLast,
  historyOpen,
  onSetHistoryOpen,
  cashierName,
  onNotify,
  onSaleCompleted,
}) => {
  const can = useCan();
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<ProductStockDto[]>([]);
  const [highlightedIdx, setHighlightedIdx] = useState(0);
  const [loading, setLoading] = useState(false);

  // Checkout modal state
  const [payMethod, setPayMethod] = useState<PaymentMethod>('cash');
  const [amountInput, setAmountInput] = useState('');
  const [referenceInput, setReferenceInput] = useState('');
  const [paymentLegs, setPaymentLegs] = useState<PaymentInput[]>([]);
  const [printReceipt, setPrintReceipt] = useState(true);
  const [submitting, setSubmitting] = useState(false);

  // Temporary zero-stock quick-add modal state
  const [zeroStockProduct, setZeroStockProduct] =
    useState<ProductStockDto | null>(null);
  const [zeroStockQtyInput, setZeroStockQtyInput] = useState('1');
  const [zeroStockSubmitting, setZeroStockSubmitting] = useState(false);
  const zeroStockInputRef = useRef<HTMLInputElement | null>(null);
  const amountInputRef = useRef<HTMLInputElement | null>(null);
  const referenceInputRef = useRef<HTMLInputElement | null>(null);
  const amountEditedSinceAutoFillRef = useRef(false);

  useEffect(() => {
    if (!zeroStockProduct) return;
    const close = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !zeroStockSubmitting) {
        setZeroStockProduct(null);
        searchInputRef.current?.focus();
      }
    };
    window.addEventListener('keydown', close);
    return () => window.removeEventListener('keydown', close);
  }, [zeroStockProduct, zeroStockSubmitting, searchInputRef]);

  const totalItemQty = cart.reduce((sum, line) => sum + line.qty, 0);
  const totalCents = cart.reduce(
    (sum, line) => sum + line.qty * line.unitPriceCents,
    0,
  );
  const legsSum = paymentLegs.reduce((sum, leg) => sum + leg.amountCents, 0);
  const remainingCents = Math.max(0, totalCents - legsSum);

  useEffect(() => {
    let cancelled = false;
    async function loadInitial() {
      try {
        const list = await searchProducts({ query: '', limit: 20 });
        if (!cancelled) {
          setResults(list);
          setHighlightedIdx(0);
        }
      } catch {
        // ignore initial load errors when offline/mocked selectively
      }
    }
    if (can("products_read")) void loadInitial();
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (checkoutOpen) {
      setPayMethod('cash');
      setPaymentLegs([]);
      setReferenceInput('');
      setAmountInput((totalCents / 100).toFixed(2));
      amountEditedSinceAutoFillRef.current = false;
    }
  }, [checkoutOpen, totalCents]);

  useEffect(() => {
    if (!checkoutOpen) return;
    if (payMethod === 'card' || payMethod === 'voucher') {
      referenceInputRef.current?.focus();
      referenceInputRef.current?.select();
    } else {
      amountInputRef.current?.focus();
      amountInputRef.current?.select();
    }
  }, [checkoutOpen, payMethod]);

  useEffect(() => {
    if (zeroStockProduct) {
      zeroStockInputRef.current?.focus();
      zeroStockInputRef.current?.select();
    }
  }, [zeroStockProduct]);

  function handleAttemptAddProduct(product: ProductStockDto) {
    if (!can('checkout')) return onNotify('Sin permiso para vender.', true);
    if (product.stockKnown === false) return onNotify('No hay datos de inventario para esta sucursal. Revisa la importación.', true);
    if (product.stockQty <= 0 && !can('adjustments')) return onNotify('Sin existencias. Solicita un ajuste de inventario.', true);
    if (TEMP_ALLOW_ZERO_STOCK_QUICK_ADD && product.stockQty <= 0) {
      setZeroStockProduct(product);
      setZeroStockQtyInput('1');
      return;
    }
    onAddProduct(product, 1);
  }

  async function handleZeroStockSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!zeroStockProduct) return;
    const qty = Number.parseInt(zeroStockQtyInput.trim(), 10);
    if (!Number.isInteger(qty) || qty <= 0) {
      onNotify('Ingresa una cantidad válida mayor a 0.', true);
      return;
    }
    setZeroStockSubmitting(true);
    try {
      const updated = await quickAddZeroStock({
        productId: zeroStockProduct.id,
        qty,
      });
      const refreshed = await searchProducts({
        query: query.trim(),
        limit: 25,
      });
      setResults(refreshed);
      onAddProduct(updated, 1);
      onNotify(
        `Alta rápida temporal: +${qty} a ${updated.name} (1 agregado al ticket).`,
      );
      setZeroStockProduct(null);
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'No se pudo registrar el ingreso temporal',
        true,
      );
    } finally {
      setZeroStockSubmitting(false);
    }
  }

  async function handleSearchSubmit(e: React.FormEvent) {
    e.preventDefault();
    const trimmed = query.trim();
    setLoading(true);
    try {
      const found = await searchProducts({ query: trimmed, limit: 25 });
      setResults(found);
      setHighlightedIdx(0);
      const exact = found.find(p => p.barcode === trimmed) ?? found.find(p => p.sku === trimmed);
      if (exact) {
        handleAttemptAddProduct(exact);
        setQuery('');
      } else if (trimmed && found.length === 1) {
        handleAttemptAddProduct(found[0]);
        setQuery('');
      }
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error buscando productos',
        true,
      );
    } finally {
      setLoading(false);
    }
  }

  async function handleQueryChange(val: string) {
    setQuery(val);
    try {
      const found = await searchProducts({ query: val.trim(), limit: 25 });
      setResults(found);
      setHighlightedIdx(0);
    } catch {
      // keep existing results on transient error
    }
  }

  function handleInsertAction() {
    if (
      results.length > 0 &&
      highlightedIdx >= 0 &&
      highlightedIdx < results.length
    ) {
      handleAttemptAddProduct(results[highlightedIdx]);
      return;
    }
    onIncrementSelected();
  }

  function handleMethodChange(nextMethod: PaymentMethod) {
    setPayMethod(nextMethod);
    if (nextMethod === 'card' || nextMethod === 'voucher') {
      setAmountInput((remainingCents / 100).toFixed(2));
    }
    amountEditedSinceAutoFillRef.current = false;
  }

  useEffect(() => {
    if (!checkoutOpen) return;

    function handleModalKeyDown(e: KeyboardEvent) {
      const active = document.activeElement;

      if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
        if (isCaretMovingInsideInput(active, e.key)) {
          return;
        }
        e.preventDefault();
        const currentIdx = PAYMENT_METHODS.indexOf(payMethod);
        const step = e.key === 'ArrowRight' ? 1 : -1;
        const nextIdx =
          (currentIdx + step + PAYMENT_METHODS.length) % PAYMENT_METHODS.length;
        handleMethodChange(PAYMENT_METHODS[nextIdx]);
        return;
      }

      if (e.ctrlKey || e.metaKey || e.altKey) return;

      const isAmountTarget = payMethod === 'cash' || payMethod === 'transfer';
      const neitherFocused =
        active !== amountInputRef.current &&
        active !== referenceInputRef.current;

      if (!neitherFocused) return;
      if (
        active instanceof HTMLInputElement &&
        ['text', 'number', 'password', 'search', 'tel', 'url'].includes(
          active.type,
        )
      ) {
        return;
      }

      if (isAmountTarget && /^[0-9.]$/.test(e.key)) {
        e.preventDefault();
        amountInputRef.current?.focus();
        if (!amountEditedSinceAutoFillRef.current) {
          amountEditedSinceAutoFillRef.current = true;
          setAmountInput(e.key === '.' ? '0.' : e.key);
        } else if (e.key !== '.' || !amountInput.includes('.')) {
          setAmountInput((prev) => `${prev}${e.key}`);
        }
      } else if (!isAmountTarget && /^[0-9]$/.test(e.key)) {
        e.preventDefault();
        referenceInputRef.current?.focus();
        setReferenceInput((prev) => `${prev}${e.key}`);
      }
    }

    window.addEventListener('keydown', handleModalKeyDown);
    return () => {
      window.removeEventListener('keydown', handleModalKeyDown);
    };
  }, [checkoutOpen, payMethod, remainingCents, amountInput]);

  function handleAddPaymentLeg() {
    if (remainingCents <= 0) {
      onNotify('El total de la venta ya está cubierto.', true);
      return;
    }
    const parsed = parsePesosToCents(amountInput);
    if (parsed <= 0) {
      onNotify('Ingresa un monto mayor a $0.00 para agregar el pago.', true);
      return;
    }
    if (payMethod !== 'cash' && parsed > remainingCents) {
      onNotify(
        'El monto parcial no en efectivo no puede exceder el saldo restante.',
        true,
      );
      return;
    }
    const legAmountCents =
      payMethod === 'cash' ? Math.min(parsed, remainingCents) : parsed;
    const trimmedRef = referenceInput.trim();
    const leg: PaymentInput = {
      method: payMethod,
      amountCents: legAmountCents,
      reference:
        (payMethod === 'card' || payMethod === 'voucher') && trimmedRef
          ? trimmedRef
          : null,
    };
    const nextLegs = [...paymentLegs, leg];
    const nextRemaining = Math.max(
      0,
      totalCents - nextLegs.reduce((sum, item) => sum + item.amountCents, 0),
    );
    setPaymentLegs(nextLegs);
    setReferenceInput('');
    setAmountInput((nextRemaining / 100).toFixed(2));
    amountEditedSinceAutoFillRef.current = false;
  }

  function handleRemovePaymentLeg(idx: number) {
    const nextLegs = paymentLegs.filter((_, i) => i !== idx);
    const nextRemaining = Math.max(
      0,
      totalCents - nextLegs.reduce((sum, item) => sum + item.amountCents, 0),
    );
    setPaymentLegs(nextLegs);
    setAmountInput((nextRemaining / 100).toFixed(2));
    amountEditedSinceAutoFillRef.current = false;
  }

  const paidCents = parsePesosToCents(amountInput);
  const changeCents =
    payMethod === 'cash' ? Math.max(0, paidCents - remainingCents) : 0;
  const showsReference = payMethod === 'card' || payMethod === 'voucher';

  async function handleConfirmCheckout(e: React.FormEvent) {
    e.preventDefault();
    if (cart.length === 0) return;

    let payments: PaymentInput[];
    if (paymentLegs.length === 0) {
      if (paidCents < totalCents) {
        onNotify('El monto recibido es menor al total de la venta.', true);
        return;
      }
      const trimmedRef = referenceInput.trim();
      payments = [
        {
          method: payMethod,
          amountCents: totalCents,
          reference: showsReference && trimmedRef ? trimmedRef : null,
        },
      ];
    } else if (remainingCents === 0) {
      payments = paymentLegs;
    } else {
      if (paidCents < remainingCents) {
        onNotify('El monto recibido es menor al saldo restante.', true);
        return;
      }
      const trimmedRef = referenceInput.trim();
      payments = [
        ...paymentLegs,
        {
          method: payMethod,
          amountCents: remainingCents,
          reference: showsReference && trimmedRef ? trimmedRef : null,
        },
      ];
    }

    setSubmitting(true);
    try {
      const receipt = await createSale({
        input: {
          items: cart.map((line) => ({
            productId: line.product.id,
            qty: line.qty,
            unitPriceCents: line.unitPriceCents,
          })),
          payments,
          cashierName,
          printReceipt,
        },
      });
      onSaleCompleted(receipt);
      onClearCart();
      onCloseCheckout();
      onNotify(
        `Venta ${receipt.folio} cobrada (${formatCents(receipt.totalCents)})`,
      );
      const refreshed = await searchProducts({
        query: query.trim(),
        limit: 25,
      });
      setResults(refreshed);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'No se pudo completar la venta',
        true,
      );
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="sales-layout">
      <div className="panel">
        <form onSubmit={handleSearchSubmit} className="sales-toolbar">
          <div className="sales-toolbar-left">
            <input
              id="sales-barcode-input"
              ref={searchInputRef}
              type="text"
              value={query}
              onChange={(e) => void handleQueryChange(e.target.value)}
              aria-label="Código de barras, SKU o prenda (Enter para buscar/agregar)"
              placeholder="Escanear código de barras o escribir nombre/talla/color..."
              disabled={!can("products_read")}
              autoFocus
            />
            <button type="submit" className="btn btn-primary" disabled={!can("checkout") || loading}>
              Buscar / Agregar
            </button>
            <button
              type="button"
              className="btn"
              disabled={!can("checkout")}
              onClick={handleInsertAction}
            >
              Agregar prenda
            </button>
            <button type="button" className="btn" disabled={!can('checkout') || cart.length === 0}
              onClick={onIncrementSelected}>+1 prenda seleccionada</button>
            <button
              type="button"
              className="btn"
              onClick={onRemoveSelected}
              disabled={cart.length === 0}
              title="Atajo: DEL"
            >
              DEL Quitar
            </button>
          </div>
          <div className="sales-toolbar-right">
            <button
              type="button"
              className="btn"
              disabled={!can('exchanges')}
              onClick={onOpenExchange}
              title={actions.F9}
            >
              {actions.F9}
            </button>
            <button
              type="button"
              className="btn"
              disabled={!can('reprint')}
              onClick={onReprintLast}
              title={actions.F10}
            >
              {actions.F10}
            </button>
          </div>
        </form>
      </div>

      <div className="sales-grid">
        {/* Cart / Ticket Actual */}
        <div
          className="panel"
          style={{ display: 'flex', flexDirection: 'column', minHeight: 0 }}
        >
          <div className="panel-header">
            <h2>Ticket de Venta Actual</h2>
            <span style={{ color: 'var(--text-muted)', fontSize: 'calc(12px * var(--pos-text-scale, 1))' }}>
              Artículos: {cart.reduce((sum, l) => sum + l.qty, 0)}
            </span>
          </div>
          <div className="pos-table-wrap" style={{ flex: 1 }}>
            <table className="pos-table">
              <thead>
                <tr>
                  <th>Código</th>
                  <th>Descripción</th>
                  <th>Talla / Color</th>
                  <th style={{ textAlign: 'center' }}>Cant.</th>
                  <th className="num">Precio</th>
                  <th className="num">Importe</th>
                  <th>Existencia / Apartados</th>
                </tr>
              </thead>
              <tbody>
                {cart.length === 0 ? (
                  <tr>
                    <td
                      colSpan={7}
                      style={{
                        textAlign: 'center',
                        color: 'var(--text-muted)',
                        padding: 20,
                      }}
                    >
                      Escanea una prenda o selecciona un artículo del catálogo
                      para comenzar.
                    </td>
                  </tr>
                ) : (
                  cart.map((line, idx) => (
                    <tr
                      key={line.product.id}
                      className={idx === selectedCartIdx ? 'selected' : ''}
                      onClick={() => onSelectCartIdx(idx)}
                    >
                      <td>{line.product.barcode}</td>
                      <td>{line.product.name}</td>
                      <td>
                        {line.product.size} / {line.product.color}
                      </td>
                      <td className="cant-col">{line.qty}</td>
                      <td className="num">{formatCents(line.unitPriceCents)}</td>
                      <td className="num">
                        {formatCents(line.qty * line.unitPriceCents)}
                      </td>
                      <td>
                        <StockReadout
                          stockKnown={line.product.stockKnown} stockQty={line.product.stockQty}
                          apartadosQty={line.product.apartadosQty}
                        />
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>

        {/* Product Search Results */}
        <div
          className="panel"
          style={{ display: 'flex', flexDirection: 'column', minHeight: 0 }}
        >
          <div className="panel-header">
            <h2>Catálogo Rápido</h2>
            <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
              {results.length} prendas
            </span>
          </div>
          <div className="pos-table-wrap" style={{ flex: 1 }}>
            <table className="pos-table">
              <thead>
                <tr>
                  <th>Prenda</th>
                  <th className="num">Precio</th>
                  <th>Stock</th>
                  <th></th>
                </tr>
              </thead>
              <tbody>
                {results.map((prod, idx) => (
                  <tr
                    key={prod.id}
                    className={idx === highlightedIdx ? 'selected' : ''}
                    onClick={() => setHighlightedIdx(idx)}
                  >
                    <td>
                      <div style={{ fontWeight: 600 }}>{prod.name}</div>
                      <div style={{ fontSize: 'calc(11px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                        {prod.barcode} · {prod.size} · {prod.color}
                      </div>
                    </td>
                    <td className="num">{formatCents(prod.priceCents)}</td>
                    <td>
                      <StockReadout
                        stockKnown={prod.stockKnown} stockQty={prod.stockQty}
                        apartadosQty={prod.apartadosQty}
                      />
                    </td>
                    <td>
                      <button
                        type="button"
                        className="btn btn-primary"
                        disabled={!can("checkout")}
                        onClick={(e) => {
                          e.stopPropagation();
                          handleAttemptAddProduct(prod);
                        }}
                      >
                        +
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      </div>

      {/* Total & Checkout Bar */}
      <div className="sales-total-box">
        <div>
          <div
            style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)', fontWeight: 600 }}
          >
            TOTAL A PAGAR{' '}
            <span data-testid="sales-total-qty">
              ({totalItemQty} {totalItemQty === 1 ? 'artículo' : 'artículos'})
            </span>
          </div>
          <div className="sales-total-amount" data-testid="sales-total">
            {formatCents(totalCents)}
          </div>
        </div>
        <div className="row">
          <button
            type="button"
            className="btn"
            onClick={() => onSetHistoryOpen(true)}
            disabled={!can("history")}
          >
            {actions.F7}
          </button>
          <button
            type="button"
            className="btn btn-success"
            style={{ fontSize: 'calc(15px * var(--pos-text-scale, 1))', padding: '10px 20px' }}
            disabled={!can("checkout") || cart.length === 0}
            onClick={onOpenCheckout}
          >
            {actions.F12}
          </button>
        </div>
      </div>

      {/* Checkout Modal */}
      {checkoutOpen && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="Cobrar Venta"
        >
          <div className="modal-card narrow">
            <div className="panel-header">
              <h2>Cobrar Venta ({actions.F12})</h2>
              <button type="button" className="btn" onClick={onCloseCheckout}>
                ESC Cancelar
              </button>
            </div>
            <form
              onSubmit={handleConfirmCheckout}
              style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
            >
              <div className="grid-2">
                <div className="kpi-card">
                  <div className="kpi-label">Total a cobrar</div>
                  <div className="kpi-value" style={{ color: 'var(--accent-blue)' }}>
                    {formatCents(totalCents)}
                  </div>
                  <div
                    data-testid="checkout-total-qty"
                    style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)', marginTop: 2 }}
                  >
                    {totalItemQty} {totalItemQty === 1 ? 'artículo' : 'artículos'}
                  </div>
                </div>
                <div className="kpi-card">
                  <div className="kpi-label">Saldo restante</div>
                  <div className="kpi-value" style={{ color: 'var(--text-primary)' }}>
                    {formatCents(remainingCents)}
                  </div>
                </div>
              </div>

              {paymentLegs.length > 0 && (
                <div className="kpi-card">
                  <div className="kpi-label" style={{ marginBottom: 4 }}>
                    Pagos agregados
                  </div>
                  <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
                    {paymentLegs.map((leg, idx) => (
                      <div
                        key={`${leg.method}-${idx}`}
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          justifyContent: 'space-between',
                          fontSize: 'calc(12px * var(--pos-text-scale, 1))',
                          gap: 8,
                        }}
                      >
                        <span>
                          {paymentMethodLabel(leg.method)}:{' '}
                          <strong>{formatCents(leg.amountCents)}</strong>
                          {leg.reference ? ` · Ref: ${leg.reference}` : ''}
                        </span>
                        <button
                          type="button"
                          className="btn"
                          onClick={() => handleRemovePaymentLeg(idx)}
                        >
                          Quitar
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              <div className="field">
                <label htmlFor="checkout-method">Método de pago</label>
                <select
                  id="checkout-method"
                  value={payMethod}
                  onChange={(e) =>
                    handleMethodChange(e.target.value as PaymentMethod)
                  }
                >
                  <option value="cash">{paymentMethodLabel('cash')}</option>
                  <option value="card">{paymentMethodLabel('card')}</option>
                  <option value="transfer">
                    {paymentMethodLabel('transfer')}
                  </option>
                  <option value="voucher">
                    {paymentMethodLabel('voucher')}
                  </option>
                </select>
              </div>

              <div className="field">
                <label htmlFor="checkout-amount">Monto recibido ($)</label>
                <div className="row">
                  <input
                    id="checkout-amount"
                    ref={amountInputRef}
                    type="text"
                    style={{ flex: 1 }}
                    value={amountInput}
                    onChange={(e) => {
                      amountEditedSinceAutoFillRef.current = true;
                      setAmountInput(e.target.value);
                    }}
                  />
                  <button
                    type="button"
                    className="btn"
                    onClick={handleAddPaymentLeg}
                    disabled={remainingCents <= 0}
                  >
                    + Agregar pago parcial
                  </button>
                </div>
              </div>

              {showsReference && (
                <div className="field">
                  <label htmlFor="checkout-reference">
                    Referencia / Confirmación
                  </label>
                  <input
                    id="checkout-reference"
                    ref={referenceInputRef}
                    type="text"
                    value={referenceInput}
                    onChange={(e) => setReferenceInput(e.target.value)}
                    placeholder="Folio de terminal, autorización o vale..."
                  />
                </div>
              )}

              {payMethod === 'cash' && (
                <div className="kpi-card">
                  <div className="kpi-label">Cambio al cliente</div>
                  <div className="kpi-value" style={{ color: 'var(--accent-green)' }}>
                    {formatCents(changeCents)}
                  </div>
                </div>
              )}

              <label className="row" style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))' }}>
                <input
                  type="checkbox"
                  checked={printReceipt}
                  onChange={(e) => setPrintReceipt(e.target.checked)}
                />
                Imprimir ticket térmico
              </label>

              <div className="row" style={{ justifyContent: 'flex-end', marginTop: 6 }}>
                <button type="button" className="btn" onClick={onCloseCheckout}>
                  ESC Cancelar
                </button>
                <button
                  type="submit"
                  className="btn btn-success"
                  disabled={submitting || cart.length === 0}
                >
                  {submitting ? 'Registrando...' : 'Confirmar Cobro'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}

      {/* Temporary Zero-Stock Quick-Add Modal */}
      {zeroStockProduct && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="Sin existencia — Alta rápida temporal"
        >
          <div className="modal-card narrow">
            <div className="panel-header">
              <h2>Sin existencia — Alta rápida temporal</h2>
              <button
                type="button"
                className="btn"
                onClick={() => setZeroStockProduct(null)}
                disabled={zeroStockSubmitting}
              >
                Cancelar
              </button>
            </div>
            <form
              onSubmit={handleZeroStockSubmit}
              style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
            >
              <div className="kpi-card">
                <div style={{ fontWeight: 700 }}>{zeroStockProduct.name}</div>
                <div style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                  Código: {zeroStockProduct.barcode} · {zeroStockProduct.size} ·{' '}
                  {zeroStockProduct.color}
                </div>
              </div>
              <div className="field">
                <label htmlFor="zero-stock-qty">
                  Cantidad a ingresar a inventario
                </label>
                <input
                  id="zero-stock-qty"
                  ref={zeroStockInputRef}
                  type="number"
                  min={1}
                  step={1}
                  value={zeroStockQtyInput}
                  onChange={(e) => setZeroStockQtyInput(e.target.value)}
                  autoFocus
                />
              </div>
              <div className="row" style={{ justifyContent: 'flex-end' }}>
                <button
                  type="button"
                  className="btn"
                  onClick={() => setZeroStockProduct(null)}
                  disabled={zeroStockSubmitting}
                >
                  Cancelar
                </button>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={zeroStockSubmitting}
                >
                  {zeroStockSubmitting
                    ? 'Ingresando...'
                    : 'Ingresar y Agregar al Ticket'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}

      <HistoryView
        isOpen={historyOpen}
        onClose={() => onSetHistoryOpen(false)}
        onNotify={onNotify}
      />
    </div>
  );
};
