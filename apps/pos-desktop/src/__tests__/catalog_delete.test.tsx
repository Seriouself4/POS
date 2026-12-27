import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { CatalogView } from '../components/CatalogView';
import * as ipc from '../lib/ipc';
import { Grant, Grants } from '../lib/session';
import type { ProductStockDto, StoreStatusDto } from '../types/pos';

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
  getProductDeleteInfo: vi.fn(),
  softDeleteProduct: vi.fn(),
  createSale: vi.fn(),
  listSalesHistory: vi.fn(),
  getSaleDetail: vi.fn(),
  reprintLastReceipt: vi.fn(),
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
}));

const mockedIpc = vi.mocked(ipc);

const STORE_STATUS: StoreStatusDto = {
  storeId: 'suc-blanco',
  storeName: 'Blanco',
  role: 'master',
  serverUrl: 'http://127.0.0.1:8080',
  syncPendingCount: 0,
  lastSyncAt: '2026-12-18T12:00:00Z',
  lastSyncError: null,
  printerName: 'EPSON-TM',
  cashDrawerEnabled: true,
  hasSyncToken: true,
  labelPrinter: {
    labelPrinterName: '',
    widthDots: 400,
    heightDots: 240,
    gapDots: 16,
    xOffsetDots: 0,
    yOffsetDots: 0,
    rotation: 0,
    darkness: 8,
  },
};

const EXISTING_PRODUCT: ProductStockDto = {
  id: 'prod-vaquero-32',
  sku: '750100203201',
  barcode: '750100203201',
  name: 'Stone Vaquero 32',
  labelText: 'STONE VAQUERO 32',
  category: 'Pantalones / Vaquero',
  size: '32',
  color: 'Azul',
  priceCents: 54000,
  costCents: 30000,
  active: true,
  stockQty: 5,
  apartadosQty: 0,
};

async function loadExistingProduct(grants: Grant[]) {
  const onNotify = vi.fn();
  let activeProducts = [EXISTING_PRODUCT];
  mockedIpc.completeProducts.mockImplementation(async () => ({
    items: activeProducts,
    totalMatches: activeProducts.length,
    truncated: false,
    exactBarcodeMatch: null,
    commonPrefix: null,
    uniqueProduct: activeProducts.length === 1,
  }));

  const { unmount } = render(
    <Grants.Provider value={grants}>
      <CatalogView storeStatus={STORE_STATUS} onNotify={onNotify} />
    </Grants.Provider>,
  );

  const barcodeInput = screen.getByLabelText('Código o nombre de producto');
  fireEvent.focus(barcodeInput);
  fireEvent.change(barcodeInput, { target: { value: '750100' } });

  const option = await screen.findByText(/Stone Vaquero 32/);
  fireEvent.mouseDown(option);

  await waitFor(() => {
    expect(barcodeInput).toHaveValue('750100203201');
  });

  return {
    unmount,
    onNotify,
    removeFromBackend: () => {
      activeProducts = [];
    },
  };
}

