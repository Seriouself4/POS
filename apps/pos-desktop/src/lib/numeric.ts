export const MAX_MONEY_CENTS = 999_999_999;
export const MAX_QTY = 100_000;
export const MAX_DELTA = 100_000;

export type NumericKind = 'money' | 'uint' | 'sint';

export type NumericErrorReason =
  | 'empty'
  | 'invalid'
  | 'negative'
  | 'too_many_decimals'
  | 'out_of_range';

export type NumericParseResult =
  | { ok: true; value: number }
  | { ok: false; reason: NumericErrorReason };

export interface MoneyParseOptions {
  allowZero?: boolean;
  minCents?: number;
  maxCents?: number;
}

export interface IntParseOptions {
  allowZero?: boolean;
  min?: number;
  max?: number;
}

const MONEY_DRAFT_RE = /^\d*(?:\.\d{0,2})?$/;
const UINT_DRAFT_RE = /^\d*$/;
const SINT_DRAFT_RE = /^-?\d*$/;

const MONEY_EXACT_RE = /^(\d+)(?:\.(\d{1,2}))?$/;
const MONEY_TOO_MANY_DECIMALS_RE = /^\d+\.\d{3,}$/;
const NEGATIVE_NUMBER_RE = /^-\d+(?:\.\d+)?$/;
const UINT_EXACT_RE = /^\d+$/;
const SINT_EXACT_RE = /^(-)?(\d+)$/;

function stripLeadingZeros(digits: string): string {
  return digits.replace(/^0+/, '');
}

export function isAllowedNumericDraft(raw: string, kind: NumericKind): boolean {
  if (raw === '') return true;
  switch (kind) {
    case 'money':
      return MONEY_DRAFT_RE.test(raw);
    case 'uint':
      return UINT_DRAFT_RE.test(raw);
    case 'sint':
      return SINT_DRAFT_RE.test(raw);
  }
}

export function parseMoneyCents(
  raw: string,
  opts?: MoneyParseOptions,
): NumericParseResult {
  const trimmed = raw.trim();
  if (trimmed === '') {
    return { ok: false, reason: 'empty' };
  }
  if (NEGATIVE_NUMBER_RE.test(trimmed)) {
    return { ok: false, reason: 'negative' };
  }
  if (MONEY_TOO_MANY_DECIMALS_RE.test(trimmed)) {
    return { ok: false, reason: 'too_many_decimals' };
  }
  const match = MONEY_EXACT_RE.exec(trimmed);
  if (!match) {
    return { ok: false, reason: 'invalid' };
  }
  const wholeClean = stripLeadingZeros(match[1]);
  const fracStr = (match[2] ?? '').padEnd(2, '0');
  if (wholeClean.length > 12) {
    return { ok: false, reason: 'out_of_range' };
  }
  const cents = Number(wholeClean || '0') * 100 + Number(fracStr);
  const minCents = opts?.minCents ?? (opts?.allowZero === false ? 1 : 0);
  const maxCents = opts?.maxCents ?? MAX_MONEY_CENTS;
  if (cents < minCents || cents > maxCents) {
    return { ok: false, reason: 'out_of_range' };
  }
  return { ok: true, value: cents };
}

export function parseUint(
  raw: string,
  opts?: IntParseOptions,
): NumericParseResult {
  const trimmed = raw.trim();
  if (trimmed === '') {
    return { ok: false, reason: 'empty' };
  }
  if (NEGATIVE_NUMBER_RE.test(trimmed)) {
    return { ok: false, reason: 'negative' };
  }
  if (!UINT_EXACT_RE.test(trimmed)) {
    return { ok: false, reason: 'invalid' };
  }
  const clean = stripLeadingZeros(trimmed);
  if (clean.length > 12) {
    return { ok: false, reason: 'out_of_range' };
  }
  const value = Number(clean || '0');
  const min = opts?.min ?? (opts?.allowZero === false ? 1 : 0);
  const max = opts?.max ?? MAX_QTY;
  if (value < min || value > max) {
    return { ok: false, reason: 'out_of_range' };
  }
  return { ok: true, value };
}

export function parseSint(
  raw: string,
  opts?: IntParseOptions,
): NumericParseResult {
  const trimmed = raw.trim();
  if (trimmed === '') {
    return { ok: false, reason: 'empty' };
  }
  const match = SINT_EXACT_RE.exec(trimmed);
  if (!match) {
    return { ok: false, reason: 'invalid' };
  }
  const isNeg = match[1] === '-';
  const clean = stripLeadingZeros(match[2]);
  if (clean.length > 12) {
    return { ok: false, reason: 'out_of_range' };
  }
  const absVal = Number(clean || '0');
  const value = isNeg && absVal !== 0 ? -absVal : absVal;
  const min = opts?.min ?? -MAX_DELTA;
  const max = opts?.max ?? MAX_DELTA;
  if (value < min || value > max) {
    return { ok: false, reason: 'out_of_range' };
  }
  if (opts?.allowZero === false && value === 0) {
    return { ok: false, reason: 'out_of_range' };
  }
  return { ok: true, value };
}

export function numericErrorMessage(
  reason: NumericErrorReason,
  label: string,
  rangeHint?: string,
): string {
  switch (reason) {
    case 'empty':
      return `${label}: ingresa un valor numérico.`;
    case 'invalid':
      return `${label}: valor inválido.`;
    case 'negative':
      return `${label}: no se permiten valores negativos.`;
    case 'too_many_decimals':
      return `${label}: máximo 2 decimales.`;
    case 'out_of_range':
      return rangeHint
        ? `${label}: fuera de rango (${rangeHint}).`
        : `${label}: fuera de rango.`;
  }
}
