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
  onEnterNoMatch?: (query: string) => void;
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
  onFocus: () => void;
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

export function useTabCompletion<T>({
  query,
  fetchSuggestions,
  getCanonicalText,
  onFillText: _onFillText,
  onSelect,
  onEnterNoMatch,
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
  const isFocusedRef = useRef(false);
  const lastBarcodeSelectRef = useRef<{ key: string; at: number } | null>(null);
  const mountedRef = useRef(true);

  const fetchRef = useRef(fetchSuggestions);
  fetchRef.current = fetchSuggestions;
  const getCanonicalRef = useRef(getCanonicalText);
  getCanonicalRef.current = getCanonicalText;
  const onSelectRef = useRef(onSelect);
  onSelectRef.current = onSelect;
  const onEnterNoMatchRef = useRef(onEnterNoMatch);
  onEnterNoMatchRef.current = onEnterNoMatch;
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
  }, [setHighlightedBoth, setOpenBoth]);

  const close = useCallback(() => {
    setOpenBoth(false);
    setHighlightedBoth(-1);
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
          if (!isFocusedRef.current) {
            inFlightRef.current = null;
            setLoading(false);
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
    if (!enabled || !isFocusedRef.current) {
      if (debounceTimerRef.current !== null) {
        clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      if (!enabled) {
        requestSeqRef.current++;
        inFlightRef.current = null;
        lastFetchedQueryRef.current = null;
        clearState();
      } else {
        close();
        setLoading(false);
      }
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
  }, [query, enabled, debounceMs, executeFetch, clearState, close]);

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
      isFocusedRef.current = true;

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
        const list = latestResultRef.current.items;
        if (isOpenRef.current && list.length > 0) {
          e.preventDefault();
          const prev = highlightedIdxRef.current;
          const nextIdx = e.shiftKey
            ? prev <= 0
              ? list.length - 1
              : prev - 1
            : prev < 0 || prev >= list.length - 1
              ? 0
              : prev + 1;
          setHighlightedBoth(nextIdx);
          return;
        }
        if (debounceTimerRef.current !== null) {
          clearTimeout(debounceTimerRef.current);
          debounceTimerRef.current = null;
        }
        if (isOpenRef.current) {
          close();
        }
        return;
      }

      if (e.key === 'Enter') {
        const hi = highlightedIdxRef.current;
        const list = latestResultRef.current.items;
        if (isOpenRef.current && hi >= 0 && list[hi]) {
          e.preventDefault();
          selectItem(list[hi]);
          return;
        }
        if (isBarcodeField && hi === -1) {
          const currentQuery = queryRef.current;
          if (normalizeText(currentQuery) === '') return;
          if (needsAsyncFlush()) {
            e.preventDefault();
            void flush().then((fresh) => {
              if (!fresh || !mountedRef.current || !isFocusedRef.current) return;
              if (queryRef.current !== currentQuery) return;
              if (fresh.exactBarcodeMatch) {
                tryBarcodeSelect(fresh, currentQuery);
              } else {
                onEnterNoMatchRef.current?.(currentQuery);
              }
            });
            return;
          }
          if (latestResultRef.current.exactBarcodeMatch) {
            e.preventDefault();
            tryBarcodeSelect(latestResultRef.current, currentQuery);
          } else if (onEnterNoMatchRef.current) {
            e.preventDefault();
            onEnterNoMatchRef.current(currentQuery);
          }
        }
      }
    },
    [
      close,
      enabled,
      flush,
      isBarcodeField,
      loading,
      needsAsyncFlush,
      selectItem,
      setHighlightedBoth,
      setOpenBoth,
      tryBarcodeSelect,
    ],
  );

  const onFocus = useCallback(() => {
    isFocusedRef.current = true;
  }, []);

  const onBlur = useCallback(() => {
    isFocusedRef.current = false;
    if (debounceTimerRef.current !== null) {
      clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    setLoading(false);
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
    onFocus,
    onBlur,
    flush,
  };
}
