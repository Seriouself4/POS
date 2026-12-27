import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { ConfigView } from './ConfigView';
import * as ipc from '../lib/ipc';
import { Grants } from '../lib/session';
import type { LocalPrinterInfoDto, StoreStatusDto } from '../types/pos';

vi.mock('../lib/ipc', async () => {
  const actual = await vi.importActual<typeof ipc>('../lib/ipc');
  return {
    ...actual,
    getUpdaterStatus: vi.fn(),
    localPrinters: vi.fn(),
    updatePrinterConfig: vi.fn(),
    updateLabelPrinterConfig: vi.fn(),
    importHardwareProfile: vi.fn(),
  };
});

const mockedIpc = vi.mocked(ipc);

const DETECTED_PRINTERS: LocalPrinterInfoDto[] = [
  {
    name: 'XP-58',
    portName: 'USB001',
    driverName: 'XP-58 Thermal',
    isDefault: true,
    suggestedRole: 'receipt',
    suggestedPaperWidth: 'mm58',
  },
  {
    name: 'ZDesigner GC420t',
    portName: 'USB002',
    driverName: 'ZDesigner',
    isDefault: false,
    suggestedRole: 'label',
    suggestedPaperWidth: null,
  },
];

const BASE_STATUS: StoreStatusDto = {
  storeId: 'suc-1',
  storeName: 'Blanco',
  role: 'satellite',
  serverUrl: 'https://100.64.0.1:8443',
  syncPendingCount: 0,
  lastSyncAt: null,
  lastSyncError: null,
  printerName: 'OFFLINE-OLD',
  serialPort: 'COM3',
  paperWidth: 'mm80',
  columnsOverride: null,
  cashDrawerEnabled: true,
  hasSyncToken: true,
  labelPrinter: {
    labelPrinterName: 'ZEBRA-OLD',
    widthDots: 400,
    heightDots: 200,
    gapDots: 24,
    xOffsetDots: 0,
    yOffsetDots: 0,
    rotation: 2,
    darkness: 10,
  },
};

