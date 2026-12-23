import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { CorteView } from '../components/CorteView';
import * as ipc from '../lib/ipc';
import type { CorteSummaryDto } from '../types/pos';

vi.mock('../lib/ipc', () => ({
  getCorteSummary: vi.fn(),
  closeCorte: vi.fn(),
  recordNextShiftFloat: vi.fn(),
  listStores: vi.fn(),
  getStoreStatus: vi.fn(),
}));

const mockedIpc = vi.mocked(ipc);

const STORES = [
  { id: 'store-blanco', name: 'Blanco' },
  { id: 'store-gomez', name: 'Gómez' },
];

function makeSummary(overrides: Partial<CorteSummaryDto> = {}): CorteSummaryDto {
  return {
    date: '2026-12-22',
    salesCount: 6,
    salesTotalCents: 528000,
    cashCents: 342000,
    cardCents: 186000,
    transferCents: 0,
    voucherCents: 0,
    layawayDepositsCents: 70000,
    exchangesNetCents: 0,
    openingCashCents: 50000,
    expectedDrawerCents: 462000,
    combinedReceiptsCents: 598000,
    layawayCashCents: 70000,
    layawayCardCents: 0,
    layawayTransferCents: 0,
    layawayVoucherCents: 0,
    totalCashCents: 412000,
    totalCardCents: 186000,
    totalTransferCents: 0,
    totalVoucherCents: 0,
    storeId: 'store-blanco',
    storeName: 'Blanco',
    latestCorteClosedAt: null,
    ...overrides,
  };
}

