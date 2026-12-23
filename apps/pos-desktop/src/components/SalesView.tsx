import { actions } from '../lib/actions';
import { useCan } from '../lib/session';
import React, { useEffect, useRef, useState } from 'react';
import { completeProducts, createSale, quickAddZeroStock, verifyDiscountPin } from '../lib/ipc';
import { formatCents, parseStrictPesosToCents, paymentMethodLabel } from '../lib/format';
import {
  MAX_QTY,
  numericErrorMessage,
  parseUint,
} from '../lib/numeric';
import { PAYMENT_METHODS, PaymentMethodIcon } from '../lib/paymentMethods';
import type {
  CartLine,
  LastSaleSummary,
  PaymentInput,
  PaymentMethod,
  ProductStockDto,
  SaleReceiptDto,
  VentaTicket,
} from '../types/pos';
import { useTabCompletion } from '../hooks/useTabCompletion';
import { CompletionList, completionOptionId } from './CompletionList';
import { HistoryView } from './HistoryView';
import { NumericInput } from './NumericInput';
import { PaymentMethodControl } from './PaymentMethodControl';
import { StockReadout } from './StockReadout';

/**
 * TEMPORARY FLAG: Allows quick-adding positive stock when scanning or clicking
 * a zero-stock garment during a POS sale. Remove once inventory counts stabilize.
 */
