import { Grants, Grant, labels } from '../lib/session';
const admin = Object.keys(labels) as Grant[];
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  act,
  createRef,
  // eslint-disable-next-line @typescript-eslint/no-unused-vars
} from 'react';
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { InventoryView } from '../components/InventoryView';
import { RestockQueuePanel } from '../components/RestockQueuePanel';
import { SalesReportPanel, computeLocalPeriodRange } from '../components/SalesReportPanel';
import { SalesView } from '../components/SalesView';
import * as ipc from '../lib/ipc';
import type {
  CartLine,
  ProductStockDto,
  RestockQueueResponseDto,
  SalesReportResponseDto,
  StoreDto,
  StoreStatusDto,
} from '../types/pos';

vi.mock('../lib/ipc', () => ({
  getStoreStatus: vi.fn(),
  listStores: vi.fn(),
  importStoreProfile: vi.fn(),
  importSeedDatabase: vi.fn(),
  importStoreCredentials: vi.fn(),
  updateSyncConfig: vi.fn(),
  updateSupervisorPin: vi.fn(),
  triggerSync: vi.fn(),
  updatePrinterConfig: vi.fn(),
  generateProductBarcode: vi.fn(),
  printProductLabel: vi.fn(),
  updateLabelPrinterConfig: vi.fn(),
  printLabelCalibrationTest: vi.fn(),
  searchProducts: vi.fn(),
  upsertProduct: vi.fn(),
  listInventory: vi.fn(),
  listProductStoreInventories: vi.fn(),
  adjustInventory: vi.fn(),
  quickAddZeroStock: vi.fn(),
  createSale: vi.fn(),
  listSalesHistory: vi.fn(),
  getSaleDetail: vi.fn(),
  reprintLastReceipt: vi.fn(),
  openCashDrawer: vi.fn(),
  verifyExchangePin: vi.fn(),
  previewExchange: vi.fn(),
  completeExchange: vi.fn(),
  listClients: vi.fn(),
  createClient: vi.fn(),
  listActiveLayaways: vi.fn(),
  listLayaways: vi.fn(),
  getLayawayDetail: vi.fn(),
  getOverdue60dLayaways: vi.fn(),
  openLayaway: vi.fn(),
  recordLayawayPayment: vi.fn(),
  recordLayawayPayments: vi.fn(),
  cancelLayaway: vi.fn(),
  returnExpiredLayaway: vi.fn(),
  getCorteSummary: vi.fn(),
  closeCorte: vi.fn(),
  getSalesReport: vi.fn(),
  downloadCsv: vi.fn(),
  getRestockQueue: vi.fn(),
  resetRestockQueue: vi.fn(),
  getRestockPreferences: vi.fn(),
  setRestockPinnedStore: vi.fn(),
  exportSalesReportCsv: vi.fn(),
  getInventoryFilterOptions: vi.fn(),
  completeProducts: vi.fn(),
  completeCatalogField: vi.fn(),
  getCatalogParseVocab: vi.fn(),
  completeClients: vi.fn(),
  onCatalogUpdated: vi.fn(),
}));

const mockedIpc = vi.mocked(ipc);

const MASTER_STATUS: StoreStatusDto = {
  storeId: 'suc-master',
  storeName: 'Matriz Centro',
  role: 'master',
  serverUrl: 'http://192.168.1.10:8080',
  syncPendingCount: 0,
  lastSyncAt: '2026-12-14T00:00:00Z',
  lastSyncError: null,
  printerName: 'EPSON-TM',
  cashDrawerEnabled: true,
  hasSyncToken: true,
  labelPrinter: {
    labelPrinterName: 'ZEBRA-LP2824',
    widthDots: 400,
    heightDots: 200,
    gapDots: 24,
    xOffsetDots: 0,
    yOffsetDots: 0,
    rotation: 0,
    darkness: 8,
  },
};

const SATELLITE_STATUS: StoreStatusDto = {
  ...MASTER_STATUS,
  storeId: 'suc-sat-1',
  storeName: 'Sucursal Norte',
  role: 'satellite',
};

const STORES: StoreDto[] = [
  {
    id: 'suc-master',
    code: 'MATRIZ',
    name: 'Matriz Centro',
    role: 'master',
    isActive: true,
  },
  {
    id: 'suc-sat-1',
    code: 'NORTE',
    name: 'Sucursal Norte',
    role: 'satellite',
    isActive: true,
  },
];

