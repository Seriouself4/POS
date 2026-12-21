import type React from 'react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { normalizeText } from '../lib/normalize';

export interface CompletionFetchResult<T> {
  items: T[];
  totalMatches: number;
  truncated: boolean;
  commonPrefix: string | null;
  exactBarcodeMatch?: T | null;
  uniqueProduct?: boolean;
}

export interface UseTabCompletionOptions<T> {
  query: string;
  fetchSuggestions: (query: string) => Promise<CompletionFetchResult<T>>;
  getCanonicalText: (item: T) => string;
  onFillText: (text: string) => void;
  onSelect: (item: T) => void;
  isBarcodeField?: boolean;
  enabled?: boolean;
  debounceMs?: number;
  doubleFireWindowMs?: number;
}

export interface UseTabCompletionState<T> {
  items: T[];
  totalMatches: number;
  truncated: boolean;
  commonPrefix: string | null;
  exactBarcodeMatch: T | null;
  uniqueProduct: boolean;
  isOpen: boolean;
  highlightedIdx: number;
  loading: boolean;
  setHighlightedIdx: (idx: number) => void;
  selectItem: (item: T) => void;
  close: () => void;
  onKeyDown: (e: React.KeyboardEvent<HTMLInputElement>) => void;
  onBlur: () => void;
  flush: () => Promise<CompletionFetchResult<T> | null>;
}

const EMPTY_RESULT = {
  items: [] as never[],
  totalMatches: 0,
  truncated: false,
  commonPrefix: null as string | null,
  exactBarcodeMatch: null as null,
  uniqueProduct: false,
};

function prefixStrictlyExtends(
  commonPrefix: string | null,
  currentQuery: string,
): boolean {
  if (!commonPrefix) return false;
  const normPrefix = normalizeText(commonPrefix);
  const normQuery = normalizeText(currentQuery);
  return normPrefix.length > normQuery.length && normPrefix.startsWith(normQuery);
}

function focusNextFocusable(el: HTMLInputElement | null): void {
  if (!el || typeof document === 'undefined') return;
  const root = el.form ?? document;
  const candidates = Array.from(
    root.querySelectorAll<HTMLElement>(
      'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
    ),
  ).filter((node) => node.tabIndex !== -1 && node.offsetParent !== null);
  const idx = candidates.indexOf(el);
  if (idx >= 0 && idx + 1 < candidates.length) {
    candidates[idx + 1].focus();
  }
}

