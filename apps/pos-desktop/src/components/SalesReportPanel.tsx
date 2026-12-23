import { useCan } from '../lib/session';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { downloadCsv, exportSalesReportCsv, getSalesReport } from '../lib/ipc';
import { formatCents, todayLocalIso } from '../lib/format';
import { numericErrorMessage, parseUint } from '../lib/numeric';
import { dateToIsoWeek, isoWeekToLocalRange, validateIsoWeek } from '../lib/isoWeek';
import { SalesHeatmap } from './SalesHeatmap';
import { IsoWeekSelector } from './IsoWeekSelector';
import { NumericInput } from './NumericInput';
import type {
  SalesGroupBy,
  SalesPeriodType,
  SalesReportResponseDto,
  StoreDto,
  StoreStatusDto,
} from '../types/pos';

interface SalesReportPanelProps {
  storeStatus: StoreStatusDto;
  stores: StoreDto[];
  onNotify: (msg: string, isError?: boolean) => void;
  isOffline?: boolean;
  onOpenInventorySummary?: () => void;
}

const MONTH_NAMES = [
  'Enero',
  'Febrero',
  'Marzo',
  'Abril',
  'Mayo',
  'Junio',
  'Julio',
  'Agosto',
  'Septiembre',
  'Octubre',
  'Noviembre',
  'Diciembre',
];

export function computeLocalPeriodRange(params: {
  periodType: SalesPeriodType;
  dayValue: string;
  weekValue: string;
  monthValue: number;
  monthYearValue: number;
  yearValue: number;
}): { startUtc: string; endUtc: string; label: string; slug: string } | null {
  const {
    periodType,
    dayValue,
    weekValue,
    monthValue,
    monthYearValue,
    yearValue,
  } = params;

  if (periodType === 'day') {
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(dayValue.trim());
    if (!m) return null;
    const y = Number(m[1]);
    const mo = Number(m[2]) - 1;
    const d = Number(m[3]);
    const start = new Date(y, mo, d, 0, 0, 0, 0);
    const end = new Date(y, mo, d + 1, 0, 0, 0, 0);
    return {
      startUtc: start.toISOString(),
      endUtc: end.toISOString(),
      label: `Día ${dayValue}`,
      slug: dayValue,
    };
  }

  if (periodType === 'week') {
    const parts = /^(\d{4})-W(\d{1,2})$/.exec(weekValue);
    if (!parts) return null;
    const valid = validateIsoWeek(parts[1], parts[2]);
    if (!valid.ok) return null;
    const { startUtc, endUtc } = isoWeekToLocalRange(valid.year, valid.week);
    const slug = `${valid.year}-W${String(valid.week).padStart(2, '0')}`;
    return { startUtc, endUtc, label: `Semana ${slug}`, slug };
  }

  if (periodType === 'month') {
    if (
      !Number.isInteger(monthValue) ||
      monthValue < 1 ||
      monthValue > 12 ||
      !Number.isInteger(monthYearValue) ||
      monthYearValue < 2000 ||
      monthYearValue > 2100
    ) {
      return null;
    }
    const start = new Date(monthYearValue, monthValue - 1, 1, 0, 0, 0, 0);
    const end = new Date(monthYearValue, monthValue, 1, 0, 0, 0, 0);
    const monthName = MONTH_NAMES[monthValue - 1] ?? String(monthValue);
    return {
      startUtc: start.toISOString(),
      endUtc: end.toISOString(),
      label: `${monthName} ${monthYearValue}`,
      slug: `${monthYearValue}-${String(monthValue).padStart(2, '0')}`,
    };
  }

  if (!Number.isInteger(yearValue) || yearValue < 2000 || yearValue > 2100) {
    return null;
  }
  const start = new Date(yearValue, 0, 1, 0, 0, 0, 0);
  const end = new Date(yearValue + 1, 0, 1, 0, 0, 0, 0);
  return {
    startUtc: start.toISOString(),
    endUtc: end.toISOString(),
    label: `Año ${yearValue}`,
    slug: String(yearValue),
  };
}

