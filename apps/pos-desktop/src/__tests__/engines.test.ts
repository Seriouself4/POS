import React, { useState } from 'react';
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  CompletionList,
  completionOptionId,
} from '../components/CompletionList';
import { NumericInput } from '../components/NumericInput';
import {
  type CompletionFetchResult,
  useTabCompletion,
} from '../hooks/useTabCompletion';
import { parseProductDescription } from '../lib/descriptionParser';
import { onCatalogUpdated } from '../lib/ipc';
import { normalizeText } from '../lib/normalize';
import {
  isAllowedNumericDraft,
  MAX_DELTA,
  MAX_MONEY_CENTS,
  MAX_QTY,
  numericErrorMessage,
  parseMoneyCents,
  parseSint,
  parseUint,
} from '../lib/numeric';
import type { CatalogParseVocabDto } from '../types/pos';

afterEach(() => {
  vi.useRealTimers();
});

describe('normalizeText', () => {
  it('strips diacritics, lowercases, collapses whitespace, trims, and keeps leading zeros', () => {
    expect(normalizeText('  Pantalón   Ázul  00123  ')).toBe(
      'pantalon azul 00123',
    );
    expect(normalizeText('BLEACH\t\nAZUL')).toBe('bleach azul');
    expect(normalizeText('   ')).toBe('');
  });
});

describe('numeric', () => {
  it('distinguishes empty from explicit zero', () => {
    expect(parseMoneyCents('')).toEqual({ ok: false, reason: 'empty' });
    expect(parseMoneyCents('   ')).toEqual({ ok: false, reason: 'empty' });
    expect(parseMoneyCents('0')).toEqual({ ok: true, value: 0 });
    expect(parseMoneyCents('0.00')).toEqual({ ok: true, value: 0 });
    expect(parseMoneyCents('0', { allowZero: false })).toEqual({
      ok: false,
      reason: 'out_of_range',
    });

    expect(parseUint('')).toEqual({ ok: false, reason: 'empty' });
    expect(parseUint('0')).toEqual({ ok: true, value: 0 });
    expect(parseUint('0', { allowZero: false })).toEqual({
      ok: false,
      reason: 'out_of_range',
    });

    expect(parseSint('')).toEqual({ ok: false, reason: 'empty' });
    expect(parseSint('0')).toEqual({ ok: true, value: 0 });
    expect(parseSint('-0')).toEqual({ ok: true, value: 0 });
  });

  it('rejects invalid formats, scientific notation, negatives, >2 decimals, and overflow', () => {
    for (const bad of ['abc', '2x5', '1e3', '1.2.3', '$10', '1,000']) {
      expect(parseMoneyCents(bad)).toEqual({ ok: false, reason: 'invalid' });
      expect(parseUint(bad)).toEqual({ ok: false, reason: 'invalid' });
      expect(parseSint(bad)).toEqual({ ok: false, reason: 'invalid' });
    }
    expect(parseMoneyCents('12.345')).toEqual({
      ok: false,
      reason: 'too_many_decimals',
    });
    expect(parseMoneyCents('-5')).toEqual({ ok: false, reason: 'negative' });
    expect(parseUint('-5')).toEqual({ ok: false, reason: 'negative' });
    expect(parseSint('-5')).toEqual({ ok: true, value: -5 });

    // Exact boundaries & overflow
    expect(parseMoneyCents('9999999.99')).toEqual({
      ok: true,
      value: MAX_MONEY_CENTS,
    });
    expect(parseMoneyCents('10000000.00')).toEqual({
      ok: false,
      reason: 'out_of_range',
    });
    expect(parseMoneyCents('19.99')).toEqual({ ok: true, value: 1999 });
    expect(parseUint(String(MAX_QTY))).toEqual({ ok: true, value: MAX_QTY });
    expect(parseUint(String(MAX_QTY + 1))).toEqual({
      ok: false,
      reason: 'out_of_range',
    });
    expect(parseSint(String(-MAX_DELTA))).toEqual({
      ok: true,
      value: -MAX_DELTA,
    });
    expect(parseSint(String(-MAX_DELTA - 1))).toEqual({
      ok: false,
      reason: 'out_of_range',
    });
  });

  it('validates numeric drafts and error messages', () => {
    expect(isAllowedNumericDraft('', 'money')).toBe(true);
    expect(isAllowedNumericDraft('12.', 'money')).toBe(true);
    expect(isAllowedNumericDraft('12.34', 'money')).toBe(true);
    expect(isAllowedNumericDraft('12.345', 'money')).toBe(false);
    expect(isAllowedNumericDraft('1e3', 'money')).toBe(false);
    expect(isAllowedNumericDraft('-5', 'money')).toBe(false);
    expect(isAllowedNumericDraft('12', 'uint')).toBe(true);
    expect(isAllowedNumericDraft('12.5', 'uint')).toBe(false);
    expect(isAllowedNumericDraft('-', 'sint')).toBe(true);
    expect(isAllowedNumericDraft('-12', 'sint')).toBe(true);
    expect(isAllowedNumericDraft('12.5', 'sint')).toBe(false);

    expect(numericErrorMessage('empty', 'Precio')).toContain('Precio');
    expect(numericErrorMessage('out_of_range', 'Cantidad', '1–100')).toContain(
      '1–100',
    );
  });
});

