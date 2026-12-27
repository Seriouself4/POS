import { beforeEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { CatalogView } from '../components/CatalogView';
import { ConfigView } from '../components/ConfigView';
import { BarcodeLabelPreview } from '../components/BarcodeLabelPreview';
import {
  buildBarcodeLabelLayout,
  classifySymbology,
  computeUpceCheckDigit,
  effectiveLabelText,
  encodeCode128AutoBars,
  expandUpceToUpca,
  formatLabelPrice,
  isValidUpce,
  MAX_LABEL_TEXT_CHARS,
} from '../lib/barcodeSvg';
import * as ipc from '../lib/ipc';
import { Grant, Grants, labels } from '../lib/session';
import type { ProductStockDto, StoreStatusDto } from '../types/pos';

vi.mock('../lib/ipc', () => ({
  getStoreStatus: vi.fn(),
  listStores: vi.fn(),
  importStoreProfile: vi.fn(),
  importSeedDatabase: vi.fn(),
  importStoreCredentials: vi.fn(),
  updateSyncConfig: vi.fn(),
  updateSupervisorPin: vi.fn(),
  triggerSync: vi.fn(),
  updatePrinterConfig: vi.fn(),
  generateProductBarcode: vi.fn(),
  printProductLabel: vi.fn(),
  updateLabelPrinterConfig: vi.fn(),
  printLabelCalibrationTest: vi.fn(),
  searchProducts: vi.fn(),
  getProductSiblings: vi.fn(),
  upsertProduct: vi.fn(),
  listInventory: vi.fn(),
  listProductStoreInventories: vi.fn(),
  adjustInventory: vi.fn(),
  quickAddZeroStock: vi.fn(),
  createSale: vi.fn(),
  listSalesHistory: vi.fn(),
  getSaleDetail: vi.fn(),
  reprintLastReceipt: vi.fn(),
  verifyExchangePin: vi.fn(),
  previewExchange: vi.fn(),
  completeExchange: vi.fn(),
  listClients: vi.fn(),
  createClient: vi.fn(),
  listActiveLayaways: vi.fn(),
  getOverdue60dLayaways: vi.fn(),
  openLayaway: vi.fn(),
  recordLayawayPayment: vi.fn(),
  cancelLayaway: vi.fn(),
  getCorteSummary: vi.fn(),
  closeCorte: vi.fn(),
  getSalesReport: vi.fn(),
  getRestockQueue: vi.fn(),
  resetRestockQueue: vi.fn(),
  getRestockPreferences: vi.fn(),
  setRestockPinnedStore: vi.fn(),
  exportSalesReportCsv: vi.fn(),
  listPendingConflicts: vi.fn(),
  resolveConflict: vi.fn(),
  completeProducts: vi.fn(),
  completeCatalogField: vi.fn(),
  getCatalogParseVocab: vi.fn(),
  completeClients: vi.fn(),
  onCatalogUpdated: vi.fn(),
  getUpdaterStatus: vi.fn(),
  checkForUpdates: vi.fn(),
  applyPendingUpdate: vi.fn(),
  runRepairInstall: vi.fn(),
}));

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
    xOffsetDots: 4,
    yOffsetDots: 2,
    rotation: 0,
    darkness: 9,
  },
};

const SAVED_PRODUCT: ProductStockDto = {
  id: 'prod-1',
  sku: '00285360',
  barcode: '00285360',
  name: 'Camisa Oxford Azul',
  labelText: 'CAMISA OXFORD M',
  category: 'Camisas',
  size: 'M',
  color: 'Azul',
  priceCents: 49900,
  costCents: 25000,
  active: true,
  stockQty: 12,
  apartadosQty: 1,
};