export const TEMP_ALLOW_ZERO_STOCK_QUICK_ADD = true;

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
  tickets?: VentaTicket[];
  activeTicketId?: string;
  discountAuthPin?: string;
  lastSaleSummary?: LastSaleSummary | null;
  isAdmin?: boolean;
  discountOpen?: boolean;
  onOpenDiscount?: () => void;
  onCloseDiscount?: () => void;
  onSelectTicket?: (id: string) => void;
  onSwitchNextTicket?: () => void;
  onParkOrCycleTicket?: () => void;
  onDiscardActiveTicket?: () => void;
  onApplyLineDiscount?: (idx: number, discountCents: number, authPin?: string) => void;
  checkoutOpen: boolean;
  onOpenCheckout: () => void;
  onCloseCheckout: () => void;
  onOpenExchange: () => void;
  onReprintLast: () => void;
  historyOpen: boolean;
  onSetHistoryOpen: (open: boolean) => void;
  cashierName: string;
  onNotify: (msg: string, isError?: boolean) => void;
  onSaleCompleted: (receipt: SaleReceiptDto, summary?: LastSaleSummary) => void;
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
  tickets,
  activeTicketId,
  discountAuthPin,
  lastSaleSummary,
  isAdmin,
  discountOpen: discountOpenProp,
  onOpenDiscount,
  onCloseDiscount,
  onSelectTicket,
  onSwitchNextTicket,
  onParkOrCycleTicket,
  onDiscardActiveTicket,
  onApplyLineDiscount,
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
  const isSessionAdmin = isAdmin ?? can('admin');
  const [query, setQuery] = useState('');
  const queryRef = useRef(query);
  queryRef.current = query;
  const [loading, setLoading] = useState(false);

  // Discount modal state (F11)
  const [localDiscountOpen, setLocalDiscountOpen] = useState(false);
  const discountModalOpen = discountOpenProp ?? localDiscountOpen;
  const [discountPesosInput, setDiscountPesosInput] = useState('0.00');
  const [discountPctInput, setDiscountPctInput] = useState('0.00');
  const [discountPinInput, setDiscountPinInput] = useState('');
  const [discountSubmitting, setDiscountSubmitting] = useState(false);
  const [discountError, setDiscountError] = useState<string | null>(null);
  const discountPesosRef = useRef<HTMLInputElement | null>(null);

  const visibleTickets: VentaTicket[] =
    tickets && tickets.length > 0
      ? tickets
      : [{ id: 'ticket-1', number: 1, items: cart, selectedIdx: selectedCartIdx }];
  const currentTicketId = activeTicketId ?? visibleTickets[0].id;
  const openDiscountModal = () => {
    if (cart.length === 0) {
      onNotify('Agrega al menos una prenda al ticket para aplicar descuento.', true);
      return;
    }
    if (onOpenDiscount) onOpenDiscount();
    else setLocalDiscountOpen(true);
  };
  const closeDiscountModal = () => {
    setDiscountError(null);
    if (onCloseDiscount) onCloseDiscount();
    else setLocalDiscountOpen(false);
  };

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
  const submittingRef = useRef(false);
  const lastExactScanRef = useRef<{ barcode: string; at: number } | null>(null);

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

  const safeSelectedIdx =
    cart.length > 0 ? Math.min(Math.max(0, selectedCartIdx), cart.length - 1) : 0;
  const selectedLine = cart.length > 0 ? cart[safeSelectedIdx] : null;
  const selectedLineSubtotalCents = selectedLine
    ? selectedLine.qty * selectedLine.unitPriceCents
    : 0;

  useEffect(() => {
    if (!discountModalOpen || !selectedLine) return;
    const initial = Math.max(
      0,
      Math.min(selectedLine.discountCents ?? 0, selectedLineSubtotalCents),
    );
    setDiscountPesosInput((initial / 100).toFixed(2));
    setDiscountPctInput(
      selectedLineSubtotalCents > 0
        ? ((initial * 100) / selectedLineSubtotalCents).toFixed(2)
        : '0.00',
    );
    setDiscountPinInput('');
    setDiscountError(null);
    setTimeout(() => {
      discountPesosRef.current?.focus();
      discountPesosRef.current?.select();
    }, 0);
  }, [discountModalOpen, safeSelectedIdx, selectedLineSubtotalCents]);

  useEffect(() => {
    if (!discountModalOpen || onCloseDiscount) return;
    const close = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !discountSubmitting) {
        setLocalDiscountOpen(false);
      }
    };
    window.addEventListener('keydown', close);
    return () => window.removeEventListener('keydown', close);
  }, [discountModalOpen, discountSubmitting, onCloseDiscount]);

  const totalItemQty = cart.reduce((sum, line) => sum + line.qty, 0);
  const totalCents = cart.reduce(
    (sum, line) =>
      sum + Math.max(0, line.qty * line.unitPriceCents - (line.discountCents ?? 0)),
    0,
  );
  const legsSum = paymentLegs.reduce((sum, leg) => sum + leg.amountCents, 0);
  const remainingCents = Math.max(0, totalCents - legsSum);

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
    const available =
      product.availableQty ??
      Math.max(
        0,
        product.stockQty - (product.reservedUnDeductedQty ?? product.apartadosQty),
      );
    const inCartQty = cart.find((l) => l.product.id === product.id)?.qty ?? 0;
    if (available <= inCartQty) {
      return onNotify(
        `Sin unidades disponibles para ${product.name} (disponible: ${available}).`,
        true,
      );
    }
    onAddProduct(product, 1);
  }

  function handleSelectCompletionProduct(
    product: ProductStockDto,
    fromExactScan = false,
  ) {
    if (fromExactScan) {
      const now = Date.now();
      const key = product.barcode;
      const last = lastExactScanRef.current;
      if (last && last.barcode === key && now - last.at < 150) {
        setQuery('');
        return;
      }
      lastExactScanRef.current = { barcode: key, at: now };
    }
    handleAttemptAddProduct(product);
    setQuery('');
  }

  const salesCompletion = useTabCompletion<ProductStockDto>({
    query,
    fetchSuggestions: (q) => completeProducts(q, 'sale_search', 20),
    getCanonicalText: (p) => p.name,
    onFillText: (text) => setQuery(text),
    onSelect: (p) => {
      const q = queryRef.current.trim();
      const isExact = q.length > 0 && p.barcode === q;
      handleSelectCompletionProduct(p, isExact);
    },
    isBarcodeField: true,
    enabled: can('products_read') && !checkoutOpen && !discountModalOpen && !zeroStockProduct,
  });

  async function handleZeroStockSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!zeroStockProduct) return;
    const parsedQty = parseUint(zeroStockQtyInput, {
      allowZero: false,
      min: 1,
      max: MAX_QTY,
    });
    if (!parsedQty.ok) {
      onNotify(
        numericErrorMessage(parsedQty.reason, 'Cantidad', `1–${MAX_QTY}`),
        true,
      );
      return;
    }
    const qty = parsedQty.value;
    setZeroStockSubmitting(true);
    try {
      const updated = await quickAddZeroStock({
        productId: zeroStockProduct.id,
        qty,
      });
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
    if (!trimmed) return;
    setLoading(true);
    try {
      const fresh =
        (await salesCompletion.flush()) ??
        (await completeProducts(trimmed, 'sale_search', 20));
      if (fresh.exactBarcodeMatch) {
        salesCompletion.close();
        handleSelectCompletionProduct(fresh.exactBarcodeMatch, true);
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

  function handleInsertAction() {
    if (
      salesCompletion.isOpen &&
      salesCompletion.highlightedIdx >= 0 &&
      salesCompletion.highlightedIdx < salesCompletion.items.length
    ) {
      const chosen = salesCompletion.items[salesCompletion.highlightedIdx];
      salesCompletion.close();
      handleSelectCompletionProduct(chosen, false);
      return;
    }
    if (salesCompletion.exactBarcodeMatch) {
      salesCompletion.close();
      handleSelectCompletionProduct(salesCompletion.exactBarcodeMatch, true);
      return;
    }
    onIncrementSelected();
  }

  function handleMethodChange(nextMethod: PaymentMethod) {
    setPayMethod(nextMethod);
    if (nextMethod !== 'cash') {
      setAmountInput((remainingCents / 100).toFixed(2));
    }
    amountEditedSinceAutoFillRef.current = false;
  }

  useEffect(() => {
    if (!checkoutOpen) return;

    function handleModalKeyDown(e: KeyboardEvent) {
      const active = document.activeElement;

      if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
        if (e.defaultPrevented) return;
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
        active instanceof HTMLInputElement ||
        active instanceof HTMLTextAreaElement ||
        (active instanceof HTMLElement && active.isContentEditable)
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

  const requiresReference = payMethod === 'card' || payMethod === 'voucher';
  const showsReference = payMethod !== 'cash';

  function handleAddPaymentLeg() {
    if (remainingCents <= 0) {
      onNotify('El total de la venta ya está cubierto.', true);
      return;
    }
    const parsed = parseStrictPesosToCents(amountInput);
    if (parsed === null || parsed <= 0) {
      onNotify('Monto recibido: ingresa un valor válido mayor a $0.00.', true);
      return;
    }
    if (payMethod !== 'cash' && parsed > remainingCents) {
      onNotify(
        'El monto parcial no en efectivo no puede exceder el saldo restante.',
        true,
      );
      return;
    }
    const trimmedRef = referenceInput.trim();
    if (requiresReference && !trimmedRef) {
      onNotify(
        'Referencia / Confirmación requerida para pagos con tarjeta o vale.',
        true,
      );
      referenceInputRef.current?.focus();
      return;
    }
    const legAmountCents =
      payMethod === 'cash' ? Math.min(parsed, remainingCents) : parsed;
    const leg: PaymentInput = {
      method: payMethod,
      amountCents: legAmountCents,
      tenderedCents: payMethod === 'cash' ? parsed : legAmountCents,
      reference: showsReference && trimmedRef ? trimmedRef : null,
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

  const paidCents = parseStrictPesosToCents(amountInput);
  const changeCents =
    payMethod === 'cash' && paidCents !== null
      ? Math.max(0, paidCents - remainingCents)
      : 0;

  async function handleConfirmCheckout(e: React.FormEvent) {
    e.preventDefault();
    if (submittingRef.current || submitting || cart.length === 0) return;

    let payments: PaymentInput[];
    if (paymentLegs.length === 0) {
      if (paidCents === null) {
        onNotify('Monto recibido: ingresa un valor válido.', true);
        return;
      }
      if (paidCents < totalCents) {
        onNotify('El monto recibido es menor al total de la venta.', true);
        return;
      }
      if (payMethod !== 'cash' && paidCents > totalCents) {
        onNotify(
          'Los pagos no en efectivo deben ser por el monto exacto.',
          true,
        );
        return;
      }
      const trimmedRef = referenceInput.trim();
      if (requiresReference && !trimmedRef) {
        onNotify(
          'Referencia / Confirmación requerida para pagos con tarjeta o vale.',
          true,
        );
        referenceInputRef.current?.focus();
        return;
      }
      payments = [
        {
          method: payMethod,
          amountCents: totalCents,
          tenderedCents: payMethod === 'cash' ? paidCents : totalCents,
          reference: showsReference && trimmedRef ? trimmedRef : null,
        },
      ];
    } else if (remainingCents === 0) {
      payments = paymentLegs;
    } else {
      if (paidCents === null) {
        onNotify('Monto recibido: ingresa un valor válido.', true);
        return;
      }
      if (paidCents < remainingCents) {
        onNotify('El monto recibido es menor al saldo restante.', true);
        return;
      }
      if (payMethod !== 'cash' && paidCents > remainingCents) {
        onNotify(
          'Los pagos no en efectivo deben ser por el monto exacto.',
          true,
        );
        return;
      }
      const trimmedRef = referenceInput.trim();
      if (requiresReference && !trimmedRef) {
        onNotify(
          'Referencia / Confirmación requerida para pagos con tarjeta o vale.',
          true,
        );
        referenceInputRef.current?.focus();
        return;
      }
      payments = [
        ...paymentLegs,
        {
          method: payMethod,
          amountCents: remainingCents,
          tenderedCents: payMethod === 'cash' ? paidCents : remainingCents,
          reference: showsReference && trimmedRef ? trimmedRef : null,
        },
      ];
    }

    submittingRef.current = true;
    setSubmitting(true);
    try {
      const hasDiscount = cart.some((line) => (line.discountCents ?? 0) > 0);
      const receipt = await createSale({
        input: {
          items: cart.map((line) => ({
            productId: line.product.id,
            qty: line.qty,
            unitPriceCents: line.unitPriceCents,
            discountCents: line.discountCents ?? 0,
          })),
          payments,
          cashierName,
          printReceipt,
          discountAuthPin: hasDiscount ? (discountAuthPin ?? null) : null,
        },
      });
      const tenderedTotalCents = payments.reduce(
        (sum, leg) => sum + (leg.tenderedCents ?? leg.amountCents),
        0,
      );
      const summary: LastSaleSummary = {
        totalCents: receipt.totalCents,
        paidCents: tenderedTotalCents,
        changeCents: Math.max(0, tenderedTotalCents - receipt.totalCents),
      };
      onSaleCompleted(receipt, summary);
      onClearCart();
      onCloseCheckout();
      onNotify(
        `Venta ${receipt.folio} cobrada (${formatCents(receipt.totalCents)})`,
      );
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'No se pudo completar la venta',
        true,
      );
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  }

  const parsedDiscountPesos = parseStrictPesosToCents(discountPesosInput);
  const previewDiscountCents =
    parsedDiscountPesos === null
      ? 0
      : Math.max(0, Math.min(parsedDiscountPesos, selectedLineSubtotalCents));
  const previewNewLineTotalCents = Math.max(
    0,
    selectedLineSubtotalCents - previewDiscountCents,
  );

  function handleDiscountPesosChange(raw: string) {
    setDiscountPesosInput(raw);
    setDiscountError(null);
    const parsed = parseStrictPesosToCents(raw);
    if (parsed === null) return;
    const clamped = Math.max(0, Math.min(parsed, selectedLineSubtotalCents));
    setDiscountPctInput(
      selectedLineSubtotalCents > 0
        ? ((clamped * 100) / selectedLineSubtotalCents).toFixed(2)
        : '0.00',
    );
  }

  function handleDiscountPctChange(raw: string) {
    setDiscountPctInput(raw);
    setDiscountError(null);
    const parsedPct = Number(raw);
    if (!Number.isFinite(parsedPct)) return;
    const clampedPct = Math.max(0, Math.min(parsedPct, 100));
    const pctBps = Math.round(clampedPct * 100);
    const cents = Math.max(
      0,
      Math.min(
        Math.round((selectedLineSubtotalCents * pctBps) / 10000),
        selectedLineSubtotalCents,
      ),
    );
    setDiscountPesosInput((cents / 100).toFixed(2));
  }

  async function handleConfirmDiscount(e: React.FormEvent) {
    e.preventDefault();
    if (!selectedLine || discountSubmitting) return;
    if (parsedDiscountPesos === null || parsedDiscountPesos < 0) {
      setDiscountError('Ingresa un descuento válido en pesos.');
      return;
    }
    const clamped = Math.min(parsedDiscountPesos, selectedLineSubtotalCents);
    let authPinToCache = discountAuthPin;
    if (clamped > 0 && !isSessionAdmin) {
      const pinToVerify = discountPinInput.trim() || discountAuthPin || '';
      if (!pinToVerify) {
        setDiscountError('Ingresa el PIN de administrador para autorizar el descuento.');
        return;
      }
      setDiscountSubmitting(true);
      try {
        const res = await verifyDiscountPin(pinToVerify);
        if (!res.valid) {
          setDiscountError('PIN de administrador inválido.');
          return;
        }
        authPinToCache = pinToVerify;
      } catch (err) {
        setDiscountError(
          err instanceof Error ? err.message : 'Error validando PIN de administrador.',
        );
        return;
      } finally {
        setDiscountSubmitting(false);
      }
    }
    onApplyLineDiscount?.(safeSelectedIdx, clamped, authPinToCache);
    closeDiscountModal();
    onNotify(
      clamped > 0
        ? `Descuento aplicado (${formatCents(clamped)}) a ${selectedLine.product.name}.`
        : `Descuento quitado de ${selectedLine.product.name}.`,
    );
  }

  function handleRemoveDiscount() {
    if (!selectedLine) return;
    onApplyLineDiscount?.(safeSelectedIdx, 0);
    closeDiscountModal();
    onNotify(`Descuento quitado de ${selectedLine.product.name}.`);
  }

  return (
    <div className="sales-layout">
      <div className="panel">
        <form onSubmit={handleSearchSubmit} className="sales-toolbar">
          <div className="sales-toolbar-left">
            <div className="completion-anchor" style={{ position: 'relative', flex: 1, display: 'flex' }}>
              <input
                id="sales-barcode-input"
                ref={searchInputRef}
                type="text"
                role="combobox"
                aria-autocomplete="list"
                aria-expanded={salesCompletion.isOpen}
                aria-controls="sales-barcode-completion"
                aria-activedescendant={
                  salesCompletion.isOpen && salesCompletion.highlightedIdx >= 0
                    ? completionOptionId(
                        'sales-barcode-completion',
                        salesCompletion.highlightedIdx,
                      )
                    : undefined
                }
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={salesCompletion.onKeyDown}
                onFocus={salesCompletion.onFocus}
                onBlur={salesCompletion.onBlur}
                aria-label="Código de barras, SKU o prenda (Enter para buscar/agregar)"
                placeholder="Escanear código de barras o escribir nombre/talla/color..."
                disabled={!can("products_read")}
                autoFocus
                style={{ width: '100%' }}
              />
              <CompletionList<ProductStockDto>
                id="sales-barcode-completion"
                items={salesCompletion.items}
                totalMatches={salesCompletion.totalMatches}
                truncated={salesCompletion.truncated}
                isOpen={salesCompletion.isOpen}
                highlightedIdx={salesCompletion.highlightedIdx}
                onHighlight={salesCompletion.setHighlightedIdx}
                onSelect={(prod) => salesCompletion.selectItem(prod)}
                getKey={(prod) => prod.id}
                ariaLabel="Sugerencias de prendas"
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
              disabled={!can('checkout') || cart.length === 0}
              onClick={openDiscountModal}
              title={actions.F11}
            >
              {actions.F11}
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
        <div className="cart-panel-group">
          <div
            className="panel"
            style={{ display: 'flex', flexDirection: 'column', minHeight: 0 }}
          >
            <div className="panel-header">
              <h2>Ticket de Venta Actual</h2>
              <span style={{ color: 'var(--text-muted)', fontSize: 'calc(12px * var(--pos-text-scale, 1))' }}>
                Artículos: {totalItemQty}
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
                        Escanea una prenda o busca por nombre para comenzar.
                      </td>
                    </tr>
                  ) : (
                    cart.map((line, idx) => {
                      const lineDiscount = line.discountCents ?? 0;
                      const lineNet = Math.max(
                        0,
                        line.qty * line.unitPriceCents - lineDiscount,
                      );
                      return (
                        <tr
                          key={line.product.id}
                          className={idx === selectedCartIdx ? 'selected' : ''}
                          onClick={() => onSelectCartIdx(idx)}
                        >
                          <td>{line.product.barcode}</td>
                          <td>
                            {line.product.name}
                            {lineDiscount > 0 && (
                              <span
                                className="line-discount-tag"
                                data-testid="line-discount-tag"
                              >
                                -{formatCents(lineDiscount)}
                              </span>
                            )}
                          </td>
                          <td>
                            {line.product.size} / {line.product.color}
                          </td>
                          <td className="cant-col">{line.qty}</td>
                          <td className="num">{formatCents(line.unitPriceCents)}</td>
                          <td className="num">{formatCents(lineNet)}</td>
                          <td>
                            <StockReadout
                              stockKnown={line.product.stockKnown}
                              stockQty={line.product.stockQty}
                              apartadosQty={line.product.apartadosQty}
                              reservedUnDeductedQty={line.product.reservedUnDeductedQty}
                              availableQty={line.product.availableQty}
                            />
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          </div>

          <div
            className="ticket-tabs-bar"
            role="tablist"
            aria-label="Tickets de venta"
          >
            {visibleTickets.map((ticket) => {
              const count = ticket.items.reduce((s, l) => s + l.qty, 0);
              const isActive = ticket.id === currentTicketId;
              return (
                <button
                  key={ticket.id}
                  type="button"
                  role="tab"
                  aria-selected={isActive}
                  className={`ticket-tab ${isActive ? 'active' : ''}`}
                  onClick={() => onSelectTicket?.(ticket.id)}
                >
                  Ticket #{ticket.number} ({count})
                </button>
              );
            })}
          </div>
        </div>
      </div>

      {/* Rebuilt Ventas Footer */}
      <div className="sales-footer">
        <div className="sales-footer-left">
          <div className="sales-footer-qty">
            <span className="sales-footer-qty-big" data-testid="sales-total-qty">
              {totalItemQty}
            </span>
            <div className="sales-footer-qty-copy">
              <strong>
                {totalItemQty === 1 ? 'Artículo en la venta' : 'Artículos en la venta'}
              </strong>
              <span>{cart.length} {cart.length === 1 ? 'línea' : 'líneas'}</span>
            </div>
          </div>
          <div className="sales-footer-actions">
            <button
              type="button"
              className="btn"
              disabled={!onSwitchNextTicket || visibleTickets.length <= 1}
              onClick={onSwitchNextTicket}
            >
              Cambiar
            </button>
            <button
              type="button"
              className="btn"
              disabled={!can('checkout') || !onParkOrCycleTicket}
              onClick={onParkOrCycleTicket}
              title={actions.F8}
            >
              {actions.F8}
            </button>
            <button
              type="button"
              className="btn"
              disabled={!onDiscardActiveTicket || (cart.length === 0 && visibleTickets.length <= 1)}
              onClick={onDiscardActiveTicket}
            >
              Eliminar
            </button>
          </div>
          <div className="sales-prev-summary" aria-label="Resumen del ticket anterior">
            <div className="sales-prev-metric">
              <span className="sales-prev-label">Total:</span>
              <span className="sales-prev-val" data-testid="prev-sale-total">
                {formatCents(lastSaleSummary?.totalCents ?? 0)}
              </span>
            </div>
            <div className="sales-prev-metric">
              <span className="sales-prev-label">Pagó Con:</span>
              <span className="sales-prev-val" data-testid="prev-sale-paid">
                {formatCents(lastSaleSummary?.paidCents ?? 0)}
              </span>
            </div>
            <div className="sales-prev-metric">
              <span className="sales-prev-label">Cambio:</span>
              <span className="sales-prev-val" data-testid="prev-sale-change">
                {formatCents(lastSaleSummary?.changeCents ?? 0)}
              </span>
            </div>
          </div>
        </div>

        <div className="sales-footer-right">
          <div className="sales-footer-total-box">
            <span className="sales-footer-total-label">TOTAL A PAGAR</span>
            <div className="sales-total-amount pos-total-due-amount" data-testid="sales-total">
              {formatCents(totalCents)}
            </div>
          </div>
          <div className="sales-footer-right-actions">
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
      </div>

      {/* F11 Descuento Modal */}
      {discountModalOpen && selectedLine && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="Aplicar Descuento"
        >
          <div className="modal-card narrow">
            <div className="panel-header">
              <h2>Aplicar Descuento ({actions.F11})</h2>
              <button
                type="button"
                className="btn"
                onClick={closeDiscountModal}
                disabled={discountSubmitting}
              >
                ESC Cancelar
              </button>
            </div>
            <form onSubmit={handleConfirmDiscount} className="discount-modal-body">
              <div className="discount-modal-item">
                <strong>{selectedLine.product.name}</strong>
                <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                  {selectedLine.qty} × {formatCents(selectedLine.unitPriceCents)} ={' '}
                  {formatCents(selectedLineSubtotalCents)}
                </span>
              </div>

              <div className="discount-modal-grid">
                <div className="field">
                  <label htmlFor="discount-pesos">Descuento ($)</label>
                  <NumericInput
                    id="discount-pesos"
                    ref={discountPesosRef}
                    kind="money"
                    value={discountPesosInput}
                    onValueChange={handleDiscountPesosChange}
                  />
                </div>
                <div className="field">
                  <label htmlFor="discount-pct">Descuento (%)</label>
                  <NumericInput
                    id="discount-pct"
                    kind="money"
                    value={discountPctInput}
                    onValueChange={handleDiscountPctChange}
                  />
                </div>
              </div>

              <div className="discount-modal-result">
                <span>Nuevo importe</span>
                <span data-testid="discount-new-total">
                  {formatCents(previewNewLineTotalCents)}
                </span>
              </div>

              {!isSessionAdmin && (
                <div className="field">
                  <label htmlFor="discount-admin-pin">PIN de administrador</label>
                  <input
                    id="discount-admin-pin"
                    type="password"
                    value={discountPinInput}
                    onChange={(e) => {
                      setDiscountPinInput(e.target.value);
                      setDiscountError(null);
                    }}
                    placeholder={
                      discountAuthPin
                        ? 'PIN autorizado en este ticket (dejar vacío para reusar)'
                        : 'Ingresa PIN de administrador...'
                    }
                  />
                </div>
              )}

              {discountError && (
                <div className="notice-banner notice-error" role="alert">
                  <span>{discountError}</span>
                </div>
              )}

              <div className="discount-modal-footer">
                <button
                  type="button"
                  className="btn"
                  onClick={handleRemoveDiscount}
                  disabled={discountSubmitting}
                >
                  Quitar descuento
                </button>
                <div className="row">
                  <button
                    type="button"
                    className="btn"
                    onClick={closeDiscountModal}
                    disabled={discountSubmitting}
                  >
                    Cancelar
                  </button>
                  <button
                    type="submit"
                    className="btn btn-primary"
                    disabled={discountSubmitting}
                  >
                    {discountSubmitting ? 'Validando...' : 'Aplicar descuento'}
                  </button>
                </div>
              </div>
            </form>
          </div>
        </div>
      )}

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
              <div className="kpi-card pos-total-due-card">
                <div className="kpi-label">Total a cobrar</div>
                {paymentLegs.length === 0 ? (
                  <div
                    className="kpi-value pos-total-due-amount"
                    data-testid="checkout-total-due"
                  >
                    {formatCents(totalCents)}
                  </div>
                ) : (
                  <div
                    className="pos-total-due-breakdown"
                    data-testid="checkout-total-breakdown"
                  >
                    <span className="pos-total-due-expr">
                      {formatCents(totalCents)}
                      {paymentLegs.map((leg, i) => (
                        <React.Fragment key={`expr-${leg.method}-${i}`}>
                          {' − '}
                          {formatCents(leg.amountCents)}
                        </React.Fragment>
                      ))}
                      {' = '}
                    </span>
                    <span
                      className="kpi-value pos-total-due-amount"
                      data-testid="checkout-total-due"
                    >
                      {formatCents(remainingCents)}
                    </span>
                  </div>
                )}
                <div
                  data-testid="checkout-total-qty"
                  style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)', marginTop: 2 }}
                >
                  {totalItemQty} {totalItemQty === 1 ? 'artículo' : 'artículos'}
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
                        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                          <PaymentMethodIcon method={leg.method} size={14} />
                          {paymentMethodLabel(leg.method)}:{' '}
                          <strong>{formatCents(leg.amountCents)}</strong>
                          {leg.reference ? ` · Ref: ${leg.reference}` : ''}
                        </span>
                        <button
                          type="button"
                          className="btn"
                          disabled={submitting}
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
                <label>Método de pago</label>
                <PaymentMethodControl
                  value={payMethod}
                  onChange={handleMethodChange}
                  disabled={submitting}
                />
              </div>

              <div className="field">
                <label htmlFor="checkout-amount">Monto recibido ($)</label>
                <div className="row">
                  <NumericInput
                    id="checkout-amount"
                    ref={amountInputRef}
                    kind="money"
                    style={{ flex: 1 }}
                    value={amountInput}
                    onValueChange={(v) => {
                      amountEditedSinceAutoFillRef.current = true;
                      setAmountInput(v);
                    }}
                  />
                  <button
                    type="button"
                    className="btn"
                    onClick={handleAddPaymentLeg}
                    disabled={submitting || remainingCents <= 0}
                  >
                    + Agregar pago parcial
                  </button>
                </div>
              </div>

              {showsReference && (
                <div className="field">
                  <label htmlFor="checkout-reference">
                    Referencia / Confirmación
                    {requiresReference ? ' *' : ' (opcional)'}
                  </label>
                  <input
                    id="checkout-reference"
                    ref={referenceInputRef}
                    type="text"
                    value={referenceInput}
                    onChange={(e) => setReferenceInput(e.target.value)}
                    placeholder={
                      payMethod === 'transfer'
                        ? 'Clave de rastreo o referencia (opcional)...'
                        : 'Folio de terminal, autorización o vale...'
                    }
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
                <NumericInput
                  id="zero-stock-qty"
                  ref={zeroStockInputRef}
                  kind="uint"
                  value={zeroStockQtyInput}
                  onValueChange={setZeroStockQtyInput}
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