describe('NumericInput', () => {
  it('guards invalid paste/change/drop/composition and allows valid editing & selection replacement', () => {
    const rejected: Array<[string, string]> = [];
    function Harness() {
      const [val, setVal] = useState('12.5');
      return React.createElement(NumericInput, {
        'aria-label': 'Precio',
        kind: 'money',
        value: val,
        onValueChange: setVal,
        onRejected: (reason, attempted) => rejected.push([reason, attempted]),
      });
    }
    render(React.createElement(Harness));
    const input = screen.getByLabelText('Precio') as HTMLInputElement;
    expect(input).toHaveAttribute('type', 'text');
    expect(input).toHaveAttribute('inputmode', 'decimal');

    // Invalid paste does NOT strip into a different number
    const pasteEvent = fireEvent.paste(input, {
      clipboardData: { getData: () => 'abc12' },
    });
    expect(pasteEvent).toBe(false);
    expect(input.value).toBe('12.5');

    // Invalid >2 decimals on change
    fireEvent.change(input, { target: { value: '12.345' } });
    expect(input.value).toBe('12.5');

    // Invalid drop
    input.setSelectionRange(0, 4);
    const dropEvent = fireEvent.drop(input, {
      dataTransfer: { getData: () => '1e3' },
    });
    expect(dropEvent).toBe(false);
    expect(input.value).toBe('12.5');

    // Invalid beforeinput
    input.setSelectionRange(4, 4);
    const beforeEv = new InputEvent('beforeinput', {
      bubbles: true,
      cancelable: true,
      inputType: 'insertText',
      data: 'x',
    });
    input.dispatchEvent(beforeEv);
    expect(beforeEv.defaultPrevented).toBe(true);

    // Invalid IME composition reverts on end
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: '2x5' } });
    fireEvent.compositionEnd(input, { target: { value: '2x5' } });
    expect(input.value).toBe('12.5');

    // Valid selection replacement / backspace / numpad decimal
    fireEvent.change(input, { target: { value: '12.50' } });
    expect(input.value).toBe('12.50');
    fireEvent.change(input, { target: { value: '' } });
    expect(input.value).toBe('');
    expect(rejected.length).toBeGreaterThanOrEqual(4);
  });
});

