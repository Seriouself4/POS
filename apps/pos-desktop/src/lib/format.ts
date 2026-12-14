import type { PaymentMethod } from '../types/pos';

export function formatCents(cents: number): string {
  const negative = cents < 0;
  const abs = Math.abs(Math.round(cents));
  const pesos = Math.floor(abs / 100);
  const rem = abs % 100;
  const formattedPesos = pesos.toLocaleString('es-MX');
  return `${negative ? '-' : ''}$${formattedPesos}.${String(rem).padStart(2, '0')}`;
}

export function parsePesosToCents(raw: string): number {
  const cleaned = raw.replace(/[$,\s]/g, '');
  if (!cleaned) return 0;
  const match = /^(-?\d+)(?:\.(\d{0,2})\d*)?$/.exec(cleaned);
  if (!match) {
    const parsed = Number(cleaned);
    return Number.isFinite(parsed) ? Math.round(parsed * 100) : 0;
  }
  const sign = match[1].startsWith('-') ? -1 : 1;
  const whole = Math.abs(parseInt(match[1], 10));
  const fracStr = (match[2] ?? '').padEnd(2, '0');
  const frac = parseInt(fracStr || '0', 10);
  return sign * (whole * 100 + frac);
}

export function paymentMethodLabel(method: PaymentMethod): string {
  switch (method) {
    case 'cash':
      return 'Efectivo';
    case 'card':
      return 'Tarjeta';
    case 'transfer':
      return 'Transferencia';
    case 'voucher':
      return 'VALETODO';
  }
}

export function todayLocalIso(): string {
  const now = new Date();
  const year = now.getFullYear();
  const month = String(now.getMonth() + 1).padStart(2, '0');
  const day = String(now.getDate()).padStart(2, '0');
  return `${year}-${month}-${day}`;
}

export function formatLocalTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return '';
  }
  const hours = String(date.getHours()).padStart(2, '0');
  const minutes = String(date.getMinutes()).padStart(2, '0');
  return `${hours}:${minutes}`;
}
