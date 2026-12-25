export type OriginType = 'manufactured' | 'resale' | 'service';

export const ORIGIN_LABELS: Record<OriginType, string> = {
  manufactured: 'Fabricado',
  resale: 'Reventa',
  service: 'Servicios',
};

// The synchronized category field stores the whole path. A slash is part of
// some subcategory names, so only the spaced ">" separates levels.
export const CATEGORY_SEPARATOR = ' > ';
export const DEPARTMENTS = new Map<string, string[]>([
  ['Servicios', ['Bastillas']],
  ['Caballero', ['Vaquero', 'Bombacho', 'Stretch', 'L36"', 'Gabardina', 'Bermuda', 'Bordado', 'Moda', 'Poliéster']],
  ['Dama', ['Clásico', 'Stretch', 'Campana', 'Pata de Elefante', 'Cargo', 'Gabardina', 'Bordado', 'Pescador / Short', 'Moda']],
  ['Niño', ['Pantalón']],
  ['Niña', ['Pantalón']],
  ['Reventa', ['Camisas', 'Playeras / Polos', 'Chamarras', 'Blusas', 'Vestidos y Faldas', 'Infantil Arriba', 'Cintos', 'Botas', 'Accesorios']],
]);

export function defaultOriginForCategory(category: string): OriginType {
  const trimmed = category.trim();
  if (trimmed.startsWith('Servicios')) return 'service';
  if (trimmed.startsWith('Reventa')) return 'resale';
  return 'manufactured';
}

export function categoryPath(department: string, subcategory = '') {
  return DEPARTMENTS.get(department)?.length
    ? department + CATEGORY_SEPARATOR + subcategory
    : department;
}

export const CATEGORY_PATHS = Array.from(DEPARTMENTS).flatMap(([department, children]) =>
  children.length ? children.map(child => categoryPath(department, child)) : [department],
);
