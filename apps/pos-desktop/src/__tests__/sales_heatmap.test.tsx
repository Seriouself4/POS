import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { SalesHeatmap } from '../components/SalesHeatmap';
import { formatCents } from '../lib/format';
import { downloadCsv } from '../lib/ipc';
import type { IndividualSaleRowDto, SalesReportResponseDto } from '../types/pos';

vi.mock('../lib/ipc', () => ({ downloadCsv: vi.fn() }));

function sale(txId: string, overrides: Partial<IndividualSaleRowDto> = {}): IndividualSaleRowDto {
  return {
    txId, folio: txId, sourceType: 'sale', storeId: 'centro', storeName: 'Centro',
    occurredAtUtc: '2026-12-07T16:00:00Z', occurredAtLocal: '2026-12-07T10:00:00',
    localDate: '2026-12-07', localTime: '10:00:00', localWeekday: 1, localHour: 10,
    timestampPrecision: 'exact', lineCount: 2, netQty: 3, netRevenueCents: 7500,
    ...overrides,
  };
}

const sales = [
  sale('CENTRO-1', { folio: 'F-1' }),
  sale('NORTE-1', { folio: 'F-1', storeId: 'norte', storeName: 'Norte', netQty: 1, netRevenueCents: 2500 }),
  sale('AP-1', {
    sourceType: 'layaway_payoff', localDate: '2026-12-14',
    occurredAtUtc: '2026-12-14T16:00:00Z', occurredAtLocal: '2026-12-14T10:00:00',
    netQty: 2, netRevenueCents: 4000,
  }),
  sale('CAMBIO-1', { sourceType: 'exchange_adjustment', netQty: -1, netRevenueCents: -1000 }),
  sale('CAMBIO-2', {
    sourceType: 'exchange_adjustment', localHour: 12,
    occurredAtUtc: '2026-12-07T18:00:00Z', occurredAtLocal: '2026-12-07T12:00:00', localTime: '12:00:00',
    netQty: -2, netRevenueCents: -500,
  }),
  sale('ARCHIVO-1', {
    sourceType: 'archive_sale', timestampPrecision: 'archive_approx',
    netQty: 4, netRevenueCents: 8000,
  }),
  sale('SIN-HORA-1', {
    sourceType: 'archive_sale', timestampPrecision: 'missing', localDate: null, localTime: null,
    localHour: null, localWeekday: null, occurredAtUtc: null, occurredAtLocal: null,
    netQty: 1, netRevenueCents: 3000,
  }),
];

function makeReport(
  rows: IndividualSaleRowDto[] = sales,
  overrides: Partial<SalesReportResponseDto> = {},
  coveredDays: number[] = [1, 2, 3, 4, 5, 6, 7],
): SalesReportResponseDto {
  return {
    startUtc: '2026-12-01T06:00:00Z', endUtc: '2027-01-01T06:00:00Z',
    storeId: null, storeName: 'Todas las sucursales', groupBy: 'by_sale',
    totalNetQty: rows.reduce((sum, row) => sum + row.netQty, 0),
    totalNetRevenueCents: rows.reduce((sum, row) => sum + row.netRevenueCents, 0),
    offlineFallback: false, offlineNotice: null, rows: [],
    individualSales: rows,
    totalSaleTransactions: rows.filter(row => row.sourceType !== 'exchange_adjustment').length,
    approxTimestampCount: rows.filter(row => row.timestampPrecision === 'archive_approx').length,
    missingTimestampCount: rows.filter(row => row.timestampPrecision === 'missing').length,
    resolvedTimezone: 'America/Monterrey',
    heatmap: {
      cells: Array.from({ length: 168 }, (_, index) => {
        const weekday = Math.floor(index / 24) + 1;
        const hour = index % 24;
        const cellRows = rows.filter(row => row.localWeekday === weekday && row.localHour === hour);
        return {
          weekday, hour,
          state: cellRows.length ? 'active' : coveredDays.includes(weekday) ? 'zero' : 'out_of_range',
          salesCount: cellRows.filter(row => row.sourceType !== 'exchange_adjustment').length,
          revenueCents: cellRows.reduce((sum, row) => sum + row.netRevenueCents, 0),
          unitsSold: cellRows.reduce((sum, row) => sum + row.netQty, 0),
          approxCount: cellRows.filter(row => row.timestampPrecision === 'archive_approx').length,
        };
      }),
    },
    ...overrides,
  };
}

