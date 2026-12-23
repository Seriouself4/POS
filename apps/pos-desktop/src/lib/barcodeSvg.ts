export const MAX_LABEL_TEXT_CHARS = 80;
export const DEFAULT_LABEL_WIDTH_DOTS = 400;
export const DEFAULT_LABEL_HEIGHT_DOTS = 200;
export const DEFAULT_LABEL_GAP_DOTS = 24;

export type LabelSymbology = 'upc_e' | 'code128';

export interface Code128EncodedBars {
  bars: string;
  modules: number;
  narrow: number;
}

export interface LabelTextLineLayout {
  text: string;
  x: number;
  y: number;
  anchorX: number;
}

export interface LabelTextElementLayout {
  text: string;
  x: number;
  y: number;
  charWidth: number;
  charHeight: number;
  align: 'left' | 'center' | 'right';
  anchorX: number;
  font?: number;
  lines?: LabelTextLineLayout[];
}

export interface LabelRectElementLayout {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface LabelBarsElementLayout {
  x: number;
  y: number;
  height: number;
  moduleWidth: number;
  pattern: string;
  totalWidth: number;
}

export interface BarcodeLabelLayout {
  width: number;
  height: number;
  symbology: LabelSymbology;
  desc: LabelTextElementLayout;
  hairline: LabelRectElementLayout | null;
  price: LabelTextElementLayout;
  bars: LabelBarsElementLayout;
  hri: LabelTextElementLayout;
}

const UPCE_L_PATTERNS: readonly string[] = [
  '0001101',
  '0011001',
  '0010011',
  '0111101',
  '0100011',
  '0110001',
  '0101111',
  '0111011',
  '0110111',
  '0001011',
];

const UPCE_G_PATTERNS: readonly string[] = [
  '0100111',
  '0110011',
  '0011011',
  '0100001',
  '0011101',
  '0111001',
  '0000101',
  '0010001',
  '0001001',
  '0010111',
];

// GS1 parity patterns for UPC-E number system 0, indexed by check digit 0..9
// G = even parity, L = odd parity
const UPCE_PARITY_NS0: readonly string[] = [
  'GGGLLL',
  'GGLGLL',
  'GGLLGL',
  'GGLLLG',
  'GLGGLL',
  'GLLGGL',
  'GLLLGG',
  'GLGLGL',
  'GLGLLG',
  'GLLGLG',
];

// ISO/IEC 15417 Code 128 bar/space width patterns (0..105 sum to 11; 106 stop sums to 13)
const CODE128_PATTERNS: readonly string[] = [
  '212222', '222122', '222221', '121223', '121322', '131222', '122213', '122312', '132212', '221213',
  '221312', '231212', '112232', '122132', '122231', '113222', '123122', '123221', '223211', '221132',
  '221231', '213212', '223112', '312131', '311222', '321122', '321221', '312212', '322112', '322211',
  '212123', '212321', '232121', '111323', '131123', '131321', '112313', '132113', '132311', '211313',
  '231113', '231311', '112133', '112331', '132131', '113123', '113321', '133121', '313121', '211331',
  '231131', '213113', '213311', '213131', '311123', '311321', '331121', '312113', '312311', '332111',
  '314111', '221411', '431111', '111224', '111422', '121124', '121421', '141122', '141221', '112214',
  '112412', '122114', '122411', '142112', '142211', '241211', '221114', '413111', '241112', '134111',
  '111242', '121142', '121241', '114212', '124112', '124211', '411212', '421112', '421211', '212141',
  '214121', '412121', '111143', '111341', '131141', '114113', '114311', '411113', '411311', '113141',
  '114131', '311141', '411131', '211412', '211214', '211232', '2331112',
];

const CODE128_CODE_C = 99;
const CODE128_CODE_B = 100;
const CODE128_START_B = 104;
const CODE128_START_C = 105;
const CODE128_STOP = 106;

function computeMod10CheckDigit11(digits11: string): string {
  let oddSum = 0;
  let evenSum = 0;
  for (let i = 0; i < 11; i++) {
    const n = digits11.charCodeAt(i) - 48;
    if (i % 2 === 0) {
      oddSum += n;
    } else {
      evenSum += n;
    }
  }
  const total = oddSum * 3 + evenSum;
  return String((10 - (total % 10)) % 10);
}

function expandUpce7ToUpca11(upce7: string): string | null {
  if (!/^0\d{6}$/.test(upce7)) return null;
  const d1 = upce7[1];
  const d2 = upce7[2];
  const d3 = upce7[3];
  const d4 = upce7[4];
  const d5 = upce7[5];
  const d6 = upce7[6];
  switch (d6) {
    case '0':
    case '1':
    case '2':
      return `0${d1}${d2}${d6}0000${d3}${d4}${d5}`;
    case '3':
      return `0${d1}${d2}${d3}00000${d4}${d5}`;
    case '4':
      return `0${d1}${d2}${d3}${d4}00000${d5}`;
    default:
      return `0${d1}${d2}${d3}${d4}${d5}0000${d6}`;
  }
}

export function expandUpceToUpca(upce7or8: string): string | null {
  if (!/^0\d{6,7}$/.test(upce7or8)) return null;
  const upca11 = expandUpce7ToUpca11(upce7or8.slice(0, 7));
  if (!upca11) return null;
  const check = computeMod10CheckDigit11(upca11);
  if (upce7or8.length === 8 && upce7or8[7] !== check) {
    return null;
  }
  return upca11 + check;
}

export function computeUpceCheckDigit(upce7: string): string | null {
  const upca11 = expandUpce7ToUpca11(upce7);
  if (!upca11) return null;
  return computeMod10CheckDigit11(upca11);
}

export function isValidUpce(code: string): boolean {
  if (!/^0\d{7}$/.test(code)) return false;
  return computeUpceCheckDigit(code.slice(0, 7)) === code[7];
}

export function classifySymbology(barcode: string): LabelSymbology {
  return isValidUpce(barcode.trim()) ? 'upc_e' : 'code128';
}

export function formatLabelPrice(priceCents: number): string {
  const rounded = Math.round(priceCents);
  const sign = rounded < 0 ? '-' : '';
  const absCents = Math.abs(rounded);
  const pesos = Math.floor(absCents / 100);
  const rem = absCents % 100;
  const pesosFormatted = pesos.toString().replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  if (rem === 0) {
    return `${sign}$${pesosFormatted}`;
  }
  return `${sign}$${pesosFormatted}.${rem.toString().padStart(2, '0')}`;
}

function normalizeLabelWhitespace(raw: string | null | undefined): string {
  if (!raw) return '';
  return raw
    .replace(/[\u0000-\u001f\u007f"\\]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

export function normalizeAndClampLabelText(raw: string | null | undefined): string {
  const cleaned = normalizeLabelWhitespace(raw);
  if (cleaned.length <= MAX_LABEL_TEXT_CHARS) return cleaned;
  return cleaned.slice(0, MAX_LABEL_TEXT_CHARS).trimEnd();
}

export function effectiveLabelText(input: {
  labelText?: string | null;
  name: string;
  size?: string | null;
}): string {
  const explicit = normalizeAndClampLabelText(input.labelText);
  if (explicit.length > 0) return explicit;

  const nameNorm = normalizeLabelWhitespace(input.name).toUpperCase();
  const sizeNorm = normalizeLabelWhitespace(input.size).toUpperCase();
  if (!sizeNorm) {
    return nameNorm.slice(0, MAX_LABEL_TEXT_CHARS).trimEnd();
  }
  if (!nameNorm || nameNorm === sizeNorm) {
    return sizeNorm.slice(0, MAX_LABEL_TEXT_CHARS).trimEnd();
  }

  const suffix = ` ${sizeNorm}`;
  if (suffix.length >= MAX_LABEL_TEXT_CHARS) {
    return sizeNorm.slice(0, MAX_LABEL_TEXT_CHARS).trimEnd();
  }

  const base = nameNorm.endsWith(suffix)
    ? nameNorm.slice(0, -suffix.length).trimEnd()
    : nameNorm;
  const maxBaseLen = MAX_LABEL_TEXT_CHARS - suffix.length;
  const clampedBase = base.slice(0, maxBaseLen).trimEnd();
  return clampedBase
    ? `${clampedBase}${suffix}`
    : sizeNorm.slice(0, MAX_LABEL_TEXT_CHARS).trimEnd();
}

export function encodeUpceBars(upce8: string): number[] | null {
  if (!isValidUpce(upce8)) return null;
  const checkDigit = upce8.charCodeAt(7) - 48;
  const parity = UPCE_PARITY_NS0[checkDigit];
  let bits = '101';
  for (let i = 0; i < 6; i++) {
    const digit = upce8.charCodeAt(i + 1) - 48;
    bits += parity[i] === 'G' ? UPCE_G_PATTERNS[digit] : UPCE_L_PATTERNS[digit];
  }
  bits += '010101';
  const result = new Array<number>(bits.length);
  for (let i = 0; i < bits.length; i++) {
    result[i] = bits.charCodeAt(i) === 49 ? 1 : 0;
  }
  return result;
}

function isAsciiDigitCode(code: number): boolean {
  return code >= 48 && code <= 57;
}

function widthsToBinaryPattern(widths: string): string {
  let out = '';
  for (let i = 0; i < widths.length; i++) {
    const w = widths.charCodeAt(i) - 48;
    out += (i % 2 === 0 ? '1' : '0').repeat(w);
  }
  return out;
}

export function encodeCode128AutoBars(value: string): Code128EncodedBars | null {
  const n = value.length;
  if (n === 0) return null;
  for (let i = 0; i < n; i++) {
    const c = value.charCodeAt(i);
    if (c < 32 || c > 127) return null;
  }

  // Optimal DP over position i in 0..n and mode 0 (Code B) / 1 (Code C)
  // Ties break in favor of Code B so pure non-numeric strings prefer Start B.
  const INF = 1e9;
  const dpB = new Int32Array(n + 1).fill(INF);
  const dpC = new Int32Array(n + 1).fill(INF);
  const prevB: Array<{ pos: number; mode: 0 | 1; emit: number[] } | null> = new Array(n + 1).fill(null);
  const prevC: Array<{ pos: number; mode: 0 | 1; emit: number[] } | null> = new Array(n + 1).fill(null);

  dpB[0] = 1;
  dpC[0] = 1;

  for (let i = 0; i < n; i++) {
    const c0 = value.charCodeAt(i);
    const hasPair = i + 2 <= n && isAsciiDigitCode(c0) && isAsciiDigitCode(value.charCodeAt(i + 1));
    const pairVal = hasPair ? (c0 - 48) * 10 + (value.charCodeAt(i + 1) - 48) : 0;
    const bVal = c0 - 32;

    if (dpB[i] < INF) {
      if (dpB[i] + 1 < dpB[i + 1]) {
        dpB[i + 1] = dpB[i] + 1;
        prevB[i + 1] = { pos: i, mode: 0, emit: [bVal] };
      }
      if (hasPair && dpB[i] + 2 < dpC[i + 2]) {
        dpC[i + 2] = dpB[i] + 2;
        prevC[i + 2] = { pos: i, mode: 0, emit: [CODE128_CODE_C, pairVal] };
      }
    }

    if (dpC[i] < INF) {
      if (hasPair && dpC[i] + 1 < dpC[i + 2]) {
        dpC[i + 2] = dpC[i] + 1;
        prevC[i + 2] = { pos: i, mode: 1, emit: [pairVal] };
      }
      if (dpC[i] + 2 < dpB[i + 1]) {
        dpB[i + 1] = dpC[i] + 2;
        prevB[i + 1] = { pos: i, mode: 1, emit: [CODE128_CODE_B, bVal] };
      }
    }
  }

  let curPos = n;
  let curMode: 0 | 1 = dpB[n] <= dpC[n] ? 0 : 1;
  if ((curMode === 0 ? dpB[n] : dpC[n]) >= INF) return null;

  const chunks: number[][] = [];
  while (curPos > 0) {
    const step = curMode === 0 ? prevB[curPos] : prevC[curPos];
    if (!step) return null;
    chunks.push(step.emit);
    curPos = step.pos;
    curMode = step.mode;
  }

  const codes: number[] = [curMode === 0 ? CODE128_START_B : CODE128_START_C];
  for (let i = chunks.length - 1; i >= 0; i--) {
    const chunk = chunks[i];
    for (let j = 0; j < chunk.length; j++) {
      codes.push(chunk[j]);
    }
  }

  let checksumSum = codes[0];
  for (let i = 1; i < codes.length; i++) {
    checksumSum += codes[i] * i;
  }
  codes.push(checksumSum % 103);
  codes.push(CODE128_STOP);

  let bars = '';
  for (let i = 0; i < codes.length; i++) {
    bars += widthsToBinaryPattern(CODE128_PATTERNS[codes[i]]);
  }

  const modules = bars.length;
  const narrow =
    modules * 3 + 60 <= 368 ? 3 : modules * 2 + 40 <= 368 ? 2 : 1;

  return { bars, modules, narrow };
}

function wrapIntoTwoLines(text: string, maxChars: number): [string, string] | null {
  const words = text.split(/\s+/).filter(Boolean);
  let line1 = '';
  let idx = 0;
  while (idx < words.length) {
    const word = words[idx];
    const nextLen = line1 ? line1.length + 1 + word.length : word.length;
    if (nextLen <= maxChars) {
      line1 = line1 ? `${line1} ${word}` : word;
      idx++;
    } else {
      break;
    }
  }
  if (!line1) return null;
  const line2 = words.slice(idx).join(' ');
  if (!line2 || line2.length > maxChars) return null;
  return [line1, line2];
}

function hardSplitTwoLines(text: string, maxChars: number): [string, string] {
  const l1 = text.slice(0, maxChars).trimEnd();
  const l2 = text.slice(maxChars, maxChars * 2).trimStart();
  return [l1, l2];
}

function computeAdaptiveDescLayout(
  text: string,
  align: 'left' | 'center',
  anchorX: number,
): LabelTextElementLayout {
  let font = 4;
  let charWidth = 14;
  let charHeight = 24;
  let rawLines: Array<{ text: string; y: number }>;

  if (text.length <= 26) {
    font = 4;
    charWidth = 14;
    charHeight = 24;
    rawLines = [{ text, y: 8 }];
  } else if (text.length <= 30) {
    font = 3;
    charWidth = 12;
    charHeight = 20;
    rawLines = [{ text, y: 10 }];
  } else if (text.length <= 36) {
    font = 2;
    charWidth = 10;
    charHeight = 16;
    rawLines = [{ text, y: 12 }];
  } else {
    const wrapped36 = text.length <= 72 ? wrapIntoTwoLines(text, 36) : null;
    if (wrapped36) {
      font = 2;
      charWidth = 10;
      charHeight = 16;
      rawLines = [
        { text: wrapped36[0], y: 4 },
        { text: wrapped36[1], y: 21 },
      ];
    } else {
      const [l1, l2] = wrapIntoTwoLines(text, 46) ?? hardSplitTwoLines(text, 46);
      font = 1;
      charWidth = 8;
      charHeight = 12;
      rawLines = [{ text: l1, y: 6 }];
      if (l2) {
        rawLines.push({ text: l2, y: 20 });
      }
    }
  }

  const lines: LabelTextLineLayout[] = rawLines.map((line) => ({
    text: line.text,
    x:
      align === 'center'
        ? Math.max(16, anchorX - Math.floor((line.text.length * charWidth) / 2))
        : anchorX,
    y: line.y,
    anchorX,
  }));

  return {
    text,
    x: lines[0]?.x ?? anchorX,
    y: lines[0]?.y ?? 8,
    charWidth,
    charHeight,
    align,
    anchorX,
    font,
    lines,
  };
}

export function buildBarcodeLabelLayout(input: {
  barcode: string;
  labelText?: string | null;
  name: string;
  size?: string | null;
  priceCents: number;
}): BarcodeLabelLayout {
  const width = DEFAULT_LABEL_WIDTH_DOTS;
  const height = DEFAULT_LABEL_HEIGHT_DOTS;
  const rawBarcode = input.barcode.trim();
  const symbology = classifySymbology(rawBarcode);
  const descText = effectiveLabelText({
    labelText: input.labelText,
    name: input.name,
    size: input.size,
  });
  const priceText = formatLabelPrice(input.priceCents);

  if (symbology === 'upc_e') {
    const desc = computeAdaptiveDescLayout(descText, 'center', 200);

    const barsArray = encodeUpceBars(rawBarcode) ?? [];
    const barPattern = barsArray.join('');
    const moduleWidth = 4;
    const totalWidth = barsArray.length * moduleWidth; // 51 * 4 = 204 -> x=36..240

    const hriText = `${rawBarcode[0]} ${rawBarcode.slice(1, 7)} ${rawBarcode[7]}`;
    const hriCharWidth = 14;
    const hriCharHeight = 24;
    const hriX = Math.max(
      0,
      138 - Math.floor((hriText.length * hriCharWidth) / 2),
    );

    const priceCharWidth = priceText.length <= 5 ? 24 : 20;
    const priceCharHeight = priceText.length <= 5 ? 60 : 48;
    const priceX = 388 - priceText.length * priceCharWidth;

    return {
      width,
      height,
      symbology,
      desc,
      hairline: {
        x: 16,
        y: 38,
        width: 368,
        height: 2,
      },
      price: {
        text: priceText,
        x: priceX,
        y: 44,
        charWidth: priceCharWidth,
        charHeight: priceCharHeight,
        align: 'right',
        anchorX: 388,
      },
      bars: {
        x: 36,
        y: 44,
        height: 116,
        moduleWidth,
        pattern: barPattern,
        totalWidth,
      },
      hri: {
        text: hriText,
        x: hriX,
        y: 164,
        charWidth: hriCharWidth,
        charHeight: hriCharHeight,
        align: 'center',
        anchorX: 138,
      },
    };
  }

  // Code 128 fallback layout
  const desc = computeAdaptiveDescLayout(descText, 'left', 16);

  const encoded = encodeCode128AutoBars(rawBarcode);
  const moduleWidth = encoded?.narrow ?? 1;
  const modules = encoded?.modules ?? 0;
  const totalWidth = modules * moduleWidth;
  const bx = Math.max(16, Math.floor((width - totalWidth) / 2));

  const hriCharWidth = rawBarcode.length > 30 ? 10 : rawBarcode.length > 26 ? 12 : 14;
  const hriCharHeight = rawBarcode.length > 30 ? 18 : rawBarcode.length > 26 ? 20 : 22;
  const hriX = Math.max(
    16,
    200 - Math.floor((rawBarcode.length * hriCharWidth) / 2),
  );

  return {
    width,
    height,
    symbology,
    desc,
    hairline: null,
    price: {
      text: priceText,
      x: 16,
      y: 36,
      charWidth: 24,
      charHeight: 40,
      align: 'left',
      anchorX: 16,
    },
    bars: {
      x: bx,
      y: 80,
      height: 78,
      moduleWidth,
      pattern: encoded?.bars ?? '',
      totalWidth,
    },
    hri: {
      text: rawBarcode,
      x: hriX,
      y: 162,
      charWidth: hriCharWidth,
      charHeight: hriCharHeight,
      align: 'center',
      anchorX: 200,
    },
  };
}