describe('descriptionParser', () => {
  const vocab: CatalogParseVocabDto = {
    colors: ['Bleach', 'Azul', 'Bleach Azul', 'Rojo', 'Negro', 'Café'],
    sizes: ['32', '34', '36', 'L', 'M', 'XL', '501'],
    models: ['501', '36', 'Levis 501'],
  };

  it('parses Bleach Vaquero 36 and Levis 501 Azul 36 without mutating input', () => {
    const simpleVocab: CatalogParseVocabDto = {
      colors: ['Bleach', 'Azul', 'Bleach Azul'],
      sizes: ['34', '36'],
      models: ['501'],
    };
    const desc1 = 'Bleach Vaquero 36';
    expect(parseProductDescription(desc1, simpleVocab)).toEqual({
      color: 'Bleach',
      size: '36',
    });
    expect(desc1).toBe('Bleach Vaquero 36');

    expect(
      parseProductDescription('Levis 501 Azul 36', {
        colors: ['Azul'],
        sizes: ['501', '36'],
        models: ['501'],
      }),
    ).toEqual({ color: 'Azul', size: '36' });
  });

  it('prefers longest multiword color match and rejects ambiguous distinct colors', () => {
    expect(parseProductDescription('Pantalón Bleach Azul 34', vocab)).toEqual({
      color: 'Bleach Azul',
      size: '34',
    });
    expect(parseProductDescription('Blusa Rojo y Azul 34', vocab)).toEqual({
      color: null,
      size: '34',
    });
    // Same color repeated is not ambiguous
    expect(parseProductDescription('Camisa Azul Azul 34', vocab)).toEqual({
      color: 'Azul',
      size: '34',
    });
    // Accent-insensitive NFD matching
    expect(parseProductDescription('Pantalon Cafe 34', vocab)).toEqual({
      color: 'Café',
      size: '34',
    });
    // Never invents unknown colors
    expect(parseProductDescription('Camisa Turquesa 34', vocab)).toEqual({
      color: null,
      size: '34',
    });
  });

  it('protects model/ref/length markers, L\\d{1,2}, and handles model/size collisions', () => {
    // Colliding token only -> null
    expect(parseProductDescription('Levis 501 Azul', vocab)).toEqual({
      color: 'Azul',
      size: null,
    });
    // Clean size beats colliding size
    expect(parseProductDescription('Levis 36 32', vocab)).toEqual({
      color: null,
      size: '32',
    });
    // Protected by prefix keywords & L\d{1,2}
    expect(parseProductDescription('Pantalon Mod. 32 Negro', vocab)).toEqual({
      color: 'Negro',
      size: null,
    });
    expect(parseProductDescription('Pantalon Ref 34 Largo 32', vocab)).toEqual({
      color: null,
      size: null,
    });
    expect(parseProductDescription('Pantalon 34 L32', vocab)).toEqual({
      color: null,
      size: '34',
    });
    expect(parseProductDescription('Pantalon 34 L 32', vocab)).toEqual({
      color: null,
      size: '34',
    });
    // Standalone L still matches as size
    expect(parseProductDescription('Camisa Negra L', {
      colors: ['Negra'],
      sizes: ['L'],
      models: [],
    })).toEqual({ color: 'Negra', size: 'L' });
    // Last valid size wins
    expect(parseProductDescription('Pantalon 32 34 Negro', vocab)).toEqual({
      color: 'Negro',
      size: '34',
    });
  });
});

interface MockItem {
  id: string;
  label: string;
  barcode?: string;
}

