import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { InventorySummaryPanel } from '../components/InventorySummaryPanel';
import { SalesReportPanel } from '../components/SalesReportPanel';
import { CATEGORY_PATHS, defaultOriginForCategory } from '../lib/categories';
import * as ipc from '../lib/ipc';
import { Grants } from '../lib/session';
import type {
  InventorySummaryDto,
  InventorySummaryItem,
  SalesReportResponseDto,
  StoreDto,
  StoreStatusDto,
} from '../types/pos';

vi.mock('../lib/ipc', () => ({
  getInventoryFilterOptions: vi.fn(),
  getInventorySummary: vi.fn(),
  exportInventorySummaryCsv: vi.fn(),
  getSalesReport: vi.fn(),
  exportSalesReportCsv: vi.fn(),
  downloadCsv: vi.fn(),
}));

const mocked = vi.mocked(ipc);

const storeStatus: StoreStatusDto = {
  storeId: 'carranza',
  storeName: 'Carranza',
  role: 'master',
  serverUrl: '',
  syncPendingCount: 0,
  lastSyncAt: null,
  lastSyncError: null,
  printerName: '',
  cashDrawerEnabled: false,
  hasSyncToken: true,
  labelPrinter: {
    labelPrinterName: '',
    widthDots: 400,
    heightDots: 200,
    gapDots: 24,
    xOffsetDots: 0,
    yOffsetDots: 0,
    rotation: 0,
    darkness: 8,
  },
};

const stores: StoreDto[] = [
  { id: 'carranza', code: 'C', name: 'Carranza', role: 'master', isActive: true },
  { id: 'blanco', code: 'B', name: 'Blanco', role: 'satellite', isActive: true },
  { id: 'gomez', code: 'G', name: 'Gómez', role: 'satellite', isActive: true },
];

const notify = vi.fn();

const baseItem: InventorySummaryItem = {
  productId: 'p1',
  sku: 'VAQ-32',
  barcode: '75001',
  name: 'Stone Vaquero 32',
  estilo: 'Vaquero',
  category: 'Caballero > Vaquero',
  originType: 'manufactured',
  color: 'Stone',
  colorTela: 'Stone',
  size: '32',
  stockQty: 8,
  apartadosQty: 2,
  reservedUnDeductedQty: 0,
  availableQty: 6,
  minStock: 2,
  storeId: '__all__',
  storeName: 'Todas (C / B / G)',
  hasTransferGap: true,
  branchStocks: [
    { storeId: 'carranza', storeCode: 'C', storeName: 'Carranza', stockQty: 6, apartadosQty: 1, availableQty: 5 },
    { storeId: 'blanco', storeCode: 'B', storeName: 'Blanco', stockQty: 2, apartadosQty: 1, availableQty: 1 },
    { storeId: 'gomez', storeCode: 'G', storeName: 'Gómez', stockQty: 0, apartadosQty: 0, availableQty: 0 },
  ],
};

const allStoresInventory: InventorySummaryDto = {
  storeId: '__all__',
  storeName: 'Todas (C / B / G)',
  offlineFallback: false,
  groupBy: 'color_tela',
  totals: { skuCount: 1, stockQty: 8, apartadosQty: 2, reservedUnDeductedQty: 0, availableQty: 6 },
  rows: [
    {
      label: 'Stone',
      totals: { skuCount: 1, stockQty: 8, apartadosQty: 2, reservedUnDeductedQty: 0, availableQty: 6 },
      items: [baseItem],
      branchStocks: baseItem.branchStocks,
      hasTransferGap: true,
      originType: 'manufactured',
    },
  ],
};

const paceBaselineLabel = 'Faltan $42,500 para igualar Dic 2025 · $6,071/día en 7 días restantes';
const whatsappText = 'Resumen FerSal: Venta neta $120,000 (+10.0% vs año anterior)';