describe('barcodeSvg helpers and layouts', () => {
  it('validates and expands canonical UPC-E codes', () => {
    expect(isValidUpce('00285360')).toBe(true);
    expect(isValidUpce('02884200')).toBe(true);
    expect(isValidUpce('01000328')).toBe(true);
    expect(computeUpceCheckDigit('0028536')).toBe('0');
    expect(computeUpceCheckDigit('0288420')).toBe('0');
    expect(computeUpceCheckDigit('0100032')).toBe('8');
    expect(expandUpceToUpca('00285360')).toHaveLength(12);
    expect(classifySymbology('00285360')).toBe('upc_e');
    expect(classifySymbology('AS070601')).toBe('code128');
  });

  it('encodes AS070601 with 101 modules, narrow 3, and bx 48', () => {
    const encoded = encodeCode128AutoBars('AS070601');
    expect(encoded).not.toBeNull();
    expect(encoded?.modules).toBe(101);
    expect(encoded?.narrow).toBe(3);

    const layout = buildBarcodeLabelLayout({
      barcode: 'AS070601',
      name: 'Blusa Casual',
      size: 'M',
      priceCents: 35000,
    });
    expect(layout.symbology).toBe('code128');
    expect(layout.bars.moduleWidth).toBe(3);
    expect(layout.bars.x).toBe(48);
  });

  it('renders A1 and A2 layouts without PRECIO label or inverted price box', () => {
    const upceLayout = buildBarcodeLabelLayout({
      barcode: '00285360',
      name: 'Camisa Oxford',
      size: 'M',
      priceCents: 49900,
    });
    expect(upceLayout.price.text).toBe('$499');
    expect(upceLayout.price.text).not.toMatch(/PRECIO/i);
    expect(upceLayout.desc.text).not.toMatch(/PRECIO/i);
    expect(upceLayout.hairline).not.toBeNull();

    const code128Layout = buildBarcodeLabelLayout({
      barcode: 'AS070601',
      name: 'Pantalon Mezclilla',
      size: '32',
      priceCents: 69950,
    });
    expect(code128Layout.price.text).toBe('$699.50');
    expect(code128Layout.hairline).toBeNull();

    const { container } = render(
      <BarcodeLabelPreview
        barcode="00285360"
        name="Camisa Oxford"
        size="M"
        priceCents={49900}
      />,
    );
    const svg = container.querySelector('svg');
    expect(svg).not.toBeNull();
    expect(svg?.textContent).not.toMatch(/PRECIO/i);
    const rects = Array.from(container.querySelectorAll('rect'));
    const invertedPriceRect = rects.find(
      (r) =>
        r.getAttribute('fill') === '#000000' &&
        Number(r.getAttribute('y')) >= 40 &&
        Number(r.getAttribute('height')) >= 40 &&
        Number(r.getAttribute('x')) >= 240,
    );
    expect(invertedPriceRect).toBeUndefined();
  });

  it('formats label prices cleanly', () => {
    expect(formatLabelPrice(49900)).toBe('$499');
    expect(formatLabelPrice(125000)).toBe('$1,250');
    expect(formatLabelPrice(49950)).toBe('$499.50');
    expect(formatLabelPrice(1905)).toBe('$19.05');
  });

  it('derives effectiveLabelText with fallback, size suffix, and clamping', () => {
    expect(
      effectiveLabelText({
        labelText: '  Etiqueta Propia  ',
        name: 'Camisa Larga',
        size: 'XL',
      }),
    ).toBe('Etiqueta Propia');

    expect(
      effectiveLabelText({
        labelText: null,
        name: 'Camisa Oxford',
        size: 'M',
      }),
    ).toBe('CAMISA OXFORD M');

    const longText = effectiveLabelText({
      labelText: '',
      name: 'Camisa Muy Larga Con Descripcion Extensa',
      size: 'XL',
    });
    expect(longText.length).toBeLessThanOrEqual(MAX_LABEL_TEXT_CHARS);
    expect(longText.endsWith(' XL')).toBe(true);
    expect(MAX_LABEL_TEXT_CHARS).toBe(80);
  });

  it('computes 5-tier adaptive description layout and 14px UPC-E HRI parity', () => {
    const cases: Array<[string, number, number, number[]]> = [
      ['BLUSA DAMA M', 4, 1, [8]],
      ['PANTALON MEZCLILLA CORTE RE', 3, 1, [10]],
      ['PANTALON MEZCLILLA CORTE RECTO 32', 2, 1, [12]],
      ['PANTALON MEZCLILLA CABALLERO CORTE RECTO TALLA 32 AZUL', 2, 2, [4, 21]],
      [
        'PANTALON MEZCLILLA CABALLERO CORTE RECTO STRETCH LAVADO OSCURO TALLA 32 ESPECIAL',
        1,
        2,
        [6, 20],
      ],
    ];

    for (const [label, expectedFont, expectedLines, expectedYs] of cases) {
      const layout = buildBarcodeLabelLayout({
        barcode: '01000328',
        labelText: label,
        name: 'Fallback',
        size: '32',
        priceCents: 45000,
      });
      expect(layout.desc.font).toBe(expectedFont);
      expect(layout.desc.lines).toHaveLength(expectedLines);
      expect(layout.desc.lines?.map((l) => l.y)).toEqual(expectedYs);
      for (const line of layout.desc.lines ?? []) {
        expect(line.y + layout.desc.charHeight).toBeLessThanOrEqual(38);
      }
      expect(layout.hri.charWidth).toBe(14);
      expect(layout.hri.x).toBe(68);
    }

    const twoLine = cases[3][0];
    const { container } = render(
      <BarcodeLabelPreview
        barcode="01000328"
        labelText={twoLine}
        name="Fallback"
        size="32"
        priceCents={45000}
      />,
    );
    const texts = Array.from(container.querySelectorAll('text'));
    expect(texts).toHaveLength(4); // 2 desc lines + price + hri
    expect(texts[2].textContent).toBe('$450');
  });
});

