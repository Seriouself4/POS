import React, { useEffect, useId, useRef, useState } from 'react';
import { formatCents, paymentMethodLabel } from '../lib/format';
import {
  MAX_MONEY_CENTS,
  numericErrorMessage,
  parseMoneyCents,
} from '../lib/numeric';
import { PaymentMethodIcon } from '../lib/paymentMethods';
import type { PaymentInput, PaymentMethod } from '../types/pos';
import { NumericInput } from './NumericInput';
import { PaymentMethodControl } from './PaymentMethodControl';

export type LayawayPaymentMode = 'anticipo' | 'abono' | 'liquidation';

export interface LayawayPaymentModalProps {
  open: boolean;
  mode: LayawayPaymentMode;
  folio?: string | null;
  customerName: string;
  customerPhone?: string | null;
  totalCents: number;
  paidCents: number;
  balanceCents: number;
  expectedBalanceCents?: number;
  submitting?: boolean;
  errorMessage?: string | null;
  onCancel: () => void;
  onConfirm: (payments: PaymentInput[]) => Promise<void> | void;
}

function methodLabel(method: PaymentMethod): string {
  return method === 'voucher' ? 'VALETODO' : paymentMethodLabel(method);
}

function requiresReference(method: PaymentMethod): boolean {
  return method === 'card' || method === 'voucher';
}

function showsReferenceField(method: PaymentMethod): boolean {
  return method === 'card' || method === 'voucher' || method === 'transfer';
}

function formatCentsPlain(cents: number): string {
  return (Math.max(0, cents) / 100).toFixed(2);
}

