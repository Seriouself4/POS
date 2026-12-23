// The synchronized category field stores the whole path. A slash is part of
// some subcategory names, so only the spaced ">" separates levels.
export const CATEGORY_SEPARATOR = ' > ';
export const DEPARTMENTS = new Map<string, string[]>([
  ['Caballero', ['Clásico / Vaquero', 'Moda', 'Bombacho', 'L36', 'Poliéster', 'Camisa', 'Playera', 'Chamarra', 'Bermuda']],
  ['Dama', ['Cintura / Clásico', 'Moda', 'Pescador / Short', 'Blusa', 'Vestido y Falda', 'Chamarra']],
  ['Niño', ['Pantalón', 'Arriba']],
  ['Niña', ['Pantalón', 'Arriba y Vestidos']],
  ['Accesorios', []],
]);

export function categoryPath(department: string, subcategory = '') {
  return DEPARTMENTS.get(department)?.length
    ? department + CATEGORY_SEPARATOR + subcategory
    : department;
}

export const CATEGORY_PATHS = Array.from(DEPARTMENTS).flatMap(([department, children]) =>
  children.length ? children.map(child => categoryPath(department, child)) : [department],
);
