import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { InitialSetup } from '../components/InitialSetup';
import { protectedInvoke } from '../lib/session';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('../lib/session', () => ({ protectedInvoke: vi.fn() }));
const command = vi.mocked(protectedInvoke);

describe('InitialSetup', () => {
  beforeEach(() => { command.mockReset(); });

  it('requires explicit branch confirmation before installing the reconciled seed', async () => {
    const refresh = vi.fn();
    const receipt = { store_name: 'Gómez Palacio', store_code: 'GP', revision: 2, digest: 'sha' };
    command.mockResolvedValueOnce({ session_id: 'device', blanco: false })
      .mockResolvedValueOnce(receipt).mockResolvedValueOnce(undefined);
    render(<InitialSetup stage="fresh" refresh={refresh} logout={vi.fn()} />);
    expect(await screen.findByText('device')).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText('Código de vinculación'), { target: { value: 'ABCD' } });
    fireEvent.click(screen.getByText('Verificar código'));
    expect(await screen.findByText('Gómez Palacio (GP)')).toBeInTheDocument();
    expect(command).toHaveBeenCalledWith('preview_enrollment', { code: 'abcd' });
    expect(refresh).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText('Confirmar e instalar'));
    await waitFor(() => expect(refresh).toHaveBeenCalledOnce());
    expect(command).toHaveBeenCalledWith('confirm_enrollment', { receipt });
  });

  it('keeps failed downloads resumable and blocks blank setup', async () => {
    command.mockResolvedValueOnce({ session_id: 'device', blanco: false }).mockRejectedValueOnce('Código vencido');
    render(<InitialSetup stage="staged" refresh={vi.fn()} logout={vi.fn()} />);
    fireEvent.click(await screen.findByText('Reanudar vinculación'));
    expect(await screen.findByRole('alert')).toHaveTextContent('Código vencido');
    expect(document.querySelector('input[type=file]')).toBeNull();
    expect(screen.queryByText(/sin base inicial/)).toBeNull();
  });

  it('verifies Blanco locally without a code', async () => {
    command.mockResolvedValueOnce({ session_id: 'device', blanco: true })
      .mockResolvedValueOnce({ store_name: 'Blanco', store_code: 'master' });
    render(<InitialSetup stage="fresh" refresh={vi.fn()} logout={vi.fn()} />);
    fireEvent.click(await screen.findByText('Verificar base de Blanco'));
    expect(await screen.findByText('Blanco (master)')).toBeInTheDocument();
    expect(command).toHaveBeenCalledWith('preview_enrollment', { code: null });
  });

  it('hides logout when enrolling without a local session', async () => {
    command.mockResolvedValueOnce({ session_id: 'device', blanco: true });
    render(<InitialSetup stage="fresh" refresh={vi.fn()} />);
    expect(await screen.findByText('Verificar base de Blanco')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Cerrar sesión' })).toBeNull();
  });
});
