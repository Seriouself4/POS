import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { InitialSetup } from '../components/InitialSetup';
import type { SetupStateDto } from '../lib/ipc';
import { protectedInvoke } from '../lib/session';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('../lib/session', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/session')>();
  return {
    ...actual,
    protectedInvoke: vi.fn(),
  };
});

const mockedProtectedInvoke = vi.mocked(protectedInvoke);

const BASE_STATE: SetupStateDto = {
  stage: 'unconfigured',
  staged_store_code: null,
  staged_store_name: null,
  staged_store_role: null,
  staged_master_url: null,
  detected_package: null,
};

describe('InitialSetup', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('installs a verified detected package in one click via installVerifiedPackage', async () => {
    const refresh = vi.fn();
    const logout = vi.fn();
    mockedProtectedInvoke
      .mockResolvedValueOnce({
        ...BASE_STATE,
        detected_package: {
          package_dir: 'C:\\POS\\packages\\blanco',
          store_code: 'blanco',
          store_name: 'Blanco',
          store_role: 'master',
          master_api_url: 'https://master.tail.ts.net',
          seed_db_name: 'seed.sqlite3',
          valid: true,
          error: null,
        },
      })
      .mockResolvedValueOnce({
        ...BASE_STATE,
        stage: 'installed',
      });

    render(<InitialSetup stage="unconfigured" refresh={refresh} logout={logout} />);

    const button = await screen.findByRole('button', {
      name: 'Instalar paquete verificado de Blanco',
    });
    expect(screen.getByText('Paquete verificado detectado')).toBeInTheDocument();
    expect(screen.getByText('https://master.tail.ts.net')).toBeInTheDocument();

    const manualDetails = screen.getByText('Elegir archivos manualmente').closest('details');
    expect(manualDetails).not.toHaveAttribute('open');

    fireEvent.click(button);

    await waitFor(() => {
      expect(mockedProtectedInvoke).toHaveBeenCalledWith('install_verified_package', {
        packageDir: 'C:\\POS\\packages\\blanco',
        expectedStoreCode: 'blanco',
      });
    });
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  it('displays the staged store name and code when resuming an interrupted setup', async () => {
    mockedProtectedInvoke.mockResolvedValueOnce({
      ...BASE_STATE,
      stage: 'staged',
      staged_store_code: 'suc-centro',
      staged_store_name: 'Centro',
      staged_store_role: 'satellite',
      staged_master_url: 'https://master.tail.ts.net',
    });

    render(<InitialSetup stage="staged" refresh={vi.fn()} logout={vi.fn()} />);

    expect(
      await screen.findByText('Perfil verificado: Centro (suc-centro)'),
    ).toBeInTheDocument();
    expect(screen.getByLabelText('Base de datos inicial de la sucursal')).toBeInTheDocument();
  });

  it('shows invalid or mismatched package errors in an alert and keeps manual pickers open', async () => {
    mockedProtectedInvoke.mockResolvedValueOnce({
      ...BASE_STATE,
      stage: 'staged',
      staged_store_code: 'blanco',
      staged_store_name: 'Blanco',
      detected_package: {
        package_dir: 'C:\\POS\\packages\\centro',
        store_code: 'centro',
        store_name: 'Centro',
        store_role: 'satellite',
        master_api_url: 'https://master.tail.ts.net',
        seed_db_name: 'seed.sqlite3',
        valid: false,
        error: 'El paquete detectado (centro) no coincide con el perfil guardado (blanco).',
      },
    });

    render(<InitialSetup stage="staged" refresh={vi.fn()} logout={vi.fn()} />);

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(
      'El paquete detectado (centro) no coincide con el perfil guardado (blanco).',
    );
    expect(screen.queryByRole('button', { name: /Instalar paquete verificado/i })).toBeNull();
    expect(screen.getByText('Elegir archivos manualmente').closest('details')).toHaveAttribute(
      'open',
    );
  });

  it('keeps manual file picker fallback accessible even when a valid package is detected', async () => {
    const refresh = vi.fn();
    mockedProtectedInvoke
      .mockResolvedValueOnce({
        ...BASE_STATE,
        detected_package: {
          package_dir: 'C:\\POS\\packages\\blanco',
          store_code: 'blanco',
          store_name: 'Blanco',
          store_role: 'master',
          master_api_url: 'https://master.tail.ts.net',
          seed_db_name: 'seed.sqlite3',
          valid: true,
          error: null,
        },
      })
      .mockResolvedValueOnce({ ok: true });

    render(<InitialSetup stage="unconfigured" refresh={refresh} logout={vi.fn()} />);

    await screen.findByText('Paquete verificado detectado');
    const summary = screen.getByText('Elegir archivos manualmente');
    const details = summary.closest('details');
    expect(details).not.toHaveAttribute('open');

    fireEvent.click(summary);
    expect(details).toHaveAttribute('open');

    const profileInput = screen.getByLabelText('Perfil de la sucursal');
    const file = new File(['{"store":"manual"}'], 'profile.json', { type: 'application/json' });
    Object.defineProperty(file, 'text', { value: async () => '{"store":"manual"}' });
    fireEvent.change(profileInput, { target: { files: [file] } });

    await waitFor(() => {
      expect(mockedProtectedInvoke).toHaveBeenCalledWith('import_store_profile', {
        profileJson: '{"store":"manual"}',
      });
    });
    expect(refresh).toHaveBeenCalledTimes(1);
  });
});
