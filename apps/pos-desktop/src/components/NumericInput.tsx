import React, { forwardRef, useEffect, useRef, useState } from 'react';
import {
  isAllowedNumericDraft,
  type NumericErrorReason,
  type NumericKind,
} from '../lib/numeric';

export interface NumericInputProps
  extends Omit<
    React.InputHTMLAttributes<HTMLInputElement>,
    'value' | 'onChange' | 'type' | 'inputMode'
  > {
  kind: NumericKind;
  value: string;
  onValueChange: (value: string) => void;
  onRejected?: (reason: NumericErrorReason, attempted: string) => void;
}

function classifyRejection(
  attempted: string,
  kind: NumericKind,
): NumericErrorReason {
  if (kind !== 'sint' && attempted.includes('-')) {
    return 'negative';
  }
  if (kind === 'money' && /^\d*\.\d{3,}$/.test(attempted)) {
    return 'too_many_decimals';
  }
  return 'invalid';
}

function computeNextDraft(el: HTMLInputElement, inserted: string): string {
  const start = el.selectionStart ?? el.value.length;
  const end = el.selectionEnd ?? el.value.length;
  return el.value.slice(0, start) + inserted + el.value.slice(end);
}

const GUARDED_BEFOREINPUT_TYPES = new Set([
  'insertText',
  'insertFromPaste',
  'insertFromDrop',
  'insertReplacementText',
]);

export const NumericInput = forwardRef<HTMLInputElement, NumericInputProps>(
  function NumericInput(
    {
      kind,
      value,
      onValueChange,
      onRejected,
      onPaste,
      onDrop,
      onCompositionStart,
      onCompositionEnd,
      ...rest
    },
    forwardedRef,
  ) {
    const innerRef = useRef<HTMLInputElement | null>(null);
    const composingRef = useRef(false);
    const [composingValue, setComposingValue] = useState<string | null>(null);
    const onRejectedRef = useRef(onRejected);
    onRejectedRef.current = onRejected;

    const setRef = (node: HTMLInputElement | null) => {
      innerRef.current = node;
      if (typeof forwardedRef === 'function') {
        forwardedRef(node);
      } else if (forwardedRef) {
        forwardedRef.current = node;
      }
    };

    useEffect(() => {
      const el = innerRef.current;
      if (!el) return;

      const handleBeforeInput = (event: Event) => {
        const inputEvent = event as InputEvent;
        if (inputEvent.isComposing || composingRef.current) return;
        if (!GUARDED_BEFOREINPUT_TYPES.has(inputEvent.inputType)) return;

        const inserted =
          inputEvent.data ?? inputEvent.dataTransfer?.getData('text/plain') ?? '';
        const next = computeNextDraft(el, inserted);
        if (!isAllowedNumericDraft(next, kind)) {
          inputEvent.preventDefault();
          onRejectedRef.current?.(classifyRejection(next, kind), next);
        }
      };

      el.addEventListener('beforeinput', handleBeforeInput);
      return () => {
        el.removeEventListener('beforeinput', handleBeforeInput);
      };
    }, [kind]);

    const handleChange = (e: React.ChangeEvent<HTMLInputElement>) => {
      const next = e.currentTarget.value;
      if (composingRef.current) {
        setComposingValue(next);
        return;
      }
      if (!isAllowedNumericDraft(next, kind)) {
        onRejected?.(classifyRejection(next, kind), next);
        return;
      }
      onValueChange(next);
    };

    const handlePaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
      const pasted = e.clipboardData.getData('text');
      const next = computeNextDraft(e.currentTarget, pasted);
      if (!isAllowedNumericDraft(next, kind)) {
        e.preventDefault();
        onRejected?.(classifyRejection(next, kind), next);
        return;
      }
      onPaste?.(e);
    };

    const handleDrop = (e: React.DragEvent<HTMLInputElement>) => {
      const dropped = e.dataTransfer.getData('text');
      const next = computeNextDraft(e.currentTarget, dropped);
      if (!isAllowedNumericDraft(next, kind)) {
        e.preventDefault();
        onRejected?.(classifyRejection(next, kind), next);
        return;
      }
      onDrop?.(e);
    };

    const handleCompositionStart = (
      e: React.CompositionEvent<HTMLInputElement>,
    ) => {
      composingRef.current = true;
      setComposingValue(e.currentTarget.value);
      onCompositionStart?.(e);
    };

    const handleCompositionEnd = (
      e: React.CompositionEvent<HTMLInputElement>,
    ) => {
      composingRef.current = false;
      const next = e.currentTarget.value;
      setComposingValue(null);
      if (!isAllowedNumericDraft(next, kind)) {
        e.currentTarget.value = value;
        onRejected?.(classifyRejection(next, kind), next);
        return;
      }
      if (next !== value) {
        onValueChange(next);
      }
      onCompositionEnd?.(e);
    };

    return (
      <input
        {...rest}
        ref={setRef}
        type="text"
        inputMode={kind === 'money' ? 'decimal' : 'numeric'}
        autoComplete={rest.autoComplete ?? 'off'}
        spellCheck={rest.spellCheck ?? false}
        value={composingValue ?? value}
        onChange={handleChange}
        onPaste={handlePaste}
        onDrop={handleDrop}
        onCompositionStart={handleCompositionStart}
        onCompositionEnd={handleCompositionEnd}
      />
    );
  },
);
