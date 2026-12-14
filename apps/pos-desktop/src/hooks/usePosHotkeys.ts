import { useEffect, useRef } from 'react';

export interface PosHotkeyHandlers {
  onF1?: () => void;
  onF2?: () => void;
  onF3?: () => void;
  onF4?: () => void;
  onF5?: () => void;
  onF6?: () => void;
  onF7?: () => void;
  onF8?: () => void;
  onF9?: () => void;
  onF10?: () => void;
  onF11?: () => void;
  onF12?: () => void;
  onInsert?: () => void;
  onDelete?: () => void;
  onCtrlP?: () => void;
  onReprint?: () => void;
  onEscape?: () => void;
}

function isEditableWithText(target: EventTarget | null): boolean {
  if (target instanceof HTMLTextAreaElement) {
    return target.value.length > 0;
  }
  if (target instanceof HTMLInputElement) {
    const type = target.type.toLowerCase();
    if (type === 'checkbox' || type === 'radio' || type === 'button' || type === 'submit') {
      return false;
    }
    return target.value.length > 0;
  }
  return false;
}

export function usePosHotkeys(handlers: PosHotkeyHandlers): void {
  const handlersRef = useRef<PosHotkeyHandlers>(handlers);
  handlersRef.current = handlers;

  useEffect(() => {
    function handleKeyDown(event: KeyboardEvent) {
      const h = handlersRef.current;

      if (event.ctrlKey && !event.altKey && event.key.toLowerCase() === 'p') {
        event.preventDefault();
        (h.onCtrlP ?? h.onReprint)?.();
        return;
      }

      if (event.altKey || event.metaKey) {
        return;
      }

      switch (event.key) {
        case 'F1':
          event.preventDefault();
          h.onF1?.();
          break;
        case 'F2':
          event.preventDefault();
          h.onF2?.();
          break;
        case 'F3':
          event.preventDefault();
          h.onF3?.();
          break;
        case 'F4':
          event.preventDefault();
          h.onF4?.();
          break;
        case 'F5':
          event.preventDefault();
          h.onF5?.();
          break;
        case 'F6':
          event.preventDefault();
          h.onF6?.();
          break;
        case 'F7':
          event.preventDefault();
          h.onF7?.();
          break;
        case 'F8':
          event.preventDefault();
          h.onF8?.();
          break;
        case 'F9':
          event.preventDefault();
          h.onF9?.();
          break;
        case 'F10':
          event.preventDefault();
          (h.onF10 ?? h.onReprint)?.();
          break;
        case 'F11':
          event.preventDefault();
          h.onF11?.();
          break;
        case 'F12':
          event.preventDefault();
          h.onF12?.();
          break;
        case 'Insert':
          event.preventDefault();
          h.onInsert?.();
          break;
        case 'Delete':
          if (!isEditableWithText(event.target)) {
            event.preventDefault();
            h.onDelete?.();
          }
          break;
        case 'Escape':
          event.preventDefault();
          h.onEscape?.();
          break;
        default:
          break;
      }
    }

    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, []);
}