function CompletionHarness({
  fetchFn,
  isBarcodeField = false,
  debounceMs = 0,
  onSelect,
  onEnterNoMatch,
  onModalEsc,
  initialQuery = '',
}: {
  fetchFn: (q: string) => Promise<CompletionFetchResult<MockItem>>;
  isBarcodeField?: boolean;
  debounceMs?: number;
  onSelect: (item: MockItem) => void;
  onEnterNoMatch?: (query: string) => void;
  onModalEsc?: () => void;
  initialQuery?: string;
}) {
  const [query, setQuery] = useState(initialQuery);
  const comp = useTabCompletion<MockItem>({
    query,
    fetchSuggestions: fetchFn,
    getCanonicalText: (item) => item.label,
    onFillText: setQuery,
    onSelect,
    onEnterNoMatch,
    isBarcodeField,
    debounceMs,
  });

  return React.createElement(
    'div',
    {
      onKeyDown: (e: React.KeyboardEvent<HTMLDivElement>) => {
        if (e.key === 'Escape') onModalEsc?.();
      },
    },
    React.createElement('input', {
      'aria-label': 'Buscar',
      'aria-activedescendant':
        comp.highlightedIdx >= 0
          ? completionOptionId('comp-list', comp.highlightedIdx)
          : undefined,
      value: query,
      onChange: (e: React.ChangeEvent<HTMLInputElement>) =>
        setQuery(e.target.value),
      onFocus: comp.onFocus,
      onKeyDown: comp.onKeyDown,
      onBlur: comp.onBlur,
    }),
    React.createElement(
      'button',
      { type: 'button', onClick: () => setQuery('prog-query') },
      'Cambiar sin foco',
    ),
    React.createElement('button', { type: 'button' }, 'Siguiente'),
    React.createElement(CompletionList<MockItem>, {
      id: 'comp-list',
      items: comp.items,
      totalMatches: comp.totalMatches,
      truncated: comp.truncated,
      isOpen: comp.isOpen,
      highlightedIdx: comp.highlightedIdx,
      onSelect: comp.selectItem,
      onHighlight: comp.setHighlightedIdx,
      getKey: (item) => item.id,
      renderItem: (item) => React.createElement('span', null, item.label),
    }),
  );
}