describe('CatalogView label panel', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.getProductSiblings.mockResolvedValue({
      color: '', previousId: null, nextId: null, sameColor: [], otherColors: [],
    });
    mockedIpc.searchProducts.mockResolvedValue([SAVED_PRODUCT]);
    mockedIpc.listProductStoreInventories.mockResolvedValue([]);
    mockedIpc.completeProducts.mockResolvedValue({
      items: [SAVED_PRODUCT],
      totalMatches: 1,
      truncated: false,
      exactBarcodeMatch: SAVED_PRODUCT,
      commonPrefix: null,
      uniqueProduct: true,
    });
    mockedIpc.completeCatalogField.mockResolvedValue({
      items: [],
      totalMatches: 0,
      truncated: false,
      commonPrefix: null,
    });
    mockedIpc.getCatalogParseVocab.mockResolvedValue({
      colors: [],
      sizes: [],
      models: [],
    });
    mockedIpc.completeClients.mockResolvedValue({
      items: [],
      totalMatches: 0,
      truncated: false,
      commonPrefix: null,
    });
    mockedIpc.onCatalogUpdated.mockResolvedValue(() => {});
    mockedIpc.generateProductBarcode.mockResolvedValue({
      barcode: '02884200',
      symbology: 'upc_e',
    });
    mockedIpc.printProductLabel.mockImplementation(async ({ copies }) => ({
      copies,
      symbology: 'upc_e',
      printerName: 'ZEBRA-LP2824',
      effectiveLabelText: 'CAMISA OXFORD M',
      formattedPrice: '$499',
    }));
  });

  const small = { ...SAVED_PRODUCT, id: 'small', size: 'S', barcode: '00285361' };
  const large = { ...SAVED_PRODUCT, id: 'large', size: 'L', barcode: '00285362' };

  async function openSizes() {
    const products = [small, SAVED_PRODUCT, large];
    mockedIpc.getProductSiblings.mockImplementation(async (id) => {
      const index = products.findIndex(p => p.id === id);
      return {
        color: SAVED_PRODUCT.color,
        previousId: products[index - 1]?.id ?? null,
        nextId: products[index + 1]?.id ?? null,
        sameColor: products.filter(product => product.id !== id),
        otherColors: [],
      };
    });
    render(
      <Grants.Provider value={ALL_GRANTS}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={vi.fn()} />
      </Grants.Provider>,
    );
    const barcode = screen.getByLabelText('Código o nombre de producto');
    fireEvent.focus(barcode);
    fireEvent.change(barcode, { target: { value: SAVED_PRODUCT.barcode } });
    fireEvent.mouseDown(await screen.findByRole('option', { name: /Camisa Oxford Azul/ }));
    const previous = await screen.findByRole('button', { name: /Talla anterior/ });
    const next = screen.getByRole('button', { name: /Talla siguiente/ });
    await waitFor(() => expect(previous).toBeEnabled());
    const copies = screen.getByLabelText<HTMLInputElement>('Copias');
    const size = screen.getByLabelText('Talla');
    return { copies, size, previous, next };
  }

  it('steps both directions without wrapping, selects copies and prints repeatedly on the current size', async () => {
    const { copies, size, previous, next } = await openSizes();
    fireEvent.change(copies, { target: { value: '12' } });
    fireEvent.click(previous);
    expect(size).toHaveValue('S');
    expect(previous).toBeDisabled();
    expect(copies).toHaveFocus();
    expect([copies.selectionStart, copies.selectionEnd]).toEqual([0, 2]);
    fireEvent.keyDown(copies, { key: 'ArrowDown' });
    expect(size).toHaveValue('S');
    await waitFor(() => expect(next).toBeEnabled());
    fireEvent.keyDown(copies, { key: 'ArrowUp' });
    expect(size).toHaveValue('M');
    await waitFor(() => expect(next).toBeEnabled());
    fireEvent.click(next);
    expect(size).toHaveValue('L');
    expect(next).toBeDisabled();
    expect(copies).toHaveValue('12');
    fireEvent.keyDown(copies, { key: 'Enter' });
    fireEvent.keyDown(copies, { key: 'Enter', repeat: true });
    expect(mockedIpc.printProductLabel).toHaveBeenCalledTimes(1);
    expect(mockedIpc.printProductLabel).toHaveBeenCalledWith({ productId: large.id, copies: 12 });
    await screen.findByText(/12 etiquetas a/);
    expect(copies).toHaveFocus();
    expect(copies.selectionEnd).toBe(2);
    expect(size).toHaveValue('L');
    fireEvent.change(copies, { target: { value: '3' } });
    fireEvent.keyDown(copies, { key: 'Enter' });
    await screen.findByText(/3 etiquetas a/);
    expect(mockedIpc.printProductLabel).toHaveBeenCalledTimes(2);
    expect(mockedIpc.upsertProduct).not.toHaveBeenCalled();
    await waitFor(() => expect(previous).toBeEnabled());
    fireEvent.keyDown(copies, { key: 'ArrowDown' });
    expect(size).toHaveValue('M');
    await waitFor(() => expect(next).toBeEnabled());
    expect(mockedIpc.listProductStoreInventories).toHaveBeenCalledWith({ productId: large.id });
  });

  it('ignores a late size lookup after clearing and selecting another product', async () => {
    const { previous } = await openSizes();
    let finish!: () => void;
    mockedIpc.getProductSiblings.mockImplementationOnce(() => new Promise(resolve => {
      finish = () => resolve({
        color: small.color, sameColor: [SAVED_PRODUCT], otherColors: [],
        previousId: null, nextId: SAVED_PRODUCT.id,
      });
    }));
    fireEvent.click(previous);
    expect(previous).toBeDisabled();
    fireEvent.click(screen.getByText('Limpiar / Nueva Prenda'));
    const barcode = screen.getByLabelText('Código o nombre de producto');
    fireEvent.focus(barcode);
    fireEvent.change(barcode, { target: { value: SAVED_PRODUCT.barcode } });
    fireEvent.mouseDown(await screen.findByRole('option', { name: /Camisa Oxford Azul/ }));
    const reloaded = await screen.findByRole('button', { name: /Talla anterior/ });
    await waitFor(() => expect(reloaded).toBeEnabled());
    await act(async () => { finish(); });
    expect(reloaded).toBeEnabled();
    expect(screen.getByLabelText('Talla')).toHaveValue('M');
  });

  it('keeps edits on cancel and requires explicit discard before stepping', async () => {
    const { copies, size, previous, next } = await openSizes();
    const label = screen.getByLabelText('Texto de etiqueta');
    fireEvent.change(label, { target: { value: 'Cambio pendiente' } });
    fireEvent.click(previous);
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'ArrowUp' });
    fireEvent.click(screen.getByText('Cancelar'));
    expect(label).toHaveValue('Cambio pendiente');
    expect(size).toHaveValue('M');
    fireEvent.keyDown(label, { key: 'ArrowDown' });
    fireEvent.click(screen.getByText('Descartar cambios y cambiar talla'));
    expect(size).toHaveValue('S');
    expect(copies).toHaveFocus();
    await waitFor(() => expect(next).toBeEnabled());
    expect(mockedIpc.upsertProduct).not.toHaveBeenCalled();
  });

  it('respects native selects and open suggestions, then steps before cached suggestions reopen', async () => {
    const { copies, size, next } = await openSizes();
    fireEvent.keyDown(screen.getByLabelText('Departamento'), { key: 'ArrowUp' });
    expect(size).toHaveValue('M');
    mockedIpc.completeCatalogField.mockResolvedValue({
      items: ['M', 'Mediana'], totalMatches: 2, truncated: false, commonPrefix: 'M',
    });
    fireEvent.focus(size);
    fireEvent.change(size, { target: { value: 'Me' } });
    await screen.findByRole('option', { name: 'Mediana' });
    fireEvent.keyDown(size, { key: 'ArrowDown' });
    expect(size).toHaveAttribute('aria-activedescendant');
    expect(screen.queryByRole('dialog')).toBeNull();
    fireEvent.keyDown(size, { key: 'Enter' });
    expect(size).toHaveValue('M');
    fireEvent.keyDown(size, { key: 'ArrowDown' });
    expect(size).toHaveValue('S');
    expect(copies).toHaveFocus();
    await waitFor(() => expect(next).toBeEnabled());
  });

  it('leaves Enter in the product form available for native submission', async () => {
    const { next } = await openSizes();
    mockedIpc.upsertProduct.mockResolvedValueOnce({ ...SAVED_PRODUCT });
    const price = screen.getByLabelText('Precio Venta ($)');
    const allowed = fireEvent.keyDown(price, { key: 'Enter' });
    expect(allowed).toBe(true);
    // jsdom does not perform the default implicit form submission.
    fireEvent.submit(price.closest('form')!);
    await waitFor(() => expect(mockedIpc.upsertProduct).toHaveBeenCalledTimes(1));
    expect(mockedIpc.printProductLabel).not.toHaveBeenCalled();
    await waitFor(() => expect(next).toBeEnabled());
  });

  it('blocks duplicate requests during printing and preserves 1–100 validation', async () => {
    const { copies } = await openSizes();
    for (const value of ['0', '101']) {
      fireEvent.change(copies, { target: { value } });
      fireEvent.keyDown(copies, { key: 'Enter' });
    }
    expect(mockedIpc.printProductLabel).not.toHaveBeenCalled();
    fireEvent.change(copies, { target: { value: '100' } });
    fireEvent.keyDown(copies, { key: 'Enter' });
    fireEvent.keyDown(copies, { key: 'Enter' });
    expect(mockedIpc.printProductLabel).toHaveBeenCalledTimes(1);
    await screen.findByText(/100 etiquetas a/);
    expect(copies).toHaveFocus();
  });

  it('supports generating barcode, editing labelText counter, printing saved product, and keeps #prod-sku absent', async () => {
    const onNotify = vi.fn();
    const { container } = render(
      <Grants.Provider value={ALL_GRANTS}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={onNotify} />
      </Grants.Provider>,
    );

    expect(container.querySelector('#prod-sku')).toBeNull();
    expect(screen.getByText('Etiqueta térmica (50×25 mm)')).toBeInTheDocument();
    expect(screen.getByText('0/80')).toBeInTheDocument();
    expect(screen.getByText('ZEBRA-LP2824')).toBeInTheDocument();

    const printBtn = screen.getByRole('button', { name: 'Imprimir etiqueta' });
    expect(printBtn).toBeDisabled();
    expect(
      screen.getByText('Guarda la prenda para imprimir su etiqueta.'),
    ).toBeInTheDocument();

    const labelTextInput = container.querySelector(
      '#prod-label-text',
    ) as HTMLInputElement;
    fireEvent.change(labelTextInput, { target: { value: 'CAMISA TEST' } });
    expect(screen.getByText('11/80')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Generar código' }));
    await waitFor(() =>
      expect(mockedIpc.generateProductBarcode).toHaveBeenCalledWith({
        size: null,
      }),
    );
    expect(
      (container.querySelector('#prod-barcode') as HTMLInputElement).value,
    ).toBe('02884200');

    // Load saved product via completion selection
    const barcodeInput = container.querySelector(
      '#prod-barcode',
    ) as HTMLInputElement;
    fireEvent.focus(barcodeInput);
    fireEvent.change(barcodeInput, { target: { value: '00285360' } });
    const option = await screen.findByRole('option', {
      name: /00285360 — Camisa Oxford Azul/i,
    });
    fireEvent.mouseDown(option);

    await waitFor(() => expect(printBtn).toBeEnabled());

    const copiesInput = container.querySelector(
      '#prod-label-copies',
    ) as HTMLInputElement;
    fireEvent.change(copiesInput, { target: { value: '3' } });
    fireEvent.click(printBtn);

    await waitFor(() =>
      expect(mockedIpc.printProductLabel).toHaveBeenCalledWith({
        productId: 'prod-1',
        copies: 3,
      }),
    );
    expect(
      await screen.findByText(/3 etiquetas a ZEBRA-LP2824/i),
    ).toBeInTheDocument();
  });

  it('hides Generar código without catalog grant while keeping Imprimir etiqueta available', async () => {
    render(
      <Grants.Provider value={['checkout']}>
        <CatalogView storeStatus={STORE_STATUS} onNotify={vi.fn()} />
      </Grants.Provider>,
    );

    expect(
      screen.queryByRole('button', { name: 'Generar código' }),
    ).toBeNull();
    expect(
      screen.getByRole('button', { name: 'Imprimir etiqueta' }),
    ).toBeInTheDocument();
  });
});

