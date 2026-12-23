import { createRef, useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { ClientsView } from '../components/ClientsView';
import { CorteView } from '../components/CorteView';
import { LayawayDetailModal } from '../components/LayawayDetailModal';
import { LayawayPaymentModal } from '../components/LayawayPaymentModal';
import { PaymentMethodControl } from '../components/PaymentMethodControl';
import { SalesView } from '../components/SalesView';
import { actions, navigation } from '../lib/actions';
import * as ipc from '../lib/ipc';
import { Grants, type Grant, labels } from '../lib/session';
import type {
  CartLine,
  ClientDto,
  CorteSummaryDto,
  LayawayDetailDto,
  LayawayDto,
  PaymentMethod,
  ProductStockDto,
} from '../types/pos';

const admin = Object.keys(labels) as Grant[];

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
  getRestockQueue: vi.fn(),
  resetRestockQueue: vi.fn(),
  getRestockPreferences: vi.fn(),
  setRestockPinnedStore: vi.fn(),
  exportSalesReportCsv: vi.fn(),
  completeProducts: vi.fn(),
  completeCatalogField: vi.fn(),
  getCatalogParseVocab: vi.fn(),
  completeClients: vi.fn(),
  onCatalogUpdated: vi.fn(),
}));

const mockedIpc = vi.mocked(ipc);

const SAMPLE_PRODUCT: ProductStockDto = {
  id: 'prod-1',
  sku: 'SKU-700',
  barcode: '7501000007001',
  name: 'Botín Piel Negro',
  category: 'Calzado',
  size: '27',
  color: 'Negro',
  priceCents: 70000,
  costCents: 35000,
  active: true,
  stockQty: 10,
  apartadosQty: 1,
};

const SAMPLE_CLIENT: ClientDto = {
  id: 'cli-1',
  name: 'Ana García',
  phone: '5551234567',
  notes: null,
};

function makeLayaway(overrides: Partial<LayawayDto> = {}): LayawayDto {
  return {
    id: 'lay-1',
    folio: 'APT-0001',
    clientId: 'cli-1',
    clientName: 'Ana García',
    clientPhone: '5551234567',
    createdAt: '2026-10-01T12:00:00Z',
    daysOpen: 10,
    isOverdue60d: false,
    totalCents: 60000,
    paidCents: 0,
    balanceCents: 60000,
    status: 'open',
    closedReason: null,
    closedAt: null,
    closedByName: null,
    closedStockEffect: null,
    items: [
      {
        productId: 'prod-1',
        productName: 'Botín Piel Negro',
        barcode: '7501000007001',
        qty: 1,
        unitPriceCents: 60000,
        sizeSnapshot: '27',
        colorSnapshot: 'Negro',
      },
    ],
    ...overrides,
  };
}

function makeLayawayDetail(
  overrides: Partial<LayawayDetailDto> = {},
  layawayOverrides: Partial<LayawayDto> = {},
): LayawayDetailDto {
  return {
    layaway: makeLayaway(layawayOverrides),
    stockAlreadyDeducted: false,
    clientRecordDeleted: false,
    missingItemsHistory: false,
    missingVariantSnapshots: false,
    payments: [],
    ...overrides,
  };
}

function ControlledPaymentMethod({
  initial = 'cash',
  onChangeSpy,
}: {
  initial?: PaymentMethod;
  onChangeSpy?: (next: PaymentMethod) => void;
}) {
  const [method, setMethod] = useState<PaymentMethod>(initial);
  return (
    <div>
      <input aria-label="Monto libre" type="text" defaultValue="" />
      <PaymentMethodControl
        value={method}
        onChange={(next) => {
          setMethod(next);
          onChangeSpy?.(next);
        }}
      />
    </div>
  );
}