const PRODUCTS: ProductStockDto[] = [
  {
    id: 'prod-1',
    sku: 'CAM-AZ-M',
    barcode: '7501001',
    name: 'Camisa Oxford Azul',
    category: 'Camisas',
    size: 'M',
    color: 'Azul',
    priceCents: 49900,
    costCents: 25000,
    active: true,
    stockQty: 12,
    apartadosQty: 3,
  },
  {
    id: 'prod-2',
    sku: 'PAN-NG-32',
    barcode: '7501002',
    name: 'Pantalón Chino Negro',
    category: 'Pantalones',
    size: '32',
    color: 'Negro',
    priceCents: 69900,
    costCents: 35000,
    active: true,
    stockQty: 8,
    apartadosQty: 1,
  },
];

const SAMPLE_QUEUE: RestockQueueResponseDto = {
  storeId: 'suc-sat-1',
  storeName: 'Sucursal Norte',
  cutoffUtc: '2026-12-14T06:00:00Z',
  refreshedAtUtc: '2026-12-14T15:30:00Z',
  totalPendingQty: 3,
  offlineFallback: false,
  offlineNotice: null,
  items: [
    {
      productId: 'prod-1',
      barcode: '7501001',
      sku: 'CAM-AZ-M',
      name: 'Camisa Oxford Azul',
      category: 'Camisas',
      color: 'Azul',
      size: 'M',
      netSoldQty: 4,
      masterRestockedQty: 1,
      pendingQty: 3,
      currentStockQty: 5,
    },
  ],
};

const SAMPLE_REPORT: SalesReportResponseDto = {
  resolvedTimezone: 'America/Monterrey',
  heatmap: { cells: [] },
  individualSales: [],
  totalSaleTransactions: 0,
  approxTimestampCount: 0,
  missingTimestampCount: 0,
  startUtc: '2026-12-14T06:00:00Z',
  endUtc: '2026-12-15T06:00:00Z',
  storeId: null,
  storeName: 'Todas las sucursales',
  groupBy: 'category',
  totalNetQty: 5,
  totalNetRevenueCents: 249500,
  offlineFallback: false,
  offlineNotice: null,
  rows: [
    {
      groupKey: 'Camisas',
      label: 'Camisas',
      category: 'Camisas',
      productName: 'Camisa Oxford Azul',
      color: 'Azul',
      size: 'M',
      barcode: '7501001',
      sku: 'CAM-AZ-M',
      netQty: 5,
      netRevenueCents: 249500,
    },
  ],
};

function setupMocks() {
  mockedIpc.listStores.mockResolvedValue(STORES);
  mockedIpc.listInventory.mockResolvedValue(PRODUCTS);
  mockedIpc.searchProducts.mockResolvedValue(PRODUCTS);
  mockedIpc.adjustInventory.mockResolvedValue({
    ...PRODUCTS[0],
    stockQty: 8,
  });
  mockedIpc.triggerSync.mockResolvedValue({
    pushed: 1,
    pulled: 0,
    lastSyncAt: '2026-12-14T15:31:00Z',
    error: null,
  });
  mockedIpc.getRestockPreferences.mockResolvedValue({
    pinnedStoreId: null,
  });
  mockedIpc.setRestockPinnedStore.mockResolvedValue({
    pinnedStoreId: 'suc-sat-1',
  });
  mockedIpc.getRestockQueue.mockResolvedValue(SAMPLE_QUEUE);
  mockedIpc.resetRestockQueue.mockResolvedValue({
    storeId: 'suc-sat-1',
    cutoffUtc: '2026-12-14T16:00:00Z',
    offlineFallback: false,
    offlineNotice: null,
  });
  mockedIpc.getSalesReport.mockResolvedValue(SAMPLE_REPORT);
  mockedIpc.exportSalesReportCsv.mockResolvedValue({
    filename: 'ventas_2026-12-14.csv',
    savedPath: '/tmp/ventas_2026-12-14.csv',
    csvContent: 'Categoria,Piezas\nCamisas,5\n',
  });
  mockedIpc.completeProducts.mockImplementation(async (query) => {
    const exact = PRODUCTS.find((p) => p.barcode === query) ?? null;
    return {
      items: exact ? [exact] : PRODUCTS,
      totalMatches: exact ? 1 : PRODUCTS.length,
      truncated: false,
      exactBarcodeMatch: exact,
      commonPrefix: null,
      uniqueProduct: Boolean(exact),
    };
  });
  mockedIpc.completeCatalogField.mockResolvedValue({
    items: [],
    totalMatches: 0,
    truncated: false,
    commonPrefix: null,
  });
  mockedIpc.getCatalogParseVocab.mockResolvedValue({
    colors: [],
    sizes: [],
    models: [],
  });
  mockedIpc.completeClients.mockResolvedValue({
    items: [],
    totalMatches: 0,
    truncated: false,
    commonPrefix: null,
  });
  mockedIpc.onCatalogUpdated.mockResolvedValue(() => {});
}

