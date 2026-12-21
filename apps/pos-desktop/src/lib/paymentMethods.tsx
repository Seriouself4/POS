import React from 'react';
import type { PaymentMethod } from '../types/pos';

export const PAYMENT_METHODS: readonly PaymentMethod[] = [
  'cash',
  'card',
  'transfer',
  'voucher',
];

export const PAYMENT_METHOD_LABELS: Record<PaymentMethod, string> = {
  cash: 'Efectivo',
  card: 'Tarjeta',
  transfer: 'Transferencia',
  voucher: 'VALETODO',
};

export function getPaymentMethodLabel(method: string): string {
  switch (method) {
    case 'cash':
      return PAYMENT_METHOD_LABELS.cash;
    case 'card':
      return PAYMENT_METHOD_LABELS.card;
    case 'transfer':
      return PAYMENT_METHOD_LABELS.transfer;
    case 'voucher':
      return PAYMENT_METHOD_LABELS.voucher;
    case 'credit_applied':
      return 'Crédito aplicado';
    default:
      return method;
  }
}

export interface PaymentMethodIconProps {
  method: string;
  className?: string;
  size?: number;
}

export const PaymentMethodIcon: React.FC<PaymentMethodIconProps> = ({
  method,
  className,
  size = 16,
}) => {
  const svgProps = {
    width: size,
    height: size,
    viewBox: '0 0 24 24',
    fill: 'none',
    stroke: 'currentColor',
    strokeWidth: 2,
    strokeLinecap: 'round' as const,
    strokeLinejoin: 'round' as const,
    className,
    'aria-hidden': true as const,
    focusable: 'false' as const,
  };

  switch (method) {
    case 'cash':
      return (
        <svg {...svgProps}>
          <rect x="2" y="6" width="20" height="12" rx="2" />
          <circle cx="12" cy="12" r="2.5" />
          <path d="M6 12h.01M18 12h.01" />
        </svg>
      );
    case 'card':
      return (
        <svg {...svgProps}>
          <rect x="2" y="5" width="20" height="14" rx="2" />
          <line x1="2" y1="10" x2="22" y2="10" />
          <line x1="6" y1="15" x2="10" y2="15" />
        </svg>
      );
    case 'transfer':
      return (
        <svg {...svgProps}>
          <path d="M4 8h15l-4-4" />
          <path d="M20 16H5l4 4" />
        </svg>
      );
    case 'voucher':
      return (
        <svg {...svgProps}>
          <path d="M3 7a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v3a2 2 0 0 0 0 4v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-3a2 2 0 0 0 0-4V7Z" />
          <line x1="12" y1="8" x2="12" y2="16" strokeDasharray="2 2" />
        </svg>
      );
    case 'credit_applied':
      return (
        <svg {...svgProps}>
          <circle cx="12" cy="12" r="9" />
          <path d="M8.5 12.5l2.5 2.5 4.5-5" />
        </svg>
      );
    default:
      return (
        <svg {...svgProps}>
          <circle cx="12" cy="12" r="9" />
          <line x1="12" y1="8" x2="12" y2="12" />
          <circle cx="12" cy="16" r="0.5" fill="currentColor" />
        </svg>
      );
  }
};