describe('ConfigView hardware & printer selection', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.getUpdaterStatus.mockResolvedValue({
      state: 'up_to_date',
      current_version: '1.0.0',
      available_version: null,
      notes: null,
      last_checked_at: null,
      error_code: null,
      error_message: null,
      can_apply: false,
      repair_available: false,
      post_upgrade_verified: true,
      pending_target_version: null,
    });
    mockedIpc.localPrinters.mockResolvedValue(DETECTED_PRINTERS);
    mockedIpc.updatePrinterConfig.mockResolvedValue(BASE_STATUS);
    mockedIpc.updateLabelPrinterConfig.mockResolvedValue(BASE_STATUS);
    mockedIpc.importHardwareProfile.mockResolvedValue(BASE_STATUS);
  });

  it('auto-loads local printers on mount and populates receipt and label select dropdowns', async () => {
    render(
      <Grants.Provider value={['printer']}>
        <ConfigView
          storeStatus={BASE_STATUS}
          onStatusUpdated={vi.fn()}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );

    await waitFor(() => expect(mockedIpc.localPrinters).toHaveBeenCalledTimes(1));
    expect(await screen.findByText('2 impresoras detectadas')).toBeInTheDocument();

    const receiptSelect = screen.getByLabelText('Nombre de impresora') as HTMLSelectElement;
    const labelSelect = screen.getByLabelText(
      'Nombre de impresora de etiquetas',
    ) as HTMLSelectElement;

    expect(receiptSelect.tagName).toBe('SELECT');
    expect(labelSelect.tagName).toBe('SELECT');
    expect(receiptSelect.textContent).toContain('XP-58 (USB001 · Ticket) ★');
    expect(receiptSelect.textContent).toContain('OFFLINE-OLD (guardada / sin conexión)');
    expect(receiptSelect.textContent).toContain('MOCK');
    expect(labelSelect.textContent).toContain('ZDesigner GC420t (USB002 · Etiquetas)');
    expect(labelSelect.textContent).toContain('ZEBRA-OLD (guardada / sin conexión)');
    expect(screen.getByText(/R2: -X mueve a la izquierda/i)).toBeInTheDocument();
  });

  it('auto-suggests mm58 for XP-58 and allows manual override to mm80 and custom columns', async () => {
    render(
      <Grants.Provider value={['printer']}>
        <ConfigView
          storeStatus={BASE_STATUS}
          onStatusUpdated={vi.fn()}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );

    await screen.findByText('2 impresoras detectadas');
    const receiptSelect = screen.getByLabelText('Nombre de impresora') as HTMLSelectElement;
    const paperSelect = screen.getByLabelText('Ancho de papel') as HTMLSelectElement;

    expect(paperSelect.value).toBe('mm80');

    fireEvent.change(receiptSelect, { target: { value: 'XP-58' } });
    expect(paperSelect.value).toBe('mm58');
    expect(
      screen.getByText(/Sugerido: 58 mm según el nombre de la impresora/i),
    ).toBeInTheDocument();

    fireEvent.change(paperSelect, { target: { value: 'mm80' } });
    expect(paperSelect.value).toBe('mm80');

    fireEvent.change(screen.getByLabelText('Columnas personalizadas (24–64, opcional)'), {
      target: { value: '42' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Guardar Configuración' }));

    await waitFor(() =>
      expect(mockedIpc.updatePrinterConfig).toHaveBeenCalledWith({
        printerName: 'XP-58',
        serialPort: 'COM3',
        cashDrawerEnabled: true,
        paperWidth: 'mm80',
        columnsOverride: 42,
      }),
    );
  });

  it('supports manual queue entry for both receipt and label printers and defaults darkness to 10', async () => {
    const statusWithoutLabel = {
      ...BASE_STATUS,
      labelPrinter: undefined,
    } as unknown as StoreStatusDto;

    render(
      <Grants.Provider value={['printer']}>
        <ConfigView
          storeStatus={statusWithoutLabel}
          onStatusUpdated={vi.fn()}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );

    await screen.findByText('2 impresoras detectadas');
    expect((screen.getByLabelText('Densidad (0–15)') as HTMLInputElement).value).toBe('10');

    fireEvent.change(screen.getByLabelText('Nombre de impresora'), {
      target: { value: '__MANUAL__' },
    });
    fireEvent.change(screen.getByLabelText('Nombre manual de impresora de tickets'), {
      target: { value: 'CUSTOM-TICKET-Q' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Guardar Configuración' }));
    await waitFor(() =>
      expect(mockedIpc.updatePrinterConfig).toHaveBeenCalledWith(
        expect.objectContaining({ printerName: 'CUSTOM-TICKET-Q' }),
      ),
    );

    fireEvent.change(screen.getByLabelText('Nombre de impresora de etiquetas'), {
      target: { value: '__MANUAL__' },
    });
    fireEvent.change(screen.getByLabelText('Nombre manual de impresora de etiquetas'), {
      target: { value: 'CUSTOM-LABEL-Q' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Guardar impresora de etiquetas' }));
    await waitFor(() =>
      expect(mockedIpc.updateLabelPrinterConfig).toHaveBeenCalledWith({
        config: expect.objectContaining({
          labelPrinterName: 'CUSTOM-LABEL-Q',
          darkness: 10,
        }),
      }),
    );
  });

  it('imports hardware profile JSON and refreshes status', async () => {
    const updatedStatus = { ...BASE_STATUS, paperWidth: 'mm58' };
    mockedIpc.importHardwareProfile.mockResolvedValue(updatedStatus);
    const onStatusUpdated = vi.fn();
    const onNotify = vi.fn();

    render(
      <Grants.Provider value={['printer']}>
        <ConfigView
          storeStatus={BASE_STATUS}
          onStatusUpdated={onStatusUpdated}
          onNotify={onNotify}
        />
      </Grants.Provider>,
    );

    const payload = JSON.stringify({ printer_config: { printer_name: 'XP-58' } });
    const file = new File([payload], 'hardware-profile.json', {
      type: 'application/json',
    });
    const input = screen.getByLabelText('Importar perfil de hardware (.json)');
    fireEvent.change(input, { target: { files: [file] } });

    await waitFor(() =>
      expect(mockedIpc.importHardwareProfile).toHaveBeenCalledWith({
        profileJson: payload,
      }),
    );
    expect(onStatusUpdated).toHaveBeenCalledWith(updatedStatus);
    expect(await screen.findByText('Perfil de hardware importado.')).toBeInTheDocument();
  });

  it('shows error notice when local_printers fails and allows retrying', async () => {
    mockedIpc.localPrinters
      .mockRejectedValueOnce(new Error('Spooler detenido'))
      .mockResolvedValueOnce(DETECTED_PRINTERS);

    render(
      <Grants.Provider value={['printer']}>
        <ConfigView
          storeStatus={BASE_STATUS}
          onStatusUpdated={vi.fn()}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );

    expect(
      await screen.findByText(/No se pudieron listar impresoras: Spooler detenido/),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Actualizar impresoras' }));
    expect(await screen.findByText('2 impresoras detectadas')).toBeInTheDocument();
  });
});
