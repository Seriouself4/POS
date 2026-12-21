import type { CatalogParseVocabDto } from '../types/pos';
import { normalizeText } from './normalize';

const SIZE_PROTECTION_PREFIXES = new Set([
  'modelo',
  'mod',
  'model',
  'no',
  'ref',
  'codigo',
  'largo',
  'l',
]);

const LENGTH_TOKEN_RE = /^l\d{1,2}$/;
const SHORT_DIGITS_RE = /^\d{1,2}$/;

interface VocabEntry {
  tokens: string[];
  key: string;
  canonical: string;
}

function tokenize(value: string): string[] {
  const norm = normalizeText(value);
  if (!norm) return [];
  return norm.split(/[^a-z0-9]+/).filter(Boolean);
}

function buildVocabIndex(rawItems: string[]): {
  byKey: Map<string, VocabEntry>;
  maxLen: number;
} {
  const byKey = new Map<string, VocabEntry>();
  let maxLen = 0;
  for (const raw of rawItems) {
    const tokens = tokenize(raw);
    if (tokens.length === 0) continue;
    const key = tokens.join(' ');
    if (!byKey.has(key)) {
      byKey.set(key, { tokens, key, canonical: raw.trim() });
      if (tokens.length > maxLen) {
        maxLen = tokens.length;
      }
    }
  }
  return { byKey, maxLen };
}

function hasOverlap(consumed: Set<number>, start: number, len: number): boolean {
  for (let i = start; i < start + len; i++) {
    if (consumed.has(i)) return true;
  }
  return false;
}

function markConsumed(consumed: Set<number>, start: number, len: number): void {
  for (let i = start; i < start + len; i++) {
    consumed.add(i);
  }
}

export function parseProductDescription(
  description: string,
  vocab: CatalogParseVocabDto,
): { color: string | null; size: string | null } {
  const tokens = tokenize(description);
  if (tokens.length === 0) {
    return { color: null, size: null };
  }

  // 1. Color: longest contiguous n-gram first; reject ambiguous distinct matches.
  const colorIndex = buildVocabIndex(vocab.colors);
  const consumedColorIndices = new Set<number>();
  const matchedColorKeys = new Map<string, string>();

  for (let len = Math.min(colorIndex.maxLen, tokens.length); len >= 1; len--) {
    for (let i = 0; i <= tokens.length - len; i++) {
      if (hasOverlap(consumedColorIndices, i, len)) continue;
      const key = tokens.slice(i, i + len).join(' ');
      const entry = colorIndex.byKey.get(key);
      if (entry) {
        markConsumed(consumedColorIndices, i, len);
        if (!matchedColorKeys.has(entry.key)) {
          matchedColorKeys.set(entry.key, entry.canonical);
        }
      }
    }
  }

  const color =
    matchedColorKeys.size === 1
      ? matchedColorKeys.values().next().value ?? null
      : null;

  // 2. Protect tokens preceded by model/ref/length markers, L\d{1,2} tokens, and multi-token models.
  const modelIndex = buildVocabIndex(vocab.models);
  const sizeIndex = buildVocabIndex(vocab.sizes);
  const protectedIndices = new Set<number>();

  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    if (LENGTH_TOKEN_RE.test(tok)) {
      protectedIndices.add(i);
      continue;
    }
    if (SIZE_PROTECTION_PREFIXES.has(tok) && i + 1 < tokens.length) {
      if (tok === 'l') {
        if (SHORT_DIGITS_RE.test(tokens[i + 1])) {
          protectedIndices.add(i);
          protectedIndices.add(i + 1);
        } else {
          protectedIndices.add(i + 1);
        }
      } else {
        protectedIndices.add(i + 1);
      }
    }
  }

  // Protect multi-word model spans directly.
  if (modelIndex.maxLen >= 2) {
    for (let len = Math.min(modelIndex.maxLen, tokens.length); len >= 2; len--) {
      for (let i = 0; i <= tokens.length - len; i++) {
        const key = tokens.slice(i, i + len).join(' ');
        if (modelIndex.byKey.has(key)) {
          markConsumed(protectedIndices, i, len);
        }
      }
    }
  }

  // 3. Size: among remaining unconsumed/unprotected spans, pick the LAST clean DB size
  //    (not colliding with vocab.models). If only colliding tokens exist, return null.
  const cleanSizes: string[] = [];
  let idx = 0;
  while (idx < tokens.length) {
    if (consumedColorIndices.has(idx) || protectedIndices.has(idx)) {
      idx++;
      continue;
    }

    let matchedEntry: VocabEntry | null = null;
    let matchedLen = 0;
    const maxLen = Math.min(sizeIndex.maxLen, tokens.length - idx);
    for (let len = maxLen; len >= 1; len--) {
      if (
        hasOverlap(consumedColorIndices, idx, len) ||
        hasOverlap(protectedIndices, idx, len)
      ) {
        continue;
      }
      const key = tokens.slice(idx, idx + len).join(' ');
      const entry = sizeIndex.byKey.get(key);
      if (entry) {
        matchedEntry = entry;
        matchedLen = len;
        break;
      }
    }

    if (matchedEntry) {
      if (!modelIndex.byKey.has(matchedEntry.key)) {
        cleanSizes.push(matchedEntry.canonical);
      }
      idx += matchedLen;
    } else {
      idx++;
    }
  }

  const size = cleanSizes.length > 0 ? cleanSizes[cleanSizes.length - 1] : null;
  return { color, size };
}