describe('ConfigView label printer section', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockedIpc.updateLabelPrinterConfig.mockResolvedValue({
      ...STORE_STATUS,
      labelPrinter: {
        ...STORE_STATUS.labelPrinter,
        labelPrinterName: 'TSC-TE200',
        rotation: 2,
        darkness: 12,
      },
    });
    mockedIpc.printLabelCalibrationTest.mockResolvedValue(undefined);
  });

  it('is hidden when grant is only checkout', () => {
    render(
      <Grants.Provider value={['checkout']}>
        <ConfigView
          storeStatus={STORE_STATUS}
          onStatusUpdated={vi.fn()}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );
    expect(screen.queryByText('Impresora de etiquetas (50×25 mm)')).toBeNull();
    expect(
      screen.queryByRole('button', { name: 'Probar calibración' }),
    ).toBeNull();
  });

  it('is visible with printer grant, saves config, and triggers calibration test', async () => {
    const onStatusUpdated = vi.fn();
    const onNotify = vi.fn();
    render(
      <Grants.Provider value={['printer']}>
        <ConfigView
          storeStatus={STORE_STATUS}
          onStatusUpdated={onStatusUpdated}
          onNotify={onNotify}
        />
      </Grants.Provider>,
    );

    expect(
      screen.getByText('Impresora de etiquetas (50×25 mm)'),
    ).toBeInTheDocument();

    fireEvent.change(
      screen.getByLabelText('Nombre de impresora de etiquetas'),
      { target: { value: '__MANUAL__' } },
    );
    fireEvent.change(
      screen.getByLabelText('Nombre manual de impresora de etiquetas'),
      { target: { value: 'TSC-TE200' } },
    );
    fireEvent.change(screen.getByLabelText('Rotación'), {
      target: { value: '2' },
    });
    fireEvent.change(screen.getByLabelText('Densidad (0–15)'), {
      target: { value: '12' },
    });

    fireEvent.click(
      screen.getByRole('button', { name: 'Guardar impresora de etiquetas' }),
    );
    await waitFor(() =>
      expect(mockedIpc.updateLabelPrinterConfig).toHaveBeenCalledWith({
        config: {
          labelPrinterName: 'TSC-TE200',
          widthDots: 400,
          heightDots: 200,
          gapDots: 24,
          xOffsetDots: 4,
          yOffsetDots: 2,
          rotation: 2,
          darkness: 12,
        },
      }),
    );
    expect(onStatusUpdated).toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: 'Probar calibración' }));
    await waitFor(() =>
      expect(mockedIpc.printLabelCalibrationTest).toHaveBeenCalledTimes(1),
    );
  });

  it('defaults rotation select to 2 (180°) when labelPrinter is undefined and allows saving explicit rotation 0', async () => {
    const statusWithoutLabelPrinter = {
      ...STORE_STATUS,
      labelPrinter: undefined,
    } as unknown as StoreStatusDto;
    const onStatusUpdated = vi.fn();
    mockedIpc.updateLabelPrinterConfig.mockResolvedValueOnce({
      ...STORE_STATUS,
      labelPrinter: {
        labelPrinterName: '',
        widthDots: 400,
        heightDots: 200,
        gapDots: 24,
        xOffsetDots: 0,
        yOffsetDots: 0,
        rotation: 0,
        darkness: 10,
      },
    });

    render(
      <Grants.Provider value={['printer']}>
        <ConfigView
          storeStatus={statusWithoutLabelPrinter}
          onStatusUpdated={onStatusUpdated}
          onNotify={vi.fn()}
        />
      </Grants.Provider>,
    );

    const rotationSelect = screen.getByLabelText(
      'Rotación',
    ) as HTMLSelectElement;
    expect(rotationSelect.value).toBe('2');

    fireEvent.change(rotationSelect, { target: { value: '0' } });
    expect(rotationSelect.value).toBe('0');

    fireEvent.click(
      screen.getByRole('button', { name: 'Guardar impresora de etiquetas' }),
    );
    await waitFor(() =>
      expect(mockedIpc.updateLabelPrinterConfig).toHaveBeenCalledWith({
        config: {
          labelPrinterName: '',
          widthDots: 400,
          heightDots: 200,
          gapDots: 24,
          xOffsetDots: 0,
          yOffsetDots: 0,
          rotation: 0,
          darkness: 10,
        },
      }),
    );
    expect(onStatusUpdated).toHaveBeenCalled();
  });
});
