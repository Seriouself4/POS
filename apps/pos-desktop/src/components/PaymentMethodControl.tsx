import React, { useId, useRef } from 'react';
import {
  PAYMENT_METHOD_LABELS,
  PAYMENT_METHODS,
  PaymentMethodIcon,
} from '../lib/paymentMethods';
import type { PaymentMethod } from '../types/pos';

export interface PaymentMethodControlProps {
  value: PaymentMethod;
  onChange: (m: PaymentMethod) => void;
  methods?: PaymentMethod[];
  disabled?: boolean;
  ariaLabel?: string;
  showHint?: boolean;
}

const DEFAULT_METHODS: PaymentMethod[] = [...PAYMENT_METHODS];

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return (
    tag === 'INPUT' ||
    tag === 'TEXTAREA' ||
    tag === 'SELECT' ||
    target.isContentEditable
  );
}

export const PaymentMethodControl: React.FC<PaymentMethodControlProps> = ({
  value,
  onChange,
  methods = DEFAULT_METHODS,
  disabled = false,
  ariaLabel = 'Método de pago',
  showHint = true,
}) => {
  const hintId = useId();
  const btnRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const activeIdx = methods.indexOf(value);

  function selectByIndex(nextIdx: number) {
    if (disabled || methods.length === 0) return;
    const wrapped = (nextIdx + methods.length) % methods.length;
    const nextMethod = methods[wrapped];
    onChange(nextMethod);
    btnRefs.current[wrapped]?.focus();
  }

  function handleKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    if (disabled || methods.length === 0) return;
    if (isEditableTarget(e.target)) return;

    const currentIdx = activeIdx >= 0 ? activeIdx : 0;
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
      e.preventDefault();
      selectByIndex(currentIdx + 1);
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
      e.preventDefault();
      selectByIndex(currentIdx - 1);
    }
  }

  return (
    <div className="payment-method-control">
      <div
        className="payment-method-group"
        role="radiogroup"
        aria-label={ariaLabel}
        aria-describedby={showHint ? hintId : undefined}
        onKeyDown={handleKeyDown}
      >
        {methods.map((method, idx) => {
          const isSelected = value === method;
          const tabIndex = isSelected || (activeIdx === -1 && idx === 0) ? 0 : -1;
          return (
            <button
              key={method}
              ref={(el) => {
                btnRefs.current[idx] = el;
              }}
              type="button"
              role="radio"
              aria-checked={isSelected}
              tabIndex={tabIndex}
              disabled={disabled}
              className={`payment-method-btn${isSelected ? ' is-active' : ''}`}
              onClick={() => {
                if (!disabled) {
                  onChange(method);
                }
              }}
            >
              <PaymentMethodIcon method={method} className="payment-method-icon" />
              <span className="payment-method-label">
                {PAYMENT_METHOD_LABELS[method]}
              </span>
            </button>
          );
        })}
      </div>
      {showHint && (
        <div id={hintId} className="payment-method-hint">
          Usa ← y → para cambiar método
        </div>
      )}
    </div>
  );
};