describe('CatalogView soft-delete', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.getCatalogParseVocab.mockResolvedValue({
      colors: [],
      sizes: [],
      models: [],
    });
    mockedIpc.onCatalogUpdated.mockResolvedValue(() => {});
    mockedIpc.listProductStoreInventories.mockResolvedValue([]);
    mockedIpc.getProductDeleteInfo.mockResolvedValue({
      lastTransactionAt: '2026-12-18T15:30:00Z',
      openLayawayCount: 0,
    });
    mockedIpc.softDeleteProduct.mockResolvedValue(undefined);
  });

  it('shows red Eliminar button on Actualizar Prenda row only for existing product with catalog grant', async () => {
    const { unmount } = render(
      <Grants.Provider value={['catalog', 'prices']}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    // New product form must not show Eliminar button
    expect(screen.queryByRole('button', { name: 'Eliminar' })).not.toBeInTheDocument();
    unmount();

    // Price-only grant loading an existing product must not show Eliminar button
    const priceOnly = await loadExistingProduct(['prices']);
    expect(screen.getByRole('button', { name: 'Actualizar Precio' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Eliminar' })).not.toBeInTheDocument();
    priceOnly.unmount();

    // Catalog grant loading an existing product shows Actualizar Prenda + right-aligned btn-danger Eliminar
    await loadExistingProduct(['catalog', 'prices']);
    const updateBtn = screen.getByRole('button', { name: 'Actualizar Prenda' });
    const deleteBtn = screen.getByRole('button', { name: 'Eliminar' });
    expect(deleteBtn).toHaveClass('btn-danger');
    expect(updateBtn.parentElement).toBe(deleteBtn.parentElement);
    expect(updateBtn.parentElement).toHaveStyle({ justifyContent: 'space-between' });
  });

  it('opens modal with exact product title, formatted DD/MM/YYYY date, and no historical-records notice', async () => {
    await loadExistingProduct(['catalog', 'prices']);

    fireEvent.click(screen.getByRole('button', { name: 'Eliminar' }));

    const dialog = await screen.findByRole('dialog');
    expect(mockedIpc.getProductDeleteInfo).toHaveBeenCalledWith('prod-vaquero-32');
    expect(
      within(dialog).getByRole('heading', { name: 'Eliminar Stone Vaquero 32' }),
    ).toBeInTheDocument();
    expect(within(dialog).getByText(/750100203201/)).toBeInTheDocument();
    expect(within(dialog).getByText(/Última transacción:/)).toBeInTheDocument();
    expect(within(dialog).getByText('18/12/2026')).toBeInTheDocument();
    expect(dialog.textContent).not.toMatch(/hist[oó]ric/i);
    expect(dialog.textContent).not.toMatch(/registros de ventas/i);
  });

  it('shows "Sin transacciones registradas" when lastTransactionAt is null', async () => {
    mockedIpc.getProductDeleteInfo.mockResolvedValue({
      lastTransactionAt: null,
      openLayawayCount: 0,
    });

    await loadExistingProduct(['catalog', 'prices']);
    fireEvent.click(screen.getByRole('button', { name: 'Eliminar' }));

    const dialog = await screen.findByRole('dialog');
    expect(
      within(dialog).getByText('Sin transacciones registradas'),
    ).toBeInTheDocument();
  });

  it('blocks confirmation when openLayawayCount > 0', async () => {
    mockedIpc.getProductDeleteInfo.mockResolvedValue({
      lastTransactionAt: '2026-12-10T10:00:00Z',
      openLayawayCount: 2,
    });

    await loadExistingProduct(['catalog', 'prices']);
    fireEvent.click(screen.getByRole('button', { name: 'Eliminar' }));

    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByRole('alert')).toHaveTextContent(/apartados abiertos/i);
    const confirmBtn = within(dialog).getByRole('button', {
      name: 'Eliminar Stone Vaquero 32',
    });
    expect(confirmBtn).toBeDisabled();
    fireEvent.click(confirmBtn);
    expect(mockedIpc.softDeleteProduct).not.toHaveBeenCalled();
  });

  it('calls softDeleteProduct, clears form, notifies, and removes product from search results', async () => {
    const { onNotify, removeFromBackend } = await loadExistingProduct(['catalog', 'prices']);
    mockedIpc.softDeleteProduct.mockImplementation(async () => {
      removeFromBackend();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Eliminar' }));
    const dialog = await screen.findByRole('dialog');

    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Eliminar Stone Vaquero 32' }),
    );

    await waitFor(() => {
      expect(mockedIpc.softDeleteProduct).toHaveBeenCalledWith('prod-vaquero-32');
    });
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
    expect(screen.getByLabelText('Código o nombre de producto')).toHaveValue('');
    expect(screen.queryByRole('button', { name: 'Eliminar' })).not.toBeInTheDocument();
    expect(onNotify).toHaveBeenCalledWith('Prenda "Stone Vaquero 32" eliminada.');

    // Subsequent search no longer lists the deleted product
    const barcodeInput = screen.getByLabelText('Código o nombre de producto');
    fireEvent.focus(barcodeInput);
    fireEvent.change(barcodeInput, { target: { value: '750100' } });
    await waitFor(() => {
      expect(mockedIpc.completeProducts).toHaveBeenCalledTimes(2);
    });
    expect(screen.queryByText(/Stone Vaquero 32/)).not.toBeInTheDocument();
  });

  it('surfaces backend rejection error inside the modal without closing it', async () => {
    mockedIpc.softDeleteProduct.mockRejectedValue(
      new Error('Sin conexión: se requiere conexión para eliminar prendas.'),
    );

    await loadExistingProduct(['catalog', 'prices']);
    fireEvent.click(screen.getByRole('button', { name: 'Eliminar' }));
    const dialog = await screen.findByRole('dialog');

    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Eliminar Stone Vaquero 32' }),
    );

    const alert = await within(dialog).findByRole('alert');
    expect(alert).toHaveTextContent(/Sin conexión/i);
    expect(screen.getByRole('dialog')).toBeInTheDocument();
  });
});
