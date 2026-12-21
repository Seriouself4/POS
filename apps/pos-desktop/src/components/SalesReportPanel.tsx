import { useCan } from '../lib/session';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { exportSalesReportCsv, getSalesReport } from '../lib/ipc';
import { formatCents, todayLocalIso } from '../lib/format';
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

function toIsoWeekString(date: Date): string {
  const utc = new Date(
    Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()),
  );
  const dayNum = utc.getUTCDay() || 7;
  utc.setUTCDate(utc.getUTCDate() + 4 - dayNum);
  const yearStart = new Date(Date.UTC(utc.getUTCFullYear(), 0, 1));
  const weekNo = Math.ceil(
    ((utc.getTime() - yearStart.getTime()) / 86_400_000 + 1) / 7,
  );
  return `${utc.getUTCFullYear()}-W${String(weekNo).padStart(2, '0')}`;
}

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
    const m = /^(\d{4})-W(\d{2})$/.exec(weekValue.trim());
    if (!m) return null;
    const y = Number(m[1]);
    const w = Number(m[2]);
    if (w < 1 || w > 53) return null;
    const jan4 = new Date(y, 0, 4, 0, 0, 0, 0);
    const jan4IsoDay = jan4.getDay() === 0 ? 7 : jan4.getDay();
    const week1Monday = new Date(y, 0, 4 - (jan4IsoDay - 1), 0, 0, 0, 0);
    const start = new Date(
      week1Monday.getFullYear(),
      week1Monday.getMonth(),
      week1Monday.getDate() + (w - 1) * 7,
      0,
      0,
      0,
      0,
    );
    const end = new Date(
      start.getFullYear(),
      start.getMonth(),
      start.getDate() + 7,
      0,
      0,
      0,
      0,
    );
    return {
      startUtc: start.toISOString(),
      endUtc: end.toISOString(),
      label: `Semana ${weekValue}`,
      slug: weekValue,
    };
  }

  if (periodType === 'month') {
    if (
      !Number.isInteger(monthValue) ||
      monthValue < 1 ||
      monthValue > 12 ||
      !Number.isInteger(monthYearValue) ||
      monthYearValue < 2000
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

  if (!Number.isInteger(yearValue) || yearValue < 2000) {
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
}) => {
  const can = useCan();
  const multiStore = can('reports');
  const now = useMemo(() => new Date(), []);
  const [storeId, setStoreId] = useState<string>('');
  const [periodType, setPeriodType] = useState<SalesPeriodType>('day');
  const [dayValue, setDayValue] = useState<string>(() => todayLocalIso());
  const [weekValue, setWeekValue] = useState<string>(() => toIsoWeekString(now));
  const [monthValue, setMonthValue] = useState<number>(() => now.getMonth() + 1);
  const [monthYearValue, setMonthYearValue] = useState<number>(() =>
    now.getFullYear(),
  );
  const [yearValue, setYearValue] = useState<number>(() => now.getFullYear());
  const [groupBy, setGroupBy] = useState<SalesGroupBy>('category');

  const [report, setReport] = useState<SalesReportResponseDto | null>(null);
  const [loading, setLoading] = useState(false);
  const [exporting, setExporting] = useState(false);

  const periodRange = useMemo(
    () =>
      computeLocalPeriodRange({
        periodType,
        dayValue,
        weekValue,
        monthValue,
        monthYearValue,
        yearValue,
      }),
    [periodType, dayValue, weekValue, monthValue, monthYearValue, yearValue],
  );

  const reportRequest = useRef(0);
  const loadReport = useCallback(async () => {
    if (!periodRange) return;
    const request = ++reportRequest.current;
    setReport(null);
    setLoading(true);
    try {
      const res = await getSalesReport({
        startUtc: periodRange.startUtc,
        endUtc: periodRange.endUtc,
        storeId: multiStore ? storeId || undefined : storeStatus.storeId,
        groupBy,
      });
      if (request === reportRequest.current) setReport(res);
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'Error al consultar reporte de ventas',
        true,
      );
    } finally {
      if (request === reportRequest.current) setLoading(false);
    }
  }, [periodRange, storeId, groupBy, onNotify, multiStore, storeStatus.storeId]);

  useEffect(() => {
    void loadReport();
  }, [loadReport]);

  async function handleExportCsv() {
    if (!report || !periodRange) return;
    setExporting(true);
    try {
      const slug = periodRange?.slug ?? todayLocalIso();
      const filenameHint = `ventas-${slug}-${groupBy}`;
      const result = await exportSalesReportCsv({
        query: { startUtc: periodRange.startUtc, endUtc: periodRange.endUtc, storeId: multiStore ? storeId || undefined : storeStatus.storeId, groupBy },
        filenameHint,
      });
      if (!result.savedPath && typeof URL.createObjectURL === 'function') {
        const blob = new Blob([result.csvContent], {
          type: 'text/csv;charset=utf-8;',
        });
        const url = URL.createObjectURL(blob);
        const link = document.createElement('a');
        link.href = url;
        link.download = result.filename;
        document.body.appendChild(link);
        link.click();
        link.remove();
        URL.revokeObjectURL(url);
      }
      onNotify(
        result.savedPath
          ? `CSV exportado en ${result.savedPath}`
          : `CSV generado: ${result.filename}`,
      );
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al exportar CSV',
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

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      {report?.offlineFallback && (
        <div className="notice-warning" role="status">
          {report.offlineNotice ||
            'Mostrando datos locales (sin conexión al servidor Master).'}
        </div>
      )}

      <div className="panel">
        <div className="panel-header">
          <h2>Ventas / Reportes</h2>
          <div className="row">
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
              disabled={!report || exporting}
            >
              {exporting ? 'Exportando...' : 'Exportar CSV'}
            </button>
          </div>
        </div>

        <div className="row" style={{ alignItems: 'flex-end', marginBottom: 10 }}>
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
            <div className="field">
              <label htmlFor="report-week-input">Semana</label>
              <input
                id="report-week-input"
                type="week"
                value={weekValue}
                onChange={(e) => setWeekValue(e.target.value)}
              />
            </div>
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
                <input
                  id="report-month-year-input"
                  type="number"
                  min={2000}
                  max={2100}
                  value={monthYearValue}
                  onChange={(e) =>
                    setMonthYearValue(
                      Number.parseInt(e.target.value, 10) || now.getFullYear(),
                    )
                  }
                  style={{ width: 90 }}
                />
              </div>
            </>
          )}

          {periodType === 'year' && (
            <div className="field">
              <label htmlFor="report-year-input">Año</label>
              <input
                id="report-year-input"
                type="number"
                min={2000}
                max={2100}
                value={yearValue}
                onChange={(e) =>
                  setYearValue(
                    Number.parseInt(e.target.value, 10) || now.getFullYear(),
                  )
                }
                style={{ width: 90 }}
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
              <option value="category">Por categoría</option>
              <option value="product_color">Por producto y color</option>
              <option value="product_color_size">
                Por producto, color y talla
              </option>
              <option value="sku_detail">Por código / SKU</option>
            </select>
          </div>
        </div>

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

        <div className="pos-table-wrap">
          <table className="pos-table">
            <thead>
              <tr>
                {activeGroupBy === 'category' && <th>Categoría</th>}
                {activeGroupBy === 'product_color' && (
                  <>
                    <th>Producto</th>
                    <th>Categoría</th>
                    <th>Color</th>
                  </>
                )}
                {activeGroupBy === 'product_color_size' && (
                  <>
                    <th>Producto</th>
                    <th>Categoría</th>
                    <th>Color</th>
                    <th>Talla</th>
                  </>
                )}
                {activeGroupBy === 'sku_detail' && (
                  <>
                    <th>Código</th>
                    <th>SKU</th>
                    <th>Producto</th>
                    <th>Categoría</th>
                    <th>Color</th>
                    <th>Talla</th>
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
                        <td>{row.category || '-'}</td>
                        <td>{row.color || '-'}</td>
                      </>
                    )}
                    {activeGroupBy === 'product_color_size' && (
                      <>
                        <td style={{ fontWeight: 600 }}>
                          {row.productName || row.label}
                        </td>
                        <td>{row.category || '-'}</td>
                        <td>{row.color || '-'}</td>
                        <td>{row.size || '-'}</td>
                      </>
                    )}
                    {activeGroupBy === 'sku_detail' && (
                      <>
                        <td>{row.barcode || '-'}</td>
                        <td>{row.sku || '-'}</td>
                        <td style={{ fontWeight: 600 }}>
                          {row.productName || row.label}
                        </td>
                        <td>{row.category || '-'}</td>
                        <td>{row.color || '-'}</td>
                        <td>{row.size || '-'}</td>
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
      </div>
    </div>
  );
};