const salesReportFixture: SalesReportResponseDto = {
  startUtc: '2026-12-01T06:00:00.000Z',
  endUtc: '2027-01-01T06:00:00.000Z',
  storeId: null,
  storeName: 'Todas las sucursales',
  groupBy: 'category',
  totalNetQty: 120,
  totalNetRevenueCents: 12000000,
  offlineFallback: false,
  offlineNotice: null,
  rows: [
    {
      groupKey: 'Caballero > Vaquero',
      label: 'Caballero > Vaquero',
      category: 'Caballero > Vaquero',
      originType: 'manufactured',
      productName: null,
      color: null,
      size: null,
      barcode: null,
      sku: null,
      netQty: 120,
      netRevenueCents: 12000000,
    },
  ],
  individualSales: [],
  totalSaleTransactions: 60,
  approxTimestampCount: 0,
  missingTimestampCount: 0,
  resolvedTimezone: 'America/Mexico_City',
  heatmap: { cells: [] },
  storeFreshness: [
    { storeId: 'carranza', storeCode: 'C', storeName: 'Carranza', lastSyncAt: new Date(Date.now() - 2 * 60_000).toISOString(), isStale: false },
    { storeId: 'blanco', storeCode: 'B', storeName: 'Blanco', lastSyncAt: new Date(Date.now() - 5 * 60_000).toISOString(), isStale: false },
    { storeId: 'gomez', storeCode: 'G', storeName: 'Gómez', lastSyncAt: new Date(Date.now() - 4 * 3_600_000).toISOString(), isStale: true },
  ],
  whatsappSummaryText: whatsappText,
  executiveSummary: {
    priorYearPeriodRevenueCents: 10909000,
    priorYearPeriodQty: 110,
    yoyRevenueDeltaCents: 1091000,
    yoyRevenuePct: 10.0,
    yoyQtyDelta: 10,
    yoyQtyPct: 9.1,
    ytdRevenueCents: 98000000,
    ytdQty: 980,
    priorYearFullRevenueCents: 102250000,
    ytdAnnualProgressPct: 95.8,
    remainingToMatchPriorCents: 4250000,
    remainingDaysInPeriod: 7,
    dailyPaceNeededCents: 607100,
    paceBaselineLabel,
    avgTicketCents: 200000,
    piecesPerTicket: 2.0,
    openLayawaysTotalCents: 1500000,
    branches: [
      {
        storeId: 'carranza',
        storeCode: 'C',
        storeName: 'Carranza',
        ytdRevenueCents: 49000000,
        ytdQty: 490,
        priorYearFullRevenueCents: 50000000,
        priorYearYtdRevenueCents: 48000000,
        annualProgressPct: 98.0,
        branchSharePct: 50.0,
        openLayawaysCents: 800000,
      },
    ],
    originBreakdown: {
      propioTallerRevenueCents: 10500000,
      manufacturedRevenueCents: 10000000,
      manufacturedQty: 100,
      serviceBastillasRevenueCents: 500000,
      serviceBastillasQty: 20,
      resaleRevenueCents: 1500000,
      resaleQty: 10,
    },
    weeklyBuckets: [
      {
        bucketIndex: 1, label: '1–7', startDay: 1, endDay: 7,
        currentRevenueCents: 2500000, currentQty: 25,
        priorYearRevenueCents: 2000000, priorYearQty: 20,
        yoyDeltaCents: 500000, yoyPct: 25.0, byBranch: [],
      },
      {
        bucketIndex: 2, label: '8–14', startDay: 8, endDay: 14,
        currentRevenueCents: 1800000, currentQty: 18,
        priorYearRevenueCents: 2000000, priorYearQty: 20,
        yoyDeltaCents: -200000, yoyPct: -10.0, byBranch: [],
      },
      {
        bucketIndex: 3, label: '15–21', startDay: 15, endDay: 21,
        currentRevenueCents: 2600000, currentQty: 26,
        priorYearRevenueCents: 2400000, priorYearQty: 24,
        yoyDeltaCents: 200000, yoyPct: 8.3, byBranch: [],
      },
      {
        bucketIndex: 4, label: '22–28', startDay: 22, endDay: 28,
        currentRevenueCents: 3100000, currentQty: 31,
        priorYearRevenueCents: 2900000, priorYearQty: 29,
        yoyDeltaCents: 200000, yoyPct: 6.9, byBranch: [],
      },
      {
        bucketIndex: 5, label: '29–31', startDay: 29, endDay: 31,
        currentRevenueCents: 2000000, currentQty: 20,
        priorYearRevenueCents: 1609000, priorYearQty: 17,
        yoyDeltaCents: 391000, yoyPct: 24.3, byBranch: [],
      },
    ],
  },
  programacionRows: [
    {
      groupKey: 'vaquero|stone',
      lineLabel: 'Caballero > Vaquero',
      washLabel: 'Stone',
      soldQty: 40,
      soldRevenueCents: 4000000,
      branchShares: [
        { storeId: 'carranza', storeCode: 'C', storeName: 'Carranza', qty: 24, revenueCents: 2400000, sharePct: 60 },
      ],
      availableStock3Stores: 18,
      byBranchStock: [
        { storeId: 'carranza', storeCode: 'C', storeName: 'Carranza', availableQty: 10 },
        { storeId: 'blanco', storeCode: 'B', storeName: 'Blanco', availableQty: 5 },
        { storeId: 'gomez', storeCode: 'G', storeName: 'Gómez', availableQty: 3 },
      ],
      weeklyRunRate: 10,
      weeksOfCover: 1.8,
      sizeCurve: [
        { size: '30', soldQty: 15, availableStockTotal: 6, byBranchStock: [] },
        { size: '32', soldQty: 25, availableStockTotal: 12, byBranchStock: [] },
      ],
    },
  ],
};