export const SalesReportPanel: React.FC<SalesReportPanelProps> = ({
  storeStatus,
  stores,
  onNotify,
  isOffline,
  onOpenInventorySummary: _onOpenInventorySummary,
}) => {
  const can = useCan();
  const multiStore = can('reports');
  const now = useMemo(() => new Date(), []);
  const [storeId, setStoreId] = useState<string>('');
  const [periodType, setPeriodType] = useState<SalesPeriodType>('day');
  const [dayValue, setDayValue] = useState<string>(() => todayLocalIso());
  const [weekDraft, setWeekDraft] = useState(() => {
    const current = dateToIsoWeek(now);
    return { year: String(current.year), week: String(current.week).padStart(2, '0') };
  });
  const weekValue = `${weekDraft.year}-W${weekDraft.week}`;
  const [monthValue, setMonthValue] = useState<number>(() => now.getMonth() + 1);
  const [monthYearInput, setMonthYearInput] = useState<string>(() =>
    String(now.getFullYear()),
  );
  const [yearInput, setYearInput] = useState<string>(() =>
    String(now.getFullYear()),
  );
  const [groupBy, setGroupBy] = useState<SalesGroupBy>('category');

  const monthYearParsed = useMemo(
    () => parseUint(monthYearInput, { min: 2000, max: 2100 }),
    [monthYearInput],
  );
  const yearParsed = useMemo(
    () => parseUint(yearInput, { min: 2000, max: 2100 }),
    [yearInput],
  );
  const yearInputError =
    periodType === 'month' && !monthYearParsed.ok
      ? numericErrorMessage(monthYearParsed.reason, 'Año', '2000–2100')
      : periodType === 'year' && !yearParsed.ok
        ? numericErrorMessage(yearParsed.reason, 'Año', '2000–2100')
        : null;

  const [showHeatmap, setShowHeatmap] = useState(false);
  const [includeApprox, setIncludeApprox] = useState(true);
  const [metric, setMetric] = useState<'salesCount' | 'revenueCents' | 'unitsSold'>('salesCount');
  const [compactView, setCompactView] = useState(false);
  const [loading, setLoading] = useState(false);
  const [exporting, setExporting] = useState(false);

  const periodRange = useMemo(
    () =>
      computeLocalPeriodRange({
        periodType,
        dayValue,
        weekValue,
        monthValue,
        monthYearValue: monthYearParsed.ok ? monthYearParsed.value : 0,
        yearValue: yearParsed.ok ? yearParsed.value : 0,
      }),
    [periodType, dayValue, weekValue, monthValue, monthYearParsed, yearParsed],
  );

  const [error, setError] = useState('');
  const query = useMemo(() => periodRange && ({
    startUtc: periodRange.startUtc,
    endUtc: periodRange.endUtc,
    storeId: multiStore ? storeId || undefined : storeStatus.storeId,
    groupBy,
    includeApprox,
    tzName: Intl.DateTimeFormat().resolvedOptions().timeZone,
    tzOffsetMinutes: -new Date(periodRange.startUtc).getTimezoneOffset(),
  }), [periodRange, multiStore, storeId, storeStatus.storeId, groupBy, includeApprox]);
  const [result, setResult] = useState<{ query: typeof query; report: SalesReportResponseDto } | null>(null);
  // Hide the previous scope synchronously, even before the request effect runs.
  const report = result?.query === query ? result.report : null;

  const reportRequest = useRef(0);
  const loadReport = useCallback(async () => {
    const request = ++reportRequest.current;
    setResult(null);
    setError('');
    setLoading(Boolean(query));
    if (!query) return;
    try {
      const res = await getSalesReport(query);
      if (request === reportRequest.current) setResult({ query, report: res });
    } catch (err) {
      if (request !== reportRequest.current) return;
      const message = typeof err === 'string' ? err : err instanceof Error ? err.message : 'Error al consultar reporte de ventas';
      setError(message);
      onNotify(message, true);
    } finally {
      if (request === reportRequest.current) setLoading(false);
    }
  }, [query, onNotify]);

  useEffect(() => {
    void loadReport();
    return () => { ++reportRequest.current; };
  }, [loadReport]);

  async function handleExportCsv() {
    if (!report || !periodRange || !query) return;
    setExporting(true);
    try {
      const result = await exportSalesReportCsv({
        query,
        expectedScope: { storeId: report.storeId, offlineFallback: report.offlineFallback },
        filenameHint: `ventas-${periodRange.slug}-${groupBy}`,
      });
      downloadCsv(result);
      onNotify(
        result.savedPath
          ? `CSV exportado en ${result.savedPath}`
          : `CSV generado: ${result.filename}`,
      );
    } catch (err) {
      onNotify(
        typeof err === 'string' ? err : err instanceof Error ? err.message : 'Error al exportar CSV',
        true,
      );
    } finally {
      setExporting(false);
    }
  }

  const storeOptions =
    stores.length > 0
      ? stores
      : [
          {
            id: storeStatus.storeId,
            code: storeStatus.storeId,
            name: storeStatus.storeName,
            role: storeStatus.role,
          },
        ];

  const selectedStoreLabel =
    !multiStore ? storeStatus.storeName : storeId === ''
      ? 'Todas las sucursales'
      : storeOptions.find((s) => s.id === storeId)?.name ?? storeId;

  const activeGroupBy = report?.groupBy ?? groupBy;
  const showOfflineCapabilities =
    Boolean(isOffline) || Boolean(report?.offlineFallback) || Boolean(error);
  const consolidatedStatus =
    isOffline || Boolean(error)
      ? { label: 'Requiere conexión', tone: 'is-offline' }
      : report?.offlineFallback
        ? { label: 'Datos locales', tone: 'is-local' }
        : { label: 'Disponible en red', tone: 'is-online' };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      {report?.offlineFallback && (
        <div className="notice-warning" role="status">
          {report.offlineNotice ||
            'Mostrando datos locales (sin conexión al servidor Master).'}
        </div>
      )}

      {showOfflineCapabilities && (
        <div
          className="report-offline-notice"
          data-testid="report-offline-capabilities"
        >
          <div>
            <strong>Reportes consolidados / Ventas CSV:</strong>{' '}
            <span>
              Mostrando datos locales de esta sucursal; los consolidados multi-sucursal requieren conexión con Master.
            </span>
          </div>
          <span className={`offline-cap-badge ${consolidatedStatus.tone}`}>
            {consolidatedStatus.label}
          </span>
        </div>
      )}

      <div className="panel">
        <div className="panel-header">
          <h2>Ventas / Reportes</h2>
          <div className="row">
            <button
              type="button"
              className={`btn ${compactView ? 'btn-primary' : ''}`}
              data-testid="report-compact-toggle"
              aria-pressed={compactView}
              onClick={() => setCompactView((prev) => !prev)}
            >
              {compactView ? 'Vista completa' : 'Vista compacta'}
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => void loadReport()}
              disabled={loading || !periodRange}
            >
              {loading ? 'Consultando...' : 'Actualizar'}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handleExportCsv()}
              disabled={!report || !query || exporting}
            >
              {exporting ? 'Exportando...' : 'Exportar CSV'}
            </button>
          </div>
        </div>

        <div className="row report-filters" style={{ alignItems: 'flex-end', marginBottom: 10 }}>
          {multiStore && <div className="field" style={{ minWidth: 200 }}>
            <label htmlFor="report-store-select">Sucursal</label>
            <select
              id="report-store-select"
              value={storeId}
              onChange={(e) => setStoreId(e.target.value)}
            >
              <option value="">Todas las sucursales</option>
              {storeOptions.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.name} ({s.role === 'master' ? 'Master' : 'Satélite'})
                </option>
              ))}
            </select>
          </div>}

          <div className="field">
            <label>Periodo</label>
            <div className="row" role="group" aria-label="Tipo de periodo">
              {(
                [
                  ['day', 'Día'],
                  ['week', 'Semana'],
                  ['month', 'Mes'],
                  ['year', 'Año'],
                ] as Array<[SalesPeriodType, string]>
              ).map(([value, label]) => (
                <button
                  key={value}
                  type="button"
                  className={`btn ${periodType === value ? 'btn-primary' : ''}`}
                  aria-pressed={periodType === value}
                  onClick={() => setPeriodType(value)}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          {periodType === 'day' && (
            <div className="field">
              <label htmlFor="report-day-input">Fecha</label>
              <input
                id="report-day-input"
                type="date"
                value={dayValue}
                onChange={(e) => setDayValue(e.target.value)}
              />
            </div>
          )}

          {periodType === 'week' && (
            <IsoWeekSelector {...weekDraft} onChange={(year, week) => setWeekDraft({ year, week })} />
          )}

          {periodType === 'month' && (
            <>
              <div className="field">
                <label htmlFor="report-month-select">Mes</label>
                <select
                  id="report-month-select"
                  value={monthValue}
                  onChange={(e) => setMonthValue(Number(e.target.value))}
                >
                  {MONTH_NAMES.map((name, idx) => (
                    <option key={name} value={idx + 1}>
                      {name}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label htmlFor="report-month-year-input">Año</label>
                <NumericInput
                  id="report-month-year-input"
                  kind="uint"
                  value={monthYearInput}
                  onValueChange={setMonthYearInput}
                  style={{ width: '9ch' }}
                />
              </div>
            </>
          )}

          {periodType === 'year' && (
            <div className="field">
              <label htmlFor="report-year-input">Año</label>
              <NumericInput
                id="report-year-input"
                kind="uint"
                value={yearInput}
                onValueChange={setYearInput}
                style={{ width: '9ch' }}
              />
            </div>
          )}

          <div className="field" style={{ minWidth: 220 }}>
            <label htmlFor="report-groupby-select">Agrupar por</label>
            <select
              id="report-groupby-select"
              value={groupBy}
              onChange={(e) => setGroupBy(e.target.value as SalesGroupBy)}
            >
              <option value="by_sale">Por venta</option>
              <option value="category">Por categoría</option>
              <option value="product_color">Por producto y color</option>
              <option value="product_color_size">
                Por producto, color y talla
              </option>
              <option value="sku_detail">Por código / SKU</option>
            </select>
          </div>
        </div>

        {yearInputError && (
          <div className="notice-error" role="alert" style={{ marginBottom: 10 }}>
            {yearInputError}
          </div>
        )}

        {error && <div className="notice-error" role="alert">{error}
          {!includeApprox && <button type="button" className="btn" onClick={() => setIncludeApprox(true)}>
            Volver a incluir horas aproximadas
          </button>}
        </div>}
        {report && <>
        <div className="kpi-strip" style={{ marginBottom: 10 }}>
          <div className="kpi-card">
            <div className="kpi-label">Piezas netas vendidas</div>
            <div className="kpi-value" data-testid="report-total-qty">
              {report?.totalNetQty ?? 0}
            </div>
          </div>
          <div className="kpi-card">
            <div className="kpi-label">Venta neta</div>
            <div
              className="kpi-value"
              data-testid="report-total-revenue"
              style={{ color: 'var(--accent-green)' }}
            >
              {formatCents(report?.totalNetRevenueCents ?? 0)}
            </div>
          </div>
          <div className="kpi-card">
            <div className="kpi-label">Periodo y sucursal</div>
            <div style={{ fontSize: 'calc(13px * var(--pos-text-scale, 1))', fontWeight: 700, marginTop: 4 }}>
              {periodRange?.label ?? '--'} ·{' '}
              {report?.storeName || selectedStoreLabel}
            </div>
          </div>
        </div>

        <div className="row report-preview-header">
          <h3>Vista previa para Excel (CSV)</h3>
          <button
            type="button"
            className="btn"
            aria-expanded={showHeatmap}
            aria-controls="sales-heatmap"
            onClick={() => setShowHeatmap(open => !open)}
          >
            {showHeatmap ? 'Ocultar mapa de calor' : 'Mostrar mapa de calor'}
          </button>
        </div>
        <div id="sales-heatmap" hidden={!showHeatmap}>
          {showHeatmap && <SalesHeatmap
            report={report}
            includeApprox={includeApprox}
            onIncludeApproxChange={setIncludeApprox}
            metric={metric}
            onMetricChange={setMetric}
            compactMode={compactView}
          />}
        </div>
        {!showHeatmap && !includeApprox && (
          <p>Se excluyen los registros históricos con hora aproximada.{' '}
            <button type="button" className="btn" onClick={() => setIncludeApprox(true)}>Incluir históricos</button>
          </p>
        )}
        <div className={compactView ? 'report-breakdown is-compact' : 'report-breakdown'}>
        {activeGroupBy === 'by_sale' ? <IndividualSales report={report} /> :
        <>
        <div className="pos-table-wrap">
          <table className="pos-table">
            <thead>
              <tr>
                {activeGroupBy === 'category' && <th>Categoría</th>}
                {activeGroupBy === 'product_color' && (
                  <>
                    <th>Producto</th>
                    <th>Color</th>
                    <th>Categoría</th>
                  </>
                )}
                {activeGroupBy === 'product_color_size' && (
                  <>
                    <th>Producto</th>
                    <th>Color</th>
                    <th>Talla</th>
                    <th>Categoría</th>
                  </>
                )}
                {activeGroupBy === 'sku_detail' && (
                  <>
                    <th>Código</th>
                    <th>SKU</th>
                    <th>Producto</th>
                    <th>Color</th>
                    <th>Talla</th>
                    <th>Categoría</th>
                  </>
                )}
                <th className="num">Piezas netas</th>
                <th className="num">Venta neta</th>
              </tr>
            </thead>
            <tbody>
              {!report || report.rows.length === 0 ? (
                <tr>
                  <td
                    colSpan={
                      activeGroupBy === 'category'
                        ? 3
                        : activeGroupBy === 'product_color'
                          ? 5
                          : activeGroupBy === 'product_color_size'
                            ? 6
                            : 8
                    }
                    style={{
                      textAlign: 'center',
                      color: 'var(--text-muted)',
                      padding: 18,
                    }}
                  >
                    Sin ventas netas registradas en el periodo seleccionado.
                  </td>
                </tr>
              ) : (
                report.rows.map((row) => (
                  <tr key={row.groupKey}>
                    {activeGroupBy === 'category' && (
                      <td style={{ fontWeight: 600 }}>
                        {row.category || row.label}
                      </td>
                    )}
                    {activeGroupBy === 'product_color' && (
                      <>
                        <td style={{ fontWeight: 600 }}>
                          {row.productName || row.label}
                        </td>
                        <td>{row.color || '-'}</td>
                        <td>{row.category || '-'}</td>
                      </>
                    )}
                    {activeGroupBy === 'product_color_size' && (
                      <>
                        <td style={{ fontWeight: 600 }}>
                          {row.productName || row.label}
                        </td>
                        <td>{row.color || '-'}</td>
                        <td>{row.size || '-'}</td>
                        <td>{row.category || '-'}</td>
                      </>
                    )}
                    {activeGroupBy === 'sku_detail' && (
                      <>
                        <td>{row.barcode || '-'}</td>
                        <td>{row.sku || '-'}</td>
                        <td style={{ fontWeight: 600 }}>
                          {row.productName || row.label}
                        </td>
                        <td>{row.color || '-'}</td>
                        <td>{row.size || '-'}</td>
                        <td>{row.category || '-'}</td>
                      </>
                    )}
                    <td className="num">{row.netQty}</td>
                    <td className="num" style={{ fontWeight: 700 }}>
                      {formatCents(row.netRevenueCents)}
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
        <div className="report-compact-cards" data-testid="report-compact-cards">
          {!report || report.rows.length === 0 ? (
            <div className="report-compact-empty">
              Sin ventas netas registradas en el periodo seleccionado.
            </div>
          ) : (
            report.rows.map((row) => (
              <article key={row.groupKey} className="report-compact-card">
                <div className="report-compact-card-head">
                  <strong className="report-compact-card-title">
                    {`${activeGroupBy === 'category' ? 'Categoría' : 'Producto'}: ${
                      activeGroupBy === 'category'
                        ? row.category || row.label
                        : row.productName || row.label
                    }`}
                  </strong>
                  <span className="report-compact-card-revenue">
                    {formatCents(row.netRevenueCents)}
                  </span>
                </div>
                <div className="report-compact-card-meta">
                  {activeGroupBy !== 'category' && (
                    <span>Categoría: {row.category || '-'}</span>
                  )}
                  {(activeGroupBy === 'product_color' ||
                    activeGroupBy === 'product_color_size' ||
                    activeGroupBy === 'sku_detail') && (
                    <span>Color: {row.color || '-'}</span>
                  )}
                  {(activeGroupBy === 'product_color_size' ||
                    activeGroupBy === 'sku_detail') && (
                    <span>Talla: {row.size || '-'}</span>
                  )}
                  {activeGroupBy === 'sku_detail' && (
                    <>
                      <span>Código: {row.barcode || '-'}</span>
                      <span>SKU: {row.sku || '-'}</span>
                    </>
                  )}
                  <span>Piezas netas: {row.netQty}</span>
                </div>
              </article>
            ))
          )}
        </div>
        </>}
        </div>
        </>}
      </div>
    </div>
  );
};

const sources = {
  sale: 'Venta',
  archive_sale: 'Venta histórica',
  layaway_payoff: 'Liquidación de apartado',
  exchange_adjustment: 'Ajuste por cambio',
};
const PAGE_SIZE = 100;

function IndividualSales({ report }: { report: SalesReportResponseDto }) {
  const [page, setPage] = useState(0);
  const rows = report.individualSales;
  const pages = Math.ceil(rows.length / PAGE_SIZE);
  const start = page * PAGE_SIZE;
  return <section aria-label="Transacciones individuales" className="individual-sales">
    <div className="row">
      <strong>{report.totalSaleTransactions} ventas · {rows.length} movimientos</strong>
      <span>Hora local de esta caja ({report.resolvedTimezone})</span>
      {pages > 1 && <nav aria-label="Páginas de ventas" className="row">
        <button className="btn" disabled={!page} onClick={() => setPage(page - 1)}>Anterior</button>
        <span aria-live="polite">Página {page + 1} de {pages}</span>
        <button className="btn" disabled={page >= pages - 1} onClick={() => setPage(page + 1)}>Siguiente</button>
        <span>El CSV incluye todas las páginas.</span>
      </nav>}
    </div>
    <p>Los cambios ajustan las piezas y el importe netos sin sumar ventas.
      Los apartados se cuentan al liquidarse.</p>
    {report.approxTimestampCount > 0 && <p className="notice-warning">
      {report.approxTimestampCount} movimientos con fecha u hora aproximada. En apartados históricos
      la fecha puede corresponder a la migración.
    </p>}
    {report.missingTimestampCount > 0 && <p>Sin hora registrada ({report.missingTimestampCount})</p>}
    {!rows.length ? <p role="status">Sin ventas ni ajustes en el periodo seleccionado.</p> :
      <>
      <div className="pos-table-wrap" tabIndex={0} role="region" aria-label="Ventas y ajustes">
        <table className="pos-table">
          <thead><tr>
            <th>Fecha y hora local</th><th>Sucursal</th><th>Tipo</th><th>Folio e ID</th>
            <th className="num">Piezas netas</th><th className="num">Venta neta</th>
          </tr></thead>
          <tbody>{rows.slice(start, start + PAGE_SIZE).map(row =>
            <tr key={row.txId}>
              <td>
                {row.occurredAtLocal ? <time dateTime={row.occurredAtLocal}>
                  {row.occurredAtLocal.replace('T', ' ')}
                </time> : 'Sin hora registrada'}
                {row.timestampPrecision === 'archive_approx' && <strong> · Aprox.</strong>}
              </td>
              <td>{row.storeName}</td>
              <td><span className="report-source">{sources[row.sourceType]}</span></td>
              <td>{row.folio || 'Sin folio'}<span className="report-tx">{row.txId}</span></td>
              <td className="num">{row.netQty}</td>
              <td className="num">{formatCents(row.netRevenueCents)}</td>
            </tr>
          )}</tbody>
        </table>
      </div>
      <div className="report-compact-cards" data-testid="report-compact-cards">
        {rows.slice(start, start + PAGE_SIZE).map(row => (
          <article key={row.txId} className="report-compact-card">
            <div className="report-compact-card-head">
              <strong className="report-compact-card-title">
                Folio: {row.folio || 'Sin folio'} · {row.storeName}
              </strong>
              <span className="report-compact-card-revenue">
                {formatCents(row.netRevenueCents)}
              </span>
            </div>
            <div className="report-compact-card-meta">
              <span>Tipo: {sources[row.sourceType]}</span>
              <span>ID: {row.txId}</span>
              <span>
                Hora local: {row.occurredAtLocal ? row.occurredAtLocal.replace('T', ' ') : 'Sin hora registrada'}
                {row.timestampPrecision === 'archive_approx' ? ' · Aprox.' : ''}
              </span>
              <span>Piezas netas: {row.netQty}</span>
            </div>
          </article>
        ))}
      </div>
      </>}
  </section>;
}