describe('F-key labels and SalesView action bar', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.listSalesHistory.mockResolvedValue([]);
    mockedIpc.completeProducts.mockResolvedValue({
      items: [],
      totalMatches: 0,
      truncated: false,
      exactBarcodeMatch: null,
      commonPrefix: null,
      uniqueProduct: false,
    });
  });

  it('defines expected F-key labels in actions and consecutive navigation F1-F7', () => {
    expect(actions).toEqual({
      F1: 'F1 Venta',
      F2: 'F2 Clientes',
      F3: 'F3 Productos',
      F4: 'F4 Inventario',
      F5: 'F5 Corte',
      F6: 'F6 Configuración',
      F7: 'F7 Historial',
      F8: 'F8 Pendiente',
      F9: 'F9 Cambio',
      F10: 'F10 Reimprimir',
      F11: 'F11 Descuento',
      F12: 'F12 Cobrar',
    });
    expect(navigation.map((n) => n.key)).toEqual([
      'F1',
      'F2',
      'F3',
      'F4',
      'F5',
      'F6',
      'F7',
    ]);
  });

  it('renders actions.F9, actions.F10, and actions.F12 inside SalesView', () => {
    const searchRef = createRef<HTMLInputElement | null>();
    const noop = vi.fn();
    render(
      <Grants.Provider value={admin}>
        <SalesView
          searchInputRef={searchRef}
          cart={[{ product: SAMPLE_PRODUCT, qty: 1, unitPriceCents: 70000, discountCents: 0 }]}
          selectedCartIdx={0}
          onSelectCartIdx={noop}
          onAddProduct={noop}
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
          onNotify={noop}
          onSaleCompleted={noop}
        />
      </Grants.Provider>,
    );

    expect(screen.getByRole('button', { name: actions.F9 })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: actions.F10 })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: actions.F12 })).toBeInTheDocument();
  });
});

describe('PaymentMethodControl', () => {
  it('renders radiogroup with VALETODO label, hint, active class, and wraps on arrow keys while ignoring inputs', () => {
    const onChangeSpy = vi.fn();
    render(<ControlledPaymentMethod initial="cash" onChangeSpy={onChangeSpy} />);

    const group = screen.getByRole('radiogroup');
    expect(screen.getByText('Usa ← y → para cambiar método')).toBeInTheDocument();

    const radios = within(group).getAllByRole('radio');
    expect(radios.map((r) => r.textContent?.trim())).toEqual([
      'Efectivo',
      'Tarjeta',
      'Transferencia',
      'VALETODO',
    ]);
    expect(group.textContent).not.toMatch(/\bVale\b/);

    expect(radios[0]).toHaveAttribute('aria-checked', 'true');
    expect(radios[0]).toHaveClass('is-active');

    // ArrowRight cycles cash -> card -> transfer -> voucher -> cash
    fireEvent.keyDown(group, { key: 'ArrowRight' });
    expect(radios[1]).toHaveAttribute('aria-checked', 'true');
    expect(radios[1]).toHaveClass('is-active');

    fireEvent.keyDown(group, { key: 'ArrowDown' });
    expect(radios[2]).toHaveAttribute('aria-checked', 'true');

    fireEvent.keyDown(group, { key: 'ArrowRight' });
    expect(radios[3]).toHaveAttribute('aria-checked', 'true');
    expect(radios[3]).toHaveTextContent('VALETODO');

    fireEvent.keyDown(group, { key: 'ArrowRight' });
    expect(radios[0]).toHaveAttribute('aria-checked', 'true');

    // ArrowLeft wraps cash -> voucher
    fireEvent.keyDown(group, { key: 'ArrowLeft' });
    expect(radios[3]).toHaveAttribute('aria-checked', 'true');

    // ArrowUp moves voucher -> transfer
    fireEvent.keyDown(group, { key: 'ArrowUp' });
    expect(radios[2]).toHaveAttribute('aria-checked', 'true');

    // Inside an input, arrow keys must be ignored by the control
    onChangeSpy.mockClear();
    const input = screen.getByLabelText('Monto libre');
    fireEvent.keyDown(input, { key: 'ArrowRight' });
    fireEvent.keyDown(input, { key: 'ArrowLeft' });
    expect(onChangeSpy).not.toHaveBeenCalled();
    expect(radios[2]).toHaveAttribute('aria-checked', 'true');
  });
});

