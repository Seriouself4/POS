import { invoke } from '@tauri-apps/api/core';
import { Grants, labels, routine, Grant } from '../lib/session';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
function signedIn(grants:Grant[] = Object.keys(labels) as Grant[]) {
  return { account: {id:'1', username:'Cajero', grants, enabled:true}, nonce:'session', offline:false, conflicts:0 };
}
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import App from '../App';
import { Accounts } from '../components/Accounts';
import { CatalogView } from '../components/CatalogView';
import { ConfigView } from '../components/ConfigView';
import { ExchangeModal } from '../components/ExchangeModal';
import { HistoryView } from '../components/HistoryView';
import { InventoryView } from '../components/InventoryView';
import { RestockQueuePanel } from '../components/RestockQueuePanel';
import * as ipc from '../lib/ipc';
import type {
  LayawayDto,
  ProductStockDto,
  StoreStatusDto,
} from '../types/pos';

vi.mock('../lib/ipc', () => ({
  getStoreStatus: vi.fn(),
  listStores: vi.fn(),
  importStoreProfile: vi.fn(),
  importSeedDatabase: vi.fn(),
  importStoreCredentials: vi.fn(),
  inspectSetupState: vi.fn(),
  installVerifiedPackage: vi.fn(),
  updateSyncConfig: vi.fn(),
  updateSupervisorPin: vi.fn(),
  triggerSync: vi.fn(),
  updatePrinterConfig: vi.fn(),
  generateProductBarcode: vi.fn(),
  printProductLabel: vi.fn(),
  updateLabelPrinterConfig: vi.fn(),
  printLabelCalibrationTest: vi.fn(),
  searchProducts: vi.fn(),
  completeProducts: vi.fn(),
  completeCatalogField: vi.fn(),
  getCatalogParseVocab: vi.fn(),
  completeClients: vi.fn(),
  onCatalogUpdated: vi.fn(),
  getProductSiblings: vi.fn().mockResolvedValue({
    color: '', previousId: null, nextId: null, sameColor: [], otherColors: [],
  }),
  upsertProduct: vi.fn(),
  getInventoryFilterOptions: vi.fn(),
  listInventory: vi.fn(),
  listProductStoreInventories: vi.fn(),
  adjustInventory: vi.fn(),
  quickAddZeroStock: vi.fn(),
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
  getRestockQueue: vi.fn(),
  resetRestockQueue: vi.fn(),
  getRestockPreferences: vi.fn(),
  setRestockPinnedStore: vi.fn(),
  exportSalesReportCsv: vi.fn(),
  listPendingConflicts: vi.fn(),
  resolveConflict: vi.fn(),
  getUpdaterStatus: vi.fn(),
  checkForUpdates: vi.fn(),
  applyPendingUpdate: vi.fn(),
  runRepairInstall: vi.fn(),
}));

const mockedIpc = vi.mocked(ipc);

const SAMPLE_PRODUCTS: ProductStockDto[] = [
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
    apartadosQty: 2,
  },
];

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

const OVERDUE_LAYAWAY: LayawayDto = {
  id: 'lay-1',
  folio: 'AP-001',
  clientId: 'cli-1',
  clientName: 'María López',
  clientPhone: '5551234567',
  createdAt: '2026-09-01T10:00:00Z',
  daysOpen: 75,
  isOverdue60d: true,
  totalCents: 100000,
  paidCents: 40000,
  balanceCents: 60000,
  status: 'open',
  items: [
    {
      productId: 'prod-1',
      productName: 'Camisa Oxford Azul',
      barcode: '7501001',
      qty: 2,
      unitPriceCents: 50000,
    },
  ],
};

function setupDefaultMocks(status: StoreStatusDto = MASTER_STATUS) {
  mockedIpc.getStoreStatus.mockResolvedValue(status);
  mockedIpc.listStores.mockResolvedValue([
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
  ]);
  mockedIpc.getOverdue60dLayaways.mockResolvedValue([]);
  mockedIpc.searchProducts.mockResolvedValue(SAMPLE_PRODUCTS);
  mockedIpc.completeProducts.mockImplementation(async (query) => {
    const q = query.trim().toLowerCase();
    const matched = SAMPLE_PRODUCTS.filter(
      (p) =>
        !q ||
        p.barcode.toLowerCase().includes(q) ||
        p.name.toLowerCase().includes(q),
    );
    const exactBarcodeMatch =
      SAMPLE_PRODUCTS.find((p) => p.barcode.toLowerCase() === q) ?? null;
    return {
      items: matched,
      totalMatches: matched.length,
      truncated: false,
      exactBarcodeMatch,
      commonPrefix: null,
      uniqueProduct: matched.length === 1,
    };
  });
  mockedIpc.completeCatalogField.mockResolvedValue({
    items: [],
    totalMatches: 0,
    truncated: false,
    commonPrefix: null,
  });
  mockedIpc.getCatalogParseVocab.mockResolvedValue({
    colors: ['Azul', 'Negro'],
    sizes: ['M', '32'],
    models: ['Oxford', 'Chino'],
  });
  mockedIpc.completeClients.mockResolvedValue({
    items: [{ id: 'cli-1', name: 'María López', phone: '5551234567', notes: null }],
    totalMatches: 1,
    truncated: false,
    commonPrefix: null,
  });
  mockedIpc.onCatalogUpdated.mockResolvedValue(() => {});
  mockedIpc.getInventoryFilterOptions.mockResolvedValue({
    estilos: [],
    sizes: ['M', '32'],
    categories: ['Camisas', 'Pantalones'],
  });
  mockedIpc.listInventory.mockResolvedValue(SAMPLE_PRODUCTS);
  mockedIpc.listProductStoreInventories.mockResolvedValue([
    {
      storeId: 'suc-master',
      storeCode: 'MATRIZ',
      storeName: 'Matriz Centro',
      role: 'master',
      stockQty: 12,
      apartadosQty: 3,
    },
    {
      storeId: 'suc-sat-1',
      storeCode: 'NORTE',
      storeName: 'Sucursal Norte',
      role: 'satellite',
      stockQty: 5,
      apartadosQty: 1,
    },
  ]);
  mockedIpc.quickAddZeroStock.mockResolvedValue({
    ...SAMPLE_PRODUCTS[0],
    stockQty: 5,
  });
  mockedIpc.listClients.mockResolvedValue([
    { id: 'cli-1', name: 'María López', phone: '5551234567', notes: null },
  ]);
  mockedIpc.listActiveLayaways.mockResolvedValue([OVERDUE_LAYAWAY]);
  mockedIpc.listLayaways.mockResolvedValue([OVERDUE_LAYAWAY]);
  mockedIpc.getCorteSummary.mockResolvedValue({
    date: '2026-12-14',
    salesCount: 4,
    salesTotalCents: 195000,
    cashCents: 100000,
    cardCents: 80000,
    transferCents: 0,
    voucherCents: 15000,
    layawayDepositsCents: 20000,
    exchangesNetCents: 0,
    expectedDrawerCents: 120000,
  });
  mockedIpc.listSalesHistory.mockResolvedValue([
    {
      ticketId: 't-1',
      folio: 'V-100',
      createdAt: '2026-12-14T12:00:00Z',
      totalCents: 49900,
      itemCount: 1,
      isReadonlyArchive: false,
    },
  ]);
  mockedIpc.getSaleDetail.mockResolvedValue({
    ticketId: 't-1',
    folio: 'V-100',
    createdAt: '2026-12-14T12:00:00Z',
    cashierName: 'Cajero',
    totalCents: 49900,
    isReadonlyArchive: false,
    items: [
      {
        productId: 'prod-1',
        barcode: '7501001',
        name: 'Camisa Oxford Azul',
        qty: 1,
        unitPriceCents: 49900,
        lineTotalCents: 49900,
      },
    ],
    payments: [{ method: 'card', amountCents: 49900, reference: 'AUTH-999' }],
  });
  mockedIpc.cancelLayaway.mockResolvedValue({
    ...OVERDUE_LAYAWAY,
    status: 'cancelled',
  });
  mockedIpc.reprintLastReceipt.mockResolvedValue({
    reprinted: true,
    ticketId: 't-1',
  });
  mockedIpc.getSalesReport.mockResolvedValue({
    individualSales: [], totalSaleTransactions: 0, approxTimestampCount: 0,
    missingTimestampCount: 0, resolvedTimezone: "UTC", heatmap: { cells: [] },
    startUtc: '2026-12-14T06:00:00Z',
    endUtc: '2026-12-15T06:00:00Z',
    storeId: null,
    storeName: 'Todas las sucursales',
    groupBy: 'category',
    totalNetQty: 0,
    totalNetRevenueCents: 0,
    offlineFallback: false,
    offlineNotice: null,
    rows: [],
  });
  mockedIpc.getRestockQueue.mockResolvedValue({
    storeId: 'suc-sat-1',
    storeName: 'Sucursal Norte',
    cutoffUtc: '2026-12-14T06:00:00Z',
    refreshedAtUtc: '2026-12-14T12:00:00Z',
    totalPendingQty: 0,
    offlineFallback: false,
    offlineNotice: null,
    items: [],
  });
  mockedIpc.resetRestockQueue.mockResolvedValue({
    storeId: 'suc-sat-1',
    cutoffUtc: '2026-12-14T15:00:00Z',
    offlineFallback: false,
    offlineNotice: null,
  });
  mockedIpc.getRestockPreferences.mockResolvedValue({
    pinnedStoreId: null,
  });
  mockedIpc.setRestockPinnedStore.mockResolvedValue({
    pinnedStoreId: 'suc-sat-1',
  });
  mockedIpc.inspectSetupState.mockResolvedValue({
    stage: 'unconfigured',
    staged_store_code: null,
    staged_store_name: null,
    staged_store_role: null,
    staged_master_url: null,
    detected_package: null,
  });
  mockedIpc.exportSalesReportCsv.mockResolvedValue({
    filename: 'reporte.csv',
    savedPath: '/tmp/reporte.csv',
    csvContent: '',
  });
}