describe('Reports, Restock Queue, and Checkout Ergonomics', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    setupMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('shows granted report and restock tabs and hides them after revocation', async () => {
    const onNotify = vi.fn();
    const { rerender } = render(
      <Grants.Provider value={admin}><InventoryView storeStatus={MASTER_STATUS} onNotify={onNotify} /></Grants.Provider>,
    );

    expect(await screen.findByRole('tab', { name: 'Existencias' })).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: /Por surtir/ })).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Ventas / Reportes' })).toBeInTheDocument();
    expect(await screen.findByTestId('restock-pending-badge')).toHaveTextContent('3');

    rerender(
      <InventoryView storeStatus={SATELLITE_STATUS} onNotify={onNotify} />,
    );

    expect(
      await screen.findByText(/Solo lectura. Solicita permiso/i),
    ).toBeInTheDocument();
    expect(screen.queryByRole('tab', { name: 'Existencias' })).not.toBeInTheDocument();
    expect(screen.queryByRole('tab', { name: /Por surtir/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('tab', { name: 'Ventas / Reportes' })).not.toBeInTheDocument();
    await waitFor(() => {
      expect(mockedIpc.listInventory).toHaveBeenCalledTimes(1);
    });
  });

  it('Por surtir loads pinned store preference, polls every 10s, supports Surtir todo, scanner Ingresar, and inline cutoff reset', async () => {
    const onNotify = vi.fn();
    const onInventoryChanged = vi.fn();
    mockedIpc.getRestockPreferences.mockResolvedValue({
      pinnedStoreId: 'suc-sat-1',
    });

    vi.useFakeTimers();

    render(
      <Grants.Provider value={admin}><RestockQueuePanel
        storeStatus={MASTER_STATUS}
        stores={STORES}
        onNotify={onNotify}
        onInventoryChanged={onInventoryChanged}
      /></Grants.Provider>,
    );

    // Flush initial async effects (getRestockPreferences -> getRestockQueue)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(50);
    });

    expect(mockedIpc.getRestockPreferences).toHaveBeenCalledTimes(1);
    expect(
      (screen.getByLabelText('Sucursal a surtir') as HTMLSelectElement).value,
    ).toBe('suc-sat-1');
    expect(mockedIpc.getRestockQueue).toHaveBeenCalledWith(
      expect.objectContaining({ storeId: 'suc-sat-1' }),
    );
    const initialCalls = mockedIpc.getRestockQueue.mock.calls.length;
    mockedIpc.getRestockQueue.mockResolvedValueOnce({
      ...SAMPLE_QUEUE,
      items: SAMPLE_QUEUE.items.map((item) => ({ ...item, currentStockQty: 0, stockKnown: false })),
    });

    // 10s polling tick
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(mockedIpc.getRestockQueue).toHaveBeenCalledTimes(initialCalls + 1);
    expect(screen.getByText('Sin dato')).toBeInTheDocument();

    vi.useRealTimers();

    // Row "Surtir todo" button
    const restockBtn = screen.getByRole('button', { name: 'Surtir todo' });
    fireEvent.click(restockBtn);

    await waitFor(() => {
      expect(mockedIpc.adjustInventory).toHaveBeenCalledWith({
        productId: 'prod-1',
        storeId: 'suc-sat-1',
        deltaQty: 3,
        reason: 'master_adjustment',
      });
    });
    expect(mockedIpc.triggerSync).toHaveBeenCalledTimes(1);
    expect(onInventoryChanged).toHaveBeenCalledTimes(1);

    // Scanner barcode Enter -> qty auto-fill -> click "Ingresar"
    const barcodeInput = screen.getByLabelText(/Escaneo rápido para surtir/i);
    fireEvent.change(barcodeInput, { target: { value: '7501001' } });
    fireEvent.keyDown(barcodeInput, { key: 'Enter' });

    await waitFor(() => {
      expect(
        (screen.getByLabelText('Cantidad') as HTMLInputElement).value,
      ).toBe('3');
    });

    fireEvent.click(screen.getByRole('button', { name: 'Ingresar' }));

    await waitFor(() => {
      expect(mockedIpc.adjustInventory).toHaveBeenCalledTimes(2);
    });
    expect(mockedIpc.triggerSync).toHaveBeenCalledTimes(2);

    // Inline "Marcar todo surtido / Reiniciar corte" -> confirm
    fireEvent.click(
      screen.getByRole('button', {
        name: 'Marcar todo surtido / Reiniciar corte',
      }),
    );
    expect(
      screen.getByText('¿Reiniciar corte de pendientes?'),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Confirmar reinicio' }));

    await waitFor(() => {
      expect(mockedIpc.resetRestockQueue).toHaveBeenCalledWith({
        storeId: 'suc-sat-1',
      });
    });
  });

  it('Ventas / Reportes handles period switches, store filter, all 4 groupings, offline banner, and CSV export', async () => {
    const onNotify = vi.fn();
    mockedIpc.getSalesReport.mockImplementation(async (args) => ({
      ...SAMPLE_REPORT,
      startUtc: args.startUtc,
      endUtc: args.endUtc,
      storeId: args.storeId ?? null,
      storeName:
        args.storeId === 'suc-sat-1'
          ? 'Sucursal Norte'
          : 'Todas las sucursales',
      groupBy: args.groupBy,
      offlineFallback: args.storeId === 'suc-sat-1',
      offlineNotice:
        args.storeId === 'suc-sat-1'
          ? 'Mostrando datos locales (sin conexión al servidor Master).'
          : null,
    }));

    render(
      <Grants.Provider value={admin}><SalesReportPanel
        storeStatus={MASTER_STATUS}
        stores={STORES}
        onNotify={onNotify}
      /></Grants.Provider>,
    );

    await waitFor(() => {
      expect(mockedIpc.getSalesReport).toHaveBeenCalledWith(
        expect.objectContaining({ groupBy: 'category', storeId: undefined }),
      );
    });
    expect(screen.getByTestId('report-total-qty')).toHaveTextContent('5');
    expect(screen.getByTestId('report-total-revenue')).toHaveTextContent(
      '$2,495.00',
    );

    // Period switches: week -> month (April prior year) -> year -> day
    fireEvent.click(screen.getByRole('button', { name: 'Semana' }));
    await waitFor(() => {
      expect(screen.getByLabelText('Semana')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Mes' }));
    fireEvent.change(screen.getByLabelText('Mes'), { target: { value: '4' } });
    fireEvent.change(screen.getByLabelText('Año'), {
      target: { value: '2025' },
    });

    const expectedAprilStart = new Date(2025, 3, 1, 0, 0, 0, 0).toISOString();
    const expectedAprilEnd = new Date(2025, 4, 1, 0, 0, 0, 0).toISOString();
    await waitFor(() => {
      expect(mockedIpc.getSalesReport).toHaveBeenCalledWith(
        expect.objectContaining({
          startUtc: expectedAprilStart,
          endUtc: expectedAprilEnd,
        }),
      );
    });

    fireEvent.click(screen.getByRole('button', { name: 'Año' }));
    await waitFor(() => {
      expect(screen.getByLabelText('Año')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Día' }));
    await waitFor(() => {
      expect(screen.getByLabelText('Fecha')).toBeInTheDocument();
    });

    // Store filter + offline fallback banner
    fireEvent.change(screen.getByLabelText('Sucursal'), {
      target: { value: 'suc-sat-1' },
    });
    await waitFor(() => {
      expect(mockedIpc.getSalesReport).toHaveBeenCalledWith(
        expect.objectContaining({ storeId: 'suc-sat-1' }),
      );
    });
    expect(await screen.findByRole('status')).toHaveTextContent(
      /Mostrando datos locales/i,
    );

    // All 4 grouping toggles
    const groupSelect = screen.getByLabelText('Agrupar por');
    for (const grouping of [
      'product_color',
      'product_color_size',
      'sku_detail',
      'category',
    ] as const) {
      fireEvent.change(groupSelect, { target: { value: grouping } });
      await waitFor(() => {
        expect(mockedIpc.getSalesReport).toHaveBeenCalledWith(
          expect.objectContaining({ groupBy: grouping }),
        );
      });
    }

    // Exportar CSV
    fireEvent.click(screen.getByRole('button', { name: 'Exportar CSV' }));
    await waitFor(() => {
      expect(mockedIpc.exportSalesReportCsv).toHaveBeenCalledWith(
        expect.objectContaining({
          filenameHint: expect.stringContaining('ventas-'),
        }),
      );
    });
  });

  it('accepts direct ISO entry, clears stale rows and ignores late replies on incomplete or invalid weeks', async () => {
    const onNotify = vi.fn();
    render(<Grants.Provider value={admin}><SalesReportPanel
      storeStatus={MASTER_STATUS} stores={STORES} onNotify={onNotify}
    /></Grants.Provider>);
    await screen.findByText('Camisas');
    fireEvent.click(screen.getByRole('button', { name: 'Semana' }));
    const year = screen.getByLabelText('Año ISO');
    const week = screen.getByLabelText('Semana');
    expect(week).toHaveAttribute('type', 'text');
    const change = (field: HTMLElement, value: string) => fireEvent.change(field, { target: { value } });
    change(year, '2020');
    change(week, '53');
    await screen.findByText('Camisas');
    expect(mockedIpc.getSalesReport).toHaveBeenLastCalledWith(expect.objectContaining({
      startUtc: new Date(2020,11,28).toISOString(), endUtc: new Date(2021,0,4).toISOString(),
    }));
    let resolve!: (data: SalesReportResponseDto) => void;
    mockedIpc.getSalesReport.mockImplementationOnce(() => new Promise(r => { resolve = r; }));
    change(screen.getByLabelText('Sucursal'), STORES[1].id);
    const count = mockedIpc.getSalesReport.mock.calls.length;
    change(year, '2021');
    expect(screen.getByRole('alert')).toHaveTextContent('52 semanas');
    expect(screen.getByRole('button', { name: 'Exportar CSV' })).toBeDisabled();
    await act(async () => resolve(SAMPLE_REPORT));
    expect(screen.queryByTestId('report-total-qty')).toBeNull();
    change(year, '202');
    change(week, '');
    expect(mockedIpc.getSalesReport).toHaveBeenCalledTimes(count);
    change(screen.getByLabelText('Elegir fecha en calendario'), '2024-12-31');
    expect(year).toHaveValue('2025');
    expect(week).toHaveValue('01');
    await screen.findByText('Camisas');
    expect(mockedIpc.getSalesReport).toHaveBeenLastCalledWith(expect.objectContaining({
      startUtc: new Date(2024,11,30).toISOString(), endUtc: new Date(2025,0,6).toISOString(),
      storeId: STORES[1].id, tzName: expect.any(String), tzOffsetMinutes: expect.any(Number),
    }));
    fireEvent.click(screen.getByRole('button', { name: 'Semana anterior' }));
    expect(year).toHaveValue('2024');
    expect(week).toHaveValue('52');
    await screen.findByText('Camisas');
  });

  it('paginates by transaction ID and exports the entire scoped period including adjustments', async () => {
    const rows: SalesReportResponseDto['individualSales'] = Array.from({length: 101}, (_, i) => ({
      txId: 'tx-' + i, folio: 'A01', storeName: 'Sucursal Norte', storeId: SATELLITE_STATUS.storeId,
      sourceType: i === 100 ? 'exchange_adjustment' : 'sale', lineCount: 2,
      occurredAtUtc: '2025-01-06T04:00:00Z', occurredAtLocal: '2025-01-05T22:00:00-06:00',
      localDate: '2025-01-05', localTime: '22:00:00', localWeekday: 7, localHour: 22,
      timestampPrecision: 'exact', netQty: i === 100 ? -1 : 2, netRevenueCents: i === 100 ? -500 : 1000,
    }));
    mockedIpc.getSalesReport.mockImplementation(async args => ({
      ...SAMPLE_REPORT, storeId: SATELLITE_STATUS.storeId, groupBy: args.groupBy, rows: [], individualSales: rows,
      totalNetQty: 199, totalNetRevenueCents: 99500, totalSaleTransactions: 100,
    }));
    render(<Grants.Provider value={['reports_local']}><SalesReportPanel
      storeStatus={SATELLITE_STATUS} stores={STORES} onNotify={vi.fn()}
    /></Grants.Provider>);
    fireEvent.change(screen.getByLabelText('Agrupar por'), {target: {value:'by_sale'}});
    await screen.findByText('tx-0');
    expect(screen.queryByText('tx-100')).toBeNull();
    expect(screen.getByTestId('report-total-qty')).toHaveTextContent('199');
    expect(screen.getByTestId('report-total-revenue')).toHaveTextContent('$995.00');
    fireEvent.click(screen.getByRole('button', {name: 'Siguiente'}));
    expect(screen.getByText('tx-100')).toBeVisible();
    expect(screen.getByText('Ajuste por cambio')).toBeVisible();
    expect(screen.getByText('2025-01-05 22:00:00-06:00')).toBeVisible();
    fireEvent.click(screen.getByRole('button', {name: 'Exportar CSV'}));
    await waitFor(() => expect(mockedIpc.exportSalesReportCsv).toHaveBeenCalledWith({
      expectedScope: { storeId: SATELLITE_STATUS.storeId, offlineFallback: false },
      query: mockedIpc.getSalesReport.mock.calls.at(-1)?.[0], filenameHint: expect.stringContaining('by_sale'),
    }));
  });

  it('uses local calendar months and full years for the selected heatmap metric and export', async () => {
    mockedIpc.getSalesReport.mockImplementation(async query => ({
      ...SAMPLE_REPORT, startUtc: query.startUtc, endUtc: query.endUtc,
      storeId: SATELLITE_STATUS.storeId, storeName: SATELLITE_STATUS.storeName,
      individualSales: [], rows: [], groupBy: query.groupBy,
      totalNetQty: 0, totalNetRevenueCents: 0,
    }));
    render(<Grants.Provider value={['reports_local']}>
      <SalesReportPanel storeStatus={SATELLITE_STATUS} stores={STORES} onNotify={vi.fn()} />
    </Grants.Provider>);
    const toggle = await screen.findByRole('button', { name: 'Mostrar mapa de calor' });
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByRole('grid')).toBeNull();
    expect(screen.getByRole('heading', { name: /Vista previa para Excel/ })).toBeVisible();
    expect(screen.getByRole('columnheader', { name: 'Categoría' })).toBeVisible();
    fireEvent.click(toggle);
    fireEvent.click(await screen.findByRole('button', { name: /^Ingresos/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Mes' }));
    fireEvent.change(screen.getByLabelText('Mes'), { target: { value: '2' } });
    fireEvent.change(screen.getByLabelText('Año'), { target: { value: '2024' } });
    expect(await screen.findByRole('button', { name: /^Ingresos/ })).toHaveAttribute('aria-pressed', 'true');
    expect(mockedIpc.getSalesReport).toHaveBeenLastCalledWith(expect.objectContaining({
      startUtc: new Date(2024, 1, 1).toISOString(), endUtc: new Date(2024, 2, 1).toISOString(),
      storeId: SATELLITE_STATUS.storeId, includeApprox: true,
    }));
    fireEvent.click(screen.getByRole('button', { name: 'Año' }));
    fireEvent.change(screen.getByLabelText('Año'), { target: { value: '2025' } });
    fireEvent.click(await screen.findByRole('checkbox', { name: /hora aproximada/ }));
    expect(await screen.findByRole('button', { name: /^Ingresos/ })).toHaveAttribute('aria-pressed', 'true');
    fireEvent.click(screen.getByRole('button', { name: 'Ocultar mapa de calor' }));
    expect(screen.queryByRole('grid')).toBeNull();
    expect(screen.getByRole('button', { name: 'Incluir históricos' })).toBeVisible();
    const year = expect.objectContaining({
      startUtc: new Date(2025, 0, 1).toISOString(), endUtc: new Date(2026, 0, 1).toISOString(),
      storeId: SATELLITE_STATUS.storeId, includeApprox: false,
    });
    expect(mockedIpc.getSalesReport).toHaveBeenLastCalledWith(year);
    fireEvent.click(screen.getByRole('button', { name: 'Exportar CSV' }));
    await waitFor(() => expect(mockedIpc.exportSalesReportCsv).toHaveBeenCalledWith(
      expect.objectContaining({query: year, filenameHint: 'ventas-2025-category'}),
    ));
  });

  it('queries and exports only the local store for a local report grant', async () => {
    const onNotify = vi.fn();
    render(<Grants.Provider value={['reports_local']}>
      <SalesReportPanel storeStatus={SATELLITE_STATUS} stores={STORES} onNotify={onNotify} />
    </Grants.Provider>);
    await waitFor(() => expect(mockedIpc.getSalesReport).toHaveBeenCalledWith(
      expect.objectContaining({ storeId: SATELLITE_STATUS.storeId }),
    ));
    expect(screen.queryByLabelText('Sucursal')).toBeNull();
    const exportButton = screen.getByRole('button', {name: 'Exportar CSV'});
    await waitFor(() => expect(exportButton).toBeEnabled());
    fireEvent.click(exportButton);
    await waitFor(() => expect(mockedIpc.exportSalesReportCsv).toHaveBeenCalledWith(
      expect.objectContaining({ query: expect.objectContaining({storeId: SATELLITE_STATUS.storeId}) }),
    ));
  });

  it('SalesView renders piece counts and supports checkout arrow cycling, auto-focus, and numeric auto-routing without breaking caret editing', async () => {
    const cart: CartLine[] = [
      { product: PRODUCTS[0], qty: 2, unitPriceCents: 49900, discountCents: 0 },
      { product: PRODUCTS[1], qty: 1, unitPriceCents: 69900, discountCents: 0 },
    ];
    const searchRef = createRef<HTMLInputElement | null>();
    const noop = vi.fn();

    render(
      <Grants.Provider value={admin}><SalesView
        searchInputRef={searchRef}
        cart={cart}
        selectedCartIdx={0}
        onSelectCartIdx={noop}
        onAddProduct={noop}
        onIncrementSelected={noop}
        onRemoveSelected={noop}
        onClearCart={noop}
        checkoutOpen={true}
        onOpenCheckout={noop}
        onCloseCheckout={noop}
        onOpenExchange={noop}
        onReprintLast={noop}
        historyOpen={false}
        onSetHistoryOpen={noop}
        cashierName="Cajero"
        onNotify={noop}
        onSaleCompleted={noop}
      /></Grants.Provider>,
    );

    // SalesView does not preload products on mount
    expect(mockedIpc.searchProducts).not.toHaveBeenCalled();
    expect(mockedIpc.completeProducts).not.toHaveBeenCalled();

    // sales-total-qty inside .sales-footer-qty and checkout-total-qty inside modal
    const footerQty = document.querySelector('.sales-footer-qty') as HTMLElement;
    expect(
      within(footerQty).getByTestId('sales-total-qty'),
    ).toHaveTextContent('3');
    expect(footerQty).toHaveTextContent('Artículos en la venta');

    const dialog = screen.getByRole('dialog', { name: 'Cobrar Venta' });
    expect(
      within(dialog).getByTestId('checkout-total-qty'),
    ).toHaveTextContent('3 artículos');

    const methodGroup = screen.getByRole('radiogroup', { name: 'Método de pago' });
    const cashRadio = within(methodGroup).getByRole('radio', { name: 'Efectivo' });
    const cardRadio = within(methodGroup).getByRole('radio', { name: 'Tarjeta' });
    const transferRadio = within(methodGroup).getByRole('radio', { name: 'Transferencia' });
    const voucherRadio = within(methodGroup).getByRole('radio', { name: 'VALETODO' });
    const amountInput = screen.getByLabelText(
      'Monto recibido ($)',
    ) as HTMLInputElement;

    // Initial method is cash, #checkout-amount is auto-focused
    expect(cashRadio).toHaveAttribute('aria-checked', 'true');
    expect(document.activeElement).toBe(amountInput);

    // Mid-string caret inside #checkout-amount must NOT cycle payment method
    amountInput.setSelectionRange(2, 2);
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(cashRadio).toHaveAttribute('aria-checked', 'true');

    // Select all (simulating auto-selected) -> ArrowRight cycles cash -> card
    amountInput.setSelectionRange(0, amountInput.value.length);
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(cardRadio).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByLabelText(/Referencia \/ Confirmación/)).toBeInTheDocument();

    // ArrowRight: card -> transfer
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(transferRadio).toHaveAttribute('aria-checked', 'true');

    // ArrowRight: transfer -> voucher
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(voucherRadio).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByLabelText(/Referencia \/ Confirmación/)).toBeInTheDocument();

    // ArrowRight wraps voucher -> cash
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(cashRadio).toHaveAttribute('aria-checked', 'true');

    // ArrowLeft wraps backward cash -> voucher
    fireEvent.keyDown(window, { key: 'ArrowLeft' });
    expect(voucherRadio).toHaveAttribute('aria-checked', 'true');

    // ArrowLeft back to cash via transfer -> card -> cash
    fireEvent.keyDown(window, { key: 'ArrowLeft' });
    expect(transferRadio).toHaveAttribute('aria-checked', 'true');
    fireEvent.keyDown(window, { key: 'ArrowLeft' });
    expect(cardRadio).toHaveAttribute('aria-checked', 'true');
    fireEvent.keyDown(window, { key: 'ArrowLeft' });
    expect(cashRadio).toHaveAttribute('aria-checked', 'true');

    // Numeric auto-routing on cash when focus is on radio (non-input)
    cashRadio.focus();
    fireEvent.keyDown(window, { key: '5' });
    expect(document.activeElement).toBe(amountInput);
    expect(amountInput.value).toBe('5');

    cashRadio.focus();
    fireEvent.keyDown(window, { key: '.' });
    expect(document.activeElement).toBe(amountInput);
    expect(amountInput.value).toBe('5.');
    fireEvent.change(amountInput, { target: { value: '5.5' } });
    expect(amountInput.value).toBe('5.5');

    // Switch to card and test numeric auto-routing -> #checkout-reference
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(cardRadio).toHaveAttribute('aria-checked', 'true');
    cardRadio.focus();
    fireEvent.keyDown(window, { key: '7' });
    const refInput = screen.getByLabelText(
      /Referencia \/ Confirmación/,
    ) as HTMLInputElement;
    expect(document.activeElement).toBe(refInput);
    expect(refInput.value).toBe('7');

    // Mid-string caret inside #checkout-reference must NOT trigger arrow cycling
    fireEvent.change(refInput, { target: { value: '1234' } });
    refInput.setSelectionRange(2, 2);
    fireEvent.keyDown(window, { key: 'ArrowLeft' });
    expect(cardRadio).toHaveAttribute('aria-checked', 'true');
  });

  it('D4-B: shows offline capabilities panel and toggles compact cards in SalesReportPanel', async () => {
    mockedIpc.getSalesReport.mockResolvedValue({
      ...SAMPLE_REPORT,
      offlineFallback: true,
      offlineNotice: 'Sin conexión al Master.',
    });

    render(
      <Grants.Provider value={admin}>
        <SalesReportPanel
          storeStatus={MASTER_STATUS}
          stores={STORES}
          onNotify={vi.fn()}
          isOffline={true}
          onOpenInventorySummary={vi.fn()}
        />
      </Grants.Provider>,
    );

    const caps = await screen.findByTestId('report-offline-capabilities');
    expect(caps).not.toHaveTextContent('Inventario CSV');
    expect(caps).not.toHaveTextContent('Ir a Conteo / Resumen');
    expect(caps).toHaveTextContent('Reportes consolidados / Ventas CSV');

    await screen.findByTestId('report-total-qty');
    const toggle = screen.getByTestId('report-compact-toggle');
    expect(toggle).toHaveAttribute('aria-pressed', 'false');
    expect(document.querySelector('.report-breakdown.is-compact')).toBeNull();

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute('aria-pressed', 'true');
    expect(document.querySelector('.report-breakdown.is-compact')).not.toBeNull();
    expect(screen.getByTestId('report-compact-cards')).toBeInTheDocument();
  });
});

it('rejects ISO week 53 in a 52-week year instead of returning the next year', () => {
  expect(computeLocalPeriodRange({
    periodType: 'week', weekValue: '2021-W53', dayValue: '',
    monthValue: 1, monthYearValue: 2021, yearValue: 2021,
  })).toBeNull();
});
