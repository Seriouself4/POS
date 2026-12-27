import { createRef } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { CatalogView } from '../components/CatalogView';
import { ConfigView } from '../components/ConfigView';
import { SalesReportPanel } from '../components/SalesReportPanel';
import { SalesView } from '../components/SalesView';
import * as ipc from '../lib/ipc';
import { Grant, Grants, labels } from '../lib/session';
import type {
  CartLine,
  CatalogParseVocabDto,
  ProductStockDto,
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
  getProductSiblings: vi.fn().mockResolvedValue({
    color: '', previousId: null, nextId: null, sameColor: [], otherColors: [],
  }),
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
  getOverdue60dLayaways: vi.fn(),
  openLayaway: vi.fn(),
  recordLayawayPayment: vi.fn(),
  cancelLayaway: vi.fn(),
  getCorteSummary: vi.fn(),
  closeCorte: vi.fn(),
  getSalesReport: vi.fn(),
  getRestockQueue: vi.fn(),
  resetRestockQueue: vi.fn(),
  getRestockPreferences: vi.fn(),
  setRestockPinnedStore: vi.fn(),
  exportSalesReportCsv: vi.fn(),
  listPendingConflicts: vi.fn(),
  resolveConflict: vi.fn(),
  completeProducts: vi.fn(),
  completeCatalogField: vi.fn(),
  getCatalogParseVocab: vi.fn(),
  completeClients: vi.fn(),
  onCatalogUpdated: vi.fn(),
  getUpdaterStatus: vi.fn(),
  checkForUpdates: vi.fn(),
  applyPendingUpdate: vi.fn(),
  runRepairInstall: vi.fn(),
}));

const mockedIpc = vi.mocked(ipc);
const ALL_GRANTS = Object.keys(labels) as Grant[];