export function useTabCompletion<T>({
  query,
  fetchSuggestions,
  getCanonicalText,
  onFillText,
  onSelect,
  isBarcodeField = false,
  enabled = true,
  debounceMs = 60,
  doubleFireWindowMs = 120,
}: UseTabCompletionOptions<T>): UseTabCompletionState<T> {
  const [items, setItems] = useState<T[]>([]);
  const [totalMatches, setTotalMatches] = useState(0);
  const [truncated, setTruncated] = useState(false);
  const [commonPrefix, setCommonPrefix] = useState<string | null>(null);
  const [exactBarcodeMatch, setExactBarcodeMatch] = useState<T | null>(null);
  const [uniqueProduct, setUniqueProduct] = useState(false);
  const [isOpen, setIsOpen] = useState(false);
  const [highlightedIdx, setHighlightedIdx] = useState(-1);
  const [loading, setLoading] = useState(false);

  const requestSeqRef = useRef(0);
  const debounceTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastFetchedQueryRef = useRef<string | null>(null);
  const inFlightRef = useRef<{
    query: string;
    seq: number;
    promise: Promise<CompletionFetchResult<T> | null>;
  } | null>(null);
  const latestResultRef = useRef<CompletionFetchResult<T>>(EMPTY_RESULT);
  const isOpenRef = useRef(false);
  const highlightedIdxRef = useRef(-1);
  const secondTabArmedRef = useRef(false);
  const lastBarcodeSelectRef = useRef<{ key: string; at: number } | null>(null);
  const mountedRef = useRef(true);

  const fetchRef = useRef(fetchSuggestions);
  fetchRef.current = fetchSuggestions;
  const getCanonicalRef = useRef(getCanonicalText);
  getCanonicalRef.current = getCanonicalText;
  const onFillRef = useRef(onFillText);
  onFillRef.current = onFillText;
  const onSelectRef = useRef(onSelect);
  onSelectRef.current = onSelect;
  const queryRef = useRef(query);
  queryRef.current = query;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (debounceTimerRef.current !== null) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
    };
  }, []);

  const setOpenBoth = useCallback((open: boolean) => {
    isOpenRef.current = open;
    setIsOpen(open);
  }, []);

  const setHighlightedBoth = useCallback((idx: number) => {
    highlightedIdxRef.current = idx;
    setHighlightedIdx(idx);
  }, []);

  const clearState = useCallback(() => {
    latestResultRef.current = EMPTY_RESULT;
    setItems([]);
    setTotalMatches(0);
    setTruncated(false);
    setCommonPrefix(null);
    setExactBarcodeMatch(null);
    setUniqueProduct(false);
    setOpenBoth(false);
    setHighlightedBoth(-1);
    setLoading(false);
    secondTabArmedRef.current = false;
  }, [setHighlightedBoth, setOpenBoth]);

  const close = useCallback(() => {
    setOpenBoth(false);
    setHighlightedBoth(-1);
    secondTabArmedRef.current = false;
  }, [setHighlightedBoth, setOpenBoth]);

  const selectItem = useCallback(
    (item: T) => {
      close();
      onSelectRef.current(item);
    },
    [close],
  );

  const executeFetch = useCallback(
    (targetQuery: string): Promise<CompletionFetchResult<T> | null> => {
      if (debounceTimerRef.current !== null) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      const seq = ++requestSeqRef.current;
      setLoading(true);

      const promise = fetchRef
        .current(targetQuery)
        .then((res) => {
          if (!mountedRef.current || seq !== requestSeqRef.current) {
            return null;
          }
          const normalizedRes: CompletionFetchResult<T> = {
            items: res.items,
            totalMatches: res.totalMatches,
            truncated: res.truncated,
            commonPrefix: res.commonPrefix,
            exactBarcodeMatch: res.exactBarcodeMatch ?? null,
            uniqueProduct: res.uniqueProduct ?? false,
          };
          latestResultRef.current = normalizedRes;
          lastFetchedQueryRef.current = targetQuery;
          inFlightRef.current = null;

          setItems(normalizedRes.items);
          setTotalMatches(normalizedRes.totalMatches);
          setTruncated(normalizedRes.truncated);
          setCommonPrefix(normalizedRes.commonPrefix);
          setExactBarcodeMatch(normalizedRes.exactBarcodeMatch ?? null);
          setUniqueProduct(normalizedRes.uniqueProduct ?? false);
          setHighlightedBoth(-1);
          setOpenBoth(normalizedRes.totalMatches > 0);
          setLoading(false);
          return normalizedRes;
        })
        .catch(() => {
          if (!mountedRef.current || seq !== requestSeqRef.current) {
            return null;
          }
          inFlightRef.current = null;
          clearState();
          return null;
        });

      inFlightRef.current = { query: targetQuery, seq, promise };
      return promise;
    },
    [clearState, setHighlightedBoth, setOpenBoth],
  );

  useEffect(() => {
    if (!enabled) {
      if (debounceTimerRef.current !== null) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      requestSeqRef.current++;
      inFlightRef.current = null;
      lastFetchedQueryRef.current = null;
      clearState();
      return;
    }

    if (normalizeText(query) === '') {
      if (debounceTimerRef.current !== null) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      requestSeqRef.current++;
      inFlightRef.current = null;
      lastFetchedQueryRef.current = query;
      clearState();
      return;
    }

    secondTabArmedRef.current = false;

    if (debounceTimerRef.current !== null) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }

    if (debounceMs <= 0) {
      void executeFetch(query);
      return;
    }

    setLoading(true);
    debounceTimerRef.current = setTimeout(() => {
      debounceTimerRef.current = null;
      void executeFetch(query);
    }, debounceMs);

    return () => {
      if (debounceTimerRef.current !== null) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
    };
  }, [query, enabled, debounceMs, executeFetch, clearState]);

  const flush = useCallback(async (): Promise<CompletionFetchResult<T> | null> => {
    const current = queryRef.current;
    if (!enabled || normalizeText(current) === '') {
      return null;
    }
    if (inFlightRef.current && inFlightRef.current.query === current) {
      return inFlightRef.current.promise;
    }
    if (
      debounceTimerRef.current === null &&
      lastFetchedQueryRef.current === current
    ) {
      return latestResultRef.current;
    }
    return executeFetch(current);
  }, [enabled, executeFetch]);

  const needsAsyncFlush = useCallback((): boolean => {
    const current = queryRef.current;
    if (!enabled || normalizeText(current) === '') return false;
    return (
      debounceTimerRef.current !== null ||
      inFlightRef.current !== null ||
      lastFetchedQueryRef.current !== current
    );
  }, [enabled]);

  const applyTabDecision = useCallback(
    (
      result: CompletionFetchResult<T>,
      currentQuery: string,
    ): 'consumed' | 'advance' => {
      if (result.totalMatches === 0 || result.items.length === 0) {
        secondTabArmedRef.current = false;
        close();
        return 'advance';
      }

      if (result.totalMatches === 1) {
        const canonical = getCanonicalRef.current(result.items[0]);
        if (currentQuery !== canonical) {
          secondTabArmedRef.current = false;
          close();
          onFillRef.current(canonical);
          return 'consumed';
        }
        secondTabArmedRef.current = false;
        close();
        return 'advance';
      }

      // totalMatches > 1
      if (prefixStrictlyExtends(result.commonPrefix, currentQuery)) {
        secondTabArmedRef.current = false;
        setOpenBoth(true);
        setHighlightedBoth(-1);
        onFillRef.current(result.commonPrefix!);
        return 'consumed';
      }

      if (secondTabArmedRef.current) {
        close();
        return 'advance';
      }

      secondTabArmedRef.current = true;
      setOpenBoth(true);
      setHighlightedBoth(-1);
      return 'consumed';
    },
    [close, setHighlightedBoth, setOpenBoth],
  );

  const tryBarcodeSelect = useCallback(
    (result: CompletionFetchResult<T>, currentQuery: string): boolean => {
      const match = result.exactBarcodeMatch ?? null;
      if (!match) return false;
      const now = Date.now();
      const key = `${normalizeText(currentQuery)}::${normalizeText(getCanonicalRef.current(match))}`;
      const last = lastBarcodeSelectRef.current;
      if (last && last.key === key && now - last.at < doubleFireWindowMs) {
        return true;
      }
      lastBarcodeSelectRef.current = { key, at: now };
      close();
      onSelectRef.current(match);
      return true;
    },
    [close, doubleFireWindowMs],
  );

  const onKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (!enabled) return;

      if (e.key === 'Escape') {
        if (isOpenRef.current || loading) {
          e.preventDefault();
          e.stopPropagation();
          close();
        }
        return;
      }

      if (e.key === 'ArrowDown') {
        const list = latestResultRef.current.items;
        if (list.length === 0) return;
        e.preventDefault();
        secondTabArmedRef.current = false;
        if (!isOpenRef.current) {
          setOpenBoth(true);
          setHighlightedBoth(0);
        } else {
          const nextIdx =
            highlightedIdxRef.current < 0
              ? 0
              : (highlightedIdxRef.current + 1) % list.length;
          setHighlightedBoth(nextIdx);
        }
        return;
      }

      if (e.key === 'ArrowUp') {
        const list = latestResultRef.current.items;
        if (list.length === 0) return;
        e.preventDefault();
        secondTabArmedRef.current = false;
        if (!isOpenRef.current) {
          setOpenBoth(true);
          setHighlightedBoth(list.length - 1);
        } else {
          const nextIdx =
            highlightedIdxRef.current <= 0
              ? list.length - 1
              : highlightedIdxRef.current - 1;
          setHighlightedBoth(nextIdx);
        }
        return;
      }

      if (e.key === 'Tab') {
        if (e.shiftKey) {
          close();
          return;
        }
        const currentQuery = queryRef.current;
        if (normalizeText(currentQuery) === '') {
          close();
          return;
        }
        if (needsAsyncFlush()) {
          e.preventDefault();
          const inputEl = e.currentTarget;
          void flush().then((fresh) => {
            if (!fresh || !mountedRef.current) return;
            if (queryRef.current !== currentQuery) return;
            const action = applyTabDecision(fresh, currentQuery);
            if (action === 'advance') {
              focusNextFocusable(inputEl);
            }
          });
          return;
        }
        const action = applyTabDecision(latestResultRef.current, currentQuery);
        if (action === 'consumed') {
          e.preventDefault();
        }
        return;
      }

      if (e.key === 'Enter') {
        const hi = highlightedIdxRef.current;
        const list = latestResultRef.current.items;
        if (isOpenRef.current && hi >= 0 && hi < list.length) {
          e.preventDefault();
          const chosen = list[hi];
          close();
          onSelectRef.current(chosen);
          return;
        }
        if (isBarcodeField && hi === -1) {
          const currentQuery = queryRef.current;
          if (normalizeText(currentQuery) === '') return;
          if (needsAsyncFlush()) {
            e.preventDefault();
            void flush().then((fresh) => {
              if (!fresh || !mountedRef.current) return;
              if (queryRef.current !== currentQuery) return;
              tryBarcodeSelect(fresh, currentQuery);
            });
            return;
          }
          if (latestResultRef.current.exactBarcodeMatch) {
            e.preventDefault();
            tryBarcodeSelect(latestResultRef.current, currentQuery);
          }
        }
      }
    },
    [
      applyTabDecision,
      close,
      enabled,
      flush,
      isBarcodeField,
      loading,
      needsAsyncFlush,
      setHighlightedBoth,
      setOpenBoth,
      tryBarcodeSelect,
    ],
  );

  const onBlur = useCallback(() => {
    close();
  }, [close]);

  return {
    items,
    totalMatches,
    truncated,
    commonPrefix,
    exactBarcodeMatch,
    uniqueProduct,
    isOpen,
    highlightedIdx,
    loading,
    setHighlightedIdx: setHighlightedBoth,
    selectItem,
    close,
    onKeyDown,
    onBlur,
    flush,
  };
}