describe('SalesView total parity and checkout modal', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.listSalesHistory.mockResolvedValue([]);
    mockedIpc.completeProducts.mockResolvedValue({
      items: [],
      totalMatches: 0,
      truncated: false,
      exactBarcodeMatch: null,
      commonPrefix: null,
      uniqueProduct: false,
    });
  });

  it('shares --pos-total-amount-size CSS token between .sales-total-amount and .pos-total-due-amount', async () => {
    // jsdom does not resolve CSS custom properties inside calc() via getComputedStyle,
    // so assert token parity directly against src/styles.css.
    const fsModule = 'node:fs';
    const pathModule = 'node:path';
    const { readFileSync } = (await import(/* @vite-ignore */ fsModule)) as {
      readFileSync: (path: string, encoding: 'utf8') => string;
    };
    const { resolve } = (await import(/* @vite-ignore */ pathModule)) as {
      resolve: (...paths: string[]) => string;
    };
    const cssPath = resolve(
      (import.meta as ImportMeta & { dirname: string }).dirname,
      '../styles.css',
    );
    const css = readFileSync(cssPath, 'utf8');

    expect(css).toContain(
      '--pos-total-amount-size: calc(32px * var(--pos-text-scale, 1));',
    );
    expect(css).toMatch(
      /\.sales-total-amount[\s\S]*?font-size:\s*var\(--pos-total-amount-size\)/,
    );
    expect(css).toMatch(
      /\.pos-total-due-amount[\s\S]*?font-size:\s*var\(--pos-total-amount-size\)/,
    );
  });

  it('displays matching total classes, inline breakdown arithmetic without Saldo restante KPI, and proper method focus/reference rules', async () => {
    const cart: CartLine[] = [
      { product: SAMPLE_PRODUCT, qty: 1, unitPriceCents: 70000, discountCents: 0 },
    ];
    const searchRef = createRef<HTMLInputElement | null>();
    const noop = vi.fn();

    render(
      <Grants.Provider value={admin}>
        <SalesView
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
        />
      </Grants.Provider>,
    );

    const salesTotal = screen.getByTestId('sales-total');
    expect(salesTotal).toHaveClass('sales-total-amount', 'pos-total-due-amount');
    expect(salesTotal).toHaveTextContent('$700.00');

    const dialog = screen.getByRole('dialog', { name: 'Cobrar Venta' });
    const checkoutTotalDue = within(dialog).getByTestId('checkout-total-due');
    expect(checkoutTotalDue).toHaveClass('pos-total-due-amount');
    expect(within(dialog).queryByText(/Saldo restante/i)).not.toBeInTheDocument();

    const amountInput = dialog.querySelector(
      '#checkout-amount',
    ) as HTMLInputElement;
    expect(amountInput).not.toBeNull();

    // Selecting card focuses #checkout-reference and marks label as required (*)
    const cardRadio = within(dialog).getByRole('radio', { name: 'Tarjeta' });
    fireEvent.click(cardRadio);
    const refInputCard = dialog.querySelector(
      '#checkout-reference',
    ) as HTMLInputElement;
    expect(refInputCard).not.toBeNull();
    await waitFor(() => {
      expect(document.activeElement).toBe(refInputCard);
    });
    expect(
      within(dialog).getByText('Referencia / Confirmación *'),
    ).toBeInTheDocument();

    // Selecting voucher (VALETODO) focuses #checkout-reference and marks label as required (*)
    const voucherRadio = within(dialog).getByRole('radio', {
      name: 'VALETODO',
    });
    fireEvent.click(voucherRadio);
    const refInputVoucher = dialog.querySelector(
      '#checkout-reference',
    ) as HTMLInputElement;
    await waitFor(() => {
      expect(document.activeElement).toBe(refInputVoucher);
    });
    expect(
      within(dialog).getByText('Referencia / Confirmación *'),
    ).toBeInTheDocument();

    // Selecting transfer focuses #checkout-amount and reference is optional
    const transferRadio = within(dialog).getByRole('radio', {
      name: 'Transferencia',
    });
    fireEvent.click(transferRadio);
    await waitFor(() => {
      expect(document.activeElement).toBe(amountInput);
    });
    expect(
      within(dialog).getByText('Referencia / Confirmación (opcional)'),
    ).toBeInTheDocument();

    // Add a $200.00 partial payment and verify inline arithmetic breakdown
    fireEvent.change(amountInput, { target: { value: '200' } });
    fireEvent.click(
      within(dialog).getByRole('button', { name: '+ Agregar pago parcial' }),
    );

    const breakdown = within(dialog).getByTestId('checkout-total-breakdown');
    expect(breakdown).toHaveTextContent('$700.00 − $200.00 = $500.00');
    expect(within(dialog).queryByText(/Saldo restante/i)).not.toBeInTheDocument();

    // Removing the partial removes the breakdown
    fireEvent.click(within(dialog).getByRole('button', { name: 'Quitar' }));
    expect(
      within(dialog).queryByTestId('checkout-total-breakdown'),
    ).not.toBeInTheDocument();
  });
});

