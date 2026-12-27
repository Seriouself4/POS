import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { CatalogView } from '../components/CatalogView';
import * as ipc from '../lib/ipc';
import { Grants } from '../lib/session';
import type { ProductSiblingsDto, ProductStockDto } from '../types/pos';

vi.mock('../lib/ipc', () => ({
  completeProducts: vi.fn(),
  completeCatalogField: vi.fn(),
  getCatalogParseVocab: vi.fn(),
  getProductSiblings: vi.fn(),
  onCatalogUpdated: vi.fn(),
  upsertProduct: vi.fn(),
  applyProductPriceAutofill: vi.fn(),
}));

const api = vi.mocked(ipc);
const primary: ProductStockDto = {
  id: '46', sku: 'sku46', barcode: '123456', name: 'Bombacho Bleach 46',
  category: 'Caballero > Bombacho', color: 'Bleach', size: '46',
  active: true, costCents: 20000, priceCents: 60900, stockQty: 1, apartadosQty: 0,
};
function item(size: string, priceCents: number, color = 'Bleach') {
  return { ...primary, size, priceCents, color, name: `Bombacho ${color} ${size}`, id: color + size };
}
const family: ProductSiblingsDto = {
  color: 'Bleach', previousId: 'Bleach44', nextId: null,
  sameColor: [item('42', 54900), item('44', 56900)],
  otherColors: [{ color: 'Stone', products: [item('30', 49900, 'Stone'), item('32', 50900, 'Stone')] }],
};

async function loadProduct() {
  render(
    <Grants.Provider value={['catalog', 'prices']}>
      <CatalogView storeStatus={null} onNotify={vi.fn()} />
    </Grants.Provider>,
  );
  const code = screen.getByLabelText('Código o nombre de producto');
  fireEvent.focus(code);
  fireEvent.change(code, { target: { value: primary.barcode } });
  fireEvent.mouseDown(await screen.findByRole('option', { name: /Bombacho Bleach 46/ }));
  await waitFor(() => expect(api.getProductSiblings).toHaveBeenCalled());
}

async function preview(price: string) {
  fireEvent.change(screen.getByLabelText(/Precio Venta/), { target: { value: price } });
  fireEvent.click(screen.getByRole('button', { name: /Actualizar Prenda/ }));
  return screen.findByRole('dialog');
}

beforeEach(() => {
  vi.resetAllMocks();
  api.getCatalogParseVocab.mockResolvedValue({ colors: [], sizes: [], models: [] });
  api.onCatalogUpdated.mockResolvedValue(() => {});
  api.completeCatalogField.mockResolvedValue({ items: [], totalMatches: 0, truncated: false, commonPrefix: null });
  api.completeProducts.mockResolvedValue({
    items: [primary], totalMatches: 1, exactBarcodeMatch: primary,
    truncated: false, commonPrefix: null, uniqueProduct: true,
  });
  api.getProductSiblings.mockResolvedValue(family);
  api.applyProductPriceAutofill.mockImplementation(async input => ({
    product: { ...primary, ...input.primary, id: primary.id, sku: primary.sku },
    updatedCount: input.siblings.length,
  }));
});

