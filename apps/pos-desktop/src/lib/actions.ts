import type { PosTab } from '../types/pos';

export const actions = {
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
} as const;

export type ActionKey = keyof typeof actions;
export const navigation: ReadonlyArray<{key: ActionKey; tab: PosTab}> = [
  { key: 'F1', tab: 'ventas' },
  { key: 'F2', tab: 'clientes' },
  { key: 'F3', tab: 'productos' },
  { key: 'F4', tab: 'inventario' },
  { key: 'F5', tab: 'corte' },
  { key: 'F6', tab: 'config' },
  { key: 'F7', tab: 'ventas' },
];
