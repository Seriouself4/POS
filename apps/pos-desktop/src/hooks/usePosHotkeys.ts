import { useEffect, useRef } from 'react';
import { actions, type ActionKey } from '../lib/actions';

export type PosHotkeyHandlers = Partial<Record<ActionKey | 'Delete' | 'Escape', () => void>>;

export function usePosHotkeys(handlers: PosHotkeyHandlers): void {
  const handlersRef = useRef(handlers);
  handlersRef.current = handlers;

  useEffect(() => {
    function handleKeyDown(event: KeyboardEvent) {
      if (event.ctrlKey && event.key.toLowerCase() === 'p') {
        event.preventDefault();
        return;
      }
      if (event.altKey || event.metaKey || event.ctrlKey || event.repeat) return;
      const modal = document.querySelector('[aria-modal="true"]');
      if (modal && event.key === 'Tab') {
        const focusable = Array.from(modal.querySelectorAll<HTMLElement>(
          'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex="0"]',
        ));
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (first && (!modal.contains(document.activeElement) || (event.shiftKey ? document.activeElement === first : document.activeElement === last))) {
          event.preventDefault();
          (event.shiftKey ? last : first).focus();
        }
        return;
      }
      if (event.key === 'Delete') {
        const target = event.target;
        if (modal || (target instanceof HTMLElement && target.closest('input, textarea, select, [contenteditable="true"]'))) return;
      } else if (!(event.key in actions) && event.key !== 'Escape') {
        return;
      }
      event.preventDefault();
      if (modal && event.key !== 'Escape') return;
      handlersRef.current[event.key as keyof PosHotkeyHandlers]?.();
    }
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, []);
}