export const LayawayPaymentModal: React.FC<LayawayPaymentModalProps> = ({
  open,
  mode,
  folio,
  customerName,
  customerPhone,
  totalCents,
  paidCents,
  balanceCents,
  submitting = false,
  errorMessage = null,
  onCancel,
  onConfirm,
}) => {
  const titleId = useId();
  const [intendedInput, setIntendedInput] = useState('0.00');
  const [payMethod, setPayMethod] = useState<PaymentMethod>('cash');
  const [amountInput, setAmountInput] = useState('0.00');
  const [referenceInput, setReferenceInput] = useState('');
  const [paymentLegs, setPaymentLegs] = useState<PaymentInput[]>([]);
  const [localError, setLocalError] = useState<string | null>(null);
  const [internalBusy, setInternalBusy] = useState(false);

  const intendedInputRef = useRef<HTMLInputElement | null>(null);
  const amountInputRef = useRef<HTMLInputElement | null>(null);
  const referenceInputRef = useRef<HTMLInputElement | null>(null);
  const submitLockRef = useRef(false);
  const lastFocusedMethodRef = useRef<PaymentMethod | null>(null);

  const busy = submitting || internalBusy;
  const maxAllowedCents = Math.max(0, balanceCents);

  // Initialize state when modal opens
  useEffect(() => {
    if (!open) {
      submitLockRef.current = false;
      lastFocusedMethodRef.current = null;
      return;
    }
    const defaultIntended =
      mode === 'anticipo' ? 0 : Math.max(0, balanceCents);
    const formatted = formatCentsPlain(defaultIntended);
    setIntendedInput(formatted);
    setPayMethod('cash');
    setAmountInput(formatted);
    setReferenceInput('');
    setPaymentLegs([]);
    setLocalError(null);
    setInternalBusy(false);
    submitLockRef.current = false;
    lastFocusedMethodRef.current = 'cash';
    requestAnimationFrame(() => {
      if (mode === 'liquidation') {
        amountInputRef.current?.focus();
        amountInputRef.current?.select();
      } else {
        intendedInputRef.current?.focus();
        intendedInputRef.current?.select();
      }
    });
  }, [open, mode, balanceCents, folio]);

  // Escape closes with no-op unless currently submitting
  useEffect(() => {
    if (!open) return;
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key === 'Escape' && !busy) {
        e.preventDefault();
        e.stopPropagation();
        onCancel();
      }
    }
    window.addEventListener('keydown', handleKeyDown, true);
    return () => window.removeEventListener('keydown', handleKeyDown, true);
  }, [open, busy, onCancel]);

  // Focus rules when switching payment method:
  // - card / voucher -> auto-focus reference input (required)
  // - transfer -> optional reference, do NOT steal focus to reference
  // - cash -> keep/move focus to amount input
  useEffect(() => {
    if (!open) return;
    if (lastFocusedMethodRef.current === payMethod) return;
    lastFocusedMethodRef.current = payMethod;
    if (requiresReference(payMethod)) {
      referenceInputRef.current?.focus();
      referenceInputRef.current?.select();
    } else if (payMethod === 'cash') {
      amountInputRef.current?.focus();
      amountInputRef.current?.select();
    }
  }, [open, payMethod]);

  if (!open) return null;

  const legsSumCents = paymentLegs.reduce((sum, l) => sum + l.amountCents, 0);

  const intendedParsed =
    mode === 'liquidation'
      ? { ok: true as const, value: maxAllowedCents }
      : parseMoneyCents(intendedInput, {
          allowZero: mode === 'anticipo',
          minCents: mode === 'anticipo' ? 0 : 1,
          maxCents: MAX_MONEY_CENTS,
        });

  const targetCents = intendedParsed.ok
    ? Math.min(intendedParsed.value, maxAllowedCents)
    : legsSumCents;
  const intendedExceedsBalance =
    mode !== 'liquidation' &&
    intendedParsed.ok &&
    intendedParsed.value > maxAllowedCents;

  const remainingTargetCents = Math.max(0, targetCents - legsSumCents);
  const resultingBalanceCents = Math.max(
    0,
    maxAllowedCents - (intendedParsed.ok && !intendedExceedsBalance ? intendedParsed.value : legsSumCents),
  );

  const amountParsed = parseMoneyCents(amountInput, {
    allowZero: true,
    minCents: 0,
    maxCents: MAX_MONEY_CENTS,
  });

  const cashChangeCents =
    payMethod === 'cash' && amountParsed.ok && remainingTargetCents > 0
      ? Math.max(0, amountParsed.value - remainingTargetCents)
      : 0;

  const isZeroAnticipo =
    mode === 'anticipo' &&
    paymentLegs.length === 0 &&
    intendedParsed.ok &&
    intendedParsed.value === 0;

  const modalTitle =
    mode === 'anticipo'
      ? 'Registrar Anticipo y Abrir Apartado'
      : mode === 'liquidation'
        ? `Liquidar Apartado${folio ? ` — ${folio}` : ''}`
        : `Abonar a Apartado${folio ? ` — ${folio}` : ''}`;

  const confirmLabel =
    mode === 'anticipo'
      ? isZeroAnticipo
        ? 'Abrir sin anticipo ($0.00)'
        : 'Confirmar Anticipo'
      : mode === 'liquidation'
        ? 'Confirmar Liquidación'
        : 'Confirmar Abono';

  function handleMethodChange(next: PaymentMethod) {
    setPayMethod(next);
    setLocalError(null);
    if (next !== 'cash' && remainingTargetCents > 0) {
      setAmountInput(formatCentsPlain(remainingTargetCents));
    }
    if (!showsReferenceField(next)) {
      setReferenceInput('');
    }
  }

  function handleIntendedChange(nextVal: string) {
    setIntendedInput(nextVal);
    setLocalError(null);
    const parsed = parseMoneyCents(nextVal, {
      allowZero: true,
      minCents: 0,
      maxCents: MAX_MONEY_CENTS,
    });
    if (parsed.ok) {
      const nextRemaining = Math.max(0, parsed.value - legsSumCents);
      setAmountInput(formatCentsPlain(nextRemaining));
    }
  }

  function handleRejectedInput(reason: string, label: string) {
    setLocalError(
      numericErrorMessage(
        reason as Parameters<typeof numericErrorMessage>[0],
        label,
        '$0.00–$9,999,999.99',
      ),
    );
  }

  function handleAddPartialLeg() {
    setLocalError(null);
    if (paymentLegs.length === 0 && mode !== 'liquidation') {
      if (!intendedParsed.ok) {
        setLocalError(
          numericErrorMessage(
            intendedParsed.reason,
            mode === 'anticipo' ? 'Anticipo inicial' : 'Monto a abonar',
          ),
        );
        return;
      }
      if (intendedParsed.value > maxAllowedCents) {
        setLocalError(
          `El monto no puede superar el saldo pendiente (${formatCents(maxAllowedCents)}).`,
        );
        return;
      }
    }
    if (remainingTargetCents <= 0) {
      setLocalError('El pago planeado ya está cubierto por las parcialidades.');
      return;
    }
    const legAmountParsed = parseMoneyCents(amountInput, {
      allowZero: false,
      minCents: 1,
      maxCents: MAX_MONEY_CENTS,
    });
    if (!legAmountParsed.ok) {
      setLocalError(
        numericErrorMessage(
          legAmountParsed.reason,
          'Monto parcial',
          '$0.01–$9,999,999.99',
        ),
      );
      return;
    }
    const rawCents = legAmountParsed.value;
    if (payMethod !== 'cash' && rawCents > remainingTargetCents) {
      setLocalError(
        `El pago con ${methodLabel(payMethod)} no puede exceder el restante (${formatCents(remainingTargetCents)}).`,
      );
      return;
    }
    const trimmedRef = referenceInput.trim();
    if (requiresReference(payMethod) && !trimmedRef) {
      setLocalError(
        `Ingresa la referencia o autorización para ${methodLabel(payMethod)}.`,
      );
      referenceInputRef.current?.focus();
      return;
    }

    const appliedCents =
      payMethod === 'cash' ? Math.min(rawCents, remainingTargetCents) : rawCents;
    const leg: PaymentInput = {
      method: payMethod,
      amountCents: appliedCents,
      tenderedCents: payMethod === 'cash' ? rawCents : appliedCents,
      reference:
        showsReferenceField(payMethod) && trimmedRef ? trimmedRef : null,
    };

    const nextLegs = [...paymentLegs, leg];
    const nextRemaining = Math.max(
      0,
      targetCents - nextLegs.reduce((sum, l) => sum + l.amountCents, 0),
    );
    setPaymentLegs(nextLegs);
    setReferenceInput('');
    setAmountInput(formatCentsPlain(nextRemaining));
    if (nextRemaining > 0 && !requiresReference(payMethod)) {
      amountInputRef.current?.focus();
      amountInputRef.current?.select();
    }
  }

  function handleRemoveLeg(idx: number) {
    setLocalError(null);
    const nextLegs = paymentLegs.filter((_, i) => i !== idx);
    const nextRemaining = Math.max(
      0,
      targetCents - nextLegs.reduce((sum, l) => sum + l.amountCents, 0),
    );
    setPaymentLegs(nextLegs);
    setAmountInput(formatCentsPlain(nextRemaining));
  }

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (busy || submitLockRef.current) return;
    setLocalError(null);

    if (mode !== 'liquidation') {
      if (!intendedParsed.ok) {
        setLocalError(
          numericErrorMessage(
            intendedParsed.reason,
            mode === 'anticipo' ? 'Anticipo inicial' : 'Monto a abonar',
          ),
        );
        return;
      }
      if (intendedParsed.value > maxAllowedCents) {
        setLocalError(
          `El monto no puede superar el saldo pendiente (${formatCents(maxAllowedCents)}).`,
        );
        return;
      }
      if (legsSumCents > intendedParsed.value) {
        setLocalError(
          'Las parcialidades agregadas superan el monto indicado. Ajusta el monto o quita una parcialidad.',
        );
        return;
      }
    }

    if (mode === 'anticipo' && isZeroAnticipo) {
      submitLockRef.current = true;
      setInternalBusy(true);
      try {
        await onConfirm([]);
      } finally {
        setInternalBusy(false);
        submitLockRef.current = false;
      }
      return;
    }

    if (targetCents <= 0) {
      setLocalError('El monto del pago debe ser mayor a $0.00.');
      return;
    }

    let finalPayments: PaymentInput[];
    if (remainingTargetCents === 0 && paymentLegs.length > 0) {
      finalPayments = paymentLegs;
    } else {
      const tenderedParsed = parseMoneyCents(amountInput, {
        allowZero: false,
        minCents: 1,
        maxCents: MAX_MONEY_CENTS,
      });
      if (!tenderedParsed.ok) {
        setLocalError(
          numericErrorMessage(
            tenderedParsed.reason,
            payMethod === 'cash' ? 'Efectivo recibido' : 'Monto del pago',
            '$0.01–$9,999,999.99',
          ),
        );
        return;
      }
      const tenderedCents = tenderedParsed.value;
      if (tenderedCents < remainingTargetCents) {
        setLocalError(
          `El monto recibido (${formatCents(tenderedCents)}) es insuficiente para cubrir ${formatCents(remainingTargetCents)}.`,
        );
        return;
      }
      if (payMethod !== 'cash' && tenderedCents > remainingTargetCents) {
        setLocalError(
          `El pago con ${methodLabel(payMethod)} no permite cambio ni sobrepago (debe ser exacto ${formatCents(remainingTargetCents)}).`,
        );
        return;
      }
      const trimmedRef = referenceInput.trim();
      if (requiresReference(payMethod) && !trimmedRef) {
        setLocalError(
          `Ingresa la referencia o autorización para ${methodLabel(payMethod)}.`,
        );
        referenceInputRef.current?.focus();
        return;
      }
      finalPayments = [
        ...paymentLegs,
        {
          method: payMethod,
          amountCents: remainingTargetCents,
          tenderedCents:
            payMethod === 'cash' ? tenderedCents : remainingTargetCents,
          reference:
            showsReferenceField(payMethod) && trimmedRef ? trimmedRef : null,
        },
      ];
    }

    // Final invariant check
    if (finalPayments.some((leg) => leg.amountCents <= 0)) {
      setLocalError('No se permiten pagos en cero.');
      return;
    }

    submitLockRef.current = true;
    setInternalBusy(true);
    try {
      await onConfirm(finalPayments);
    } finally {
      setInternalBusy(false);
      submitLockRef.current = false;
    }
  }

  const displayedError = localError ?? errorMessage;
  const arithmeticSummary =
    paymentLegs.length > 0 && targetCents > 0
      ? `${formatCents(targetCents)} − ${paymentLegs
          .map((l) => formatCents(l.amountCents))
          .join(' − ')} = ${formatCents(remainingTargetCents)}`
      : null;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
    >
      <div className="modal-card narrow layaway-payment-modal">
        <div className="panel-header">
          <h2 id={titleId}>{modalTitle}</h2>
          <button
            type="button"
            className="btn"
            onClick={onCancel}
            disabled={busy}
          >
            ESC Cancelar
          </button>
        </div>

        <div className="layaway-modal-summary">
          <div className="layaway-modal-meta">
            <span>
              <strong>Folio:</strong> {folio ?? 'Nuevo apartado'}
            </span>
            <span>
              <strong>Cliente:</strong> {customerName}
              {customerPhone ? ` · ${customerPhone}` : ''}
            </span>
          </div>
          <div className="grid-3">
            <div className="kpi-card">
              <div className="kpi-label">Total del apartado</div>
              <div className="kpi-value">{formatCents(totalCents)}</div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Abonado</div>
              <div className="kpi-value">{formatCents(paidCents)}</div>
            </div>
            <div className="kpi-card">
              <div className="kpi-label">Saldo actual</div>
              <div className="kpi-value" style={{ color: 'var(--accent-blue)' }}>
                {formatCents(maxAllowedCents)}
              </div>
            </div>
          </div>
        </div>

        {displayedError && (
          <div className="layaway-modal-error" role="alert">
            {displayedError}
          </div>
        )}

        <form
          onSubmit={handleSubmit}
          className="layaway-payment-form"
          style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
        >
          <div className="grid-2" style={{ alignItems: 'end' }}>
            <div className="field">
              <label htmlFor="layaway-modal-intended">
                {mode === 'anticipo'
                  ? 'Anticipo inicial ($)'
                  : mode === 'liquidation'
                    ? 'Monto a liquidar (fijo)'
                    : 'Monto a abonar ($)'}
              </label>
              {mode === 'liquidation' ? (
                <div
                  className="kpi-card"
                  data-testid="layaway-liquidation-locked"
                >
                  <div
                    className="pos-total-due-amount"
                    style={{ color: 'var(--accent-blue)' }}
                  >
                    {formatCents(maxAllowedCents)}
                  </div>
                </div>
              ) : (
                <NumericInput
                  id="layaway-modal-intended"
                  ref={intendedInputRef}
                  kind="money"
                  value={intendedInput}
                  disabled={busy || paymentLegs.length > 0}
                  onValueChange={handleIntendedChange}
                  onRejected={(reason) =>
                    handleRejectedInput(
                      reason,
                      mode === 'anticipo'
                        ? 'Anticipo inicial'
                        : 'Monto a abonar',
                    )
                  }
                />
              )}
              {intendedExceedsBalance && (
                <span className="field-error">
                  Supera el saldo pendiente ({formatCents(maxAllowedCents)})
                </span>
              )}
            </div>

            <div className="kpi-card">
              <div className="kpi-label">Saldo resultante</div>
              <div
                className="kpi-value"
                data-testid="layaway-resulting-balance"
                style={{
                  color:
                    resultingBalanceCents === 0
                      ? 'var(--accent-green)'
                      : 'var(--text-primary)',
                }}
              >
                {formatCents(resultingBalanceCents)}
              </div>
            </div>
          </div>

          {arithmeticSummary && (
            <div
              className="kpi-card layaway-arithmetic-card"
              data-testid="layaway-remaining-arithmetic"
            >
              <div className="kpi-label">Por cubrir en este pago</div>
              <div className="layaway-arithmetic-expr">{arithmeticSummary}</div>
              <div className="pos-total-due-amount">
                {formatCents(remainingTargetCents)}
              </div>
            </div>
          )}

          {paymentLegs.length > 0 && (
            <div className="kpi-card">
              <div className="kpi-label" style={{ marginBottom: 4 }}>
                Parcialidades agregadas ({paymentLegs.length})
              </div>
              <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
                {paymentLegs.map((leg, idx) => (
                  <div
                    key={`${leg.method}-${idx}`}
                    className="layaway-payment-leg-row"
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 8,
                    }}
                  >
                    <span
                      style={{
                        display: 'inline-flex',
                        alignItems: 'center',
                        gap: 6,
                      }}
                    >
                      <PaymentMethodIcon method={leg.method} size={15} />
                      <span>{methodLabel(leg.method)}:</span>
                      <strong>{formatCents(leg.amountCents)}</strong>
                      {leg.method === 'cash' &&
                      leg.tenderedCents !== undefined &&
                      leg.tenderedCents > leg.amountCents ? (
                        <span className="muted-note">
                          (Recibido {formatCents(leg.tenderedCents)}, cambio{' '}
                          {formatCents(leg.tenderedCents - leg.amountCents)})
                        </span>
                      ) : null}
                      {leg.reference ? (
                        <span className="muted-note">
                          · Ref: {leg.reference}
                        </span>
                      ) : null}
                    </span>
                    <button
                      type="button"
                      className="btn"
                      disabled={busy}
                      onClick={() => handleRemoveLeg(idx)}
                    >
                      Quitar
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {!isZeroAnticipo && remainingTargetCents > 0 && (
            <>
              <div className="field">
                <span className="field-label-text">Método de pago</span>
                <PaymentMethodControl
                  value={payMethod}
                  onChange={handleMethodChange}
                  disabled={busy}
                />
              </div>

              <div className="field">
                <label htmlFor="layaway-modal-amount">
                  {payMethod === 'cash'
                    ? 'Efectivo recibido ($)'
                    : 'Monto del pago ($)'}
                </label>
                <div className="row">
                  <NumericInput
                    id="layaway-modal-amount"
                    ref={amountInputRef}
                    kind="money"
                    style={{ flex: 1 }}
                    value={amountInput}
                    disabled={busy}
                    onValueChange={(v) => {
                      setLocalError(null);
                      setAmountInput(v);
                    }}
                    onRejected={(reason) =>
                      handleRejectedInput(
                        reason,
                        payMethod === 'cash'
                          ? 'Efectivo recibido'
                          : 'Monto del pago',
                      )
                    }
                  />
                  <button
                    type="button"
                    className="btn"
                    disabled={busy || remainingTargetCents <= 0}
                    onClick={handleAddPartialLeg}
                  >
                    + Agregar pago parcial
                  </button>
                </div>
              </div>

              {showsReferenceField(payMethod) && (
                <div className="field">
                  <label htmlFor="layaway-modal-reference">
                    {requiresReference(payMethod)
                      ? 'Referencia / Confirmación *'
                      : 'Referencia (opcional)'}
                  </label>
                  <input
                    id="layaway-modal-reference"
                    ref={referenceInputRef}
                    type="text"
                    value={referenceInput}
                    disabled={busy}
                    onChange={(e) => {
                      setLocalError(null);
                      setReferenceInput(e.target.value);
                    }}
                    placeholder={
                      requiresReference(payMethod)
                        ? 'Folio de terminal, autorización o vale (requerido)'
                        : 'Clave de rastreo o referencia (opcional)'
                    }
                  />
                </div>
              )}

              {payMethod === 'cash' && (
                <div className="kpi-card">
                  <div className="kpi-label">Cambio al cliente</div>
                  <div
                    className="kpi-value"
                    data-testid="layaway-cash-change"
                    style={{ color: 'var(--accent-green)' }}
                  >
                    {formatCents(cashChangeCents)}
                  </div>
                </div>
              )}
            </>
          )}

          <div
            className="row"
            style={{ justifyContent: 'flex-end', marginTop: 6 }}
          >
            <button
              type="button"
              className="btn"
              onClick={onCancel}
              disabled={busy}
            >
              Cancelar
            </button>
            <button
              type="submit"
              className="btn btn-success"
              disabled={busy || intendedExceedsBalance}
            >
              {busy ? 'Registrando...' : confirmLabel}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
