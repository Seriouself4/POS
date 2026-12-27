import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { invoke } from '@tauri-apps/api/core';
import App from '../App';
import { ConfigView } from '../components/ConfigView';
import { SessionGate } from '../components/SessionGate';
import * as ipc from '../lib/ipc';
import type { UpdaterStatusDto } from '../lib/ipc';
import { type Grant, Grants, labels } from '../lib/session';
import type { StoreStatusDto } from '../types/pos';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

vi.mock('../lib/ipc', async () => {
  const actual = await vi.importActual<typeof ipc>('../lib/ipc');
  return {
    ...actual,
    getStoreStatus: vi.fn(),
    getOverdue60dLayaways: vi.fn(),
    listStores: vi.fn(),
    completeProducts: vi.fn(),
    onCatalogUpdated: vi.fn(),
    getUpdaterStatus: vi.fn(),
    checkForUpdates: vi.fn(),
    applyPendingUpdate: vi.fn(),
    runRepairInstall: vi.fn(),
  };
});

const mockedInvoke = vi.mocked(invoke);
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

const ANON_SESSION = {
  account: null,
  nonce: null,
  bootstrap: false,
  offline: false,
  expiresAt: null,
  conflicts: 0,
};

const SIGNED_IN_SESSION = {
  account: { id: '1', username: 'Cajero', grants: ALL_GRANTS, enabled: true },
  nonce: 'session-1',
  bootstrap: false,
  offline: false,
  expiresAt: null,
  conflicts: 0,
};

function makeStatus(overrides: Partial<UpdaterStatusDto> = {}): UpdaterStatusDto {
  return {
    state: 'idle',
    current_version: '1.2.0',
    available_version: null,
    notes: null,
    last_checked_at: null,
    error_code: null,
    error_message: null,
    can_apply: false,
    repair_available: false,
    post_upgrade_verified: true,
    pending_target_version: null,
    ...overrides,
  };
}