describe('CorteView multi-store admin selector and Fondo de caja modal', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.listStores.mockResolvedValue(
      STORES.map((s) => ({
        ...s,
        code: s.id,
        role: s.id === 'store-blanco' ? 'master' : 'satellite',
        isActive: true,
      })),
    );
    mockedIpc.getStoreStatus.mockResolvedValue({
      storeId: 'store-blanco',
      storeName: 'Blanco',
      role: 'master',
      serverUrl: null,
      syncPendingCount: 0,
      lastSyncAt: null,
      lastSyncError: null,
      printerName: null,
      cashDrawerEnabled: false,
      hasSyncToken: false,
      labelPrinter: {
        labelPrinterName: '',
        widthDots: 400,
        heightDots: 200,
        gapDots: 16,
        xOffsetDots: 0,
        yOffsetDots: 0,
        rotation: 0,
        darkness: 10,
      },
    });
    mockedIpc.recordNextShiftFloat.mockResolvedValue(undefined);
    mockedIpc.closeCorte.mockResolvedValue({
      id: 'corte-local-1',
      closedAt: '2026-12-22T22:00:00Z',
      countedCashCents: 462000,
      expectedDrawerCents: 462000,
      differenceCents: 0,
    });
  });

  it('shows Sucursal selector for admin, switches to remote store, hides close form, and renders no read-only banner', async () => {
    mockedIpc.getCorteSummary.mockImplementation(async (args) => {
      if (args?.storeId === 'store-gomez') {
        return makeSummary({
          storeId: 'store-gomez',
          storeName: 'Gómez',
          salesTotalCents: 210000,
          openingCashCents: 30000,
          expectedDrawerCents: 180000,
          combinedReceiptsCents: 240000,
          layawayDepositsCents: 30000,
        });
      }
      return makeSummary();
    });

    render(
      <CorteView
        cashierName="Carlos Admin"
        onNotify={vi.fn()}
        isAdmin={true}
        localStoreId="store-blanco"
        localStoreName="Blanco"
        stores={STORES}
      />,
    );

    const storeSelect = await screen.findByLabelText('Sucursal');
    expect(storeSelect).toHaveValue('store-blanco');
    expect(screen.getByText('Cerrar Corte del Día')).toBeInTheDocument();

    fireEvent.change(storeSelect, { target: { value: 'store-gomez' } });

    await waitFor(() => {
      expect(mockedIpc.getCorteSummary).toHaveBeenCalledWith({
        dateIso: null,
        storeId: 'store-gomez',
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('corte-opening-cash')).toHaveTextContent(
        '$300.00',
      );
    });
    expect(screen.getByTestId('corte-expected-drawer')).toHaveTextContent(
      '$1,800.00',
    );
    expect(screen.getByLabelText('Fecha del corte')).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: 'Actualizar' }),
    ).toBeInTheDocument();

    // Remote store hides close-corte section and inputs
    expect(screen.queryByText('Cerrar Corte del Día')).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: 'Cerrar Corte' }),
    ).not.toBeInTheDocument();
    expect(document.querySelector('#corte-counted')).toBeNull();

    // No read-only notice banner
    expect(screen.queryByText(/solo lectura/i)).not.toBeInTheDocument();
  });

  it('displays openingCashCents and expectedDrawerCents without modifying sales totals', async () => {
    mockedIpc.getCorteSummary.mockResolvedValue(
      makeSummary({
        salesTotalCents: 528000,
        layawayDepositsCents: 70000,
        combinedReceiptsCents: 598000,
        openingCashCents: 50000,
        expectedDrawerCents: 462000,
      }),
    );

    render(<CorteView cashierName="Ana" onNotify={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByTestId('corte-opening-cash')).toHaveTextContent(
        '$500.00',
      );
    });
    expect(screen.getByTestId('corte-expected-drawer')).toHaveTextContent(
      '$4,620.00',
    );
    // Sales and combined totals exclude openingCashCents ($500.00)
    expect(screen.getByText('$5,280.00')).toBeInTheDocument();
    expect(screen.getByText('$5,980.00')).toBeInTheDocument();
  });

  it('fetches stores via listStores when admin and stores prop is omitted', async () => {
    mockedIpc.getCorteSummary.mockResolvedValue(makeSummary());

    render(
      <CorteView
        cashierName="Admin"
        onNotify={vi.fn()}
        isAdmin={true}
        localStoreId="store-blanco"
      />,
    );

    await waitFor(() => {
      expect(mockedIpc.listStores).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByLabelText('Sucursal')).toHaveValue(
      'store-blanco',
    );
  });

  it('opens Fondo de caja modal after closeCorte for non-admin with no skip button and allows $0.00 confirm', async () => {
    mockedIpc.getCorteSummary.mockResolvedValue(makeSummary());
    const onCorteClosed = vi.fn();
    const onPendingFondoResolved = vi.fn();

    render(
      <CorteView
        cashierName="Cajera Lucía"
        onNotify={vi.fn()}
        isAdmin={false}
        localStoreId="store-blanco"
        onCorteClosed={onCorteClosed}
        onPendingFondoResolved={onPendingFondoResolved}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId('corte-opening-cash')).toHaveTextContent(
        '$500.00',
      );
    });

    fireEvent.click(screen.getByRole('button', { name: 'Cerrar Corte' }));

    await waitFor(() => {
      expect(onCorteClosed).toHaveBeenCalledWith('corte-local-1', '2026-12-22');
    });

    const dialog = await screen.findByRole('dialog', { name: 'Fondo de caja' });
    expect(
      within(dialog).queryByRole('button', { name: 'Omitir por ahora' }),
    ).not.toBeInTheDocument();

    // Explicit $0.00 is allowed
    fireEvent.click(within(dialog).getByRole('button', { name: 'Usar $0.00' }));
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Guardar fondo de caja' }),
    );

    await waitFor(() => {
      expect(mockedIpc.recordNextShiftFloat).toHaveBeenCalledWith({
        sourceCorteId: 'corte-local-1',
        sourceCorteDate: '2026-12-22',
        openingCashCents: 0,
      });
    });
    expect(onPendingFondoResolved).toHaveBeenCalledTimes(1);
    expect(
      screen.queryByRole('dialog', { name: 'Fondo de caja' }),
    ).not.toBeInTheDocument();
  });

  it('shows Omitir por ahora for admin in Fondo de caja modal and resolves without blocking', async () => {
    mockedIpc.getCorteSummary.mockResolvedValue(makeSummary());
    const onPendingFondoResolved = vi.fn();

    render(
      <CorteView
        cashierName="Carlos Admin"
        onNotify={vi.fn()}
        isAdmin={true}
        localStoreId="store-blanco"
        stores={STORES}
        pendingFondoCorte={{ corteId: 'corte-99', date: '2026-12-22' }}
        onPendingFondoResolved={onPendingFondoResolved}
      />,
    );

    const dialog = await screen.findByRole('dialog', { name: 'Fondo de caja' });
    const skipBtn = within(dialog).getByRole('button', {
      name: 'Omitir por ahora',
    });
    fireEvent.click(skipBtn);

    expect(mockedIpc.recordNextShiftFloat).not.toHaveBeenCalled();
    expect(onPendingFondoResolved).toHaveBeenCalledTimes(1);
  });

  it('parses pesos to centavos cleanly when saving non-zero Fondo de caja', async () => {
    mockedIpc.getCorteSummary.mockResolvedValue(makeSummary());
    const onPendingFondoResolved = vi.fn();

    render(
      <CorteView
        cashierName="Cajera Lucía"
        onNotify={vi.fn()}
        isAdmin={false}
        pendingFondoCorte={{ corteId: 'corte-50', date: '2026-12-22' }}
        onPendingFondoResolved={onPendingFondoResolved}
      />,
    );

    const dialog = await screen.findByRole('dialog', { name: 'Fondo de caja' });
    const input = within(dialog).getByLabelText(
      'Fondo de caja para mañana ($ MXN)',
    );
    fireEvent.change(input, { target: { value: '750.50' } });
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Guardar fondo de caja' }),
    );

    await waitFor(() => {
      expect(mockedIpc.recordNextShiftFloat).toHaveBeenCalledWith({
        sourceCorteId: 'corte-50',
        sourceCorteDate: '2026-12-22',
        openingCashCents: 75050,
      });
    });
    expect(onPendingFondoResolved).toHaveBeenCalledTimes(1);
  });
});
