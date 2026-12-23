import { useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { formatCents } from '../lib/format';
import { downloadCsv } from '../lib/ipc';
import type { IndividualSaleRowDto, SalesReportResponseDto } from '../types/pos';

const days = ['Lun', 'Mar', 'Mié', 'Jue', 'Vie', 'Sáb', 'Dom'];
const metrics = [
  ['salesCount', 'Número de ventas'],
  ['revenueCents', 'Ingresos'],
  ['unitsSold', 'Prendas vendidas'],
] as const;
type Metric = typeof metrics[number][0];
type Totals = Record<Metric, number>;
type Cell = SalesReportResponseDto['heatmap']['cells'][number] & { rows: IndividualSaleRowDto[] };
const emptyTotals = (): Totals => ({ salesCount: 0, revenueCents: 0, unitsSold: 0 });
const sources = { sale: 'Venta', archive_sale: 'Venta histórica', layaway_payoff: 'Liquidación de apartado', exchange_adjustment: 'Ajuste por cambio' };
const precision = { exact: 'Exacta', archive_approx: 'Aproximada', missing: 'Sin hora registrada' };
const hourLabel = (hour: number) => String(hour).padStart(2, '0');
const keyOf = (day: number, hour: number) => (day - 1) * 24 + hour;
const format = (value: number, metric: Metric) => metric === 'revenueCents' ? formatCents(value) : value.toLocaleString('es-MX');
function addRow(total: Totals, row: IndividualSaleRowDto) {
  total.salesCount += Number(row.sourceType !== 'exchange_adjustment');
  total.revenueCents += row.netRevenueCents;
  total.unitsSold += row.netQty;
}
function totals(rows: IndividualSaleRowDto[]) {
  const result = emptyTotals();
  rows.forEach(row => addRow(result, row));
  return result;
}
function describe(value: Totals) {
  return metrics.map(([metric, label]) => `${label}: ${format(value[metric], metric)}`).join(' · ');
}
function csvField(value: string | number | null) {
  const content = typeof value === 'string' && /^[\s]*[=+\-@]/.test(value) ? `'${value}` : String(value ?? '');
  return `"${content.replaceAll('"', '""')}"`;
}
function exportSelection(rows: IndividualSaleRowDto[]) {
  const header = ['ID transacción', 'Folio', 'Tipo', 'Sucursal', 'Fecha local', 'Hora local', 'Marca temporal local', 'Marca temporal UTC', 'Precisión hora', 'Líneas', 'Unidades netas', 'Importe neto (MXN)'];
  const data = rows.map(row => [row.txId, row.folio, row.sourceType, row.storeName, row.localDate, row.localTime, row.occurredAtLocal, row.occurredAtUtc, row.timestampPrecision, row.lineCount, row.netQty, row.netRevenueCents / 100]);
  downloadCsv({ filename: 'seleccion-ventas.csv', savedPath: '', csvContent: '\ufeff' + [header, ...data].map(row => row.map(csvField).join(',')).join('\r\n') });
}

export function SalesHeatmap({ report, includeApprox, onIncludeApproxChange, metric: externalMetric, onMetricChange, compactMode }: {
  report: SalesReportResponseDto;
  includeApprox: boolean;
  onIncludeApproxChange: (value: boolean) => void;
  metric?: Metric;
  onMetricChange?: (metric: Metric) => void;
  compactMode?: boolean;
}) {
  const [localMetric, setMetric] = useState<Metric>('salesCount');
  const metric = externalMetric ?? localMetric;
  const [range, setRange] = useState('active');
  const [selected, setSelected] = useState<number | 'missing' | null>(null);
  const [preview, setPreview] = useState<number | null>(null);
  const [focused, setFocused] = useState<number | null>(null);
  const [page, setPage] = useState(0);
  const [copyStatus, setCopyStatus] = useState('');
  const buttons = useRef(new Map<number, HTMLButtonElement>());
  useEffect(() => {
    setSelected(null); setPreview(null); setFocused(null); setPage(0); setCopyStatus('');
  }, [report, includeApprox, range]);

  const { cells, missing, total, bucketed, approxCount, previews, hourly, activeHours } = useMemo(() => {
    const cells: Cell[] = Array.from({ length: 168 }, (_, idx) => ({
      weekday: Math.floor(idx / 24) + 1, hour: idx % 24,
      state: 'out_of_range', ...emptyTotals(), approxCount: 0, rows: [],
    }));
    for (const cell of report.heatmap.cells) {
      cells[keyOf(cell.weekday, cell.hour)] = { ...cell, rows: [] };
    }
    const missing: IndividualSaleRowDto[] = [];
    const total = emptyTotals();
    const bucketed = emptyTotals();
    let approxCount = 0;
    for (const row of report.individualSales) {
      const approx = row.timestampPrecision === 'archive_approx';
      if (approx) approxCount++;
      const cell = row.localWeekday !== null && row.localHour !== null && row.timestampPrecision !== 'missing'
        ? cells[keyOf(row.localWeekday, row.localHour)] : undefined;
      if (approx && !includeApprox) {
        if (cell) {
          cell.salesCount -= Number(row.sourceType !== 'exchange_adjustment');
          cell.revenueCents -= row.netRevenueCents;
          cell.unitsSold -= row.netQty;
          cell.approxCount -= 1;
        }
        continue;
      }
      addRow(total, row);
      if (cell) { cell.rows.push(row); addRow(bucketed, row); }
      else missing.push(row);
    }
    const hourly = Array.from({ length: 24 }, () => ({ ...emptyTotals(), covered: false }));
    const activeHours: number[] = [];
    const previews = cells.map(cell => {
      if (cell.rows.length) activeHours.push(cell.hour);
      if (cell.state === 'active' && !cell.rows.length) cell.state = 'zero';
      const hour = hourly[cell.hour];
      hour.covered ||= cell.state !== 'out_of_range';
      for (const [key] of metrics) hour[key] += cell[key];
      return cell.state === 'out_of_range' ? 'Fuera del periodo seleccionado' : `${describe(cell)} · ${cell.approxCount} aproximadas`;
    });
    return { cells, missing, total, bucketed, approxCount, previews, hourly, activeHours };
  }, [report, includeApprox]);
  const start = range === 'all' ? 0 : activeHours.length ? Math.min(...activeHours) : 8;
  const end = range === 'all' ? 23 : activeHours.length ? Math.max(...activeHours) : 20;
  const hours = Array.from({ length: end - start + 1 }, (_, i) => i + start);
  const max = Math.max(0, ...cells.map(cell => Math.abs(cell[metric])));
  const selectedCell = typeof selected === 'number' ? cells[selected] : null;
  const selectedRows = selected === 'missing' ? missing : selectedCell?.rows ?? [];
  const selectedHeading = selected === 'missing' ? 'Sin hora registrada' : selectedCell ? `${days[selectedCell.weekday - 1]} · ${hourLabel(selectedCell.hour)}:00–${hourLabel(selectedCell.hour)}:59` : 'Seleccione una celda';
  const selectionSummary = selectedCell?.state === 'out_of_range' ? 'Fuera del periodo seleccionado' : describe(totals(selectedRows));
  const previewCell = preview === null ? null : cells[preview];
  const choose = (value: number | 'missing' | null) => { setSelected(value); setPage(0); setCopyStatus(''); };
  function move(event: KeyboardEvent, day: number, hour: number) {
    const directions: Record<string, [number, number]> = { ArrowLeft: [0, -1], ArrowRight: [0, 1], ArrowUp: [-1, 0], ArrowDown: [1, 0] };
    const direction = directions[event.key];
    if (!direction) return;
    event.preventDefault();
    const [dy, dx] = direction;
    if (day + dy >= 1 && day + dy <= 7 && hour + dx >= start && hour + dx <= end) {
      buttons.current.get(keyOf(day + dy, hour + dx))?.focus();
    }
  }
  async function copySummary() {
    try {
      await navigator.clipboard.writeText(`${selectedHeading} · ${selectionSummary}`);
      setCopyStatus('Resumen copiado.');
    } catch { setCopyStatus('No se pudo copiar el resumen.'); }
  }
  return <section className="sales-heatmap" aria-label="Mapa de calor por día y hora">
    <h3>Mapa de calor por día y hora</h3>
    <div className="heatmap-metrics" aria-label="Métrica">
      {metrics.map(([key, label]) => <button key={key} type="button" aria-pressed={key === metric} onClick={() => { setMetric(key); onMetricChange?.(key); }}><span>{label}</span><strong>{format(total[key], key)}</strong></button>)}
    </div>
    <div className="heatmap-controls">
      <label><input type="checkbox" checked={includeApprox} onChange={event => onIncludeApproxChange(event.target.checked)} /> Incluir registros históricos con hora aproximada</label>
      <label>Horas <select value={range} onChange={event => setRange(event.target.value)}><option value="active">Horas activas</option><option value="all">24 horas</option></select></label>
    </div>
    <div className={compactMode ? 'heatmap-container is-compact' : 'heatmap-container'}>
    <div className="heatmap-workspace">
      <div className="heatmap-main">
        <div className="heatmap-scroll" tabIndex={0} role="region" aria-label="Matriz desplazable">
          <table className="heatmap-grid" role="grid" aria-label="Ventas por día y hora">
            <thead><tr><th>Día / h</th>{hours.map(hour => <th key={hour}>{hourLabel(hour)}</th>)}<th>Total</th></tr></thead>
            <tbody>{days.map((day, idx) => {
              const row = cells.slice(idx * 24, (idx + 1) * 24);
              return <tr key={day}><th scope="row">{day}</th>{hours.map(hour => {
                const cell = row[hour]; const key = keyOf(idx + 1, hour); const value = cell[metric];
                const shade = cell.state === 'out_of_range' ? 'outside' : value < 0 ? 'negative' : value === 0 ? 'zero' : value / max > .66 ? 'high' : value / max > .33 ? 'medium' : 'low';
                return <td key={hour} role="presentation"><button type="button" role="gridcell" data-weekday={idx + 1} data-hour={hour} data-state={cell.state} className={`heatmap-cell ${shade}`} aria-selected={selected === key} aria-label={`${day} ${hour} horas: ${previews[key]}`} tabIndex={key === (focused ?? start) ? 0 : -1} title={`${day} ${hourLabel(hour)}:00 · ${previews[key]}`} ref={node => { if (node) buttons.current.set(key, node); else buttons.current.delete(key); }} onMouseEnter={() => setPreview(key)} onFocus={() => { setFocused(key); setPreview(key); }} onKeyDown={event => move(event, idx + 1, hour)} onClick={() => choose(key)}>{cell.state === 'out_of_range' ? '—' : value === 0 && metric === 'revenueCents' ? '$0' : format(value, metric)}{cell.approxCount > 0 && <sup>*</sup>}</button></td>;
              })}<td className="heatmap-total">{row.every(cell => cell.state === 'out_of_range') ? '—' : format(row.reduce((sum, cell) => sum + cell[metric], 0), metric)}</td></tr>;
            })}</tbody>
            <tfoot><tr><th>Total</th>{hours.map(hour => <td key={hour} className="heatmap-total">{hourly[hour].covered ? format(hourly[hour][metric], metric) : '—'}</td>)}<td className="heatmap-total">{format(bucketed[metric], metric)}</td></tr></tfoot>
          </table>
        </div>
        <div className="heatmap-compact-days" data-testid="heatmap-compact-days">
          {days.map((day, idx) => {
            const weekday = idx + 1;
            const row = cells.slice(idx * 24, (idx + 1) * 24);
            const allOutOfRange = row.every(cell => cell.state === 'out_of_range');
            const dayTotal = row.reduce((sum, cell) => sum + cell[metric], 0);
            let peakCell: Cell | null = null;
            for (const candidate of row) {
              if (candidate.rows.length === 0) continue;
              if (!peakCell || candidate[metric] > peakCell[metric]) {
                peakCell = candidate;
              }
            }
            const targetKey = keyOf(weekday, peakCell ? peakCell.hour : 0);
            return <button key={day} type="button" className="day-summary-card" data-weekday={weekday} aria-pressed={selectedCell?.weekday === weekday} onClick={() => choose(targetKey)}>
              <span className="day-summary-name">{day}</span>
              <strong className="day-summary-total">{allOutOfRange ? '—' : format(dayTotal, metric)}</strong>
              <span className="day-summary-peak">{peakCell ? `Franja pico: ${hourLabel(peakCell.hour)}:00` : 'Sin actividad'}</span>
            </button>;
          })}
        </div>
        <div className="heatmap-readout" aria-live="polite">{previewCell ? <><strong>{days[previewCell.weekday - 1]} · {hourLabel(previewCell.hour)}:00–{hourLabel(previewCell.hour)}:59</strong><span>{previews[keyOf(previewCell.weekday, previewCell.hour)]}</span></> : <span>Mapa · {describe(bucketed)}</span>}</div>
        <div className="heatmap-legend">{[['zero', 'Cero'], ['low', 'Bajo'], ['medium', 'Medio'], ['high', `Alto (${format(max, metric)})`], ['negative', 'Negativo'], ['outside', '— Fuera del periodo']].map(([css, label]) => <span key={css}><i className={css} /> {label}</span>)}</div>
        {approxCount > 0 && <p className="heatmap-approx">* {approxCount} registros históricos con hora aproximada{!includeApprox && ' (excluidos)'}. En apartados históricos la fecha puede corresponder a la migración.</p>}
        <p>Los ajustes por cambio no suman al conteo de ventas, pero sí se reflejan en ingresos y prendas netas. Zona local de la caja ({report.resolvedTimezone}).</p>
        <button type="button" className="btn" onClick={() => choose('missing')}>Sin hora registrada ({missing.length})</button>
        {missing.length > 0 && <p>{describe(totals(missing))}</p>}
        <p className="heatmap-hint">Flechas para recorrer celdas. Intro o espacio para ver las transacciones.</p>
      </div>
      <aside className="heatmap-detail" aria-label="Detalle de transacciones">
        <div className="heatmap-detail-heading"><h4>{selectedHeading}</h4><button type="button" className="btn" disabled={selected === null} onClick={() => { choose(null); if (typeof selected === 'number') buttons.current.get(selected)?.focus(); }}>Cerrar detalle</button></div>
        {selected !== null && <>
          <p>{selectionSummary} · {selectedRows.length} movimientos</p>
          <div className="heatmap-controls"><button type="button" className="btn" onClick={() => exportSelection(selectedRows)}>CSV de selección</button><button type="button" className="btn" onClick={copySummary}>Copiar resumen</button></div>
          <span role="status">{copyStatus}</span>
          {selectedRows.length === 0 && <p>No hay transacciones en esta selección.</p>}
          {selectedRows.length > 50 && <div className="heatmap-controls"><button type="button" className="btn" disabled={!page} onClick={() => setPage(page - 1)}>Anterior</button><span>Página {page + 1} de {Math.ceil(selectedRows.length / 50)}</span><button type="button" className="btn" disabled={(page + 1) * 50 >= selectedRows.length} onClick={() => setPage(page + 1)}>Siguiente</button></div>}
          <div className="heatmap-transactions">{selectedRows.slice(page * 50, (page + 1) * 50).map(row => <article key={`${row.storeId}:${row.txId}`}><strong>{row.folio || 'Sin folio'} · {row.storeName}</strong><span className="heatmap-tx-id">{row.txId}</span><p>{sources[row.sourceType]} · {formatCents(row.netRevenueCents)} · {row.netQty} prendas netas</p><p>{row.occurredAtLocal?.replace('T', ' ') ?? row.localDate ?? 'Sin fecha'} · {precision[row.timestampPrecision]}</p></article>)}</div>
        </>}
      </aside>
    </div>
    </div>
  </section>;
}