describe('LayawayPaymentModal', () => {
  it('supports $600 layaway with $250 abono tendered with $500 cash -> $350 remaining and $250 change', async () => {
    const onConfirm = vi.fn().mockResolvedValue(undefined);
    const onCancel = vi.fn();

    render(
      <LayawayPaymentModal
        open={true}
        mode="abono"
        folio="APT-0600"
        customerName="Ana García"
        customerPhone="5551234567"
        totalCents={60000}
        paidCents={0}
        balanceCents={60000}
        expectedBalanceCents={60000}
        onCancel={onCancel}
        onConfirm={onConfirm}
      />,
    );

    const intendedInput = document.querySelector(
      '#layaway-modal-intended',
    ) as HTMLInputElement;
    const amountInput = document.querySelector(
      '#layaway-modal-amount',
    ) as HTMLInputElement;
    expect(intendedInput).not.toBeNull();
    expect(amountInput).not.toBeNull();

    fireEvent.change(intendedInput, { target: { value: '250' } });
    fireEvent.change(amountInput, { target: { value: '500' } });

    expect(screen.getByTestId('layaway-resulting-balance')).toHaveTextContent(
      '$350.00',
    );
    expect(screen.getByTestId('layaway-cash-change')).toHaveTextContent(
      '$250.00',
    );

    fireEvent.click(screen.getByRole('button', { name: 'Confirmar Abono' }));
    await waitFor(() => {
      expect(onConfirm).toHaveBeenCalledTimes(1);
    });
    expect(onConfirm).toHaveBeenCalledWith(
      expect.arrayContaining([
        expect.objectContaining({
          method: 'cash',
          amountCents: 25000,
          tenderedCents: 50000,
        }),
      ]),
    );
  });

  it('locks liquidation target to balanceCents and handles mixed $200 card + $500 cash on $500 -> $200 change', async () => {
    const onConfirm = vi.fn().mockResolvedValue(undefined);
    const onCancel = vi.fn();

    render(
      <LayawayPaymentModal
        open={true}
        mode="liquidation"
        folio="APT-0500"
        customerName="Luis Pérez"
        totalCents={70000}
        paidCents={20000}
        balanceCents={50000}
        expectedBalanceCents={50000}
        onCancel={onCancel}
        onConfirm={onConfirm}
      />,
    );

    expect(screen.getByTestId('layaway-liquidation-locked')).toHaveTextContent(
      '$500.00',
    );

    // Add $200 card partial payment with required reference
    fireEvent.click(screen.getByRole('radio', { name: 'Tarjeta' }));
    const amountInput = document.querySelector(
      '#layaway-modal-amount',
    ) as HTMLInputElement;
    const refInput = document.querySelector(
      '#layaway-modal-reference',
    ) as HTMLInputElement;

    fireEvent.change(amountInput, { target: { value: '200' } });
    fireEvent.change(refInput, { target: { value: 'AUTH-200' } });
    fireEvent.click(
      screen.getByRole('button', { name: '+ Agregar pago parcial' }),
    );

    expect(screen.getByRole('button', { name: 'Quitar' })).toBeInTheDocument();
    expect(screen.getByTestId('layaway-remaining-arithmetic')).toHaveTextContent(
      '$500.00 − $200.00 = $300.00',
    );

    // Switch to cash and tender $500 for remaining $300 -> $200 change
    fireEvent.click(screen.getByRole('radio', { name: 'Efectivo' }));
    const cashAmountInput = document.querySelector(
      '#layaway-modal-amount',
    ) as HTMLInputElement;
    fireEvent.change(cashAmountInput, { target: { value: '500' } });

    expect(screen.getByTestId('layaway-cash-change')).toHaveTextContent(
      '$200.00',
    );
    expect(screen.getByTestId('layaway-resulting-balance')).toHaveTextContent(
      '$0.00',
    );

    fireEvent.click(
      screen.getByRole('button', { name: 'Confirmar Liquidación' }),
    );
    await waitFor(() => {
      expect(onConfirm).toHaveBeenCalledTimes(1);
    });
    expect(onConfirm).toHaveBeenCalledWith([
      expect.objectContaining({
        method: 'card',
        amountCents: 20000,
        reference: 'AUTH-200',
      }),
      expect.objectContaining({
        method: 'cash',
        amountCents: 30000,
        tenderedCents: 50000,
      }),
    ]);
  });

  it('calls onCancel without confirming on Escape and Cancelar buttons', () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();

    render(
      <LayawayPaymentModal
        open={true}
        mode="abono"
        folio="APT-0009"
        customerName="Marta López"
        totalCents={60000}
        paidCents={0}
        balanceCents={60000}
        onCancel={onCancel}
        onConfirm={onConfirm}
      />,
    );

    fireEvent.keyDown(window, { key: 'Escape' });
    fireEvent.click(screen.getByRole('button', { name: 'ESC Cancelar' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancelar' }));

    expect(onCancel).toHaveBeenCalledTimes(3);
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it('renders stale balance conflict error in role="alert"', () => {
    render(
      <LayawayPaymentModal
        open={true}
        mode="liquidation"
        folio="APT-0012"
        customerName="Pedro Ruiz"
        totalCents={60000}
        paidCents={25000}
        balanceCents={35000}
        expectedBalanceCents={35000}
        errorMessage="El saldo cambió en otra caja. Recarga el apartado."
        onCancel={vi.fn()}
        onConfirm={vi.fn()}
      />,
    );

    expect(screen.getByRole('alert')).toHaveTextContent(
      'El saldo cambió en otra caja. Recarga el apartado.',
    );
  });
});

describe('LayawayDetailModal', () => {
  it.each([
    {
      status: 'open',
      isOverdue60d: false,
      closedReason: null,
      expectedBadge: 'Activo',
    },
    {
      status: 'open',
      isOverdue60d: true,
      closedReason: null,
      expectedBadge: 'Vencido (>60 días)',
    },
    {
      status: 'paid',
      isOverdue60d: false,
      closedReason: 'paid',
      expectedBadge: 'Liquidado',
    },
    {
      status: 'cancelled',
      isOverdue60d: false,
      closedReason: 'cancelled',
      expectedBadge: 'Cancelado',
    },
    {
      status: 'cancelled',
      isOverdue60d: true,
      closedReason: 'expired_return',
      expectedBadge: 'Devuelto a piso (>60 días)',
    },
  ])(
    'renders badge "$expectedBadge" for status=$status overdue=$isOverdue60d reason=$closedReason',
    ({ status, isOverdue60d, closedReason, expectedBadge }) => {
      const detail = makeLayawayDetail(
        {},
        {
          folio: 'APT-0777',
          status,
          isOverdue60d,
          closedReason,
          closedAt: status === 'open' ? null : '2026-12-01T15:00:00Z',
          closedByName: status === 'open' ? null : 'Cajero 1',
        },
      );

      render(
        <LayawayDetailModal
          open={true}
          detail={detail}
          loading={false}
          onClose={vi.fn()}
        />,
      );

      expect(screen.getByText('Ver prendas — APT-0777')).toBeInTheDocument();
      expect(screen.getAllByText(expectedBadge).length).toBeGreaterThanOrEqual(
        1,
      );
    },
  );

  it('renders deleted client, closure audit, no-auto-refund, missing items, and missing variants banners', () => {
    const missingItemsDetail = makeLayawayDetail(
      {
        clientRecordDeleted: true,
        missingItemsHistory: true,
        missingVariantSnapshots: false,
        payments: [],
      },
      {
        folio: 'APT-0888',
        status: 'cancelled',
        isOverdue60d: true,
        closedReason: 'expired_return',
        closedAt: '2026-12-02T10:00:00Z',
        closedByName: 'María',
        closedStockEffect: 'Sin descuento adicional',
        items: [],
      },
    );

    const { unmount } = render(
      <LayawayDetailModal
        open={true}
        detail={missingItemsDetail}
        loading={false}
        onClose={vi.fn()}
      />,
    );

    expect(
      screen.getByTestId('client-record-deleted-banner'),
    ).toBeInTheDocument();
    expect(screen.getByTestId('layaway-closure-audit')).toBeInTheDocument();
    expect(screen.getByTestId('no-auto-refund-notice')).toBeInTheDocument();
    expect(screen.getByTestId('missing-items-banner')).toBeInTheDocument();
    expect(
      screen.queryByTestId('missing-variants-banner'),
    ).not.toBeInTheDocument();

    unmount();

    const missingVariantsDetail = makeLayawayDetail({
      missingItemsHistory: false,
      missingVariantSnapshots: true,
    });

    render(
      <LayawayDetailModal
        open={true}
        detail={missingVariantsDetail}
        loading={false}
        onClose={vi.fn()}
      />,
    );

    expect(screen.getByTestId('missing-variants-banner')).toBeInTheDocument();
    expect(screen.queryByTestId('missing-items-banner')).not.toBeInTheDocument();
  });
});

describe('ClientsView cancel and expired return flows without PIN', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.listClients.mockResolvedValue([SAMPLE_CLIENT]);
    mockedIpc.completeClients.mockResolvedValue({
      items: [],
      totalMatches: 0,
      truncated: false,
      commonPrefix: null,
    });
    mockedIpc.completeProducts.mockResolvedValue({
      items: [],
      totalMatches: 0,
      truncated: false,
      exactBarcodeMatch: null,
      commonPrefix: null,
      uniqueProduct: false,
    });
    mockedIpc.cancelLayaway.mockImplementation(async ({ layawayId }) =>
      makeLayaway({ id: layawayId, folio: 'APT-1001', status: 'cancelled' }),
    );
    mockedIpc.returnExpiredLayaway.mockImplementation(async (layawayId) =>
      makeLayaway({
        id: layawayId,
        folio: 'APT-1061',
        status: 'cancelled',
        isOverdue60d: true,
        closedReason: 'expired_return',
      }),
    );
  });

  afterEach(() => {
    vi.clearAllMocks();
  });

  it('Eliminar / Cancelar fetches detail, shows no-auto-refund without PIN input, and confirms', async () => {
    const activeLayaway = makeLayaway({
      id: 'lay-cancel',
      folio: 'APT-1001',
      status: 'open',
      isOverdue60d: false,
    });
    mockedIpc.listLayaways.mockResolvedValue([activeLayaway]);
    mockedIpc.getLayawayDetail.mockResolvedValue(
      makeLayawayDetail({}, activeLayaway),
    );

    render(
      <Grants.Provider value={admin}>
        <ClientsView cashierName="Cajero" onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    const cancelBtn = await screen.findByRole('button', {
      name: 'Eliminar / Cancelar',
    });

    // D1-A: date filters removed, no "Ver prendas" row button, inline items & prices, Abonar/Liquidar, folio opens modal
    expect(document.querySelector('#layaway-date-from')).toBeNull();
    expect(document.querySelector('#layaway-date-to')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Ver prendas' })).not.toBeInTheDocument();
    expect(screen.getByText(/1× Botín Piel Negro/)).toBeInTheDocument();
    expect(screen.getByText(/Botín Piel Negro.*\$600\.00/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Abonar' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Liquidar' })).toBeInTheDocument();

    fireEvent.click(cancelBtn);

    await waitFor(() => {
      expect(mockedIpc.getLayawayDetail).toHaveBeenCalledWith('lay-cancel');
    });

    const notice = await screen.findByTestId('confirm-no-auto-refund');
    expect(notice).toHaveTextContent('Sin reembolso automático');
    expect(screen.queryByLabelText(/PIN/i)).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', { name: 'Confirmar Cancelación' }),
    );
    await waitFor(() => {
      expect(mockedIpc.cancelLayaway).toHaveBeenCalledWith({
        layawayId: 'lay-cancel',
      });
    });
  });

  it('Devolver prendas a piso fetches detail, shows no-auto-refund without PIN input, and confirms', async () => {
    const overdueLayaway = makeLayaway({
      id: 'lay-overdue',
      folio: 'APT-1061',
      status: 'open',
      daysOpen: 75,
      isOverdue60d: true,
    });
    mockedIpc.listLayaways.mockResolvedValue([overdueLayaway]);
    mockedIpc.getLayawayDetail.mockResolvedValue(
      makeLayawayDetail({}, overdueLayaway),
    );

    render(
      <Grants.Provider value={admin}>
        <ClientsView
          cashierName="Cajero"
          initialOnlyOverdue={true}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );

    const returnBtn = await screen.findByRole('button', {
      name: 'Devolver prendas a piso',
    });
    fireEvent.click(returnBtn);

    await waitFor(() => {
      expect(mockedIpc.getLayawayDetail).toHaveBeenCalledWith('lay-overdue');
    });

    const notice = await screen.findByTestId('confirm-no-auto-refund');
    expect(notice).toHaveTextContent('Sin reembolso automático');
    expect(screen.queryByLabelText(/PIN/i)).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', { name: 'Confirmar Devolución a Piso' }),
    );
    await waitFor(() => {
      expect(mockedIpc.returnExpiredLayaway).toHaveBeenCalledWith('lay-overdue');
    });
  });

  it('Cancelados y devueltos tab queries statusFilter="cancelled_all" and renders expired_return layaway', async () => {
    const expiredReturned = makeLayaway({
      id: 'lay-expired-returned',
      folio: 'AP-VENCIDO',
      status: 'cancelled',
      daysOpen: 90,
      isOverdue60d: true,
      closedReason: 'expired_return',
      closedAt: '2026-12-21T20:00:00Z',
      closedByName: 'Cajero',
      closedStockEffect: 'restored_deducted_stock',
    });
    mockedIpc.listLayaways.mockImplementation(async (filter) =>
      filter?.statusFilter === 'cancelled_all' ? [expiredReturned] : [],
    );

    render(
      <Grants.Provider value={admin}>
        <ClientsView cashierName="Cajero" onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    const cancelledTab = await screen.findByRole('tab', {
      name: 'Cancelados y devueltos',
    });
    fireEvent.click(cancelledTab);

    await waitFor(() => {
      expect(mockedIpc.listLayaways).toHaveBeenCalledWith(
        expect.objectContaining({ statusFilter: 'cancelled_all' }),
      );
    });

    expect(await screen.findByText('AP-VENCIDO')).toBeInTheDocument();
    expect(screen.getByTestId('layaway-closure-audit')).toHaveTextContent(
      'Devolución por vencimiento (>60 días)',
    );
    expect(screen.getByTestId('layaway-closure-audit')).toHaveTextContent('Cajero');
  });

  it('clicking layaway folio opens LayawayDetailModal', async () => {
    const activeLayaway = makeLayaway({
      id: 'lay-folio',
      folio: 'APT-0999',
      status: 'open',
      isOverdue60d: false,
    });
    mockedIpc.listLayaways.mockResolvedValue([activeLayaway]);
    mockedIpc.getLayawayDetail.mockResolvedValue(
      makeLayawayDetail({}, activeLayaway),
    );

    render(
      <Grants.Provider value={admin}>
        <ClientsView cashierName="Cajero" onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    const folioBtn = await screen.findByRole('button', { name: /APT-0999/ });
    fireEvent.click(folioBtn);

    await waitFor(() => {
      expect(mockedIpc.getLayawayDetail).toHaveBeenCalledWith('lay-folio');
    });
    expect(await screen.findByText('Ver prendas — APT-0999')).toBeInTheDocument();
  });
});

describe('CorteView', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('renders combined receipts, per-method breakdown with VALETODO, and passes dateIso to closeCorte', async () => {
    const summary: CorteSummaryDto = {
      date: '2026-12-21',
      salesCount: 4,
      salesTotalCents: 100000,
      cashCents: 50000,
      cardCents: 25000,
      transferCents: 15000,
      voucherCents: 10000,
      layawayDepositsCents: 35000,
      exchangesNetCents: 0,
      expectedDrawerCents: 65000,
      combinedReceiptsCents: 135000,
      layawayCashCents: 15000,
      layawayCardCents: 10000,
      layawayTransferCents: 5000,
      layawayVoucherCents: 5000,
      totalCashCents: 65000,
      totalCardCents: 35000,
      totalTransferCents: 20000,
      totalVoucherCents: 15000,
    };

    mockedIpc.getCorteSummary.mockResolvedValue(summary);
    mockedIpc.closeCorte.mockResolvedValue({
      id: 'corte-1',
      closedAt: '2026-12-21T21:00:00Z',
      countedCashCents: 65000,
      expectedDrawerCents: 65000,
      differenceCents: 0,
    });

    const onNotify = vi.fn();
    render(
      <Grants.Provider value={admin}>
        <CorteView cashierName="Ana" onNotify={onNotify} />
      </Grants.Provider>,
    );

    await waitFor(() => {
      expect(mockedIpc.getCorteSummary).toHaveBeenCalledTimes(1);
    });

    expect(
      screen.getByText('Total cobrado (Ventas + Apartados)'),
    ).toBeInTheDocument();
    expect(screen.getByText('$1,350.00')).toBeInTheDocument();
    const layawayKpiCard = screen
      .getByText('Cobros de Apartados')
      .closest('.kpi-card') as HTMLElement;
    expect(layawayKpiCard).toHaveTextContent('$350.00');

    const cashCard = screen.getByTestId('corte-method-cash');
    expect(cashCard).toHaveTextContent('Todos los cobros');
    expect(cashCard).toHaveTextContent('$650.00');
    expect(cashCard).toHaveTextContent('Ventas: $500.00');
    expect(cashCard).toHaveTextContent('Apartados: $150.00');

    const cardCard = screen.getByTestId('corte-method-card');
    expect(cardCard).toHaveTextContent('$350.00');
    expect(cardCard).toHaveTextContent('Ventas: $250.00');
    expect(cardCard).toHaveTextContent('Apartados: $100.00');

    const transferCard = screen.getByTestId('corte-method-transfer');
    expect(transferCard).toHaveTextContent('$200.00');
    expect(transferCard).toHaveTextContent('Ventas: $150.00');
    expect(transferCard).toHaveTextContent('Apartados: $50.00');

    const voucherCard = screen.getByTestId('corte-method-voucher');
    expect(voucherCard).toHaveTextContent('VALETODO');
    expect(voucherCard).toHaveTextContent('$150.00');
    expect(voucherCard).toHaveTextContent('Ventas: $100.00');
    expect(voucherCard).toHaveTextContent('Apartados: $50.00');

    const countedInput = document.querySelector(
      '#corte-counted',
    ) as HTMLInputElement;
    expect(countedInput).not.toBeNull();
    fireEvent.change(countedInput, { target: { value: '650' } });

    fireEvent.click(screen.getByRole('button', { name: 'Cerrar Corte' }));

    await waitFor(() => {
      expect(mockedIpc.closeCorte).toHaveBeenCalledWith({
        countedCashCents: 65000,
        notes: null,
        cashierName: 'Ana',
        dateIso: '2026-12-21',
      });
    });
  });
});
