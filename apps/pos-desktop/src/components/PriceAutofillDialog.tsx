import { useState } from 'react';
import { formatCents } from '../lib/format';
import { MAX_MONEY_CENTS, parseMoneyCents } from '../lib/numeric';
import type {
  ProductPriceChange,
  ProductSiblingsDto,
  ProductStockDto,
  ProductUpsertInput,
} from '../types/pos';
import { NumericInput } from './NumericInput';

interface Props {
  primary: ProductUpsertInput;
  expectedPriceCents: number;
  siblings: ProductSiblingsDto;
  busy: boolean;
  error: string | null;
  onCancel: () => void;
  onConfirm: (changes: ProductPriceChange[]) => void;
}

export function PriceAutofillDialog({
  primary, expectedPriceCents, siblings, busy, error, onCancel, onConfirm,
}: Props) {
  const delta = primary.priceCents - expectedPriceCents;
  const [groups, setGroups] = useState(() => {
    function group(color: string, products: ProductStockDto[], selected: boolean) {
      return {
        color: color || 'Sin color',
        rows: products.map(product => {
          const proposed = product.priceCents + delta;
          return {
            product,
            selected,
            draft: (Math.max(1, proposed) / 100).toFixed(2),
            clamped: proposed <= 0,
          };
        }),
      };
    }
    return [
      group(siblings.color, siblings.sameColor, true),
      ...siblings.otherColors.map(g => group(g.color, g.products, false)),
    ].filter(g => g.rows.length);
  });

  function update(groupIndex: number, patch: { selected?: boolean; draft?: string }, id?: string) {
    setGroups(current => current.map((group, index) => index !== groupIndex ? group : {
      ...group,
      rows: group.rows.map(row => id !== undefined && row.product.id !== id
        ? row
        : { ...row, ...patch }),
    }));
  }

  const changes: ProductPriceChange[] = [];
  const invalid = new Set<string>();
  for (const { rows } of groups) {
    for (const { selected, product, draft } of rows) {
      if (!selected) continue;
      const price = parseMoneyCents(draft, { allowZero: false });
      if (!price.ok) invalid.add(product.id);
      else changes.push({
        productId: product.id,
        expectedName: product.name,
        expectedSize: product.size,
        expectedColor: product.color,
        expectedPriceCents: product.priceCents,
        priceCents: price.value,
      });
    }
  }

  return (
    <div className="modal-backdrop">
      <section
        role="dialog"
        aria-modal="true"
        aria-labelledby="price-autofill-title"
        className="modal-card price-autofill"
        onKeyDown={e => {
          if (e.key === 'Escape') {
            e.stopPropagation();
            if (!busy) onCancel();
          }
        }}
      >
        <header>
          <h2 id="price-autofill-title">Actualizar precios por talla y color</h2>
          <div className="row">
            <strong>{primary.name}</strong>
            <span>{formatCents(expectedPriceCents)} → {formatCents(primary.priceCents)}</span>
            <strong className="price-difference">{delta > 0 ? '+' : ''}{formatCents(delta)}</strong>
          </div>
        </header>
        <div className="price-autofill-list">
          <table className="pos-table">
            <thead>
              <tr>
                <th>Talla</th>
                <th>Color</th>
                <th className="num">Actual</th>
                <th className="num">Propuesto ($)</th>
                <th>Aplicar</th>
              </tr>
            </thead>
            {groups.map(({ color, rows }, index) => {
              const count = rows.filter(row => row.selected).length;
              return (
                <tbody key={color}>
                  <tr>
                    <th colSpan={5} scope="rowgroup">
                      <label className="row">
                        <input
                          type="checkbox"
                          disabled={busy}
                          checked={count === rows.length}
                          ref={el => { if (el) el.indeterminate = count > 0 && count < rows.length; }}
                          aria-label={`Todas las tallas de ${color}`}
                          onChange={e => update(index, { selected: e.target.checked })}
                        />
                        {color} · {count} de {rows.length}
                      </label>
                    </th>
                  </tr>
                  {rows.map(({ product, selected, draft, clamped }) => {
                    const { id, priceCents } = product;
                    const size = product.size.trim() || siblings.inferredSizes?.[id] || product.name;
                    return (
                      <tr key={id} title={product.name}>
                        <td>{size}</td>
                        <td>{color}</td>
                        <td className="num">{formatCents(priceCents)}</td>
                        <td className="num">
                          {clamped && draft === '0.01' && (
                            <span className="price-warning">Revisar ajuste a $0.01</span>
                          )}
                          <NumericInput
                            kind="money"
                            className="num"
                            aria-label={`Precio propuesto ${color} talla ${size}`}
                            aria-invalid={invalid.has(id)}
                            value={draft}
                            disabled={busy}
                            onFocus={e => e.target.select()}
                            onValueChange={value => update(index, { draft: value }, id)}
                          />
                        </td>
                        <td>
                          <input
                            type="checkbox"
                            disabled={busy}
                            checked={selected}
                            aria-label={`Aplicar ${color} talla ${size}`}
                            onChange={e => update(index, { selected: e.target.checked }, id)}
                          />
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              );
            })}
          </table>
        </div>
        {invalid.size > 0 && (
          <div role="alert">Ingresa precios entre $0.01 y {formatCents(MAX_MONEY_CENTS)} en las filas seleccionadas.</div>
        )}
        {error && <div role="alert">{error}</div>}
        <footer className="row">
          <button type="button" className="btn" autoFocus disabled={busy} onClick={onCancel}>
            Cancelar
          </button>
          <button type="button" className="btn" disabled={busy} onClick={() => onConfirm([])}>
            Guardar solo esta prenda
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || invalid.size > 0 || changes.length === 0}
            onClick={() => onConfirm(changes)}
          >
            Aplicar seleccionados
          </button>
        </footer>
      </section>
    </div>
  );
}
