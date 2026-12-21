import React from 'react';
import { useCan } from '../lib/session';

interface StockReadoutProps {
  stockQty: number;
  stockKnown?: boolean;
  apartadosQty: number;
}

export const StockReadout: React.FC<StockReadoutProps> = ({
  stockQty: qty,
  stockKnown = true,
  apartadosQty,
}) => {
  const can = useCan();
  if (!can('stock_local')) return null;
  const stockQty = stockKnown ? qty : 'sin dato';
  return (
    <span className="stock-pair" aria-label={`Existencia ${stockQty}, Apartados ${apartadosQty}`}>
      <span className="stock-badge">Existencia: {stockQty}</span>
      <span className="apartados-badge" title="Apartados activos (solo lectura)">
        Apartados: {apartadosQty}
      </span>
    </span>
  );
};
