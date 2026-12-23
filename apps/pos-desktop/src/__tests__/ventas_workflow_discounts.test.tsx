import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { invoke } from '@tauri-apps/api/core';
import App from '../App';
import * as ipc from '../lib/ipc';
import { type Grant, labels, routine } from '../lib/session';
import type { ProductStockDto, SaleReceiptDto, StoreStatusDto } from '../types/pos';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

vi.mock('../lib/ipc', async () => {
  const actual = await vi.importActual<typeof ipc>('../lib/ipc');
  return {
    ...actual,
    getStoreStatus: vi.fn(),
    getOverdue60dLayaways: vi.fn(),
    completeProducts: vi.fn(),
    createSale: vi.fn(),
    verifyDiscountPin: vi.fn(),
    listSalesHistory: vi.fn(),
    getCorteZ: vi.fn(),
    getRestockQueue: vi.fn(),
  };
});

const mockedIpc = vi.mocked(ipc);

const STORE_STATUS: StoreStatusDto = {
  storeId: 'store-matriz',
  storeName: 'Matriz Centro',
  role: 'master',
  serverUrl: 'http://127.0.0.1:8080',
  syncPendingCount: 0,
  lastSyncAt: null,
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

const SHIRT: ProductStockDto = {
  id: 'prod-1',
  barcode: '7501001',
  sku: 'CAM-AZ-M',
  name: 'Camisa Oxford Azul',
  category: 'Camisas',
  size: 'M',
  color: 'Azul',
  priceCents: 33333,
  costCents: 20000,
  active: true,
  stockQty: 10,
  apartadosQty: 0,
  reservedUnDeductedQty: 0,
  availableQty: 10,
  stockKnown: true,
};

const PANTS: ProductStockDto = {
  id: 'prod-2',
  barcode: '7501002',
  sku: 'PAN-NG-32',
  name: 'Pantalón Chino Negro',
  category: 'Pantalones',
  size: '32',
  color: 'Negro',
  priceCents: 50000,
  costCents: 30000,
  active: true,
  stockQty: 8,
  apartadosQty: 0,
  reservedUnDeductedQty: 0,
  availableQty: 8,
  stockKnown: true,
};

const ALL_GRANTS = Object.keys(labels) as Grant[];

const ROUTINE_GRANTS = routine;

function signedIn(grants: Grant[], name = 'Cajero Uno') {
  return {
    account: { id: 'acc-1', username: name, enabled: true, grants },
    nonce: 'nonce-1',
    bootstrap: false,
    offline: false,
    expiresAt: null,
    conflicts: 0,
  };
}

async function scanBarcode(barcode: string) {
  const input = document.querySelector('#sales-barcode-input') as HTMLInputElement;
  fireEvent.focus(input);
  fireEvent.change(input, { target: { value: barcode } });
  fireEvent.submit(input.closest('form')!);
}

describe('Ventas workflow, multi-ticket parking, and F11 discounts', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockImplementation(async (cmd: string) => {
      if (cmd === 'cashier_session' || cmd === 'cashier_status') return signedIn(ALL_GRANTS, 'Admin Test');
      if (cmd === 'cashier_logout') return null;
      if (cmd === 'get_pending_fondo_corte') return null;
      return null;
    });
    mockedIpc.getStoreStatus.mockResolvedValue(STORE_STATUS);
    mockedIpc.getOverdue60dLayaways.mockResolvedValue([]);
    mockedIpc.listSalesHistory.mockResolvedValue([]);
    mockedIpc.getRestockQueue.mockResolvedValue({
      storeId: STORE_STATUS.storeId,
      storeName: STORE_STATUS.storeName,
      cutoffUtc: '2026-12-22T00:00:00Z',
      refreshedAtUtc: '2026-12-22T12:00:00Z',
      totalPendingQty: 0,
      offlineFallback: false,
      offlineNotice: null,
      items: [],
    });
    mockedIpc.completeProducts.mockImplementation(async (q: string) => {
      const exact = q === SHIRT.barcode ? SHIRT : q === PANTS.barcode ? PANTS : null;
      return {
        items: exact ? [exact] : [],
        totalMatches: exact ? 1 : 0,
        truncated: false,
        exactBarcodeMatch: exact,
        commonPrefix: null,
        uniqueProduct: Boolean(exact),
      };
    });
    mockedIpc.verifyDiscountPin.mockResolvedValue({
      valid: true,
      authorizerName: 'Ana Admin',
    });
  });

  it('keeps top navigation strictly F1-F7 without Cobrar or Pendiente', async () => {
    render(<App />);
    const nav = await screen.findByRole('navigation', { name: 'Navegación principal' });
    const labels = within(nav).getAllByRole('button').map((b) => b.textContent?.trim());
    expect(labels).toEqual([
      'F1 Venta',
      'F2 Clientes',
      'F3 Productos',
      'F4 Inventario',
      'F5 Corte',
      'F6 Configuración',
      'F7 Historial',
    ]);
    expect(labels.some((l) => /Cobrar|Pendiente/i.test(l ?? ''))).toBe(false);
  });

  it('supports F8 multi-ticket parking, sheet tabs, Cambiar, Eliminar, and logout warning', async () => {
    const confirmSpy = vi.spyOn(window, 'confirm').mockReturnValue(false);
    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    await screen.findByText('Matriz Centro');

    await scanBarcode(SHIRT.barcode);
    await waitFor(() => {
      expect(screen.getByRole('tab', { name: 'Ticket #1 (1)' })).toHaveAttribute('aria-selected', 'true');
    });

    // F8 parks Ticket #1 and opens fresh Ticket #2
    fireEvent.keyDown(window, { key: 'F8' });
    expect(await screen.findByRole('tab', { name: 'Ticket #2 (0)' })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByRole('tab', { name: 'Ticket #1 (1)' })).toHaveAttribute('aria-selected', 'false');

    await scanBarcode(PANTS.barcode);
    await waitFor(() => {
      expect(screen.getByRole('tab', { name: 'Ticket #2 (1)' })).toHaveAttribute('aria-selected', 'true');
    });

    // Cambiar cycles back to Ticket #1
    fireEvent.click(screen.getByRole('button', { name: 'Cambiar' }));
    expect(screen.getByRole('tab', { name: 'Ticket #1 (1)' })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByTestId('sales-total')).toHaveTextContent('$333.33');

    // Logout warns when unbilled items exist; canceling keeps session open
    fireEvent.click(screen.getByRole('button', { name: 'Salir / cambiar' }));
    expect(confirmSpy).toHaveBeenCalledWith('Se descartarán los tickets sin cobrar. ¿Cerrar sesión?');
    expect(screen.getByText('Ticket de Venta Actual')).toBeInTheDocument();

    // Eliminar asks confirm; accepting drops active Ticket #1 and switches to Ticket #2
    confirmSpy.mockReturnValueOnce(true);
    fireEvent.click(screen.getByRole('button', { name: 'Eliminar' }));
    expect(confirmSpy).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole('tab', { name: /Ticket #1/ })).not.toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Ticket #2 (1)' })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByTestId('sales-total')).toHaveTextContent('$500.00');

    confirmSpy.mockRestore();
  });

  it('keeps bottom-right TOTAL A PAGAR clean and updates previous-ticket summary after checkout', async () => {
    const receipt: SaleReceiptDto = {
      ticketId: 'sale-1',
      folio: 'V-101',
      createdAt: '2026-12-22T12:00:00Z',
      items: [
        {
          productId: PANTS.id,
          qty: 1,
          unitPriceCents: 50000,
        },
      ],
      payments: [
        { method: 'cash', amountCents: 50000, tenderedCents: 60000, reference: null },
      ],
      totalCents: 50000,
      printed: true,
    };
    mockedIpc.createSale.mockResolvedValue(receipt);

    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    await screen.findByText('Matriz Centro');
    await scanBarcode(PANTS.barcode);
    await waitFor(() => expect(screen.getByTestId('sales-total')).toHaveTextContent('$500.00'));

    const footerRight = document.querySelector('.sales-footer-right') as HTMLElement;
    expect(footerRight).not.toBeNull();
    expect(footerRight.textContent).not.toMatch(/Descuento aplicado|Subtotal/i);

    fireEvent.keyDown(window, { key: 'F12' });
    const dialog = await screen.findByRole('dialog', { name: 'Cobrar Venta' });
    fireEvent.change(within(dialog).getByLabelText('Monto recibido ($)'), {
      target: { value: '600.00' },
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Confirmar Cobro' }));

    await waitFor(() => {
      expect(screen.getByTestId('prev-sale-total')).toHaveTextContent('$500.00');
      expect(screen.getByTestId('prev-sale-paid')).toHaveTextContent('$600.00');
      expect(screen.getByTestId('prev-sale-change')).toHaveTextContent('$100.00');
    });
  });

  it('links Descuento ($) and Descuento (%) with half-up math, clamps, removes, and sends admin discount without PIN', async () => {
    const receipt: SaleReceiptDto = {
      ticketId: 'sale-2',
      folio: 'V-102',
      createdAt: '2026-12-22T12:05:00Z',
      items: [],
      payments: [{ method: 'cash', amountCents: 30000, tenderedCents: 30000, reference: null }],
      totalCents: 30000,
      printed: true,
    };
    mockedIpc.createSale.mockResolvedValue(receipt);

    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    await screen.findByText('Matriz Centro');
    await scanBarcode(SHIRT.barcode);
    await waitFor(() => expect(screen.getByTestId('sales-total')).toHaveTextContent('$333.33'));

    fireEvent.keyDown(window, { key: 'F11' });
    const modal = await screen.findByRole('dialog', { name: 'Aplicar Descuento' });
    expect(modal.textContent).toContain('Nuevo importe');
    expect(modal.textContent).not.toMatch(/Descuento aplicado/i);
    expect(within(modal).queryByLabelText('PIN de administrador')).toBeNull();

    const pesosInput = within(modal).getByLabelText('Descuento ($)') as HTMLInputElement;
    const pctInput = within(modal).getByLabelText('Descuento (%)') as HTMLInputElement;

    // 10% of 33333 cents = 3333.3 -> half-up 3333 cents ($33.33), new total $300.00
    fireEvent.change(pctInput, { target: { value: '10' } });
    expect(pesosInput.value).toBe('33.33');
    expect(within(modal).getByTestId('discount-new-total')).toHaveTextContent('$300.00');

    // Half-up rounding check: 10.01% of 33333 cents = 3336.6333 -> 3337 cents ($33.37)
    fireEvent.change(pctInput, { target: { value: '10.01' } });
    expect(pesosInput.value).toBe('33.37');
    expect(within(modal).getByTestId('discount-new-total')).toHaveTextContent('$299.96');

    // Clamping > 100% caps at full line amount
    fireEvent.change(pctInput, { target: { value: '150' } });
    expect(pesosInput.value).toBe('333.33');
    expect(within(modal).getByTestId('discount-new-total')).toHaveTextContent('$0.00');

    // Direct pesos update reflects in percentage and new total
    fireEvent.change(pesosInput, { target: { value: '33.33' } });
    expect(pctInput.value).toBe('10.00');
    expect(within(modal).getByTestId('discount-new-total')).toHaveTextContent('$300.00');

    fireEvent.click(within(modal).getByRole('button', { name: 'Aplicar descuento' }));
    await waitFor(() => expect(screen.getByTestId('sales-total')).toHaveTextContent('$300.00'));
    expect(mockedIpc.verifyDiscountPin).not.toHaveBeenCalled();

    // Footer right remains clean even when a discount is applied
    const footerRight = document.querySelector('.sales-footer-right') as HTMLElement;
    expect(footerRight.textContent).not.toMatch(/Descuento aplicado|Subtotal/i);

    // Checkout sends discountCents with null discountAuthPin for admin
    fireEvent.keyDown(window, { key: 'F12' });
    const checkout = await screen.findByRole('dialog', { name: 'Cobrar Venta' });
    fireEvent.click(within(checkout).getByRole('button', { name: 'Confirmar Cobro' }));
    await waitFor(() => {
      expect(mockedIpc.createSale).toHaveBeenCalledWith(
        expect.objectContaining({
          input: expect.objectContaining({
            discountAuthPin: null,
            items: [
              expect.objectContaining({
                productId: SHIRT.id,
                discountCents: 3333,
              }),
            ],
          }),
        }),
      );
    });

    // Scan again, apply discount, then remove it via Quitar descuento
    await scanBarcode(PANTS.barcode);
    await waitFor(() => expect(screen.getByTestId('sales-total')).toHaveTextContent('$500.00'));
    fireEvent.keyDown(window, { key: 'F11' });
    const m2 = await screen.findByRole('dialog', { name: 'Aplicar Descuento' });
    fireEvent.change(within(m2).getByLabelText('Descuento ($)'), { target: { value: '50.00' } });
    fireEvent.click(within(m2).getByRole('button', { name: 'Aplicar descuento' }));
    await waitFor(() => expect(screen.getByTestId('sales-total')).toHaveTextContent('$450.00'));

    fireEvent.keyDown(window, { key: 'F11' });
    const m3 = await screen.findByRole('dialog', { name: 'Aplicar Descuento' });
    fireEvent.click(within(m3).getByRole('button', { name: 'Quitar descuento' }));
    await waitFor(() => expect(screen.getByTestId('sales-total')).toHaveTextContent('$500.00'));
  });

  it('requires PIN gate for non-admin discount and sends discountAuthPin in createSale', async () => {
    vi.mocked(invoke).mockImplementation(async (cmd: string) => {
      if (cmd === 'cashier_session' || cmd === 'cashier_status') return signedIn(ROUTINE_GRANTS, 'Cajera');
      if (cmd === 'get_pending_fondo_corte') return null;
      return null;
    });
    mockedIpc.createSale.mockResolvedValue({
      ticketId: 'sale-3',
      folio: 'V-103',
      createdAt: '2026-12-22T12:10:00Z',
      items: [],
      payments: [{ method: 'cash', amountCents: 45000, tenderedCents: 45000, reference: null }],
      totalCents: 45000,
      printed: true,
    });

    render(<App />);
    await screen.findByText('Ticket de Venta Actual');
    await screen.findByText('Matriz Centro');
    await scanBarcode(PANTS.barcode);
    await waitFor(() => expect(screen.getByTestId('sales-total')).toHaveTextContent('$500.00'));

    fireEvent.keyDown(window, { key: 'F11' });
    const modal = await screen.findByRole('dialog', { name: 'Aplicar Descuento' });
    fireEvent.change(within(modal).getByLabelText('Descuento ($)'), { target: { value: '50.00' } });

    // Missing PIN shows alert error
    fireEvent.click(within(modal).getByRole('button', { name: 'Aplicar descuento' }));
    expect(await within(modal).findByRole('alert')).toHaveTextContent('PIN de administrador');
    expect(mockedIpc.verifyDiscountPin).not.toHaveBeenCalled();

    // Valid PIN authorizes and caches on ticket
    fireEvent.change(within(modal).getByLabelText('PIN de administrador'), {
      target: { value: '4321' },
    });
    fireEvent.click(within(modal).getByRole('button', { name: 'Aplicar descuento' }));

    await waitFor(() => {
      expect(mockedIpc.verifyDiscountPin).toHaveBeenCalledWith('4321');
      expect(screen.getByTestId('sales-total')).toHaveTextContent('$450.00');
    });

    fireEvent.keyDown(window, { key: 'F12' });
    const checkout = await screen.findByRole('dialog', { name: 'Cobrar Venta' });
    fireEvent.click(within(checkout).getByRole('button', { name: 'Confirmar Cobro' }));
    await waitFor(() => {
      expect(mockedIpc.createSale).toHaveBeenCalledWith(
        expect.objectContaining({
          input: expect.objectContaining({
            discountAuthPin: '4321',
            items: [
              expect.objectContaining({
                productId: PANTS.id,
                discountCents: 5000,
              }),
            ],
          }),
        }),
      );
    });
  });
});