const STORE_STATUS: StoreStatusDto = {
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

const STORES: StoreDto[] = [
  {
    id: 'suc-master',
    code: 'MATRIZ',
    name: 'Matriz Centro',
    role: 'master',
    isActive: true,
  },
];

const ZERO_LEAD_PRODUCT: ProductStockDto = {
  id: 'prod-00',
  sku: '00285360',
  barcode: '00285360',
  name: 'Pantalón Vaquero Bleach 36',
  labelText: 'PANTALON BLEACH 36',
  category: 'Pantalones',
  size: '36',
  color: 'Bleach',
  priceCents: 59900,
  costCents: 30000,
  active: true,
  stockQty: 5,
  apartadosQty: 0,
};

const VOCAB: CatalogParseVocabDto = {
  colors: ['Azul', 'Bleach', 'Negro'],
  sizes: ['CH', 'M', '36', '38'],
  models: ['501'],
};

function renderSales(overrides: Partial<React.ComponentProps<typeof SalesView>> = {}) {
  const noop = vi.fn();
  const onAddProduct = overrides.onAddProduct ?? vi.fn();
  const onNotify = overrides.onNotify ?? vi.fn();
  const utils = render(
    <Grants.Provider value={ALL_GRANTS}>
      <SalesView
        searchInputRef={createRef<HTMLInputElement | null>()}
        cart={[]}
        selectedCartIdx={0}
        onSelectCartIdx={noop}
        onAddProduct={onAddProduct}
        onIncrementSelected={noop}
        onRemoveSelected={noop}
        onClearCart={noop}
        checkoutOpen={false}
        onOpenCheckout={noop}
        onCloseCheckout={noop}
        onOpenExchange={noop}
        onReprintLast={noop}
        historyOpen={false}
        onSetHistoryOpen={noop}
        cashierName="Cajero"
        onNotify={onNotify}
        onSaleCompleted={noop}
        {...overrides}
      />
    </Grants.Provider>,
  );
  return { ...utils, onAddProduct, onNotify };
}

beforeEach(() => {
  vi.clearAllMocks();
  mockedIpc.getCatalogParseVocab.mockResolvedValue(VOCAB);
  mockedIpc.completeCatalogField.mockResolvedValue({
    items: [],
    totalMatches: 0,
    truncated: false,
    commonPrefix: null,
  });
  mockedIpc.completeClients.mockResolvedValue({
    items: [],
    totalMatches: 0,
    truncated: false,
    commonPrefix: null,
  });
  mockedIpc.onCatalogUpdated.mockResolvedValue(() => {});
  mockedIpc.listProductStoreInventories.mockResolvedValue([]);
  mockedIpc.getSalesReport.mockResolvedValue({
    individualSales: [], totalSaleTransactions: 0, approxTimestampCount: 0,
    missingTimestampCount: 0, resolvedTimezone: "UTC", heatmap: { cells: [] },
    startUtc: '2026-01-01T00:00:00Z',
    endUtc: '2027-01-01T00:00:00Z',
    storeId: null,
    storeName: 'Todas las sucursales',
    groupBy: 'category',
    totalNetQty: 0,
    totalNetRevenueCents: 0,
    offlineFallback: false,
    offlineNotice: null,
    rows: [],
  });
});

describe('SalesView #sales-barcode-input completion and scan-once guard', () => {
  it('preserves leading zeros, auto-adds exact barcode once, and does not auto-add non-exact queries', async () => {
    mockedIpc.completeProducts.mockImplementation(async (query) => {
      if (query === '00285360') {
        return {
          items: [ZERO_LEAD_PRODUCT],
          totalMatches: 1,
          truncated: false,
          exactBarcodeMatch: ZERO_LEAD_PRODUCT,
          commonPrefix: null,
          uniqueProduct: true,
        };
      }
      return {
        items: [ZERO_LEAD_PRODUCT],
        totalMatches: 1,
        truncated: false,
        exactBarcodeMatch: null,
        commonPrefix: 'Pantalón',
        uniqueProduct: true,
      };
    });

    const { container, onAddProduct } = renderSales();
    const input = container.querySelector('#sales-barcode-input') as HTMLInputElement;

    // Non-exact text query: does not auto-add on Enter
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: 'vaquero' } });
    await screen.findByRole('option', { name: /Pantalón Vaquero Bleach 36/i });
    fireEvent.submit(input.form!);
    await waitFor(() =>
      expect(mockedIpc.completeProducts).toHaveBeenCalledWith(
        'vaquero',
        'sale_search',
        20,
      ),
    );
    expect(onAddProduct).not.toHaveBeenCalled();

    // Exact scan with leading zeros: adds once even on immediate duplicate Enter
    fireEvent.change(input, { target: { value: '00285360' } });
    fireEvent.submit(input.form!);
    await waitFor(() =>
      expect(onAddProduct).toHaveBeenCalledWith(ZERO_LEAD_PRODUCT, 1),
    );
    expect(mockedIpc.completeProducts).toHaveBeenCalledWith(
      '00285360',
      'sale_search',
      20,
    );

    fireEvent.change(input, { target: { value: '00285360' } });
    fireEvent.submit(input.form!);
    await waitFor(() => expect(onAddProduct).toHaveBeenCalledTimes(1));
  });
});

