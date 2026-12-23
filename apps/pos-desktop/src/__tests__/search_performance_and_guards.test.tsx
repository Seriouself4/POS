import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ClientsView } from '../components/ClientsView';
import { ExchangeModal } from '../components/ExchangeModal';
import { InventorySummaryPanel } from '../components/InventorySummaryPanel';
import { InventoryView } from '../components/InventoryView';
import * as ipc from '../lib/ipc';
import { Grants } from '../lib/session';
import type {
  InventorySummaryDto,
  ProductStockDto,
  StoreDto,
  StoreStatusDto,
} from '../types/pos';

vi.mock('../lib/ipc', () => ({
  adjustInventory: vi.fn(),
  cancelLayaway: vi.fn(),
  completeClients: vi.fn(),
  completeExchange: vi.fn(),
  completeProducts: vi.fn(),
  createClient: vi.fn(),
  downloadCsv: vi.fn(),
  exportInventorySummaryCsv: vi.fn(),
  getInventoryFilterOptions: vi.fn(),
  getInventorySummary: vi.fn(),
  getLayawayDetail: vi.fn(),
  getRestockPreferences: vi.fn(),
  getRestockQueue: vi.fn(),
  listClients: vi.fn(),
  listInventory: vi.fn(),
  listLayaways: vi.fn(),
  listStores: vi.fn(),
  openLayaway: vi.fn(),
  previewExchange: vi.fn(),
  recordLayawayPayments: vi.fn(),
  returnExpiredLayaway: vi.fn(),
  searchProducts: vi.fn(),
  triggerSync: vi.fn(),
  verifyExchangePin: vi.fn(),
}));

const mocked = vi.mocked(ipc);

const storeStatus: StoreStatusDto = {
  storeId: 'local',
  storeName: 'Local',
  role: 'satellite',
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
  { id: 'local', code: 'L', name: 'Local', role: 'satellite', isActive: true },
  { id: 'master', code: 'M', name: 'Matriz', role: 'master', isActive: true },
];

function makeProduct(overrides: Partial<ProductStockDto> = {}): ProductStockDto {
  return {
    id: 'p-1',
    sku: 'SKU-1',
    barcode: '7509991040388',
    name: 'Bleach Vaquero 36',
    category: 'Vaquero',
    size: '36',
    color: 'Bleach',
    priceCents: 45_000,
    costCents: 22_000,
    active: true,
    stockQty: 7,
    stockKnown: true,
    apartadosQty: 0,
    reservedUnDeductedQty: 0,
    availableQty: 7,
    ...overrides,
  };
}

function makeSummary(label = 'Bleach'): InventorySummaryDto {
  const totals = {
    skuCount: 1,
    stockQty: 7,
    apartadosQty: 0,
    reservedUnDeductedQty: 0,
    availableQty: 7,
  };
  return {
    storeId: 'local',
    storeName: 'Local',
    offlineFallback: false,
    groupBy: 'color_tela',
    totals,
    rows: [
      {
        label,
        totals,
        items: [
          {
            productId: 'p-1',
            sku: 'SKU-1',
            barcode: '7509991040388',
            name: 'Bleach Vaquero 36',
            estilo: 'Vaquero',
            category: 'Vaquero',
            color: 'Bleach',
            colorTela: label,
            size: '36',
            stockQty: 7,
            apartadosQty: 0,
            reservedUnDeductedQty: 0,
            availableQty: 7,
            minStock: 1,
            storeId: 'local',
            storeName: 'Local',
          },
        ],
      },
    ],
  };
}

async function flushMicrotasks() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.resetAllMocks();
  mocked.listInventory.mockResolvedValue([]);
  mocked.listStores.mockResolvedValue(stores);
  mocked.listClients.mockResolvedValue([]);
  mocked.listLayaways.mockResolvedValue([]);
  mocked.searchProducts.mockResolvedValue([]);
  mocked.completeProducts.mockResolvedValue({
    items: [],
    totalMatches: 0,
    truncated: false,
    exactBarcodeMatch: null,
    commonPrefix: null,
    uniqueProduct: false,
  });
  mocked.completeClients.mockResolvedValue({
    items: [],
    totalMatches: 0,
    truncated: false,
    commonPrefix: null,
  });
  mocked.getRestockPreferences.mockResolvedValue({ pinnedStoreId: null });
  mocked.getInventoryFilterOptions.mockResolvedValue({
    estilos: ['Vaquero'],
    sizes: ['36'],
    categories: ['Vaquero'],
  });
  mocked.getInventorySummary.mockImplementation(async (query) => ({
    ...makeSummary(),
    groupBy: query.groupBy,
  }));
});

afterEach(() => {
  vi.useRealTimers();
});

