import { CATEGORY_PATHS } from '../lib/categories';
import { normalizeText } from '../lib/normalize';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  downloadCsv,
  exportInventorySummaryCsv,
  getInventoryFilterOptions,
  getInventorySummary,
} from '../lib/ipc';
import { useCan } from '../lib/session';
import type {
  InventoryGroupBy,
  InventorySummaryDto,
  InventorySummaryQuery,
  InventorySummaryTotals,
  StoreDto,
  StoreStatusDto,
} from '../types/pos';

interface InventorySummaryPanelProps {
  storeStatus: StoreStatusDto;
  stores: StoreDto[];
  onNotify: (msg: string, isError?: boolean) => void;
}

const GROUPINGS: { value: InventoryGroupBy; label: string }[] = [
  { value: 'color_tela', label: 'Color tela' },
  { value: 'color', label: 'Color' },
  { value: 'estilo', label: 'Estilo' },
  { value: 'color_size', label: 'Color + Talla' },
  { value: 'estilo_color_size', label: 'Estilo + Color + Talla' },
  { value: 'sku_detail', label: 'Detalle por SKU' },
];

const SELECT_FILTERS = [
  { key: 'estilo', label: 'Estilo', emptyLabel: 'Todos', optionKey: 'estilos' },
  { key: 'size', label: 'Talla', emptyLabel: 'Todas', optionKey: 'sizes' },
  { key: 'category', label: 'Categoría', emptyLabel: 'Todas', optionKey: 'categories' },
] as const;

type TextFilterKey = 'search';
const TEXT_FILTER_KEYS = new Set<string>(['search']);

function pickTextFilters(
  source: InventorySummaryQuery,
): Partial<Record<TextFilterKey, string>> {
  return {
    search: source.search,
  };
}

interface FilterOptionsState {
  estilos: string[];
  sizes: string[];
  categories: string[];
}

function mergeOptions(
  existing: string[],
  incoming: Iterable<string | null | undefined>,
): string[] {
  const seen = new Set<string>();
  const merged: string[] = [];
  for (const raw of existing) {
    const trimmed = raw.trim();
    if (!trimmed) continue;
    const key = normalizeText(trimmed);
    if (!seen.has(key)) {
      seen.add(key);
      merged.push(trimmed);
    }
  }
  let changed = false;
  for (const raw of incoming) {
    if (!raw) continue;
    const trimmed = raw.trim();
    if (!trimmed) continue;
    const key = normalizeText(trimmed);
    if (!seen.has(key)) {
      seen.add(key);
      merged.push(trimmed);
      changed = true;
    }
  }
  if (!changed && merged.length === existing.length) return existing;
  return merged.sort((a, b) => a.localeCompare(b, 'es', { numeric: true }));
}

const TOTALS: { key: keyof InventorySummaryTotals; label: string }[] = [
  { key: 'skuCount', label: 'SKUs' },
  { key: 'stockQty', label: 'Existencia física' },
  { key: 'apartadosQty', label: 'En apartados' },
  { key: 'availableQty', label: 'Disponible para venta' },
];

type SortKey = 'label' | keyof InventorySummaryTotals;

