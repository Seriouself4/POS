import React from 'react';

interface StockReadoutProps {
  stockQty: number;
  apartadosQty: number;
}

export const StockReadout: React.FC<StockReadoutProps> = ({
  stockQty,
  apartadosQty,
}) => {
  return (
    <span className="stock-pair" aria-label={`Existencia ${stockQty}, Apartados ${apartadosQty}`}>
      <span className="stock-badge">Existencia: {stockQty}</span>
      <span className="apartados-badge" title="Apartados activos (solo lectura)">
        Apartados: {apartadosQty}
      </span>
    </span>
  );
};