describe('Search debouncing and stale-request guards', () => {
  it('InventoryView debounces #inv-filter-input, flushes on Enter and Actualizar, and resolves single alias barcode match', async () => {
    const aliasProduct = makeProduct({
      id: 'canon-1',
      barcode: '7509991040388',
      name: 'Pantalon Canonico Alias',
      stockQty: 9,
    });
    const notify = vi.fn();

    render(
      <Grants.Provider value={['stock_local', 'adjustments']}>
        <InventoryView storeStatus={storeStatus} onNotify={notify} />
      </Grants.Provider>,
    );
    await flushMicrotasks();

    // Initial mount load
    expect(mocked.listInventory).toHaveBeenCalledTimes(1);
    mocked.listInventory.mockClear();

    const filterInput = document.getElementById('inv-filter-input') as HTMLInputElement;
    expect(filterInput).toBeTruthy();

    fireEvent.change(filterInput, { target: { value: 'b' } });
    await act(async () => {
      vi.advanceTimersByTime(60);
    });
    fireEvent.change(filterInput, { target: { value: 'bl' } });
    await act(async () => {
      vi.advanceTimersByTime(60);
    });
    fireEvent.change(filterInput, { target: { value: 'bleach 36' } });
    await act(async () => {
      vi.advanceTimersByTime(119);
    });
    expect(mocked.listInventory).not.toHaveBeenCalled();

    await act(async () => {
      vi.advanceTimersByTime(1);
    });
    await flushMicrotasks();
    expect(mocked.listInventory).toHaveBeenCalledTimes(1);
    expect(mocked.listInventory).toHaveBeenCalledWith({
      query: 'bleach 36',
      storeId: 'local',
    });

    // Pressing Enter flushes immediately
    mocked.listInventory.mockClear();
    fireEvent.change(filterInput, { target: { value: 'vaquero' } });
    expect(mocked.listInventory).not.toHaveBeenCalled();
    fireEvent.keyDown(filterInput, { key: 'Enter' });
    await flushMicrotasks();
    expect(mocked.listInventory).toHaveBeenCalledTimes(1);
    expect(mocked.listInventory).toHaveBeenCalledWith({
      query: 'vaquero',
      storeId: 'local',
    });

    // Clicking "Actualizar" flushes immediately
    mocked.listInventory.mockClear();
    fireEvent.change(filterInput, { target: { value: 'indigo' } });
    expect(mocked.listInventory).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Actualizar' }));
    await flushMicrotasks();
    expect(mocked.listInventory).toHaveBeenCalledTimes(1);
    expect(mocked.listInventory).toHaveBeenCalledWith({
      query: 'indigo',
      storeId: 'local',
    });

    // Barcode Enter with single legacy alias match resolves canonical product
    mocked.searchProducts.mockResolvedValueOnce([aliasProduct]);
    mocked.listInventory.mockResolvedValueOnce([aliasProduct]);
    const scanInput = document.getElementById('inv-scan-barcode') as HTMLInputElement;
    fireEvent.focus(scanInput);
    fireEvent.change(scanInput, { target: { value: '001040388' } });
    await act(async () => {
      vi.advanceTimersByTime(200);
    });
    await flushMicrotasks();
    fireEvent.keyDown(scanInput, { key: 'Enter' });
    await flushMicrotasks();

    expect(mocked.searchProducts).toHaveBeenCalledWith({
      query: '001040388',
      limit: 20,
    });
    expect(scanInput.value).toBe('7509991040388');
    expect(screen.getByText('Pantalon Canonico Alias')).toBeInTheDocument();
  });

  it('InventoryView invokes searchProducts fallback when barcode Enter fires before 60ms debounce', async () => {
    const aliasProduct = makeProduct({
      id: 'canon-fast',
      barcode: '7509991040388',
      name: 'Pantalon Escaneo Rapido',
      stockQty: 4,
    });

    render(
      <Grants.Provider value={['stock_local', 'adjustments']}>
        <InventoryView storeStatus={storeStatus} onNotify={vi.fn()} />
      </Grants.Provider>,
    );
    await flushMicrotasks();

    mocked.searchProducts.mockResolvedValueOnce([aliasProduct]);
    mocked.listInventory.mockResolvedValueOnce([aliasProduct]);
    const scanInput = document.getElementById('inv-scan-barcode') as HTMLInputElement;
    fireEvent.focus(scanInput);
    fireEvent.change(scanInput, { target: { value: '001040388' } });
    // Press Enter immediately, before the 60ms completion debounce settles
    fireEvent.keyDown(scanInput, { key: 'Enter' });
    await flushMicrotasks();

    expect(mocked.completeProducts).toHaveBeenCalledWith(
      '001040388',
      'barcode_or_name',
      20,
    );
    expect(mocked.searchProducts).toHaveBeenCalledWith({
      query: '001040388',
      limit: 20,
    });
    expect(scanInput.value).toBe('7509991040388');
    expect(screen.getByText('Pantalon Escaneo Rapido')).toBeInTheDocument();
  });

  it('ClientsView debounces #layaway-product-search and discards out-of-order responses', async () => {
    let resolveFirst!: (rows: ProductStockDto[]) => void;
    let resolveSecond!: (rows: ProductStockDto[]) => void;
    const staleProduct = makeProduct({ id: 'stale', name: 'STALE_LAYAWAY_RESULT' });
    const freshProduct = makeProduct({ id: 'fresh', name: 'FRESH_LAYAWAY_RESULT' });
    mocked.listClients.mockResolvedValueOnce([
      { id: 'c-1', name: 'Cliente Prueba', phone: null, notes: null },
    ]);

    render(
      <Grants.Provider value={['layaways']}>
        <ClientsView cashierName="Ana" onNotify={vi.fn()} />
      </Grants.Provider>,
    );
    await flushMicrotasks();
    fireEvent.click(screen.getByText('Cliente Prueba'));
    mocked.searchProducts.mockClear();

    const searchInput = document.getElementById('layaway-product-search') as HTMLInputElement;
    expect(searchInput).toBeTruthy();

    fireEvent.change(searchInput, { target: { value: 'bl' } });
    await act(async () => {
      vi.advanceTimersByTime(80);
    });
    fireEvent.change(searchInput, { target: { value: 'bleach' } });
    await act(async () => {
      vi.advanceTimersByTime(119);
    });
    expect(mocked.searchProducts).not.toHaveBeenCalled();

    mocked.searchProducts.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveFirst = resolve;
      }),
    );
    await act(async () => {
      vi.advanceTimersByTime(1);
    });
    expect(mocked.searchProducts).toHaveBeenCalledTimes(1);
    expect(mocked.searchProducts).toHaveBeenLastCalledWith({
      query: 'bleach',
      limit: 50,
    });

    // Fire a second request before the first resolves
    mocked.searchProducts.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveSecond = resolve;
      }),
    );
    fireEvent.change(searchInput, { target: { value: 'bleach 36' } });
    await act(async () => {
      vi.advanceTimersByTime(120);
    });
    expect(mocked.searchProducts).toHaveBeenCalledTimes(2);
    expect(mocked.searchProducts).toHaveBeenLastCalledWith({
      query: 'bleach 36',
      limit: 50,
    });

    // Resolve fresh first, then stale second -> stale must be discarded
    await act(async () => {
      resolveSecond([freshProduct]);
      await Promise.resolve();
    });
    expect(screen.getByText('FRESH_LAYAWAY_RESULT')).toBeInTheDocument();

    await act(async () => {
      resolveFirst([staleProduct]);
      await Promise.resolve();
    });
    expect(screen.getByText('FRESH_LAYAWAY_RESULT')).toBeInTheDocument();
    expect(screen.queryByText('STALE_LAYAWAY_RESULT')).not.toBeInTheDocument();
  });

  it('ExchangeModal debounces #exchange-product-search and discards out-of-order responses', async () => {
    let resolveFirst!: (rows: ProductStockDto[]) => void;
    let resolveSecond!: (rows: ProductStockDto[]) => void;
    const staleProduct = makeProduct({ id: 'ex-stale', name: 'STALE_EXCHANGE_RESULT' });
    const freshProduct = makeProduct({ id: 'ex-fresh', name: 'FRESH_EXCHANGE_RESULT' });

    render(
      <ExchangeModal
        open
        onClose={vi.fn()}
        cashierName="Ana"
        onNotify={vi.fn()}
        onExchangeCompleted={vi.fn()}
      />,
    );
    await flushMicrotasks();
    mocked.searchProducts.mockClear();

    const searchInput = document.getElementById('exchange-product-search') as HTMLInputElement;
    expect(searchInput).toBeTruthy();

    fireEvent.change(searchInput, { target: { value: 'bl' } });
    await act(async () => {
      vi.advanceTimersByTime(80);
    });
    fireEvent.change(searchInput, { target: { value: 'bleach' } });
    await act(async () => {
      vi.advanceTimersByTime(119);
    });
    expect(mocked.searchProducts).not.toHaveBeenCalled();

    mocked.searchProducts.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveFirst = resolve;
      }),
    );
    await act(async () => {
      vi.advanceTimersByTime(1);
    });
    expect(mocked.searchProducts).toHaveBeenCalledTimes(1);
    expect(mocked.searchProducts).toHaveBeenLastCalledWith({
      query: 'bleach',
      limit: 30,
    });

    mocked.searchProducts.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveSecond = resolve;
      }),
    );
    fireEvent.change(searchInput, { target: { value: 'bleach 36' } });
    await act(async () => {
      vi.advanceTimersByTime(120);
    });
    expect(mocked.searchProducts).toHaveBeenCalledTimes(2);
    expect(mocked.searchProducts).toHaveBeenLastCalledWith({
      query: 'bleach 36',
      limit: 30,
    });

    // Resolve fresh first, then stale second -> stale must be discarded
    await act(async () => {
      resolveSecond([freshProduct]);
      await Promise.resolve();
    });
    expect(screen.getByText('FRESH_EXCHANGE_RESULT')).toBeInTheDocument();

    await act(async () => {
      resolveFirst([staleProduct]);
      await Promise.resolve();
    });
    expect(screen.getByText('FRESH_EXCHANGE_RESULT')).toBeInTheDocument();
    expect(screen.queryByText('STALE_EXCHANGE_RESULT')).not.toBeInTheDocument();
  });

  it('InventorySummaryPanel debounces text filters while select filters, groupBy, stockFilter, storeId, and Actualizar fire immediately', async () => {
    render(
      <Grants.Provider value={['stock_other']}>
        <InventorySummaryPanel
          storeStatus={storeStatus}
          stores={stores}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(screen.queryByLabelText('Color tela')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Color')).not.toBeInTheDocument();
    mocked.getInventorySummary.mockClear();

    const searchInput = screen.getByLabelText('Buscar SKU, código o prenda');
    fireEvent.change(searchInput, { target: { value: 'bl' } });
    await act(async () => {
      vi.advanceTimersByTime(60);
    });
    fireEvent.change(searchInput, { target: { value: 'bleach' } });
    await act(async () => {
      vi.advanceTimersByTime(119);
    });
    expect(mocked.getInventorySummary).not.toHaveBeenCalled();

    await act(async () => {
      vi.advanceTimersByTime(1);
    });
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
      expect.objectContaining({ search: 'bleach' }),
    );
    expect(mocked.getInventorySummary.mock.calls[0][0]).not.toHaveProperty('colorTela');
    expect(mocked.getInventorySummary.mock.calls[0][0]).not.toHaveProperty('color');

    // Select filter (Talla) fires immediately (and flushes any pending search)
    mocked.getInventorySummary.mockClear();
    fireEvent.change(searchInput, { target: { value: 'vaq' } });
    expect(mocked.getInventorySummary).not.toHaveBeenCalled();
    fireEvent.change(screen.getByLabelText('Talla'), { target: { value: '36' } });
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
      expect.objectContaining({ search: 'vaq', size: '36' }),
    );

    // Estilo and Categoría select filters fire immediately
    mocked.getInventorySummary.mockClear();
    fireEvent.change(screen.getByLabelText('Estilo'), { target: { value: 'Vaquero' } });
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
      expect.objectContaining({ estilo: 'Vaquero', size: '36' }),
    );

    mocked.getInventorySummary.mockClear();
    fireEvent.change(screen.getByLabelText('Categoría'), { target: { value: 'Vaquero' } });
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
      expect.objectContaining({ category: 'Vaquero', estilo: 'Vaquero', size: '36' }),
    );

    // groupBy fires immediately
    mocked.getInventorySummary.mockClear();
    fireEvent.change(screen.getByLabelText('Agrupar por'), {
      target: { value: 'color' },
    });
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
      expect.objectContaining({ groupBy: 'color', size: '36', estilo: 'Vaquero', category: 'Vaquero' }),
    );

    // stockFilter fires immediately
    mocked.getInventorySummary.mockClear();
    fireEvent.change(screen.getByLabelText('Existencias'), {
      target: { value: 'low_stock' },
    });
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
      expect.objectContaining({ stockFilter: 'low_stock' }),
    );

    // storeId fires immediately
    mocked.getInventorySummary.mockClear();
    fireEvent.change(screen.getByLabelText('Sucursal'), {
      target: { value: 'master' },
    });
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
      expect.objectContaining({ storeId: 'master' }),
    );

    // Actualizar flushes pending search immediately
    mocked.getInventorySummary.mockClear();
    fireEvent.change(searchInput, { target: { value: 'indigo' } });
    expect(mocked.getInventorySummary).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Actualizar' }));
    await flushMicrotasks();
    expect(mocked.getInventorySummary).toHaveBeenCalledTimes(1);
    expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(
      expect.objectContaining({ search: 'indigo', storeId: 'master' }),
    );
    expect(mocked.getInventorySummary.mock.calls[0][0]).not.toHaveProperty('colorTela');
    expect(mocked.getInventorySummary.mock.calls[0][0]).not.toHaveProperty('color');
  });
});
