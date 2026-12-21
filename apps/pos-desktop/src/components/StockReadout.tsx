import React from 'react';
import { useCan } from '../lib/session';

interface StockReadoutProps {
  stockQty: number;
  stockKnown?: boolean;
  apartadosQty: number;
  reservedUnDeductedQty?: number;
  availableQty?: number;
}

export const StockReadout: React.FC<StockReadoutProps> = ({
  stockQty: qty,
  stockKnown = true,
  apartadosQty,
  availableQty,
}) => {
  const can = useCan();
  if (!can('stock_local')) return null;
  const stockLabel = stockKnown ? qty : 'sin dato';
  const computedAvailable = availableQty ?? Math.max(0, qty - apartadosQty);
  const availableLabel = stockKnown ? computedAvailable : 'sin dato';
  return (
    <span
      className="stock-pair"
      aria-label={`Existencia ${stockLabel}, Apartados ${apartadosQty}, Disponible ${availableLabel}`}
    >
      <span className="stock-badge">Existencia: {stockLabel}</span>
      <span className="apartados-badge" title="Apartados activos (solo lectura)">
        Apartados: {apartadosQty}
      </span>
      <span className="available-badge" title="Disponible para venta">
        Disponible: {availableLabel}
      </span>
    </span>
  );
};
