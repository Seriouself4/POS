import { createContext, useContext } from 'react';
import { invoke } from '@tauri-apps/api/core';

export const labels = {
  checkout: 'Ventas', layaways: 'Apartados', exchanges: 'Cambios',
  clients: 'Clientes', history: 'Historial, reimpresión y cajón',
  corte: 'Corte', configuration: 'Configuración', catalog: 'Catálogo',
  adjustments: 'Ajustes de inventario', prices: 'Precios', reports: 'Reportes y exportación',
  restock: 'Por surtir', restock_reset: 'Reiniciar por surtir', accounts: 'Administrar cuentas',
};
export type Grant = keyof typeof labels;
export const routine: Grant[] = ['checkout', 'layaways'];
export interface Account { id: string; username: string; enabled: boolean; grants: Grant[] }
export interface Session {
  bootstrap: boolean; offline: boolean; expiresAt: string | null;
  account: Account | null; conflicts: number; nonce: string | null;
}
export const Grants = createContext<Grant[]>([]);
export function useCan() {
  const grants = useContext(Grants);
  return (grant: Grant) => grants.includes(grant);
}

let nonce: string | null = null;
export function setNonce(value: string | null) { nonce = value; }
export async function protectedInvoke<T>(command: string, args?: object): Promise<T> {
  const cashierNonce = nonce;
  const result = await invoke<T>(command, { ...args, cashierNonce }).catch(err => {
    throw err instanceof Error ? err : new Error(String(err));
  });
  if (nonce !== cashierNonce) throw new Error('Cambió la sesión. Vuelve a intentarlo.');
  return result;
}
