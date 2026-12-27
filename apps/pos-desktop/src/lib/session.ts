import { createContext, useContext } from 'react';
import { invoke } from '@tauri-apps/api/core';

export const labels = {
  checkout: 'Ventas', layaways: 'Apartados', exchanges: 'Cambios',
  clients: 'Clientes', history: 'Historial',
  corte: 'Corte', configuration: 'Configuración administrativa', catalog: 'Catálogo',
  adjustments: 'Ajustes de inventario', prices: 'Precios', reports: 'Reportes y exportación',
  restock: 'Por surtir', restock_reset: 'Reiniciar por surtir', accounts: 'Administrar cuentas',
  products_read: 'Consultar productos', stock_local: 'Existencias locales',
  stock_other: 'Existencias de otras sucursales', reports_local: 'Reportes de la sucursal',
  printer: 'Configurar impresora', reprint: 'Reimprimir tickets',
};
export type Grant = keyof typeof labels | 'admin';
const split: Grant[] = ['products_read', 'stock_local', 'stock_other', 'reports_local', 'printer', 'reprint'];
export const legacyGrants = (Object.keys(labels) as Grant[]).filter(g => !split.includes(g));
export const routine: Grant[] = ['checkout', 'layaways', 'exchanges', 'clients', 'history', 'corte', 'products_read', 'stock_local', 'reports_local', 'printer'];
export function isAdmin(grants: Grant[]) {
  return (legacyGrants.every(g => grants.includes(g)) && grants.every(g => legacyGrants.includes(g)))
    || (Object.keys(labels) as Grant[]).every(g => grants.includes(g));
}
export function allows(grants: Grant[], grant: Grant) {
  if (grant === 'admin' || grant === 'accounts' || grant === 'configuration') return isAdmin(grants);
  if (isAdmin(grants)) return true;
  if (grant === 'products_read') return grants.some(g => ['products_read', 'catalog', 'prices', 'checkout', 'layaways'].includes(g));
  if (grant === 'stock_local') return grants.some(g => ['stock_local', 'stock_other', 'adjustments', 'catalog', 'prices', 'checkout', 'layaways'].includes(g));
  if (grant === 'stock_other') return grants.includes(grant) || grants.includes('adjustments');
  if (grant === 'reports_local') return grants.includes(grant) || grants.includes('reports');
  return grants.includes(grant);
}
export interface Account { id: string; username: string; enabled: boolean; grants: Grant[]; version?: number }
export interface Session {
  setupStage?: string;
  anonymousEnrollment?: boolean;
  bootstrap: boolean; offline: boolean; expiresAt: string | null;
  account: Account | null; conflicts: number; nonce: string | null;
  isAdmin?: boolean;
}
export const Grants = createContext<Grant[]>([]);
export function useCan() {
  const grants = useContext(Grants);
  return (grant: Grant) => allows(grants, grant);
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