describe('CatalogView Opción A layout, description parsing provenance, and grants', () => {
  it('renders .catalog-layout-grid with right label panel, .catalog-money-row, and tracks inferred vs manual/loaded provenance', async () => {
    mockedIpc.completeProducts.mockResolvedValue({
      items: [ZERO_LEAD_PRODUCT],
      totalMatches: 1,
      truncated: false,
      exactBarcodeMatch: ZERO_LEAD_PRODUCT,
      commonPrefix: null,
      uniqueProduct: true,
    });

    const { container } = render(
      <Grants.Provider value={ALL_GRANTS}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    const grid = container.querySelector('.catalog-layout-grid');
    expect(grid).not.toBeNull();
    expect(grid?.children[1]).toHaveClass('label-card');
    expect(within(grid?.children[1] as HTMLElement).getByText(/Etiqueta térmica/i)).toBeInTheDocument();
    expect(container.querySelector('.catalog-money-row')).not.toBeNull();

    await waitFor(() => expect(mockedIpc.getCatalogParseVocab).toHaveBeenCalled());

    const nameInput = container.querySelector('#prod-name') as HTMLInputElement;
    const sizeInput = container.querySelector('#prod-size') as HTMLInputElement;
    const colorInput = container.querySelector('#prod-color') as HTMLInputElement;

    // Infer size and color from description
    fireEvent.change(nameInput, { target: { value: 'Pantalón bleach 36' } });
    expect(sizeInput.value).toBe('36');
    expect(colorInput.value).toBe('Bleach');

    // Retract inferred values when removed from description
    fireEvent.change(nameInput, { target: { value: 'Pantalón básico' } });
    expect(sizeInput.value).toBe('');
    expect(colorInput.value).toBe('');

    // Manual override is preserved even when description changes
    fireEvent.change(sizeInput, { target: { value: 'M' } });
    fireEvent.change(nameInput, { target: { value: 'Pantalón negro 38' } });
    expect(sizeInput.value).toBe('M');
    expect(colorInput.value).toBe('Negro');

    // Loaded product values are preserved when editing description
    const barcodeInput = container.querySelector('#prod-barcode') as HTMLInputElement;
    fireEvent.focus(barcodeInput);
    fireEvent.change(barcodeInput, { target: { value: '00285360' } });
    const opt = await waitFor(() => {
      const el = container.querySelector('#comp-prod-barcode-option-0');
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    fireEvent.mouseDown(opt);
    await waitFor(() => expect(nameInput.value).toBe(ZERO_LEAD_PRODUCT.name));

    fireEvent.change(nameInput, { target: { value: 'Camisa Azul CH' } });
    expect(sizeInput.value).toBe('36');
    expect(colorInput.value).toBe('Bleach');
    expect(screen.getByLabelText('Departamento')).toHaveDisplayValue('Por revisar · Pantalones');
  });

  it('requires a matching subcategory, resets it on department change and saves the full path', async () => {
    const onNotify = vi.fn();
    mockedIpc.upsertProduct.mockResolvedValueOnce({
      ...ZERO_LEAD_PRODUCT, category: 'Dama > Clásico',
    });
    const { container } = render(
      <Grants.Provider value={ALL_GRANTS}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={onNotify} />
      </Grants.Provider>,
    );
    fireEvent.change(container.querySelector('#prod-barcode')!, { target: { value: '750999' } });
    fireEvent.change(container.querySelector('#prod-name')!, { target: { value: 'Prueba' } });
    const department = screen.getByLabelText('Departamento');
    const child = screen.getByLabelText('Subcategoría');
    expect(child).toBeDisabled();
    fireEvent.change(department, { target: { value: 'Accesorios' } });
    expect(child).toBeDisabled();
    fireEvent.change(department, { target: { value: 'Caballero' } });
    fireEvent.change(child, { target: { value: 'Moda' } });
    fireEvent.change(department, { target: { value: 'Dama' } });
    expect(child).toHaveValue('');
    fireEvent.submit(container.querySelector('form')!);
    expect(onNotify).toHaveBeenCalledWith(expect.stringMatching(/subcategoría/), true);
    expect(mockedIpc.upsertProduct).not.toHaveBeenCalled();
    fireEvent.change(child, { target: { value: 'Clásico' } });
    fireEvent.submit(container.querySelector('form')!);
    expect(mockedIpc.upsertProduct).toHaveBeenCalledWith({ input: expect.objectContaining({
      category: 'Dama > Clásico',
    }) });
    await waitFor(() => expect(container.querySelector('#prod-barcode')).toHaveValue(ZERO_LEAD_PRODUCT.barcode));
    expect(child).toHaveValue('Clásico');
  });

  it('keeps Talla/Color popovers closed after loading a product with Enter and renders store-stock-table with numeric headers', async () => {
    mockedIpc.completeProducts.mockResolvedValue({
      items: [ZERO_LEAD_PRODUCT],
      totalMatches: 1,
      truncated: false,
      exactBarcodeMatch: ZERO_LEAD_PRODUCT,
      commonPrefix: null,
      uniqueProduct: true,
    });
    mockedIpc.completeCatalogField.mockImplementation(async (field) => ({
      items: field === 'size' ? ['36', '38'] : ['Bleach', 'Negro'],
      totalMatches: 2,
      truncated: false,
      commonPrefix: null,
    }));
    mockedIpc.listProductStoreInventories.mockResolvedValue([
      {
        storeId: 'suc-master',
        storeCode: 'MATRIZ',
        storeName: 'Matriz Centro',
        role: 'master',
        stockQty: 5,
        apartadosQty: 1,
      },
    ]);

    const { container } = render(
      <Grants.Provider value={ALL_GRANTS}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    const barcodeInput = container.querySelector('#prod-barcode') as HTMLInputElement;
    const sizeInput = container.querySelector('#prod-size') as HTMLInputElement;
    const colorInput = container.querySelector('#prod-color') as HTMLInputElement;

    fireEvent.focus(barcodeInput);
    fireEvent.change(barcodeInput, { target: { value: '00285360' } });
    fireEvent.keyDown(barcodeInput, { key: 'Enter' });

    await waitFor(() =>
      expect(container.querySelector('#prod-name')).toHaveValue(ZERO_LEAD_PRODUCT.name),
    );
    expect(sizeInput).toHaveValue('36');
    expect(colorInput).toHaveValue('Bleach');
    expect(sizeInput).toHaveAttribute('aria-expanded', 'false');
    expect(colorInput).toHaveAttribute('aria-expanded', 'false');
    expect(container.querySelector('#comp-prod-size-listbox')).toBeNull();
    expect(container.querySelector('#comp-prod-color-listbox')).toBeNull();

    const storeStockTable = await waitFor(() => {
      const table = container.querySelector('.store-stock-table');
      expect(table).not.toBeNull();
      return table as HTMLTableElement;
    });
    const numericHeaders = storeStockTable.querySelectorAll('thead th.num');
    expect(numericHeaders.length).toBeGreaterThanOrEqual(2);
    expect(within(storeStockTable).getByText('Matriz Centro')).toBeInTheDocument();
  });

  it('enforces Part 1 grant restrictions on CatalogView', () => {
    const { container } = render(
      <Grants.Provider value={['prices']}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    expect(screen.getByRole('status')).toHaveTextContent(
      /Solo puedes cambiar precios/i,
    );
    expect(container.querySelector('#prod-category')).toBeDisabled();
    expect(container.querySelector('#prod-subcategory')).toBeDisabled();
    expect(container.querySelector('#prod-size')).toBeDisabled();
    expect(container.querySelector('#prod-color')).toBeDisabled();
    expect(container.querySelector('#prod-cost')).toBeDisabled();
    expect(container.querySelector('#prod-price')).not.toBeDisabled();
    expect(screen.queryByRole('button', { name: 'Generar código' })).toBeNull();
  });
});

describe('Numeric rejections across CatalogView, SalesView, and SalesReportPanel', () => {
  it('rejects invalid/out-of-range money and copies in CatalogView without falling back to 0 or clamping', async () => {
    const onNotify = vi.fn();
    mockedIpc.completeProducts.mockResolvedValue({
      items: [ZERO_LEAD_PRODUCT],
      totalMatches: 1,
      truncated: false,
      exactBarcodeMatch: ZERO_LEAD_PRODUCT,
      commonPrefix: null,
      uniqueProduct: true,
    });

    const { container } = render(
      <Grants.Provider value={ALL_GRANTS}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={onNotify} />
      </Grants.Provider>,
    );

    fireEvent.change(container.querySelector('#prod-barcode')!, {
      target: { value: '750999' },
    });
    fireEvent.change(container.querySelector('#prod-name')!, {
      target: { value: 'Prueba' },
    });
    const priceInput = container.querySelector('#prod-price') as HTMLInputElement;
    fireEvent.change(priceInput, { target: { value: '10.123' } });
    expect(priceInput.value).toBe('0.00');
    fireEvent.change(priceInput, { target: { value: '10000000' } });
    fireEvent.submit(container.querySelector('form')!);

    expect(mockedIpc.upsertProduct).not.toHaveBeenCalled();
    expect(onNotify).toHaveBeenCalledWith(
      expect.stringMatching(/Precio de venta/i),
      true,
    );

    // Load saved product and reject out-of-range label copies (101 > 100)
    onNotify.mockClear();
    const barcodeInput = container.querySelector('#prod-barcode') as HTMLInputElement;
    fireEvent.focus(barcodeInput);
    fireEvent.change(barcodeInput, { target: { value: '00285360' } });
    fireEvent.mouseDown(await screen.findByRole('option', { name: /00285360/i }));
    const printBtn = screen.getByRole('button', { name: 'Imprimir etiqueta' });
    await waitFor(() => expect(printBtn).toBeEnabled());

    const copiesInput = container.querySelector('#prod-label-copies') as HTMLInputElement;
    fireEvent.change(copiesInput, { target: { value: '101' } });
    fireEvent.click(printBtn);

    expect(mockedIpc.printProductLabel).not.toHaveBeenCalled();
    expect(onNotify).toHaveBeenCalledWith(
      expect.stringMatching(/Copias.*1–100/i),
      true,
    );
  });

  it('rejects invalid zero-stock quick-add qty in SalesView', async () => {
    const zeroProduct: ProductStockDto = { ...ZERO_LEAD_PRODUCT, stockQty: 0 };
    mockedIpc.completeProducts.mockResolvedValue({
      items: [zeroProduct],
      totalMatches: 1,
      truncated: false,
      exactBarcodeMatch: zeroProduct,
      commonPrefix: null,
      uniqueProduct: true,
    });

    const { container, onNotify } = renderSales();
    const input = container.querySelector('#sales-barcode-input') as HTMLInputElement;
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: '00285360' } });
    fireEvent.submit(input.form!);

    const dialog = await screen.findByRole('dialog');
    const qtyInput = within(dialog).getByRole('textbox') as HTMLInputElement;
    fireEvent.change(qtyInput, { target: { value: '0' } });
    fireEvent.submit(qtyInput.form!);

    expect(mockedIpc.quickAddZeroStock).not.toHaveBeenCalled();
    expect(onNotify).toHaveBeenCalledWith(
      expect.stringMatching(/Cantidad/i),
      true,
    );
  });

  it('rejects out-of-range year in SalesReportPanel without querying', async () => {
    render(
      <Grants.Provider value={ALL_GRANTS}>
        <SalesReportPanel
          storeStatus={STORE_STATUS}
          stores={STORES}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );

    await waitFor(() => expect(mockedIpc.getSalesReport).toHaveBeenCalledTimes(1));
    mockedIpc.getSalesReport.mockClear();

    fireEvent.click(screen.getByRole('button', { name: 'Año' }));
    await waitFor(() => expect(mockedIpc.getSalesReport).toHaveBeenCalledTimes(1));
    mockedIpc.getSalesReport.mockClear();

    const yearInput = screen.getByLabelText(/Año/i);
    fireEvent.change(yearInput, { target: { value: '1999' } });

    expect(await screen.findByText(/Año.*2000–2100/i)).toBeInTheDocument();
    expect(mockedIpc.getSalesReport).not.toHaveBeenCalled();
  });
});

describe('Text scale reset and total-due amount class hooks', () => {
  it('resets #cfg-text-scale to 100 when clicking Restablecer (100%)', () => {
    render(
      <Grants.Provider value={ALL_GRANTS}>
        <ConfigView
          storeStatus={STORE_STATUS}
          onStatusUpdated={vi.fn()}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );

    const select = document.querySelector('#cfg-text-scale') as HTMLSelectElement;
    fireEvent.change(select, { target: { value: '120' } });
    expect(select.value).toBe('120');

    fireEvent.click(screen.getByRole('button', { name: 'Restablecer (100%)' }));
    expect(select.value).toBe('100');
  });

  it('applies .pos-total-due-amount to both TOTAL A PAGAR and modal Total a cobrar', () => {
    const cart: CartLine[] = [
      { product: ZERO_LEAD_PRODUCT, qty: 2, unitPriceCents: 59900, discountCents: 0 },
    ];
    const { container } = renderSales({ cart, checkoutOpen: true });

    const totalBoxAmount = container.querySelector('.sales-footer-total-box .pos-total-due-amount');
    expect(totalBoxAmount).not.toBeNull();
    expect(totalBoxAmount).toHaveTextContent('$1,198.00');

    const dialog = screen.getByRole('dialog', { name: 'Cobrar Venta' });
    const modalAmount = dialog.querySelector('.pos-total-due-amount');
    expect(modalAmount).not.toBeNull();
    expect(modalAmount).toHaveTextContent('$1,198.00');
  });
});
