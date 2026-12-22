export const textScales = [100, 110, 120, 130, 140, 150];
const storageKey = 'pos.textScale';

export function getTextScale(): number {
  try {
    const stored = Number(window.localStorage.getItem(storageKey));
    return textScales.includes(stored) ? stored : 100;
  } catch {
    return 100;
  }
}

export function applyTextScale(scale = getTextScale()) {
  document.documentElement.style.setProperty('--pos-text-scale', String(scale / 100));
  document.documentElement.dataset.textScaleHigh = scale >= 130 ? 'true' : 'false';
}

export function setTextScale(scale: number) {
  if (!textScales.includes(scale)) return;
  applyTextScale(scale);
  try {
    window.localStorage.setItem(storageKey, String(scale));
  } catch {
    // The active display preference remains applied if persistence is unavailable.
  }
}