describe('POS Desktop App', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockResolvedValue(signedIn());
    setupDefaultMocks();
  });

  it('resumes a staged profile before loading any shop data and requires enrollment after installation', async () => {
    const receipt = {
      store_id: '11111111-1111-4111-8111-111111111111',
      store_code: 'SUC-02',
      store_name: 'Sucursal Norte',
      revision: 3,
      digest: 'a'.repeat(64),
    };
    vi.mocked(invoke)
      .mockResolvedValueOnce({ ...signedIn(), setupStage: 'staged' })
      .mockResolvedValueOnce({ session_id: 'sess-123', blanco: false })
      .mockResolvedValueOnce(receipt)
      .mockResolvedValueOnce(undefined)
      .mockResolvedValueOnce({ account: null, nonce: null, setupStage: 'installed', bootstrap: false });
    render(<App />);
    await screen.findByText('sess-123');
    expect(mockedIpc.getStoreStatus).not.toHaveBeenCalled();
    expect(screen.queryByText('F1 Venta')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Reanudar vinculación' }));
    await screen.findByText('Sucursal Norte (SUC-02)');
    fireEvent.click(screen.getByRole('button', { name: 'Confirmar e instalar' }));
    await screen.findByText('Iniciar sesión');
    expect(invoke).toHaveBeenCalledWith('enrollment_session', { cashierNonce: 'session' });
    expect(invoke).toHaveBeenCalledWith('preview_enrollment', { code: null, cashierNonce: 'session' });
    expect(invoke).toHaveBeenCalledWith('confirm_enrollment', { receipt, cashierNonce: 'session' });
    expect(screen.queryByText('Configuración inicial')).toBeNull();
    expect(screen.getByText('Recuperar conexión como administrador')).toBeInTheDocument();
  });

  it('does not offer database replacement during local hardware setup', async () => {
    vi.mocked(invoke).mockResolvedValueOnce({...signedIn(), setupStage:'hardware'});
    render(<App/>);
    await screen.findByText('Continuar con MOCK');
    expect(screen.queryByLabelText('Base de datos inicial de la sucursal')).toBeNull();
    expect(fireEvent.keyDown(window,{key:'p',ctrlKey:true})).toBe(false);
  });

  it('enrolls a fresh production install directly without asking to create a throwaway local admin', async () => {
    const receipt = {
      store_id: '11111111-1111-4111-8111-111111111111',
      store_code: 'BLANCO',
      store_name: 'Blanco',
      revision: 1,
      digest: 'b'.repeat(64),
    };
    vi.mocked(invoke)
      .mockResolvedValueOnce({ account: null, nonce: null, setupStage: 'fresh', anonymousEnrollment: true, bootstrap: false, offline: false, expiresAt: null, conflicts: 0 })
      .mockResolvedValueOnce({ session_id: 'blanco-sess', blanco: true })
      .mockResolvedValueOnce(receipt)
      .mockResolvedValueOnce(undefined)
      .mockResolvedValueOnce({ account: null, nonce: null, setupStage: 'installed', bootstrap: false, offline: false, expiresAt: null, conflicts: 0 });
    render(<App />);
    await screen.findByRole('button', { name: 'Verificar base de Blanco' });
    expect(screen.queryByText('Crear administrador inicial')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Cerrar sesión' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Verificar base de Blanco' }));
    await screen.findByText('Blanco (BLANCO)');
    fireEvent.click(screen.getByRole('button', { name: 'Confirmar e instalar' }));
    await screen.findByText('Iniciar sesión');
    expect(invoke).toHaveBeenCalledWith('enrollment_session', { cashierNonce: null });
    expect(invoke).toHaveBeenCalledWith('preview_enrollment', { code: null, cashierNonce: null });
    expect(invoke).toHaveBeenCalledWith('confirm_enrollment', { receipt, cashierNonce: null });
  });

  it.each(['fresh', 'staged'])('requires the existing admin to sign in after a %s setup restart', async setupStage => {
    vi.mocked(invoke)
      .mockResolvedValueOnce({ setupStage, anonymousEnrollment: false, account: null, nonce: null, bootstrap: false })
      .mockResolvedValueOnce({ ...signedIn(), setupStage, anonymousEnrollment: false })
      .mockResolvedValueOnce({ session_id: 'resume-session', blanco: false });
    render(<App />);
    fireEvent.change(await screen.findByLabelText('Usuario'), { target: { value: 'admin' } });
    expect(screen.queryByText('Crear administrador inicial')).toBeNull();
    expect(invoke).toHaveBeenCalledTimes(1);
    fireEvent.change(screen.getByLabelText('Contraseña'), { target: { value: 'clave' } });
    fireEvent.click(screen.getByText('Entrar'));
    await screen.findByText('resume-session');
    expect(invoke).toHaveBeenCalledWith('cashier_login', { username: 'admin', password: 'clave' });
    expect(invoke).toHaveBeenCalledWith('enrollment_session', { cashierNonce: 'session' });
    expect(mockedIpc.getStoreStatus).not.toHaveBeenCalled();
  });

  it('keeps local admin bootstrap for hardware local-test setup', async () => {
    vi.mocked(invoke).mockResolvedValueOnce({
      account: null, nonce: null, setupStage: 'hardware', bootstrap: true, offline: false, expiresAt: null, conflicts: 0,
    });
    render(<App />);
    expect(await screen.findByText('Crear administrador inicial')).toBeInTheDocument();
  });

  it('requires login, blocks privileged shortcuts offline and clears the workspace on logout', async () => {
    const anonymous = { account:null, nonce:null, bootstrap:false };
    vi.mocked(invoke).mockResolvedValueOnce(anonymous)
      .mockResolvedValueOnce({...signedIn(), offline:true, expiresAt:'2030-01-01T00:00:00Z'})
      .mockResolvedValueOnce(anonymous);
    render(<App/>);
    fireEvent.change(await screen.findByLabelText('Usuario'), {target:{value:'ana'}});
    fireEvent.change(screen.getByLabelText('Contraseña'), {target:{value:'clave'}});
    fireEvent.click(screen.getByText('Entrar'));
    await screen.findByText('Ticket de Venta Actual');
    expect(screen.queryByText('Cuentas')).toBeNull();
    fireEvent.keyDown(window, {key:'F11'});
    expect(invoke).not.toHaveBeenCalledWith('open_cash_drawer', expect.anything());
    fireEvent.click(screen.getByText('Salir / cambiar'));
    await screen.findByText('Entrar');
    expect(screen.queryByText('Ticket de Venta Actual')).toBeNull();
    expect(invoke).toHaveBeenCalledWith('cashier_logout', {cashierNonce:'session'});
  });

  it('preserves the ordered navigation slots for a history-only account', async () => {
    vi.mocked(invoke).mockResolvedValue(signedIn(['history']));
    render(<App />);
    const nav = await screen.findByRole('navigation', {name:'Navegación principal'});
    expect(within(nav).getAllByRole('button').map(button => button.textContent)).toEqual([
      'F1 Venta', 'F2 Clientes', 'F3 Productos', 'F4 Inventario',
      'F5 Corte', 'F6 Configuración', 'F7 Historial',
    ]);
    expect(within(nav).getByRole('button', {name:'F3 Productos'})).toBeDisabled();
    fireEvent.keyDown(window, {key:'F10'});
    expect(mockedIpc.reprintLastReceipt).not.toHaveBeenCalled();
    fireEvent.keyDown(window, {key:'F12'});
    expect(screen.queryByRole('dialog', {name:'Cobrar Venta'})).toBeNull();
  });

  it('dispatches authorized contextual keys and ignores removed shortcuts', async () => {
    render(<App />);

    await screen.findByText('Ticket de Venta Actual');
    await screen.findByText('Matriz Centro');

    // Add item via exact barcode scan/submit on #sales-barcode-input
    const scanInput = document.querySelector('#sales-barcode-input') as HTMLInputElement;
    fireEvent.change(scanInput, { target: { value: '7501001' } });
    fireEvent.submit(scanInput.closest('form')!);
    await waitFor(() => {
      expect(screen.getByTestId('sales-total')).toHaveTextContent('$499.00');
    });

    // INS increments selected cart line
    fireEvent.keyDown(window, { key: 'Insert' });
    expect(screen.getByTestId('sales-total')).toHaveTextContent('$499.00');
    fireEvent.click(screen.getByRole('button', {name:'+1 prenda seleccionada'}));
    expect(screen.getByTestId('sales-total')).toHaveTextContent('$998.00');

    // F12 opens checkout modal, ESC closes it
    fireEvent.keyDown(window, { key: 'F12' });
    expect(
      screen.getByRole('dialog', { name: 'Cobrar Venta' }),
    ).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(
      screen.queryByRole('dialog', { name: 'Cobrar Venta' }),
    ).not.toBeInTheDocument();

    // DEL removes selected cart line
    fireEvent.keyDown(window, { key: 'Delete' });
    expect(screen.getByTestId('sales-total')).toHaveTextContent('$0.00');

    // Verify nav tabs
    const nav = screen.getByRole('navigation', { name: 'Navegación principal' });
    expect(within(nav).getAllByRole('button').map(button => button.textContent)).toEqual([
      'F1 Venta', 'F2 Clientes', 'F3 Productos', 'F4 Inventario',
      'F5 Corte', 'F6 Configuración', 'F7 Historial',
    ]);

    // F2..F8 switch views and F1 returns
    fireEvent.keyDown(window, { key: 'F2' });
    expect(
      await screen.findByText(/Clientes \(F2 Clientes\)/i),
    ).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'F3' });
    expect(
      await screen.findByText(/\/ Modificar producto/i),
    ).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'F4' });
    expect(
      await screen.findByText(/Inventario de Sucursal \(F4 Inventario\)/i),
    ).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'F5' });
    expect(await screen.findByText(/Corte de Caja \(F5 Corte\)/i)).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'F9' });
    expect(screen.queryByRole('dialog', { name: 'Cambio de Prenda' })).toBeNull();
    fireEvent.keyDown(window, { key: 'F6' });

    fireEvent.keyDown(window, { key: 'F7' });
    expect(
      await screen.findByRole('dialog', { name: 'Historial de Ventas del Día' }),
    ).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(
      screen.queryByRole('dialog', { name: 'Historial de Ventas del Día' }),
    ).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'F8' });
    expect(screen.getByRole('button', {name:'F6 Configuración'})).toHaveClass('active');

    fireEvent.keyDown(window, { key: 'F1' });
    expect(await screen.findByText('Ticket de Venta Actual')).toBeInTheDocument();

    // F9 opens exchange modal, ESC closes it
    fireEvent.keyDown(window, { key: 'F9' });
    expect(
      screen.getByRole('dialog', { name: 'Cambio de Prenda' }),
    ).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(
      screen.queryByRole('dialog', { name: 'Cambio de Prenda' }),
    ).not.toBeInTheDocument();

    // F10 reprints once; removed shortcuts have no effect
    fireEvent.keyDown(window, { key: 'F10' });
    fireEvent.keyDown(window, { key: 'p', ctrlKey: true });
    fireEvent.keyDown(window, { key: 'F11' });

    await waitFor(() => {
      expect(mockedIpc.reprintLastReceipt).toHaveBeenCalledTimes(1);
      expect(invoke).not.toHaveBeenCalledWith('open_cash_drawer', expect.anything());
    });
  });

  it('shows read-only Apartados: N next to Existencia in F1, F3, and F4', async () => {
    render(<App />);

    // F1 Ventas
    await screen.findByText('Ticket de Venta Actual');
    await screen.findByText('Matriz Centro');
    const salesInput = document.querySelector('#sales-barcode-input') as HTMLInputElement;
    fireEvent.change(salesInput, { target: { value: '7501001' } });
    fireEvent.submit(salesInput.closest('form')!);
    await screen.findByText('Camisa Oxford Azul');
    expect(screen.getAllByText('Existencia: 12').length).toBeGreaterThan(0);
    expect(screen.getAllByText('Apartados: 3').length).toBeGreaterThan(0);

    // F3 Productos (Existencias por Sucursal table after selecting completion option)
    fireEvent.keyDown(window, { key: 'F3' });
    await screen.findByText(/\/ Modificar producto/i);
    const barcodeEl = document.querySelector('#prod-barcode') as HTMLInputElement;
    fireEvent.change(barcodeEl, { target: { value: '7501001' } });
    fireEvent.mouseDown(await screen.findByRole('option', { name: /Camisa Oxford Azul/i }));
    await screen.findByText('Existencias por Sucursal');
    const storeRow = screen.getByText('Matriz Centro', { selector: 'td' }).closest('tr')!;
    expect(within(storeRow).getByText('12')).toBeInTheDocument();
    expect(within(storeRow).getByText('3')).toBeInTheDocument();

    // F4 Inventario
    fireEvent.keyDown(window, { key: 'F4' });
    await screen.findByText(/Inventario de Sucursal/i);
    await waitFor(() => {
      expect(screen.getByText('Existencia: 12')).toBeInTheDocument();
      expect(screen.getByText('Apartados: 3')).toBeInTheDocument();
    });
  });

  it('shows persistent >60d overdue banner and jumps to F2 Clientes', async () => {
    mockedIpc.getOverdue60dLayaways.mockResolvedValue([OVERDUE_LAYAWAY]);
    render(<App />);

    const banner = await screen.findByRole('alert');
    expect(banner).toHaveTextContent('Apartados vencidos (>60 días): 1');

    fireEvent.click(screen.getByRole('button', { name: /Ver en F2 Clientes/i }));
    expect(
      await screen.findByText(/Clientes \(F2 Clientes\)/i),
    ).toBeInTheDocument();
    expect(await screen.findByText('AP-001')).toBeInTheDocument();
  });

  it('enforces PIN gate on no-receipt F9 Cambio and allows receipted exchange directly', async () => {
    mockedIpc.previewExchange.mockResolvedValue({
      requiresPin: true,
      returnCreditCents: 49900,
      replacementTotalCents: 69900,
      netDueCents: 20000,
    });
    mockedIpc.verifyExchangePin.mockResolvedValue({
      valid: true,
      supervisorName: 'Ana Supervisor',
    });
    mockedIpc.completeExchange.mockResolvedValue({
      exchangeId: 'ex-1',
      folio: 'C-001',
      returnCreditCents: 49900,
      replacementTotalCents: 69900,
      netDueCents: 20000,
    });

    vi.mocked(invoke).mockResolvedValue(signedIn(routine));
    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    fireEvent.keyDown(window, { key: 'F9' });

    await screen.findByRole('dialog', { name: 'Cambio de Prenda' });
    const returnBtns = await screen.findAllByRole('button', { name: '+ Devuelve' });
    const replaceBtns = await screen.findAllByRole('button', { name: '+ Lleva' });
    fireEvent.click(returnBtns[0]);
    fireEvent.click(replaceBtns[1]);

    fireEvent.click(screen.getByRole('button', { name: 'Calcular Vista Previa' }));
    await waitFor(() => expect(mockedIpc.previewExchange).toHaveBeenCalledTimes(1));

    const confirmBtn = screen.getByRole('button', { name: 'Confirmar Cambio' });
    expect(confirmBtn).toBeDisabled();

    fireEvent.change(screen.getByLabelText('PIN de supervisor'), {
      target: { value: '1234' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Verificar PIN' }));

    await screen.findByText(/PIN autorizado: Ana Supervisor/i);
    expect(screen.getAllByText(/PIN autorizado/i)).toHaveLength(1);
    expect(confirmBtn).toBeEnabled();

    fireEvent.click(confirmBtn);
    await waitFor(() => expect(mockedIpc.completeExchange).toHaveBeenCalledTimes(1));

    // Now test receipted exchange proceeds directly without PIN
    mockedIpc.previewExchange.mockResolvedValueOnce({
      requiresPin: false,
      returnCreditCents: 49900,
      replacementTotalCents: 49900,
      netDueCents: 0,
    });

    fireEvent.keyDown(window, { key: 'F9' });
    await screen.findByRole('dialog', { name: 'Cambio de Prenda' });
    fireEvent.change(screen.getByLabelText(/Folio \/ ID de Ticket Original/i), {
      target: { value: 'V-100' },
    });
    const returnBtns2 = await screen.findAllByRole('button', { name: '+ Devuelve' });
    fireEvent.click(returnBtns2[0]);
    fireEvent.click(screen.getByRole('button', { name: 'Calcular Vista Previa' }));

    const confirmBtn2 = await screen.findByRole('button', {
      name: 'Confirmar Cambio',
    });
    await waitFor(() => expect(confirmBtn2).toBeEnabled());
    fireEvent.click(confirmBtn2);
    await waitFor(() => expect(mockedIpc.completeExchange).toHaveBeenCalledTimes(2));
  });

  it('locks F4 adjustments without the grant and allows them with it', async () => {
    setupDefaultMocks(SATELLITE_STATUS);
    vi.mocked(invoke).mockResolvedValueOnce(signedIn(routine));
    const { unmount } = render(<App />);

    await screen.findByText('Sucursal Norte');
    const nav = screen.getByRole('navigation', {name: 'Navegación principal'});
    expect(within(nav).getAllByRole('button').map(button => button.textContent)).toEqual([
      'F1 Venta', 'F2 Clientes', 'F3 Productos', 'F4 Inventario',
      'F5 Corte', 'F6 Configuración', 'F7 Historial',
    ]);
    fireEvent.keyDown(window, { key: 'F10' });
    expect(mockedIpc.reprintLastReceipt).not.toHaveBeenCalled();
    fireEvent.keyDown(window, { key: 'F4' });
    expect(
      await screen.findByText(/Solo lectura. Solicita permiso/i),
    ).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Ajustar' })).not.toBeInTheDocument();
    unmount();

    // Master mode allows adjustment
    setupDefaultMocks(MASTER_STATUS);
    mockedIpc.adjustInventory.mockResolvedValue({
      ...SAMPLE_PRODUCTS[0],
      stockQty: 15,
    });

    render(<App />);
    await screen.findByText('Matriz Centro');
    fireEvent.keyDown(window, { key: 'F4' });

    const adjustButtons = await screen.findAllByRole('button', { name: 'Ajustar' });
    fireEvent.click(adjustButtons[0]);
    fireEvent.change(screen.getByLabelText(/Delta/i), { target: { value: '3' } });
    fireEvent.click(screen.getByRole('button', { name: 'Aplicar Ajuste' }));

    await waitFor(() => {
      expect(mockedIpc.adjustInventory).toHaveBeenCalledWith(
        expect.objectContaining({ productId: 'prod-1', deltaQty: 3 }),
      );
    });
  });

  it('does not expose profile or seed replacement in configuration', async () => {
    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    fireEvent.keyDown(window, { key: 'F6' });
    expect(screen.queryByLabelText(/Seleccionar store-profile/i)).toBeNull();
    expect(document.querySelector('#cfg-seed-db-file')).toBeNull();
  });

  it('renders zero grocery terms anywhere in the UI', async () => {
    const { container } = render(<App />);
    await screen.findByText('Ticket de Venta Actual');

    const tabs: Array<string> = ['F1', 'F2', 'F3', 'F4', 'F5', 'F6', 'F7', 'F8', 'F9'];
    const forbidden = /(b[aá]scula|granel|caducidad|recarga)/i;

    for (const key of tabs) {
      fireEvent.keyDown(window, { key });
      await waitFor(() => {
        expect(container.textContent ?? '').not.toMatch(forbidden);
      });
    }
  });

  it('Suite 1: resets 5000ms notice timeout even on repeated reprint-empty message', async () => {
    mockedIpc.reprintLastReceipt.mockResolvedValue({
      reprinted: false,
      ticketId: null,
    });
    render(<App />);
    await screen.findByText('Ticket de Venta Actual');

    vi.useFakeTimers();
    try {
      await act(async () => {
        fireEvent.keyDown(window, { key: 'F10' });
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(document.querySelector('.notice-banner')).toHaveTextContent(
        'No hay ticket reciente para reimprimir.',
      );

      await act(async () => {
        vi.advanceTimersByTime(3000);
      });
      expect(document.querySelector('.notice-banner')).toHaveTextContent(
        'No hay ticket reciente para reimprimir.',
      );

      // Trigger identical notice again; timer should reset to 5000ms
      await act(async () => {
        fireEvent.keyDown(window, { key: 'F10' });
        await Promise.resolve();
        await Promise.resolve();
      });

      await act(async () => {
        vi.advanceTimersByTime(3000);
      });
      expect(document.querySelector('.notice-banner')).toHaveTextContent(
        'No hay ticket reciente para reimprimir.',
      );

      await act(async () => {
        vi.advanceTimersByTime(2500);
      });
      expect(document.querySelector('.notice-banner')).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it('Suite 2: ClientsView creates client, opens layaway with voucher/ref, records payment, and cancels inline', async () => {
    mockedIpc.createClient.mockResolvedValue({
      id: 'cli-2',
      name: 'Juan Pérez',
      phone: '5559998888',
      notes: 'VIP',
    });
    mockedIpc.openLayaway.mockResolvedValue({
      ...OVERDUE_LAYAWAY,
      id: 'lay-2',
      folio: 'AP-002',
    });
    mockedIpc.recordLayawayPayments.mockResolvedValue({
      ...OVERDUE_LAYAWAY,
      paidCents: 60000,
      balanceCents: 40000,
    });
    mockedIpc.getLayawayDetail.mockResolvedValue({
      layaway: OVERDUE_LAYAWAY,
      payments: [],
      stockAlreadyDeducted: false,
      missingItemsHistory: false,
      missingVariantSnapshots: false,
      clientRecordDeleted: false,
    });

    const { container } = render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    fireEvent.keyDown(window, { key: 'F2' });
    await screen.findByText(/Clientes \(F2 Clientes\)/i);

    // Create client
    fireEvent.click(screen.getByRole('button', { name: '+ Nuevo Cliente' }));
    fireEvent.change(container.querySelector('#client-name')!, {
      target: { value: 'Juan Pérez' },
    });
    fireEvent.change(container.querySelector('#client-phone')!, {
      target: { value: '5559998888' },
    });
    fireEvent.change(container.querySelector('#client-notes')!, {
      target: { value: 'VIP' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Guardar Cliente' }));

    await waitFor(() => {
      expect(mockedIpc.createClient).toHaveBeenCalledWith({
        name: 'Juan Pérez',
        phone: '5559998888',
        notes: 'VIP',
      });
    });

    // Open layaway with voucher + reference via LayawayPaymentModal
    const selectButtons = await screen.findAllByRole('button', {
      name: 'Seleccionar',
    });
    fireEvent.click(selectButtons[0]);
    const addProductButtons = await screen.findAllByRole('button', {
      name: 'Agregar',
    });
    fireEvent.click(addProductButtons[0]);

    fireEvent.click(screen.getByRole('button', { name: 'Abrir Apartado' }));
    const openDialog = await screen.findByRole('dialog');
    fireEvent.change(openDialog.querySelector('#layaway-modal-intended')!, {
      target: { value: '100' },
    });
    fireEvent.click(within(openDialog).getByRole('radio', { name: 'VALETODO' }));
    fireEvent.change(openDialog.querySelector('#layaway-modal-reference')!, {
      target: { value: 'VALE-01' },
    });
    fireEvent.click(
      within(openDialog).getByRole('button', { name: 'Confirmar Anticipo' }),
    );

    await waitFor(() => {
      expect(mockedIpc.openLayaway).toHaveBeenCalledWith({
        input: expect.objectContaining({
          clientId: 'cli-1',
          depositCents: 10000,
          paymentMethod: 'voucher',
          reference: 'VALE-01',
        }),
      });
    });

    // Pay layaway via LayawayPaymentModal
    const abonarButtons = await screen.findAllByRole('button', { name: 'Abonar' });
    fireEvent.click(abonarButtons[0]);
    const payDialog = await screen.findByRole('dialog');
    fireEvent.change(payDialog.querySelector('#layaway-modal-intended')!, {
      target: { value: '200' },
    });
    fireEvent.click(within(payDialog).getByRole('radio', { name: 'Tarjeta' }));
    fireEvent.change(payDialog.querySelector('#layaway-modal-reference')!, {
      target: { value: 'TARJ-12' },
    });
    fireEvent.click(
      within(payDialog).getByRole('button', { name: 'Confirmar Abono' }),
    );

    await waitFor(() => {
      expect(mockedIpc.recordLayawayPayments).toHaveBeenCalledWith(
        expect.objectContaining({
          layawayId: 'lay-1',
          mode: 'abono',
          payments: [
            expect.objectContaining({
              method: 'card',
              amountCents: 20000,
              reference: 'TARJ-12',
            }),
          ],
        }),
      );
    });

    // Cancel layaway via modal confirmation
    const cancelButtons = await screen.findAllByRole('button', {
      name: 'Eliminar / Cancelar',
    });
    fireEvent.click(cancelButtons[0]);
    const confirmCancelBtn = await screen.findByRole('button', {
      name: 'Confirmar Cancelación',
    });
    await waitFor(() => {
      expect(confirmCancelBtn).toBeEnabled();
    });
    fireEvent.click(confirmCancelBtn);

    await waitFor(() => {
      expect(mockedIpc.cancelLayaway).toHaveBeenCalledWith({
        layawayId: 'lay-1',
      });
    });
  });

  it('Suite 3: HistoryView opens via Historial button and F7, defaults date to todayLocalIso, and loads sale detail with Ref', async () => {
    const now = new Date();
    const expectedToday = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(now.getDate()).padStart(2, '0')}`;

    render(<App />);
    await screen.findByText('Ticket de Venta Actual');

    fireEvent.click(within(screen.getByRole('main')).getByRole('button', { name: /Historial/i }));
    await screen.findByRole('dialog', { name: 'Historial de Ventas del Día' });

    const dateInput = screen.getByLabelText('Fecha del historial') as HTMLInputElement;
    expect(dateInput.value).toBe(expectedToday);

    const saleRow = await screen.findByText('V-100');
    fireEvent.click(saleRow);

    await waitFor(() => {
      expect(mockedIpc.getSaleDetail).toHaveBeenCalledWith({ ticketId: 't-1' });
    });
    expect(await screen.findByText(/· Ref: AUTH-999/)).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(
      screen.queryByRole('dialog', { name: 'Historial de Ventas del Día' }),
    ).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'F7' });
    expect(
      await screen.findByRole('dialog', { name: 'Historial de Ventas del Día' }),
    ).toBeInTheDocument();
  });

  it('Suite 4: SalesView checkout auto-fills remainingCents for card/voucher and submits partial payments', async () => {
    mockedIpc.createSale.mockResolvedValue({
      ticketId: 't-new',
      folio: 'V-101',
      createdAt: '2026-12-14T13:00:00Z',
      totalCents: 49900,
      payments: [],
      items: [],
      printed: true,
    });

    const { container } = render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    await screen.findByText('Matriz Centro');

    const salesInput = container.querySelector('#sales-barcode-input') as HTMLInputElement;
    fireEvent.change(salesInput, { target: { value: '7501001' } });
    fireEvent.submit(salesInput.closest('form')!);
    await waitFor(() => {
      expect(screen.getByTestId('sales-total')).toHaveTextContent('$499.00');
    });

    fireEvent.keyDown(window, { key: 'F12' });
    await screen.findByRole('dialog', { name: 'Cobrar Venta' });

    const methodGroup = screen.getByRole('radiogroup', { name: 'Método de pago' });
    fireEvent.click(within(methodGroup).getByRole('radio', { name: 'Tarjeta' }));

    const amountEl = container.querySelector('#checkout-amount') as HTMLInputElement;
    expect(Number(amountEl.value)).toBe(499);
    const refEl = container.querySelector('#checkout-reference') as HTMLInputElement;
    expect(refEl).toBeInTheDocument();

    fireEvent.change(amountEl, { target: { value: '200' } });
    fireEvent.change(refEl, { target: { value: 'CARD-1' } });
    fireEvent.click(screen.getByRole('button', { name: '+ Agregar pago parcial' }));

    fireEvent.click(within(methodGroup).getByRole('radio', { name: 'VALETODO' }));
    expect(Number((container.querySelector('#checkout-amount') as HTMLInputElement).value)).toBe(299);
    fireEvent.change(container.querySelector('#checkout-reference')!, {
      target: { value: 'VALE-2' },
    });
    fireEvent.click(screen.getByRole('button', { name: '+ Agregar pago parcial' }));

    fireEvent.click(screen.getByRole('button', { name: 'Confirmar Cobro' }));
    await waitFor(() => {
      expect(mockedIpc.createSale).toHaveBeenCalledWith({
        input: expect.objectContaining({
          printReceipt: true,
          payments: [
            { method: 'card', amountCents: 20000, tenderedCents: 20000, reference: 'CARD-1' },
            { method: 'voucher', amountCents: 29900, tenderedCents: 29900, reference: 'VALE-2' },
          ],
        }),
      });
    });
  });

  it('Suite 5: SalesView zero-stock modal calls quickAddZeroStock and adds 1 unit to cart', async () => {
    const zeroProduct: ProductStockDto = {
      ...SAMPLE_PRODUCTS[0],
      id: 'prod-zero',
      name: 'Chamarra Agotada',
      barcode: '7509999',
      stockQty: 0,
      apartadosQty: 0,
    };
    mockedIpc.searchProducts.mockResolvedValue([zeroProduct]);
    mockedIpc.completeProducts.mockResolvedValue({
      items: [zeroProduct],
      totalMatches: 1,
      truncated: false,
      exactBarcodeMatch: zeroProduct,
      commonPrefix: null,
      uniqueProduct: true,
    });
    mockedIpc.quickAddZeroStock.mockResolvedValue({
      ...zeroProduct,
      stockQty: 5,
    });

    const { container } = render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    await screen.findByText('Matriz Centro');

    const scanInput = container.querySelector('#sales-barcode-input') as HTMLInputElement;
    fireEvent.change(scanInput, { target: { value: '7509999' } });
    fireEvent.submit(scanInput.closest('form')!);
    await screen.findByRole('dialog', {
      name: 'Sin existencia — Alta rápida temporal',
    });

    fireEvent.change(container.querySelector('#zero-stock-qty')!, {
      target: { value: '5' },
    });
    fireEvent.click(
      screen.getByRole('button', { name: 'Ingresar y Agregar al Ticket' }),
    );

    await waitFor(() => {
      expect(mockedIpc.quickAddZeroStock).toHaveBeenCalledWith({
        productId: 'prod-zero',
        qty: 5,
      });
    });
    expect(screen.getByTestId('sales-total')).toHaveTextContent('$499.00');
  });

  it('Suite 6: CatalogView hides #prod-sku, loads store inventories on selection (no blur auto-load), and enforces catalog vs price permissions', async () => {
    const { container, unmount } = render(<App />);
    await screen.findByText('Ticket de Venta Actual');

    fireEvent.keyDown(window, { key: 'F3' });
    await screen.findByText(/\/ Modificar producto/i);

    expect(container.querySelector('#prod-sku')).toBeNull();
    expect(screen.getByLabelText('Código o nombre de producto')).toBeInTheDocument();
    expect(
      screen.getByText(/Nueva Prenda \/ Modificar producto/i),
    ).toBeInTheDocument();
    expect((container.querySelector('#prod-size') as HTMLInputElement).value).toBe('');
    expect((container.querySelector('#prod-color') as HTMLInputElement).value).toBe('');
    expect((container.querySelector('#prod-price') as HTMLInputElement).type).toBe('text');
    expect((container.querySelector('#prod-cost') as HTMLInputElement).type).toBe('text');
    expect(
      screen.getByRole('button', { name: 'Guardar Prenda' }),
    ).toBeInTheDocument();

    const barcodeInput = container.querySelector('#prod-barcode') as HTMLInputElement;
    fireEvent.change(barcodeInput, { target: { value: '7501001' } });
    // Blur must not auto-load existing product anymore
    fireEvent.blur(barcodeInput);
    expect(mockedIpc.listProductStoreInventories).not.toHaveBeenCalled();

    // Selecting from completion dropdown loads the product
    fireEvent.focus(barcodeInput);
    fireEvent.change(barcodeInput, { target: { value: '750100' } });
    fireEvent.change(barcodeInput, { target: { value: '7501001' } });
    fireEvent.mouseDown(
      await screen.findByRole('option', { name: /Camisa Oxford Azul/i }),
    );

    await waitFor(() => {
      expect(mockedIpc.listProductStoreInventories).toHaveBeenCalledWith({
        productId: 'prod-1',
      });
    });
    expect(
      await screen.findByRole('button', { name: 'Actualizar Prenda' }),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/Actualizar Prenda \/ Modificar producto/i),
    ).toBeInTheDocument();
    expect(screen.getAllByText(/Prenda existente encontrada/i)).toHaveLength(1);
    expect(await screen.findByText('Existencias por Sucursal')).toBeInTheDocument();
    expect(
      screen.getAllByRole('button', { name: 'Ajustar' }).length,
    ).toBeGreaterThan(0);

    const invCallsBeforeReblur = mockedIpc.listProductStoreInventories.mock.calls.length;
    fireEvent.blur(barcodeInput);
    expect(mockedIpc.listProductStoreInventories).toHaveBeenCalledTimes(invCallsBeforeReblur);
    expect(screen.getAllByText(/Prenda existente encontrada/i)).toHaveLength(1);

    unmount();

    // Satellite mode
    setupDefaultMocks(SATELLITE_STATUS);
    vi.mocked(invoke).mockResolvedValueOnce(signedIn(['checkout','prices']));
    const satRender = render(<App />);
    await satRender.findByText('Sucursal Norte');
    fireEvent.keyDown(window, { key: 'F3' });
    await satRender.findByText(/\/ Modificar producto/i);

    const nameInput = satRender.container.querySelector('#prod-name') as HTMLInputElement;
    fireEvent.focus(nameInput);
    fireEvent.change(nameInput, { target: { value: 'Camisa Oxford Azul' } });
    fireEvent.mouseDown(
      await satRender.findByRole('option', { name: /Camisa Oxford Azul/i }),
    );

    await waitFor(() => {
      expect(mockedIpc.listProductStoreInventories).toHaveBeenCalledWith({
        productId: 'prod-1',
      });
    });
    expect(
      await satRender.findByRole('button', { name: 'Actualizar Precio' }),
    ).toBeInTheDocument();
    expect(
      satRender.getByText(/Actualizar Precio \/ Modificar producto/i),
    ).toBeInTheDocument();
    expect(
      await satRender.findByText('Existencias por Sucursal'),
    ).toBeInTheDocument();
    expect(
      satRender.queryByRole('button', { name: 'Ajustar' }),
    ).not.toBeInTheDocument();
    expect(satRender.getAllByText(/Prenda existente encontrada/i)).toHaveLength(1);

    satRender.unmount();

    // Selecting a suggestion via mouseDown + blur must fire onNotify only once
    const onNotify = vi.fn();
    const directRender = render(
      <CatalogView storeStatus={MASTER_STATUS} onNotify={onNotify} />,
    );
    const directBarcode = directRender.container.querySelector('#prod-barcode') as HTMLInputElement;
    fireEvent.focus(directBarcode);
    fireEvent.change(directBarcode, { target: { value: '7501001' } });
    const suggestionOpt = await directRender.findByRole('option', {
      name: /Camisa Oxford Azul/i,
    });
    fireEvent.mouseDown(suggestionOpt);
    fireEvent.blur(directBarcode);
    await waitFor(() => {
      expect(onNotify).toHaveBeenCalledWith(
        'Prenda existente encontrada — modo actualización',
      );
    });
    expect(onNotify).toHaveBeenCalledTimes(1);
  });

  it('Suite 7: InventoryView switches store in Master mode and supports barcode scan -> qty focus -> adjustInventory', async () => {
    mockedIpc.adjustInventory.mockResolvedValue({
      ...SAMPLE_PRODUCTS[0],
      stockQty: 16,
    });

    const { container } = render(<App />);
    await screen.findByText('Ticket de Venta Actual');

    fireEvent.keyDown(window, { key: 'F4' });
    await screen.findByText(/Inventario de Sucursal \(F4 Inventario\)/i);
    await screen.findByText('Camisa Oxford Azul');

    const storeSelect = container.querySelector('#inv-store-select') as HTMLSelectElement;
    expect(storeSelect).toBeInTheDocument();
    fireEvent.change(storeSelect, { target: { value: 'suc-sat-1' } });

    await waitFor(() => {
      expect(mockedIpc.listInventory).toHaveBeenCalledWith(
        expect.objectContaining({ storeId: 'suc-sat-1' }),
      );
    });
    await screen.findByText('Camisa Oxford Azul');

    const scanBarcode = container.querySelector('#inv-scan-barcode') as HTMLInputElement;
    const scanQty = container.querySelector('#inv-scan-qty') as HTMLInputElement;
    fireEvent.change(scanBarcode, { target: { value: '7501001' } });
    fireEvent.keyDown(scanBarcode, { key: 'Enter' });

    await waitFor(() => {
      expect(document.activeElement).toBe(scanQty);
    });

    fireEvent.change(scanQty, { target: { value: '4' } });
    fireEvent.keyDown(scanQty, { key: 'Enter' });

    await waitFor(() => {
      expect(mockedIpc.adjustInventory).toHaveBeenCalledWith({
        productId: 'prod-1',
        storeId: 'suc-sat-1',
        deltaQty: 4,
        reason: 'Ingreso por escaneo',
      });
    });
  });

  it('Suite 8: CorteView renders combined total and method cards including VALETODO', async () => {
    render(<App />);
    await screen.findByText('Ticket de Venta Actual');

    fireEvent.keyDown(window, { key: 'F5' });
    await screen.findByText(/Corte de Caja \(F5 Corte\)/i);

    expect(await screen.findByText('Total cobrado (Ventas + Apartados)')).toBeInTheDocument();
    const methodRegion = screen.getByRole('region', { name: 'Cobros por método de pago' });
    const voucherCard = within(methodRegion).getByTestId('corte-method-voucher');
    expect(within(voucherCard).getByText('VALETODO')).toBeInTheDocument();
    expect(within(voucherCard).getByText('$150.00')).toBeInTheDocument();
  });

  it('does not infer setup eligibility from an empty database', async () => {
    setupDefaultMocks({ ...MASTER_STATUS, hasSyncToken: false });
    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    expect(screen.queryByRole('region', { name: 'Configuración inicial' })).toBeNull();
  });

  it('ConfigView imports store credentials, sync config, and updates supervisor PIN', async () => {
    const onStatusUpdated = vi.fn();
    const onNotify = vi.fn();

    mockedIpc.importSeedDatabase.mockResolvedValue({
      ...MASTER_STATUS,
      storeName: 'Sucursal Semilla',
    });
    mockedIpc.importStoreCredentials.mockResolvedValue({
      ...MASTER_STATUS,
      hasSyncToken: true,
      serverUrl: 'https://100.64.0.20:8443',
    });
    mockedIpc.updateSyncConfig.mockResolvedValue({
      ...MASTER_STATUS,
      serverUrl: 'https://100.64.0.30:8443',
      hasSyncToken: true,
    });
    mockedIpc.updateSupervisorPin.mockResolvedValue(MASTER_STATUS);

    const { container } = render(
      <Grants.Provider value={Object.keys(labels) as Grant[]}>
        <ConfigView
          storeStatus={{ ...MASTER_STATUS, hasSyncToken: false, serverUrl: '' }}
          onStatusUpdated={onStatusUpdated}
          onNotify={onNotify}
        />
      </Grants.Provider>,
    );

    // 2. Store credentials JSON import
    const credsInput = container.querySelector('#cfg-credentials-file') as HTMLInputElement;
    const credsPayload = '{"store_id":"suc-master","bearer_token":"tok-123"}';
    const credsFile = new File([credsPayload], 'store-credentials.json', {
      type: 'application/json',
    });
    Object.defineProperty(credsFile, 'text', {
      value: async () => credsPayload,
    });
    fireEvent.change(credsInput, { target: { files: [credsFile] } });

    await waitFor(() => {
      expect(mockedIpc.importStoreCredentials).toHaveBeenCalledWith({
        credentialsJson: credsPayload,
      });
    });
    expect(onNotify).toHaveBeenCalledWith(
      'Credenciales de sincronización importadas.',
    );

    // 3. Sync config form
    fireEvent.change(container.querySelector('#cfg-server-url') as HTMLInputElement, {
      target: { value: 'https://100.64.0.30:8443' },
    });
    fireEvent.change(container.querySelector('#cfg-sync-token') as HTMLInputElement, {
      target: { value: 'tok-updated' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Guardar Sync' }));

    await waitFor(() => {
      expect(mockedIpc.updateSyncConfig).toHaveBeenCalledWith({
        serverUrl: 'https://100.64.0.30:8443',
        syncToken: 'tok-updated',
      });
    });
    expect(onNotify).toHaveBeenCalledWith(
      'Configuración de sincronización guardada.',
    );

    // 4. Supervisor PIN form
    const newPinLabel = screen.getByText(/^Nuevo PIN/i);
    const confirmPinLabel = screen.getByText(/^Confirmar nuevo PIN/i);
    expect(
      newPinLabel.compareDocumentPosition(confirmPinLabel) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    fireEvent.change(container.querySelector('#cfg-confirm-pin') as HTMLInputElement, {
      target: { value: '5678' },
    });
    fireEvent.change(container.querySelector('#cfg-new-pin') as HTMLInputElement, {
      target: { value: '5678' },
    });
    fireEvent.change(
      container.querySelector('#cfg-supervisor-name') as HTMLInputElement,
      { target: { value: 'Gerente Turno' } },
    );
    fireEvent.click(screen.getByRole('button', { name: 'Actualizar PIN' }));

    await waitFor(() => {
      expect(mockedIpc.updateSupervisorPin).toHaveBeenCalledWith({
        confirmPin: '5678',
        newPin: '5678',
        supervisorName: 'Gerente Turno',
      });
    });
    expect(onNotify).toHaveBeenCalledWith('PIN de supervisor actualizado.');
  });

  it('Suite 11: Accounts reconciles conflicts (approve_apply & dismiss), reloads list, and calls refresh', async () => {
    const refresh = vi.fn();
    const close = vi.fn();
    const confirmSpy = vi.spyOn(window, 'confirm').mockReturnValue(true);
    vi.mocked(invoke).mockImplementation(async (cmd) => (cmd === 'cashier_list' ? [] : undefined));
    mockedIpc.listPendingConflicts
      .mockResolvedValueOnce([
        { eventId: 'evt-1', reason: 'stock_conflict', storeId: 'suc-sat-1', actorId: 'ana', eventType: 'sale', occurredAt: '2026-12-20T10:00:00Z' },
        { eventId: 'evt-2', reason: 'price_mismatch', storeId: 'suc-sat-2', actorId: 'luis', eventType: 'price_update', occurredAt: '2026-12-20T11:00:00Z' },
      ])
      .mockResolvedValueOnce([
        { eventId: 'evt-2', reason: 'price_mismatch', storeId: 'suc-sat-2', actorId: 'luis', eventType: 'price_update', occurredAt: '2026-12-20T11:00:00Z' },
      ])
      .mockResolvedValueOnce([]);
    mockedIpc.resolveConflict.mockResolvedValue(undefined);

    render(<Accounts initialTab="conflicts" close={close} refresh={refresh} />);
    await waitFor(() => expect(screen.getByText('evt-1')).toBeInTheDocument());

    fireEvent.change(screen.getByLabelText('Nota para evt-1'), { target: { value: 'Verificado' } });
    fireEvent.click(screen.getAllByRole('button', { name: 'Aprobar y aplicar' })[0]);
    await waitFor(() => expect(mockedIpc.resolveConflict).toHaveBeenCalledWith({
      eventId: 'evt-1', action: 'approve_apply', note: 'Verificado',
    }));
    expect(refresh).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(screen.queryByText('evt-1')).not.toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Descartar' }));
    await waitFor(() => expect(mockedIpc.resolveConflict).toHaveBeenCalledWith({
      eventId: 'evt-2', action: 'dismiss',
    }));
    expect(refresh).toHaveBeenCalledTimes(2);
    await waitFor(() => expect(screen.getByText('No hay eventos en revisión.')).toBeInTheDocument());
    confirmSpy.mockRestore();
  });

  it('Suite 12: ExchangeModal and RestockQueuePanel show unknown stock and accurate ticketed PIN message', async () => {
    mockedIpc.searchProducts.mockResolvedValue([{ ...SAMPLE_PRODUCTS[0], stockKnown: false }]);
    mockedIpc.previewExchange.mockResolvedValue({
      returnCreditCents: 49900,
      replacementTotalCents: 49900,
      netDueCents: 0,
      requiresPin: true,
    });
    render(<Grants.Provider value={routine}><ExchangeModal open onClose={vi.fn()} cashierName="Ana" onNotify={vi.fn()} onExchangeCompleted={vi.fn()} /></Grants.Provider>);
    await waitFor(() => expect(screen.getByText('Existencia: sin dato')).toBeInTheDocument());
    fireEvent.change(screen.getByLabelText(/Folio \/ ID de Ticket Original/i), { target: { value: 'T-100' } });
    fireEvent.click(screen.getByRole('button', { name: '+ Devuelve' }));
    fireEvent.click(screen.getByRole('button', { name: 'Calcular Vista Previa' }));
    await waitFor(() => expect(screen.getByText('Este cambio requiere autorización con PIN de supervisor.')).toBeInTheDocument());

    mockedIpc.getRestockPreferences.mockResolvedValue({ pinnedStoreId: 'suc-sat-1' });
    mockedIpc.getRestockQueue.mockResolvedValue({
      storeId: 'suc-sat-1',
      storeName: 'Sucursal Norte',
      cutoffUtc: '2026-12-20T00:00:00Z',
      refreshedAtUtc: '2026-12-20T12:00:00Z',
      totalPendingQty: 1,
      offlineFallback: false,
      offlineNotice: null,
      items: [{
        productId: 'p-1', barcode: '123', sku: 'S1', name: 'Blusa', category: 'Ropa',
        color: 'Blanco', size: 'M', netSoldQty: 1, masterRestockedQty: 0,
        pendingQty: 1, currentStockQty: 0, stockKnown: false,
      }],
    });
    render(
      <Grants.Provider value={Object.keys(labels) as Grant[]}>
        <RestockQueuePanel storeStatus={MASTER_STATUS} stores={[{ id: 'suc-sat-1', code: 'NOR', name: 'Sucursal Norte', role: 'satellite', isActive: true }]} onNotify={vi.fn()} onInventoryChanged={vi.fn()} />
      </Grants.Provider>,
    );
    await waitFor(() => expect(screen.getByText('Sin dato')).toBeInTheDocument());
  });

  it('lets standard cashiers configure the printer and persist text size without exposing server settings', async () => {
    const values = new Map<string, string>();
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
    });
    mockedIpc.updatePrinterConfig.mockResolvedValue(MASTER_STATUS);
    render(<Grants.Provider value={routine}><ConfigView
      storeStatus={{...MASTER_STATUS, serverUrl: null, hasSyncToken: true}}
      onStatusUpdated={vi.fn()} onNotify={vi.fn()} />
    </Grants.Provider>);
    expect(screen.getByText('Configurado')).toBeInTheDocument();
    expect(screen.queryByLabelText('URL del Servidor Master')).toBeNull();
    expect(screen.queryByRole('button', {name:'Sincronizar Ahora'})).toBeNull();
    fireEvent.change(screen.getByLabelText('Nombre de impresora'), {target:{value:'MOCK'}});
    fireEvent.click(screen.getByRole('button', {name:'Guardar Configuración'}));
    await waitFor(() => expect(mockedIpc.updatePrinterConfig).toHaveBeenCalledWith(
      expect.objectContaining({printerName:'MOCK'}),
    ));
    fireEvent.change(screen.getByLabelText('Tamaño de texto en este equipo'), {target:{value:'150'}});
    expect(window.localStorage.getItem('pos.textScale')).toBe('150');
    expect(document.documentElement.style.getPropertyValue('--pos-text-scale')).toBe('1.5');
    fireEvent.change(screen.getByLabelText('Tamaño de texto en este equipo'), {target:{value:'100'}});
    vi.unstubAllGlobals();
  });

  it('Suite 13: ConfigView gates supervisor PIN and drawer/reprint actions by grants', () => {
    const onNotify = vi.fn();
    render(
      <Grants.Provider value={['checkout']}>
        <ConfigView storeStatus={MASTER_STATUS} onStatusUpdated={vi.fn()} onNotify={onNotify} />
      </Grants.Provider>,
    );
    expect(screen.queryByRole('button', { name: 'Actualizar PIN' })).toBeNull();
    expect(screen.queryByRole('button', { name: /Abrir Cajón|Reimprimir Ticket/ })).toBeNull();
  });

  it('discards a foreign inventory response after an admin session is downgraded', async () => {
    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    fireEvent.keyDown(window, {key:'F4'});
    await screen.findByLabelText('Sucursal destino');
    let resolveForeign!: (items: ProductStockDto[]) => void;
    mockedIpc.listInventory.mockImplementationOnce(() => new Promise(resolve => { resolveForeign = resolve; }));
    fireEvent.change(screen.getByLabelText('Sucursal destino'), {target:{value:'suc-sat-1'}});
    await waitFor(() => expect(resolveForeign).toBeDefined());
    vi.mocked(invoke).mockResolvedValue({...signedIn(routine), account:{...signedIn(routine).account, version:2}});
    fireEvent(window, new Event('focus'));
    await waitFor(() => expect(screen.queryByLabelText('Sucursal destino')).toBeNull());
    fireEvent.keyDown(window, {key:'F4'});
    await screen.findByText(/Solo lectura. Solicita permiso/);
    await act(async () => resolveForeign([{...SAMPLE_PRODUCTS[0], name:'Inventario remoto pendiente'}]));
    expect(screen.queryByText('Inventario remoto pendiente')).toBeNull();
    expect(mockedIpc.listInventory).toHaveBeenLastCalledWith(expect.objectContaining({storeId:MASTER_STATUS.storeId}));
  });

  it('Suite 14: App conflicts badge is actionable for admins and read-only for non-admins', async () => {
    mockedIpc.getStoreStatus.mockResolvedValue(MASTER_STATUS);
    mockedIpc.getOverdue60dLayaways.mockResolvedValue([]);
    mockedIpc.listPendingConflicts.mockResolvedValue([]);
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === 'cashier_status') return { ...signedIn(Object.keys(labels) as Grant[]), conflicts: 2 };
      if (cmd === 'cashier_list') return [];
      return [];
    });
    const first = render(<App />);
    const badgeBtn = await screen.findByRole('button', { name: 'En revisión: 2' });
    fireEvent.click(badgeBtn);
    await waitFor(() => expect(screen.getByRole('tab', { name: 'En revisión' })).toHaveAttribute('aria-selected', 'true'));
    first.unmount();

    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === 'cashier_status') return { ...signedIn(routine), conflicts: 2 };
      return [];
    });
    render(<App />);
    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('En revisión: 2');
    expect(screen.queryByRole('button', { name: 'En revisión: 2' })).not.toBeInTheDocument();
  });

  it('D2-A: ConfigView uses layout grid classes and preserves #cfg-* inputs for admin and cashier', () => {
    const { container, unmount } = render(
      <Grants.Provider value={Object.keys(labels) as Grant[]}>
        <ConfigView storeStatus={MASTER_STATUS} onStatusUpdated={vi.fn()} onNotify={vi.fn()} />
      </Grants.Provider>,
    );
    expect(container.querySelector('.config-layout-grid')).not.toBeNull();
    expect(container.querySelectorAll('.config-col').length).toBeGreaterThanOrEqual(2);
    expect(container.querySelector('.config-fields-grid')).not.toBeNull();
    expect(container.querySelector('#cfg-server-url')).not.toBeNull();
    expect(container.querySelector('#cfg-sync-token')).toHaveAttribute('type', 'password');
    expect(container.querySelector('#cfg-printer-name')).not.toBeNull();
    expect(container.querySelector('#cfg-text-scale')).not.toBeNull();
    unmount();

    const cashier = render(
      <Grants.Provider value={routine}>
        <ConfigView storeStatus={MASTER_STATUS} onStatusUpdated={vi.fn()} onNotify={vi.fn()} />
      </Grants.Provider>,
    );
    expect(cashier.container.querySelector('.config-layout-grid')).not.toBeNull();
    expect(cashier.container.querySelectorAll('.config-col').length).toBeGreaterThanOrEqual(2);
    expect(cashier.container.querySelector('.config-fields-grid')).not.toBeNull();
    expect(cashier.container.querySelector('#cfg-printer-name')).not.toBeNull();
    expect(cashier.container.querySelector('#cfg-text-scale')).not.toBeNull();
  });

  it('D3-B: F1-F6 focus primary inputs directly without view-focus-heading or jump button', async () => {
    mockedIpc.listClients.mockResolvedValue([]);
    mockedIpc.listLayaways.mockResolvedValue([]);
    mockedIpc.listInventory.mockResolvedValue(SAMPLE_PRODUCTS);
    mockedIpc.listSalesHistory.mockResolvedValue([]);
    mockedIpc.getCorteSummary.mockResolvedValue({
      date: '2026-12-21', salesCount: 0, salesTotalCents: 0,
      cashCents: 0, cardCents: 0, transferCents: 0, voucherCents: 0,
      layawayDepositsCents: 0, exchangesNetCents: 0, expectedDrawerCents: 0,
    });
    vi.mocked(invoke).mockImplementation(async (cmd) =>
      cmd === 'cashier_status' ? signedIn(Object.keys(labels) as Grant[]) : [],
    );

    render(<App />);
    await screen.findByText('Ticket de Venta Actual');

    const cases: Array<[string, string]> = [
      ['F2', '#client-search-input'],
      ['F3', '#prod-barcode'],
      ['F4', '#inv-scan-barcode'],
      ['F5', 'input[aria-label="Fecha del corte"]'],
      ['F6', '#cfg-text-scale'],
      ['F1', '#sales-barcode-input'],
    ];

    for (const [key, selector] of cases) {
      fireEvent.keyDown(window, { key });
      await waitFor(() => {
        const target = document.querySelector(selector);
        expect(target).not.toBeNull();
        expect(target).toHaveFocus();
      });
      expect(screen.queryByTestId('view-focus-heading')).not.toBeInTheDocument();
      expect(screen.queryByRole('button', { name: 'Ir al control principal' })).not.toBeInTheDocument();
    }

    fireEvent.keyDown(window, { key: 'F7' });
    await screen.findByRole('dialog');
    fireEvent.keyDown(window, { key: 'Escape' });
  });

  it('D4-B: omits network status pill and offline banner while keeping reconnect toast', async () => {
    let isOfflineState = true;
    mockedIpc.getStoreStatus.mockImplementation(async () => ({
      ...MASTER_STATUS,
      lastSyncError: isOfflineState ? 'timeout' : null,
    }));
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === 'cashier_status') return { ...signedIn(Object.keys(labels) as Grant[]), offline: isOfflineState };
      return [];
    });

    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    expect(screen.queryByTestId('network-status-pill')).not.toBeInTheDocument();
    expect(screen.queryByText(/Por enviar/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Local disponible/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Requiere servidor/i)).not.toBeInTheDocument();
    expect(screen.queryByTestId('offline-capabilities-banner')).not.toBeInTheDocument();

    isOfflineState = false;
    fireEvent(window, new Event('focus'));
    expect(await screen.findByText('Conexión restablecida con el servidor Master.')).toBeInTheDocument();
  });

  it('F7 Historial: ArrowDown/ArrowUp navigate rows and load detail without hijacking date input; Enter returns focus to list', async () => {
    mockedIpc.listSalesHistory.mockResolvedValue([
      {
        ticketId: 't-1',
        folio: 'V-100',
        createdAt: '2026-12-14T12:00:00Z',
        totalCents: 49900,
        itemCount: 1,
        isReadonlyArchive: false,
      },
      {
        ticketId: 't-2',
        folio: 'V-101',
        createdAt: '2026-12-14T13:00:00Z',
        totalCents: 69900,
        itemCount: 2,
        isReadonlyArchive: false,
      },
    ]);
    mockedIpc.getSaleDetail.mockImplementation(async ({ ticketId }) => ({
      ticketId,
      folio: ticketId === 't-2' ? 'V-101' : 'V-100',
      createdAt: '2026-12-14T12:00:00Z',
      cashierName: 'Cajero',
      totalCents: ticketId === 't-2' ? 69900 : 49900,
      isReadonlyArchive: false,
      items: [],
      payments: [],
    }));

    render(<HistoryView isOpen onClose={vi.fn()} onNotify={vi.fn()} />);
    await screen.findByText('V-100');

    const list = screen.getByLabelText('Lista de ventas del día');
    expect(list).toHaveFocus();

    fireEvent.keyDown(list, { key: 'ArrowDown' });
    await waitFor(() => expect(mockedIpc.getSaleDetail).toHaveBeenCalledWith({ ticketId: 't-1' }));
    expect(screen.getByText('V-100').closest('tr')).toHaveClass('selected');

    fireEvent.keyDown(list, { key: 'ArrowDown' });
    await waitFor(() => expect(mockedIpc.getSaleDetail).toHaveBeenCalledWith({ ticketId: 't-2' }));
    expect(screen.getByText('V-101').closest('tr')).toHaveClass('selected');

    fireEvent.keyDown(list, { key: 'ArrowUp' });
    await waitFor(() => expect(mockedIpc.getSaleDetail).toHaveBeenLastCalledWith({ ticketId: 't-1' }));
    expect(screen.getByText('V-100').closest('tr')).toHaveClass('selected');

    const dateInput = screen.getByLabelText('Fecha del historial');
    dateInput.focus();
    mockedIpc.getSaleDetail.mockClear();
    fireEvent.keyDown(dateInput, { key: 'ArrowDown' });
    fireEvent.keyDown(dateInput, { key: 'ArrowUp' });
    expect(mockedIpc.getSaleDetail).not.toHaveBeenCalled();
    expect(dateInput).toHaveFocus();

    fireEvent.keyDown(dateInput, { key: 'Enter' });
    expect(list).toHaveFocus();
  });

  it('F4 Inventario: Ajustar expands inline row beneath clicked row, focuses #inv-delta, and collapses on Escape, Cancelar, and re-click', async () => {
    render(
      <Grants.Provider value={Object.keys(labels) as Grant[]}>
        <InventoryView storeStatus={MASTER_STATUS} onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    await screen.findByText('Camisa Oxford Azul');
    const firstRow = screen.getByText('Camisa Oxford Azul').closest('tr')!;
    const adjustBtn = within(firstRow).getByRole('button', { name: 'Ajustar' });

    fireEvent.click(adjustBtn);
    const inlineRow = screen.getByTestId('inventory-inline-adjust-row');
    expect(firstRow.nextElementSibling).toBe(inlineRow);
    const deltaInput = document.querySelector('#inv-delta') as HTMLInputElement;
    await waitFor(() => expect(deltaInput).toHaveFocus());

    fireEvent.keyDown(deltaInput, { key: 'Escape' });
    expect(screen.queryByTestId('inventory-inline-adjust-row')).not.toBeInTheDocument();

    fireEvent.click(adjustBtn);
    expect(screen.getByTestId('inventory-inline-adjust-row')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancelar' }));
    expect(screen.queryByTestId('inventory-inline-adjust-row')).not.toBeInTheDocument();

    fireEvent.click(adjustBtn);
    expect(screen.getByTestId('inventory-inline-adjust-row')).toBeInTheDocument();
    fireEvent.click(adjustBtn);
    expect(screen.queryByTestId('inventory-inline-adjust-row')).not.toBeInTheDocument();
  });
});