export const InventorySummaryPanel: React.FC<InventorySummaryPanelProps> = ({
  storeStatus,
  stores,
  onNotify,
}) => {
  const can = useCan();
  const otherStock = can('stock_other');
  const allowed = can('stock_local') || otherStock;
  const [filters, setFilters] = useState<InventorySummaryQuery>({
    groupBy: 'color_tela',
    stockFilter: 'all',
  });
  const [appliedTextFilters, setAppliedTextFilters] = useState<
    Partial<Record<TextFilterKey, string>>
  >({});
  const textTimerRef = useRef<number | null>(null);
  const filtersRef = useRef(filters);
  filtersRef.current = filters;

  const clearTextTimer = useCallback(() => {
    if (textTimerRef.current !== null) {
      window.clearTimeout(textTimerRef.current);
      textTimerRef.current = null;
    }
  }, []);

  useEffect(() => clearTextTimer, [clearTextTimer]);

  const [refresh, setRefresh] = useState(0);
  const [result, setResult] = useState<{ query: InventorySummaryQuery; data: InventorySummaryDto } | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const [sort, setSort] = useState<{ key: SortKey; ascending: boolean }>({ key: 'label', ascending: true });
  const [expanded, setExpanded] = useState<InventorySummaryDto['rows'][number] | null>(null);
  const [filterOptions, setFilterOptions] = useState<FilterOptionsState>(() => ({
    estilos: [],
    sizes: [],
    categories: mergeOptions([], CATEGORY_PATHS),
  }));

  useEffect(() => {
    if (!allowed) return;
    if (typeof getInventoryFilterOptions !== 'function') return;
    let cancelled = false;
    void Promise.resolve()
      .then(() => getInventoryFilterOptions())
      .then((opts) => {
        if (cancelled || !opts) return;
        setFilterOptions((prev) => ({
          estilos: mergeOptions(prev.estilos, opts.estilos ?? []),
          sizes: mergeOptions(prev.sizes, opts.sizes ?? []),
          categories: mergeOptions(prev.categories, [
            ...CATEGORY_PATHS,
            ...(opts.categories ?? []),
          ]),
        }));
      })
      .catch(() => null);
    return () => {
      cancelled = true;
    };
  }, [allowed]);

  const latestQuery = useMemo<InventorySummaryQuery>(() => ({
    ...filters,
    storeId: otherStock ? filters.storeId || storeStatus.storeId : storeStatus.storeId,
  }), [filters, otherStock, storeStatus.storeId]);

  const query = useMemo<InventorySummaryQuery>(() => ({
    ...appliedTextFilters,
    estilo: filters.estilo,
    size: filters.size,
    category: filters.category,
    groupBy: filters.groupBy,
    stockFilter: filters.stockFilter,
    storeId: otherStock ? filters.storeId || storeStatus.storeId : storeStatus.storeId,
  }), [
    appliedTextFilters,
    filters.estilo,
    filters.size,
    filters.category,
    filters.groupBy,
    filters.stockFilter,
    filters.storeId,
    otherStock,
    storeStatus.storeId,
  ]);

  useEffect(() => {
    if (!allowed) return;
    let cancelled = false;
    setLoading(true);
    setError(null);
    setResult(null);
    setExpanded(null);
    void getInventorySummary(query)
      .then((data) => {
        if (!cancelled) {
          setResult({ query, data });
          const allItems = data.rows.flatMap((row) => row.items);
          setFilterOptions((prev) => ({
            estilos: mergeOptions(prev.estilos, allItems.map((item) => item.estilo)),
            sizes: mergeOptions(prev.sizes, allItems.map((item) => item.size)),
            categories: mergeOptions(prev.categories, allItems.map((item) => item.category)),
          }));
        }
      })
      .catch((err) => {
        if (!cancelled) setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => { cancelled = true; };
  }, [allowed, query, refresh]);

  const report = allowed && result?.query === query ? result.data : null;
  const rows = useMemo(() => {
    const direction = sort.ascending ? 1 : -1;
    return [...(report?.rows ?? [])].sort((a, b) => direction * (
      sort.key === 'label'
        ? a.label.localeCompare(b.label, 'es', { numeric: true })
        : a.totals[sort.key] - b.totals[sort.key]
    ));
  }, [report, sort]);

  function flushTextFilters(nextFilters: InventorySummaryQuery) {
    if (textTimerRef.current !== null) {
      window.clearTimeout(textTimerRef.current);
      textTimerRef.current = null;
      setAppliedTextFilters(pickTextFilters(nextFilters));
    }
  }

  function updateFilter<K extends keyof InventorySummaryQuery>(key: K, value: InventorySummaryQuery[K]) {
    const nextFilters = { ...filtersRef.current, [key]: value };
    filtersRef.current = nextFilters;
    setFilters(nextFilters);
    if (TEXT_FILTER_KEYS.has(key)) {
      clearTextTimer();
      textTimerRef.current = window.setTimeout(() => {
        textTimerRef.current = null;
        setAppliedTextFilters(pickTextFilters(filtersRef.current));
      }, 120);
    } else {
      flushTextFilters(nextFilters);
    }
  }

  function changeSort(key: SortKey) {
    setSort((previous) => ({ key, ascending: previous.key !== key || !previous.ascending }));
  }

  async function exportCsv() {
    if (!report || exporting) return;
    setExporting(true);
    try {
      const csv = await exportInventorySummaryCsv(latestQuery, {
        storeId: report.storeId, offlineFallback: report.offlineFallback,
      });
      downloadCsv(csv);
      onNotify(csv.savedPath ? `CSV exportado en ${csv.savedPath}` : `CSV generado: ${csv.filename}`);
    } catch (err) {
      onNotify(typeof err === 'string' ? err : err instanceof Error ? err.message : 'Error al exportar CSV', true);
    } finally {
      setExporting(false);
    }
  }

  function sortHeader(key: SortKey, label: string) {
    return (
      <th key={key} className={key === 'label' ? undefined : 'num'} aria-sort={sort.key === key ? (sort.ascending ? 'ascending' : 'descending') : 'none'}>
        <button type="button" className="btn inventory-sort-btn" onClick={() => changeSort(key)}>
          {label}{sort.key === key && (sort.ascending ? ' ↑' : ' ↓')}
        </button>
      </th>
    );
  }

  if (!allowed) return null;
  return (
    <section className="panel inventory-summary" aria-label="Conteo / Resumen">
      <div className="panel-header">
        <h2>Conteo / Resumen</h2>
        <div className="row">
          <button type="button" className="btn" onClick={() => { flushTextFilters(filtersRef.current); setRefresh((n) => n + 1); }} disabled={loading}>Actualizar</button>
          <button type="button" className="btn btn-primary" onClick={() => void exportCsv()} disabled={loading || !report || exporting}>
            {exporting ? 'Exportando...' : 'Exportar CSV'}
          </button>
        </div>
      </div>
      <div className="inventory-summary-filters">
        {otherStock && (
          <label className="field">Sucursal
            <select value={query.storeId} onChange={(event) => updateFilter('storeId', event.target.value)}>
              {!stores.some((store) => store.id === storeStatus.storeId) && <option value={storeStatus.storeId}>{storeStatus.storeName}</option>}
              {stores.map((store) => <option key={store.id} value={store.id}>{store.name}</option>)}
            </select>
          </label>
        )}
        <label className="field">Agrupar por
          <select value={query.groupBy} onChange={(event) => updateFilter('groupBy', event.target.value as InventoryGroupBy)}>
            {GROUPINGS.map(({ value, label }) => <option key={value} value={value}>{label}</option>)}
          </select>
        </label>
        {SELECT_FILTERS.map(({ key, label, emptyLabel, optionKey }) => {
          const id = `inventory-summary-filter-${key}`;
          return (
            <label className="field" key={key} htmlFor={id}>{label}
              <select
                id={id}
                aria-label={label}
                value={filters[key] ?? ''}
                onChange={(event) => updateFilter(key, event.target.value || undefined)}
              >
                <option value="">{emptyLabel}</option>
                {filterOptions[optionKey].map((option) => (
                  <option key={option} value={option}>{option}</option>
                ))}
              </select>
            </label>
          );
        })}
        <label className="field" htmlFor="inventory-summary-filter-search">Buscar SKU, código o prenda
          <input
            id="inventory-summary-filter-search"
            type="text"
            value={filters.search ?? ''}
            onChange={(event) => updateFilter('search', event.target.value || undefined)}
          />
        </label>
        <label className="field">Existencias
          <select value={query.stockFilter} onChange={(event) => updateFilter('stockFilter', event.target.value as InventorySummaryQuery['stockFilter'])}>
            <option value="all">Todas</option>
            <option value="in_stock">Con existencia</option>
            <option value="zero_stock">Sin existencia</option>
            <option value="low_stock">Existencia baja</option>
          </select>
        </label>
      </div>
      {loading && <p role="status">Consultando inventario...</p>}
      {error && <p className="notice-warning" role="alert">Error cargando resumen de inventario: {error}</p>}
      {report && (
        <>
          {report.offlineFallback && <div className="notice-warning" role="status">Sin conexión al servidor Master. Mostrando datos locales.</div>}
          <p>Sucursal: <strong>{report.storeName}</strong></p>
          <div className="kpi-strip inventory-summary-kpis">
            {TOTALS.map(({ key, label }) => (
              <div className="kpi-card" key={key}>
                <div className="kpi-label">{label}</div>
                <div className="kpi-value">{report.totals[key]}</div>
              </div>
            ))}
          </div>
          <div className="pos-table-wrap">
            <table className="pos-table">
              <thead><tr>{sortHeader('label', GROUPINGS.find((group) => group.value === report.groupBy)?.label ?? 'Grupo')}{TOTALS.map(({ key, label }) => sortHeader(key, label))}</tr></thead>
              <tbody>
                {rows.map((row) => (
                  <React.Fragment key={`${row.label}-${row.items[0]?.productId ?? ''}`}>
                    <tr>
                      <td><button type="button" className="btn inventory-drill-btn" aria-expanded={expanded === row} onClick={() => setExpanded(expanded === row ? null : row)}>{row.label}</button></td>
                      {TOTALS.map(({ key }) => <td className="num" key={key}>{row.totals[key]}</td>)}
                    </tr>
                    {expanded === row && (
                      <tr><td colSpan={TOTALS.length + 1}>
                        <div className="pos-table-wrap inventory-summary-detail">
                          <table className="pos-table" aria-label={`Detalle SKU: ${row.label}`}>
                            <thead><tr><th>SKU / Código</th><th>Prenda / Estilo</th><th>Categoría</th><th>Color / Color tela</th><th>Talla</th><th className="num">Existencia física</th><th className="num">En apartados</th><th className="num">Reservados sin descontar</th><th className="num">Disponible para venta</th><th className="num">Mínimo</th></tr></thead>
                            <tbody>{row.items.map((item) => (
                              <tr key={`${item.storeId}-${item.productId}`}>
                                <td>{item.sku}<br />{item.barcode}</td><td>{item.name}<br />{item.estilo}</td><td>{item.category}</td><td>{item.color}<br />{item.colorTela}</td><td>{item.size}</td>
                                <td className="num">{item.stockQty}</td><td className="num">{item.apartadosQty}</td><td className="num">{item.reservedUnDeductedQty}</td><td className="num">{item.availableQty}</td><td className="num">{item.minStock}</td>
                              </tr>
                            ))}</tbody>
                          </table>
                        </div>
                      </td></tr>
                    )}
                  </React.Fragment>
                ))}
                {rows.length === 0 && <tr><td colSpan={TOTALS.length + 1}>No hay prendas para los filtros seleccionados.</td></tr>}
              </tbody>
            </table>
          </div>
        </>
      )}
    </section>
  );
};