beforeEach(() => {
  vi.resetAllMocks();
  mocked.getInventoryFilterOptions.mockResolvedValue({
    estilos: ['Vaquero'],
    sizes: ['30', '32'],
    categories: ['Caballero > Vaquero'],
  });
  mocked.getInventorySummary.mockImplementation(async (query) => ({
    ...allStoresInventory,
    groupBy: query.groupBy,
    storeId: query.allStores ? '__all__' : query.storeId ?? 'carranza',
  }));
  mocked.getSalesReport.mockImplementation(async (args) => ({
    ...salesReportFixture,
    groupBy: args.groupBy,
  }));
});

describe('categories canonical taxonomy and origin defaults', () => {
  it('includes Bombacho, omits Bombero, and classifies origin types accurately', () => {
    expect(CATEGORY_PATHS).toContain('Caballero > Bombacho');
    expect(CATEGORY_PATHS.some((path) => path.includes('Bombero'))).toBe(false);
    expect(defaultOriginForCategory('Servicios > Bastillas')).toBe('service');
    expect(defaultOriginForCategory('Reventa > Cintos')).toBe('resale');
    expect(defaultOriginForCategory('Caballero > Vaquero')).toBe('manufactured');
  });
});

describe('SalesReportPanel executive & programacion upgrades', () => {
  it('renders freshness header, fixed weekly buckets, YoY badges, YTD/pace banner, WhatsApp copy, and Programación drill-down', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });

    render(
      <Grants.Provider value={['reports']}>
        <SalesReportPanel storeStatus={storeStatus} stores={stores} onNotify={notify} />
      </Grants.Provider>,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Mes' }));

    expect(await screen.findByText(paceBaselineLabel)).toBeInTheDocument();
    const freshnessBar = screen.getByTestId('report-freshness-bar');
    expect(within(freshnessBar).getByText(/Carranza/i)).toBeInTheDocument();
    expect(within(freshnessBar).getByText(/Gómez/i)).toBeInTheDocument();
    expect(within(freshnessBar).getByText(/⚠️|desactualiz|hace \d+\s*h/i)).toBeInTheDocument();

    for (const label of ['1–7', '8–14', '15–21', '22–28', '29–31']) {
      expect(screen.getByText(label)).toBeInTheDocument();
    }
    expect(screen.getByText(/\+25\.0%/)).toBeInTheDocument();
    expect(screen.getByText(/-10\.0%/)).toBeInTheDocument();

    const copyBtn = screen.getByRole('button', { name: /Copiar resumen para WhatsApp/i });
    fireEvent.click(copyBtn);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(whatsappText));

    fireEvent.change(screen.getByLabelText('Agrupar por'), {
      target: { value: 'programacion' },
    });
    const washBtn = await screen.findByRole('button', { name: /Stone|Caballero > Vaquero/i });
    fireEvent.click(washBtn);
    expect(await screen.findByText(/32/)).toBeInTheDocument();
  });
});

describe('InventorySummaryPanel 3-branch and new filters', () => {
  it('supports Todas (C / B / G), transfer gap badge, Con apartados, Sin venta 60+ días, and Origen filter', async () => {
    render(
      <Grants.Provider value={['stock_other']}>
        <InventorySummaryPanel storeStatus={storeStatus} stores={stores} onNotify={notify} />
      </Grants.Provider>,
    );

    await screen.findByRole('button', { name: 'Stone' });

    fireEvent.change(screen.getByLabelText('Sucursal'), { target: { value: '__all__' } });
    await waitFor(() =>
      expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
        expect.objectContaining({ storeId: '__all__', allStores: true }),
      ),
    );

    const table = screen.getByRole('table');
    expect(within(table).getByRole('columnheader', { name: 'Carranza' })).toBeInTheDocument();
    expect(within(table).getByRole('columnheader', { name: 'Blanco' })).toBeInTheDocument();
    expect(within(table).getByRole('columnheader', { name: 'Gómez' })).toBeInTheDocument();
    expect(within(table).getByText('Brecha traspaso')).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText('Existencias'), { target: { value: 'with_layaways' } });
    await waitFor(() =>
      expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
        expect.objectContaining({ storeId: '__all__', allStores: true, stockFilter: 'with_layaways' }),
      ),
    );

    fireEvent.change(screen.getByLabelText('Existencias'), { target: { value: 'no_sales_60d' } });
    await waitFor(() =>
      expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
        expect.objectContaining({ storeId: '__all__', allStores: true, stockFilter: 'no_sales_60d' }),
      ),
    );

    fireEvent.change(screen.getByLabelText('Origen'), { target: { value: 'resale' } });
    await waitFor(() =>
      expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
        expect.objectContaining({ storeId: '__all__', allStores: true, originFilter: 'resale' }),
      ),
    );

    expect(screen.getByRole('button', { name: 'Imprimir' })).toBeInTheDocument();
  });
});