function Heatmap({ report, compactMode }: { report: SalesReportResponseDto; compactMode?: boolean }) {
  const [includeApprox, setIncludeApprox] = useState(true);
  return <SalesHeatmap report={report} includeApprox={includeApprox} onIncludeApproxChange={setIncludeApprox} compactMode={compactMode} />;
}

function cell(weekday: number, hour: number, grid = screen.getByRole('grid', { name: 'Ventas por día y hora' })): HTMLElement {
  const match = grid.querySelector<HTMLElement>(`[data-weekday="${weekday}"][data-hour="${hour}"]`);
  if (!match) throw new Error(`Missing weekday ${weekday}, hour ${hour}`);
  return match;
}

function allHours() {
  fireEvent.change(screen.getByLabelText('Horas'), { target: { value: 'all' } });
}

function metric(name: string) {
  const button = screen.getByRole('button', { name: new RegExp('^' + name) });
  fireEvent.click(button);
  expect(button).toHaveAttribute('aria-pressed', 'true');
  return button;
}

describe('Sales heatmap HM-B', () => {
  it('reconciles all 168 cells and margins for each metric with and without approximate sales', () => {
    render(<Heatmap report={makeReport()} />);
    allHours();
    for (const [includeApprox, expected] of [
      [true, [[4, 0], [21000, -500], [9, -2]]],
      [false, [[3, 0], [13000, -500], [5, -2]]],
    ] as const) {
      if (!includeApprox) fireEvent.click(screen.getByRole('checkbox', { name: 'Incluir registros históricos con hora aproximada' }));
      ['Número de ventas', 'Ingresos', 'Prendas vendidas'].forEach((name, index) => {
        const button = metric(name);
        const grid = screen.getByRole('grid', { name: 'Ventas por día y hora' });
        const format = index === 1 ? (value: number) => value === 0 ? '$0' : formatCents(value) : String;
        const cells = Array.from(grid.querySelectorAll<HTMLElement>('[role="gridcell"]'));
        expect(cells).toHaveLength(168);
        const total = (includeApprox ? [5, 23500, 8] : [4, 15500, 4])[index];
        expect(button).toHaveTextContent(format(total));
        for (let day = 1; day <= 7; day++) {
          for (let hour = 0; hour < 24; hour++) {
            const value = day === 1 && hour === 10 ? expected[index][0]
              : day === 1 && hour === 12 ? expected[index][1] : 0;
            const item = cells[(day - 1) * 24 + hour];
            expect(item.dataset.weekday).toBe(String(day));
            expect(item.dataset.hour).toBe(String(hour));
            expect(item.textContent?.replace('*', '')).toBe(format(value));
          }
        }
        const mondayTotal = expected[index][0] + expected[index][1];
        const marginalFormat = index === 1 ? formatCents : String;
        const rows = Array.from(grid.querySelectorAll<HTMLElement>('tr'));
        expect(rows[1].lastElementChild).toHaveTextContent(marginalFormat(mondayTotal));
        expect(rows.at(-1)?.children[11]).toHaveTextContent(marginalFormat(expected[index][0]));
        expect(rows.at(-1)?.children[13]).toHaveTextContent(marginalFormat(expected[index][1]));
        expect(rows.at(-1)?.lastElementChild).toHaveTextContent(marginalFormat(mondayTotal));
        expect(cell(1, 10, grid).textContent?.includes('*')).toBe(includeApprox);
      });
    }
  });

  it('distinguishes covered zero hours, exchange-only activity, out-of-range weekdays and missing timestamps', () => {
    const rows = sales.filter(row => row.localDate !== '2026-12-14');
    render(<Heatmap report={makeReport(rows, {
      startUtc: '2026-12-07T06:00:00Z', endUtc: '2026-12-08T06:00:00Z',
    }, [1])} />);
    allHours();
    expect(cell(1, 9)).toHaveTextContent('0');
    expect(cell(1, 9)).toHaveAttribute('data-state', 'zero');
    expect(cell(1, 12)).toHaveTextContent('0');
    expect(cell(1, 12)).toHaveAttribute('data-state', 'active');
    expect(cell(2, 9)).toHaveTextContent('—');
    expect(cell(2, 9)).toHaveAttribute('data-state', 'out_of_range');
    fireEvent.click(screen.getByRole('button', { name: 'Sin hora registrada (1)' }));
    const detail = screen.getByRole('complementary', { name: 'Detalle de transacciones' });
    expect(within(detail).getByText('SIN-HORA-1')).toBeInTheDocument();
    expect(within(detail).queryByText('CAMBIO-1')).not.toBeInTheDocument();
  });

  it('filters drill-down, supports arrow navigation, and exposes active/all hours', () => {
    render(<Heatmap report={makeReport()} />);
    expect(screen.getAllByRole('gridcell').length).toBeLessThan(168);
    allHours();
    const monday = cell(1, 10);
    act(() => monday.focus());
    fireEvent.keyDown(monday, { key: 'ArrowRight' });
    expect(cell(1, 11)).toHaveFocus();
    fireEvent.keyDown(cell(1, 11), { key: 'ArrowLeft' });
    expect(monday).toHaveFocus();
    fireEvent.click(monday);
    const detail = screen.getByRole('complementary', { name: 'Detalle de transacciones' });
    expect(within(detail).getAllByText(/^F-1 · /)).toHaveLength(2);
    expect(within(detail).getByText('AP-1')).toBeInTheDocument();
    expect(within(detail).getByText('CAMBIO-1')).toBeInTheDocument();
    expect(within(detail).getByText('ARCHIVO-1')).toBeInTheDocument();
    expect(within(detail).queryByText('SIN-HORA-1')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('checkbox', { name: 'Incluir registros históricos con hora aproximada' }));
    fireEvent.click(cell(1, 10));
    expect(within(detail).queryByText('ARCHIVO-1')).not.toBeInTheDocument();
  });

  it('replaces previous transactions when the report changes period or store and handles an empty store', () => {
    const { rerender } = render(<Heatmap report={makeReport()} />);
    fireEvent.click(cell(1, 10));
    expect(screen.getByText('AP-1')).toBeInTheDocument();
    const localRows = sales.filter(row => row.storeId === 'norte');
    rerender(<Heatmap report={makeReport(localRows, { storeId: 'norte', storeName: 'Norte' })} />);
    allHours();
    fireEvent.click(cell(1, 10));
    const detail = screen.getByRole('complementary', { name: 'Detalle de transacciones' });
    expect(within(detail).getAllByText(/^F-1 · /)).toHaveLength(1);
    expect(within(detail).queryByText('AP-1')).not.toBeInTheDocument();
    expect(within(detail).queryByText(/· Centro$/)).not.toBeInTheDocument();
    rerender(<Heatmap report={makeReport([], {
      storeId: 'vacia', storeName: 'Vacía', startUtc: '2026-12-07T06:00:00Z', endUtc: '2026-12-08T06:00:00Z',
    }, [1])} />);
    allHours();
    expect(cell(1, 10)).toHaveTextContent('0');
    expect(cell(2, 10)).toHaveTextContent('—');
    expect(screen.queryByText(/^F-1 · /)).not.toBeInTheDocument();
  });

  it('exports only the drill-down rows after filtering approximate records', () => {
    render(<Heatmap report={makeReport()} />);
    fireEvent.click(cell(1, 10));
    fireEvent.click(screen.getByRole('checkbox', { name: 'Incluir registros históricos con hora aproximada' }));
    fireEvent.click(cell(1, 10));
    fireEvent.click(screen.getByRole('button', { name: 'CSV de selección' }));
    expect(downloadCsv).toHaveBeenCalledTimes(1);
    const csv = vi.mocked(downloadCsv).mock.calls[0][0].csvContent;
    expect(csv).toContain('AP-1');
    expect(csv).toContain('CAMBIO-1');
    expect(csv).not.toContain('ARCHIVO-1');
    expect(csv).not.toContain('CAMBIO-2');
    expect(csv).not.toContain('SIN-HORA-1');
  });

  it('D4-B: renders 7 Lun-Dom compact day summary cards and selects peak active cell on click', () => {
    render(<Heatmap report={makeReport()} compactMode={true} />);
    expect(document.querySelector('.heatmap-container.is-compact')).not.toBeNull();
    const compactDays = screen.getByTestId('heatmap-compact-days');
    const cards = within(compactDays).getAllByRole('button');
    expect(cards).toHaveLength(7);
    expect(cards.every(btn => btn.classList.contains('day-summary-card'))).toBe(true);
    expect(cards.map(btn => btn.querySelector('.day-summary-name')?.textContent)).toEqual([
      'Lun', 'Mar', 'Mié', 'Jue', 'Vie', 'Sáb', 'Dom',
    ]);

    fireEvent.click(cards[0]);
    expect(cards[0]).toHaveAttribute('aria-pressed', 'true');
    const detail = screen.getByRole('complementary', { name: 'Detalle de transacciones' });
    expect(within(detail).getByText('Lun · 10:00–10:59')).toBeInTheDocument();
    expect(within(detail).getByText('AP-1')).toBeInTheDocument();
  });
});