describe('Productos price changes', () => {
  it('preserves tiers, honors independent overrides and sends only selected rows', async () => {
    await loadProduct();
    const dialog = await preview('629');
    expect(dialog).toHaveTextContent('$609.00 → $629.00');
    expect(dialog).toHaveTextContent('+$20.00');
    expect(screen.getByLabelText('Precio propuesto Bleach talla 42')).toHaveValue('569.00');
    expect(screen.getByLabelText('Precio propuesto Bleach talla 44')).toHaveValue('589.00');
    expect(screen.getByLabelText('Aplicar Bleach talla 44')).toBeChecked();
    const stone = screen.getByLabelText('Todas las tallas de Stone');
    expect(stone).not.toBeChecked();
    fireEvent.click(stone);
    expect(screen.getByLabelText('Aplicar Stone talla 30')).toBeChecked();
    fireEvent.click(screen.getByLabelText('Aplicar Stone talla 32'));
    expect(stone).toBePartiallyChecked();
    fireEvent.click(screen.getByLabelText('Aplicar Bleach talla 42'));
    fireEvent.change(screen.getByLabelText('Precio propuesto Bleach talla 44'), { target: { value: '599.95' } });
    fireEvent.click(screen.getByText('Aplicar seleccionados'));
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    expect(api.applyProductPriceAutofill).toHaveBeenCalledWith({
      primary: expect.objectContaining({ id: primary.id, priceCents: 62900 }),
      expectedPriceCents: 60900,
      siblings: [
        { productId: 'Bleach44', expectedName: 'Bombacho Bleach 44', expectedColor: 'Bleach',
          expectedSize: '44', expectedPriceCents: 56900, priceCents: 59995 },
        { productId: 'Stone30', expectedName: 'Bombacho Stone 30', expectedColor: 'Stone',
          expectedSize: '30', expectedPriceCents: 49900, priceCents: 51900 },
      ],
    });
    expect(api.upsertProduct).not.toHaveBeenCalled();
    expect(screen.getByLabelText(/Precio Venta/)).toHaveValue('629.00');
    expect(api.getProductSiblings).toHaveBeenCalledTimes(3);
  });

  it('flags clamped decreases, blocks invalid checked values and allows primary-only save', async () => {
    await loadProduct();
    const dialog = await preview('49');
    expect(dialog).toHaveTextContent('-$560.00');
    expect(dialog).toHaveTextContent('Revisar ajuste a $0.01');
    const field = screen.getByLabelText('Precio propuesto Bleach talla 42');
    expect(field).toHaveValue('0.01');
    expect(screen.getByLabelText('Precio propuesto Bleach talla 44')).toHaveValue('9.00');
    for (const value of ['0', '', '10000000']) {
      fireEvent.change(field, { target: { value } });
      expect(screen.getByText('Aplicar seleccionados')).toBeDisabled();
    }
    fireEvent.click(screen.getByLabelText('Aplicar Bleach talla 42'));
    expect(screen.getByText('Aplicar seleccionados')).toBeEnabled();
    fireEvent.click(screen.getByText('Guardar solo esta prenda'));
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    expect(api.applyProductPriceAutofill).toHaveBeenCalledWith(expect.objectContaining({ siblings: [] }));
  });

  it('previews the edited family, cancels without writing, and preserves drafts after a stale preview', async () => {
    await loadProduct();
    const name = 'Vaquero Bleach 46';
    fireEvent.change(screen.getByLabelText('Descripción de la prenda'), { target: { value: name } });
    api.getProductSiblings.mockResolvedValue({
      ...family, otherColors: [], inferredSizes: { Bleach40: '40' },
      sameColor: [{ ...item('40', 41000), size: '', name: 'Vaquero Bleach 40' }],
    });
    const dialog = await preview('589');
    expect(api.getProductSiblings).toHaveBeenLastCalledWith(primary.id, expect.objectContaining({ name }));
    expect(dialog).toHaveTextContent(name);
    expect(screen.queryByLabelText('Aplicar Bleach talla 44')).toBeNull();
    expect(screen.getByLabelText('Precio propuesto Bleach talla 40')).toHaveValue('390.00');
    fireEvent.click(screen.getByText('Cancelar'));
    expect(api.upsertProduct).not.toHaveBeenCalled();
    expect(api.applyProductPriceAutofill).not.toHaveBeenCalled();
    expect(screen.getByLabelText('Descripción de la prenda')).toHaveValue(name);
    expect(screen.getByLabelText(/Precio Venta/)).toHaveValue('589');
    await preview('589');
    api.applyProductPriceAutofill.mockRejectedValueOnce(new Error('Vuelve a consultar los precios.'));
    const field = screen.getByLabelText('Precio propuesto Bleach talla 40');
    fireEvent.change(field, { target: { value: '399' } });
    fireEvent.click(screen.getByText('Aplicar seleccionados'));
    expect(await screen.findByRole('alert')).toHaveTextContent('Vuelve a consultar');
    expect(field).toHaveValue('399');
    fireEvent.click(screen.getByText('Aplicar seleccionados'));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(api.applyProductPriceAutofill).toHaveBeenLastCalledWith({
      primary: expect.objectContaining({ name, priceCents: 58900 }),
      expectedPriceCents: 60900,
      siblings: [{ productId: 'Bleach40', expectedName: 'Vaquero Bleach 40', expectedColor: 'Bleach',
        expectedSize: '', expectedPriceCents: 41000, priceCents: 39900 }],
    });
  });

  it('saves a product with no matches through the ordinary workflow', async () => {
    api.getProductSiblings.mockResolvedValue({ ...family, previousId: null, sameColor: [], otherColors: [] });
    api.upsertProduct.mockResolvedValue({ ...primary, priceCents: 62000 });
    await loadProduct();
    fireEvent.change(screen.getByLabelText(/Precio Venta/), { target: { value: '620' } });
    fireEvent.click(screen.getByRole('button', { name: /Actualizar Prenda/ }));
    await waitFor(() => expect(api.upsertProduct).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(api.applyProductPriceAutofill).not.toHaveBeenCalled();
  });
});