describe('useTabCompletion & CompletionList', () => {
  it('never auto-highlights row 0, cycles highlight with Tab/Shift+Tab, and confirms with Enter', async () => {
    const onSelect = vi.fn();
    const fetchFn = vi.fn(async (): Promise<CompletionFetchResult<MockItem>> => ({
      items: [
        { id: '1', label: 'Bleach Vaquero 36' },
        { id: '2', label: 'Bleach Negro 34' },
      ],
      totalMatches: 2,
      truncated: false,
      commonPrefix: 'Bleach ',
    }));

    render(React.createElement(CompletionHarness, { fetchFn, onSelect }));
    const input = screen.getByLabelText('Buscar') as HTMLInputElement;
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: 'blea' } });

    await waitFor(() => expect(screen.getByRole('listbox')).toBeInTheDocument());
    const options = screen.getAllByRole('option');
    expect(options[0]).toHaveAttribute('aria-selected', 'false');
    expect(options[1]).toHaveAttribute('aria-selected', 'false');

    // Tab cycles highlight forward without mutating input or calling onSelect
    const tab1 = fireEvent.keyDown(input, { key: 'Tab' });
    expect(tab1).toBe(false);
    expect(input.value).toBe('blea');
    expect(onSelect).not.toHaveBeenCalled();
    expect(options[0]).toHaveAttribute('aria-selected', 'true');

    const tab2 = fireEvent.keyDown(input, { key: 'Tab' });
    expect(tab2).toBe(false);
    expect(options[1]).toHaveAttribute('aria-selected', 'true');

    // Wraps forward to 0
    const tab3 = fireEvent.keyDown(input, { key: 'Tab' });
    expect(tab3).toBe(false);
    expect(options[0]).toHaveAttribute('aria-selected', 'true');

    // Shift+Tab wraps backward to last item
    const shiftTab = fireEvent.keyDown(input, { key: 'Tab', shiftKey: true });
    expect(shiftTab).toBe(false);
    expect(options[1]).toHaveAttribute('aria-selected', 'true');

    // Enter confirms highlighted item
    const enterEv = fireEvent.keyDown(input, { key: 'Enter' });
    expect(enterEv).toBe(false);
    expect(onSelect).toHaveBeenCalledWith({ id: '2', label: 'Bleach Negro 34' });
  });

  it('shows truncation footer and closes on Escape so subsequent Tab advances focus', async () => {
    const onSelect = vi.fn();
    const fetchFn = vi.fn(async (): Promise<CompletionFetchResult<MockItem>> => ({
      items: [
        { id: '1', label: 'Bleach Azul' },
        { id: '2', label: 'Bleach Negro' },
      ],
      totalMatches: 9,
      truncated: true,
      commonPrefix: 'Bleach ',
    }));

    render(React.createElement(CompletionHarness, { fetchFn, onSelect }));
    const input = screen.getByLabelText('Buscar') as HTMLInputElement;
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: 'Bl' } });

    await waitFor(() =>
      expect(screen.getByText('Mostrando 2 de 9')).toBeInTheDocument(),
    );

    const esc = fireEvent.keyDown(input, { key: 'Escape' });
    expect(esc).toBe(false);
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();

    // Subsequent Tab advances focus (not prevented)
    const exitTab = fireEvent.keyDown(input, { key: 'Tab' });
    expect(exitTab).toBe(true);
  });

  it('does not fetch or open popovers on unfocused programmatic query updates', async () => {
    const fetchFn = vi.fn(async (): Promise<CompletionFetchResult<MockItem>> => ({
      items: [{ id: '1', label: 'Pantalon Programatico' }],
      totalMatches: 1,
      truncated: false,
      commonPrefix: 'Pantalon Programatico',
    }));

    render(
      React.createElement(CompletionHarness, {
        fetchFn,
        onSelect: vi.fn(),
        initialQuery: 'inicial',
      }),
    );
    await act(async () => {
      await Promise.resolve();
    });
    expect(fetchFn).not.toHaveBeenCalled();
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Cambiar sin foco' }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(fetchFn).not.toHaveBeenCalled();
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();
  });

  it('handles duplicate names and leading zeros while cycling with Tab and confirming with Enter', async () => {
    const onSelect = vi.fn();
    const fetchFn = vi.fn(async (q: string): Promise<CompletionFetchResult<MockItem>> => {
      if (q === '0012') {
        return {
          items: [
            { id: '1', label: '001234' },
            { id: '2', label: '001235' },
          ],
          totalMatches: 2,
          truncated: false,
          commonPrefix: '00123',
        };
      }
      return {
        items: [
          { id: 'a', label: 'Camisa Azul' },
          { id: 'b', label: 'Camisa Azul' },
        ],
        totalMatches: 2,
        truncated: false,
        commonPrefix: 'Camisa Azul',
      };
    });

    render(React.createElement(CompletionHarness, { fetchFn, onSelect }));
    const input = screen.getByLabelText('Buscar') as HTMLInputElement;
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: '0012' } });
    await waitFor(() => expect(screen.getByRole('listbox')).toBeInTheDocument());
    expect(input.value).toBe('0012');
    fireEvent.keyDown(input, { key: 'Tab' });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onSelect).toHaveBeenCalledWith({ id: '1', label: '001234' });

    fireEvent.change(input, { target: { value: 'cam' } });
    await waitFor(() =>
      expect(screen.getAllByText('Camisa Azul')).toHaveLength(2),
    );
    fireEvent.keyDown(input, { key: 'Tab' });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onSelect).toHaveBeenCalledWith({ id: 'a', label: 'Camisa Azul' });
  });

  it('discards stale out-of-order responses, never selects on blur, and stops Escape propagation', async () => {
    const resolvers: Record<string, (r: CompletionFetchResult<MockItem>) => void> = {};
    const fetchFn = vi.fn(
      (q: string) =>
        new Promise<CompletionFetchResult<MockItem>>((resolve) => {
          resolvers[q] = resolve;
        }),
    );
    const onSelect = vi.fn();
    const onModalEsc = vi.fn();

    render(
      React.createElement(CompletionHarness, {
        fetchFn,
        onSelect,
        onModalEsc,
      }),
    );
    const input = screen.getByLabelText('Buscar') as HTMLInputElement;
    fireEvent.focus(input);

    fireEvent.change(input, { target: { value: 'a' } });
    fireEvent.change(input, { target: { value: 'ab' } });

    // Resolve newer request first
    await act(async () => {
      resolvers['ab']({
        items: [{ id: 'new', label: 'Abrigo Nuevo' }],
        totalMatches: 1,
        truncated: false,
        commonPrefix: 'Abrigo Nuevo',
      });
    });
    expect(screen.getByText('Abrigo Nuevo')).toBeInTheDocument();

    // Late stale response must be ignored
    await act(async () => {
      resolvers['a']({
        items: [{ id: 'old', label: 'Antiguo Stale' }],
        totalMatches: 1,
        truncated: false,
        commonPrefix: 'Antiguo Stale',
      });
    });
    expect(screen.getByText('Abrigo Nuevo')).toBeInTheDocument();
    expect(screen.queryByText('Antiguo Stale')).not.toBeInTheDocument();

    // Escape dismisses without changing text and stops propagation to modal
    fireEvent.keyDown(input, { key: 'Escape' });
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();
    expect(input.value).toBe('ab');
    expect(onModalEsc).not.toHaveBeenCalled();

    // Reopen via ArrowDown, blur dismisses without selecting
    fireEvent.keyDown(input, { key: 'ArrowDown' });
    expect(screen.getByRole('listbox')).toBeInTheDocument();
    expect(screen.getByRole('option')).toHaveAttribute('aria-selected', 'true');
    fireEvent.blur(input);
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();
    expect(onSelect).not.toHaveBeenCalled();

    // Shift+Tab cycles highlight while open; after Escape, Shift+Tab advances focus
    fireEvent.focus(input);
    fireEvent.keyDown(input, { key: 'ArrowDown' });
    const shiftTabOpen = fireEvent.keyDown(input, { key: 'Tab', shiftKey: true });
    expect(shiftTabOpen).toBe(false);
    expect(screen.getByRole('listbox')).toBeInTheDocument();
    fireEvent.keyDown(input, { key: 'Escape' });
    const shiftTabClosed = fireEvent.keyDown(input, { key: 'Tab', shiftKey: true });
    expect(shiftTabClosed).toBe(true);
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();
  });

  it('guards barcode Enter double-fire within 120ms and never selects ambiguous row 0', async () => {
    vi.useFakeTimers();
    const onSelect = vi.fn();
    const exactItem: MockItem = { id: 'bc1', label: '7501234567890' };
    const fetchFn = vi.fn(async (q: string): Promise<CompletionFetchResult<MockItem>> => {
      if (q === '7501234567890') {
        return {
          items: [exactItem],
          totalMatches: 1,
          truncated: false,
          commonPrefix: exactItem.label,
          exactBarcodeMatch: exactItem,
        };
      }
      return {
        items: [
          { id: '1', label: 'Camisa A' },
          { id: '2', label: 'Camisa B' },
        ],
        totalMatches: 2,
        truncated: false,
        commonPrefix: 'Camisa ',
        exactBarcodeMatch: null,
      };
    });

    render(
      React.createElement(CompletionHarness, {
        fetchFn,
        isBarcodeField: true,
        debounceMs: 0,
        onSelect,
      }),
    );
    const input = screen.getByLabelText('Buscar');
    fireEvent.focus(input);

    // Ambiguous query: Enter with highlightedIdx === -1 does NOT pick row 0
    fireEvent.change(input, { target: { value: 'cam' } });
    await act(async () => {
      await Promise.resolve();
    });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onSelect).not.toHaveBeenCalled();

    // Exact barcode scan: Enter twice within 120ms fires once
    fireEvent.change(input, { target: { value: '7501234567890' } });
    await act(async () => {
      await Promise.resolve();
    });
    fireEvent.keyDown(input, { key: 'Enter' });
    vi.advanceTimersByTime(50);
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onSelect).toHaveBeenCalledWith(exactItem);

    // After 120ms, Enter can fire again
    vi.advanceTimersByTime(100);
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onSelect).toHaveBeenCalledTimes(2);
  });

  it('invokes onEnterNoMatch on fast-scan Enter before debounce and when settled with no exact match, never on deduped exact match', async () => {
    vi.useFakeTimers();
    const onSelect = vi.fn();
    const onEnterNoMatch = vi.fn();
    const exactItem: MockItem = { id: 'bc1', label: '7501234567890' };
    const fetchFn = vi.fn(async (q: string): Promise<CompletionFetchResult<MockItem>> => {
      if (q === '7501234567890') {
        return {
          items: [exactItem],
          totalMatches: 1,
          truncated: false,
          commonPrefix: exactItem.label,
          exactBarcodeMatch: exactItem,
        };
      }
      return {
        items: [],
        totalMatches: 0,
        truncated: false,
        commonPrefix: null,
        exactBarcodeMatch: null,
      };
    });

    render(
      React.createElement(CompletionHarness, {
        fetchFn,
        isBarcodeField: true,
        debounceMs: 60,
        onSelect,
        onEnterNoMatch,
      }),
    );
    const input = screen.getByLabelText('Buscar');
    fireEvent.focus(input);

    // 1. Fast scan before debounce settles -> flushes immediately and fires onEnterNoMatch
    fireEvent.change(input, { target: { value: '001040388' } });
    const fastEnter = fireEvent.keyDown(input, { key: 'Enter' });
    expect(fastEnter).toBe(false);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(fetchFn).toHaveBeenCalledTimes(1);
    expect(fetchFn).toHaveBeenCalledWith('001040388');
    expect(onEnterNoMatch).toHaveBeenCalledTimes(1);
    expect(onEnterNoMatch).toHaveBeenCalledWith('001040388');
    expect(onSelect).not.toHaveBeenCalled();

    // 2. Settled query with exactBarcodeMatch: null -> prevents default and fires onEnterNoMatch
    onEnterNoMatch.mockClear();
    fireEvent.change(input, { target: { value: '009999999' } });
    await act(async () => {
      vi.advanceTimersByTime(60);
      await Promise.resolve();
      await Promise.resolve();
    });
    const settledEnter = fireEvent.keyDown(input, { key: 'Enter' });
    expect(settledEnter).toBe(false);
    expect(onEnterNoMatch).toHaveBeenCalledTimes(1);
    expect(onEnterNoMatch).toHaveBeenCalledWith('009999999');

    // 3. Exact match (including 120ms deduped repeat) -> NEVER triggers onEnterNoMatch
    onEnterNoMatch.mockClear();
    fireEvent.change(input, { target: { value: '7501234567890' } });
    // First Enter before debounce settles
    fireEvent.keyDown(input, { key: 'Enter' });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onEnterNoMatch).not.toHaveBeenCalled();

    // Second Enter within 120ms dedup window (settled branch)
    vi.advanceTimersByTime(50);
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onEnterNoMatch).not.toHaveBeenCalled();

    // Fast-scan Enter within 120ms dedup window (needsAsyncFlush branch)
    fireEvent.change(input, { target: { value: '7501234567890 ' } });
    fireEvent.change(input, { target: { value: '7501234567890' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onEnterNoMatch).not.toHaveBeenCalled();
  });

  it('selects row on mouseDown inside CompletionList', async () => {
    const onSelect = vi.fn();
    const fetchFn = vi.fn(async (): Promise<CompletionFetchResult<MockItem>> => ({
      items: [{ id: 'x', label: 'Blusa Satinada Roja' }],
      totalMatches: 1,
      truncated: false,
      commonPrefix: 'Blusa Satinada Roja',
    }));

    render(React.createElement(CompletionHarness, { fetchFn, onSelect }));
    const input = screen.getByLabelText('Buscar');
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: 'blusa' } });
    const opt = await screen.findByRole('option');
    const md = fireEvent.mouseDown(opt);
    expect(md).toBe(false);
    expect(onSelect).toHaveBeenCalledWith({
      id: 'x',
      label: 'Blusa Satinada Roja',
    });
  });

  it('returns safe noop from onCatalogUpdated when __TAURI_INTERNALS__ is absent', async () => {
    const unlisten = await onCatalogUpdated(() => {});
    expect(typeof unlisten).toBe('function');
    expect(() => unlisten()).not.toThrow();
  });
});