describe('Updater UI', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.getStoreStatus.mockResolvedValue(STORE_STATUS);
    mockedIpc.getOverdue60dLayaways.mockResolvedValue([]);
    mockedIpc.listStores.mockResolvedValue([]);
    mockedIpc.onCatalogUpdated.mockResolvedValue(() => {});
    mockedIpc.getUpdaterStatus.mockResolvedValue(makeStatus({ state: 'up_to_date' }));
    mockedInvoke.mockResolvedValue(ANON_SESSION);
  });

  it('shows update banner ONLY when signed out and state is ready with can_apply', async () => {
    mockedIpc.getUpdaterStatus.mockResolvedValue(
      makeStatus({ state: 'ready', available_version: '1.3.0', can_apply: true }),
    );
    const { unmount } = render(<SessionGate>{() => <div>POS abierto</div>}</SessionGate>);
    expect(await screen.findByText('Actualización disponible (v1.3.0)')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Actualizar y reiniciar POS' })).toHaveAttribute('type', 'button');
    expect(screen.getByRole('button', { name: 'Más tarde' })).toHaveAttribute('type', 'button');
    unmount();

    for (const state of ['up_to_date', 'checking', 'disabled_unsigned'] as const) {
      mockedIpc.getUpdaterStatus.mockResolvedValue(
        makeStatus({ state, available_version: '1.3.0', can_apply: false }),
      );
      const view = render(<SessionGate>{() => <div>POS abierto</div>}</SessionGate>);
      await screen.findByRole('button', { name: 'Entrar' });
      await waitFor(() => expect(mockedIpc.getUpdaterStatus).toHaveBeenCalled());
      expect(screen.queryByText(/Actualización disponible/)).toBeNull();
      view.unmount();
    }

    mockedInvoke.mockResolvedValue(SIGNED_IN_SESSION);
    mockedIpc.getUpdaterStatus.mockClear();
    mockedIpc.getUpdaterStatus.mockResolvedValue(
      makeStatus({ state: 'ready', available_version: '1.3.0', can_apply: true }),
    );
    render(<SessionGate>{() => <div>POS abierto</div>}</SessionGate>);
    expect(await screen.findByText('POS abierto')).toBeInTheDocument();
    expect(mockedIpc.getUpdaterStatus).not.toHaveBeenCalled();
    expect(screen.queryByText(/Actualización disponible/)).toBeNull();
  });

  it('preserves focus on username input and submits login on Enter instead of updating', async () => {
    let resolveUpdater!: (s: UpdaterStatusDto) => void;
    mockedIpc.getUpdaterStatus.mockImplementation(
      () => new Promise((resolve) => { resolveUpdater = resolve; }),
    );
    render(<SessionGate>{() => <div>POS abierto</div>}</SessionGate>);
    const usernameInput = await screen.findByLabelText('Usuario');
    const passwordInput = screen.getByLabelText('Contraseña');
    usernameInput.focus();
    expect(usernameInput).toHaveFocus();

    resolveUpdater(makeStatus({ state: 'ready', available_version: '1.3.0', can_apply: true }));
    expect(await screen.findByText('Actualización disponible (v1.3.0)')).toBeInTheDocument();
    expect(usernameInput).toHaveFocus();

    fireEvent.change(usernameInput, { target: { value: 'ana' } });
    fireEvent.change(passwordInput, { target: { value: '1234' } });
    mockedInvoke.mockResolvedValueOnce(SIGNED_IN_SESSION);
    fireEvent.submit(usernameInput.closest('form')!);

    await waitFor(() => {
      expect(mockedInvoke).toHaveBeenCalledWith('cashier_login', {
        username: 'ana',
        password: '1234',
      });
    });
    expect(mockedIpc.applyPendingUpdate).not.toHaveBeenCalled();
  });

  it('hides banner on Más tarde and keeps login immediately usable', async () => {
    mockedIpc.getUpdaterStatus.mockResolvedValue(
      makeStatus({ state: 'ready', available_version: '1.3.0', can_apply: true }),
    );
    render(<SessionGate>{() => <div>POS abierto</div>}</SessionGate>);
    fireEvent.click(await screen.findByRole('button', { name: 'Más tarde' }));
    expect(screen.queryByText(/Actualización disponible/)).toBeNull();
    expect(screen.getByRole('button', { name: 'Entrar' })).toBeEnabled();
  });

  it('deduplicates rapid clicks on Actualizar y reiniciar POS and recovers on error', async () => {
    mockedIpc.getUpdaterStatus.mockResolvedValue(
      makeStatus({ state: 'ready', available_version: '1.3.0', can_apply: true }),
    );
    let rejectApply!: (err: Error) => void;
    mockedIpc.applyPendingUpdate.mockImplementation(
      () => new Promise((_resolve, reject) => { rejectApply = reject; }),
    );
    render(<SessionGate>{() => <div>POS abierto</div>}</SessionGate>);
    const updateBtn = await screen.findByRole('button', { name: 'Actualizar y reiniciar POS' });
    fireEvent.click(updateBtn);
    fireEvent.click(updateBtn);

    expect(mockedIpc.applyPendingUpdate).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('button', { name: 'Entrar' })).toBeDisabled();

    rejectApply(new Error('No se pudo reiniciar'));
    expect(await screen.findByRole('alert')).toHaveTextContent('No se pudo reiniciar');
    expect(screen.getByRole('button', { name: 'Entrar' })).toBeEnabled();
  });

  it('renders ConfigView updater panel, offline error, check dedupe, and guarded repair confirmation', async () => {
    const onNotify = vi.fn();
    mockedIpc.getUpdaterStatus.mockResolvedValue(
      makeStatus({
        state: 'error',
        current_version: '1.2.0',
        available_version: '1.3.0',
        last_checked_at: '2026-12-26T18:00:00Z',
        error_code: 'offline',
        error_message: 'Connection refused',
        repair_available: true,
      }),
    );

    render(
      <Grants.Provider value={ALL_GRANTS}>
        <ConfigView storeStatus={STORE_STATUS} onStatusUpdated={vi.fn()} onNotify={onNotify} />
      </Grants.Provider>,
    );

    expect(await screen.findByText('v1.2.0')).toBeInTheDocument();
    expect(screen.getByText('v1.3.0')).toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent('Sin conexión. Puedes seguir vendiendo.');

    let resolveCheck!: (s: UpdaterStatusDto) => void;
    mockedIpc.checkForUpdates.mockImplementation(
      () => new Promise((resolve) => { resolveCheck = resolve; }),
    );
    const checkBtn = screen.getByRole('button', { name: 'Buscar actualización' });
    fireEvent.click(checkBtn);
    fireEvent.click(checkBtn);
    expect(mockedIpc.checkForUpdates).toHaveBeenCalledTimes(1);
    resolveCheck(makeStatus({ state: 'up_to_date', current_version: '1.2.0', repair_available: true }));
    expect(await screen.findByText('Al día')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Reparar instalación' }));
    expect(screen.getByText(/caja cerrada y sesión cerrada/i)).toBeInTheDocument();
    mockedIpc.runRepairInstall.mockRejectedValueOnce(new Error('Cierra sesión antes de reparar'));
    fireEvent.click(screen.getByRole('button', { name: 'Confirmar reparación' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('Cierra sesión antes de reparar');
    expect(onNotify).toHaveBeenCalledWith('Cierra sesión antes de reparar', true);
  });

  it('shows unsigned warning and disables repair when repair_available is false', async () => {
    mockedIpc.getUpdaterStatus.mockResolvedValue(
      makeStatus({
        state: 'disabled_unsigned',
        current_version: '1.2.0',
        repair_available: false,
      }),
    );
    render(
      <Grants.Provider value={ALL_GRANTS}>
        <ConfigView storeStatus={STORE_STATUS} onStatusUpdated={vi.fn()} onNotify={vi.fn()} />
      </Grants.Provider>,
    );
    expect(await screen.findByText('Instalación sin firma verificada')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Reparar instalación' })).toBeDisabled();
  });

  it('keeps visible top-bar F-keys strictly consecutive', async () => {
    mockedInvoke.mockResolvedValue(SIGNED_IN_SESSION);
    render(<App />);
    const nav = await screen.findByRole('navigation', { name: 'Navegación principal' });
    const fNumbers = within(nav)
      .getAllByRole('button')
      .map((btn) => btn.textContent?.match(/^F(\d+)\b/)?.[1])
      .filter((n): n is string => Boolean(n))
      .map(Number);
    expect(fNumbers.length).toBeGreaterThan(0);
    expect(fNumbers).toEqual(fNumbers.map((_, idx) => idx + 1));
  });
});
