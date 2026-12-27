import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { InventorySummaryPanel } from '../components/InventorySummaryPanel';
import { InventoryView } from '../components/InventoryView';
import { Grants, type Grant } from '../lib/session';
import * as ipc from '../lib/ipc';
import type { InventorySummaryDto, InventorySummaryItem, StoreDto, StoreStatusDto } from '../types/pos';

vi.mock('../lib/ipc', () => ({
  getInventoryFilterOptions: vi.fn(),
  getInventorySummary: vi.fn(),
  exportInventorySummaryCsv: vi.fn(),
  downloadCsv: vi.fn(),
  listInventory: vi.fn(),
  listStores: vi.fn(),
  completeProducts: vi.fn(),
}));

const mocked = vi.mocked(ipc);
const storeStatus: StoreStatusDto = {
  storeId: 'local', storeName: 'Local', role: 'satellite', serverUrl: '', syncPendingCount: 0,
  lastSyncAt: null, lastSyncError: null, printerName: '', cashDrawerEnabled: false,
  hasSyncToken: true,
  labelPrinter: { labelPrinterName: '', widthDots: 400, heightDots: 200, gapDots: 24, xOffsetDots: 0, yOffsetDots: 0, rotation: 0, darkness: 8 },
};
const stores: StoreDto[] = [
  { id: 'local', code: 'L', name: 'Local', role: 'satellite', isActive: true },
  { id: 'master', code: 'M', name: 'Matriz', role: 'master', isActive: true },
];
const item: InventorySummaryItem = {
  productId: '1', sku: 'P-1', barcode: '75001', name: 'Pantalón 30', estilo: 'Pantalón',
  category: 'Mezclilla', color: 'str bleach hs', colorTela: 'Stretch indigo', size: '30',
  stockQty: 12, apartadosQty: 3, reservedUnDeductedQty: 1, availableQty: 11,
  minStock: 2, storeId: 'local', storeName: 'Local',
};
const totals = { skuCount: 1, stockQty: 12, apartadosQty: 3, reservedUnDeductedQty: 1, availableQty: 11 };
const report: InventorySummaryDto = {
  storeId: 'local', storeName: 'Local', offlineFallback: false, groupBy: 'color_tela',
  totals: { ...totals, skuCount: 2, stockQty: 14, availableQty: 13 },
  rows: [
    { label: 'Stretch indigo', totals, items: [item] },
    { label: 'Black', totals: { ...totals, stockQty: 2, apartadosQty: 0, reservedUnDeductedQty: 0, availableQty: 2 }, items: [{ ...item, productId: '2', sku: 'P-2', color: 'negro', colorTela: 'Black' }] },
  ],
};
const notify = vi.fn();
function panel(grants: Grant[]) {
  return <Grants.Provider value={grants}><InventorySummaryPanel storeStatus={storeStatus} stores={stores} onNotify={notify} /></Grants.Provider>;
}

beforeEach(() => {
  vi.resetAllMocks();
  mocked.getInventoryFilterOptions.mockResolvedValue({ estilos: ['Pantalón'], sizes: ['30', '36'], categories: ['Mezclilla'] });
  mocked.getInventorySummary.mockImplementation(async (query) => ({ ...report, groupBy: query.groupBy }));
  mocked.listInventory.mockResolvedValue([]);
  mocked.listStores.mockResolvedValue(stores);
});

describe('Inventory summary', () => {
  it('keeps negative balances and unknown store quantities distinct in the stock list', async () => {
    const product = {
      id: '1', sku: 'P1', barcode: '75001', name: 'Camisa', category: 'Ropa',
      size: 'M', color: 'Azul', priceCents: 100, costCents: 50, active: true,
      stockQty: -6, apartadosQty: 2, availableQty: 0,
    };
    mocked.listInventory.mockResolvedValue([
      product,
      { ...product, id: '2', sku: 'P2', stockKnown: false, stockQty: 0 },
      { ...product, id: '3', sku: 'P3', stockKnown: true, stockQty: 4, availableQty: 4 },
    ]);
    render(<Grants.Provider value={['stock_local']}><InventoryView storeStatus={storeStatus} onNotify={notify} /></Grants.Provider>);
    expect(await screen.findByLabelText('Existencia -6, Apartados 2, Disponible 0')).toBeInTheDocument();
    expect(screen.getByLabelText('Existencia sin dato, Apartados 2, Disponible sin dato')).toBeInTheDocument();
    expect(screen.getByLabelText('Existencia 4, Apartados 2, Disponible 4')).toBeInTheDocument();
  });

  it('shows a local-only tab, group totals, sorted rows, and accessible SKU detail', async () => {
    render(<Grants.Provider value={['stock_local']}><InventoryView storeStatus={storeStatus} onNotify={notify} /></Grants.Provider>);
    fireEvent.click(screen.getByRole('tab', { name: 'Conteo / Resumen' }));
    const group = await screen.findByRole('button', { name: 'Stretch indigo' });
    expect(mocked.getInventorySummary).toHaveBeenCalledWith(expect.objectContaining({ storeId: 'local', groupBy: 'color_tela' }));
    expect(screen.queryByLabelText('Sucursal')).not.toBeInTheDocument();
    const table = screen.getByRole('table');
    expect(within(table).getAllByRole('row')[1]).toHaveTextContent('Black');
    const sort = within(table).getByRole('button', { name: 'Existencia física' });
    fireEvent.click(sort);
    fireEvent.click(sort);
    expect(within(table).getAllByRole('row')[1]).toHaveTextContent('Stretch indigo');
    fireEvent.click(group);
    expect(group).toHaveAttribute('aria-expanded', 'true');
    expect(within(screen.getByRole('table', { name: 'Detalle SKU: Stretch indigo' })).getByText('str bleach hs', { exact: false })).toBeInTheDocument();
  });

  it('supports every grouping, all filters, store selection, CSV, and scope changes', async () => {
    const csv = { filename: 'inventario.csv', savedPath: '', csvContent: 'sku,stock\nP-1,12' };
    mocked.exportInventorySummaryCsv.mockResolvedValue(csv);
    const { rerender } = render(panel(['stock_other']));
    await screen.findByRole('button', { name: 'Stretch indigo' });
    fireEvent.change(screen.getByLabelText('Sucursal'), { target: { value: 'master' } });
    for (const groupBy of ['color', 'estilo', 'color_size', 'estilo_color_size', 'sku_detail', 'color_tela']) {
      fireEvent.change(screen.getByLabelText('Agrupar por'), { target: { value: groupBy } });
      await waitFor(() => expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(expect.objectContaining({ groupBy, storeId: 'master' })));
    }
    expect(screen.queryByLabelText('Color tela')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Color')).not.toBeInTheDocument();
    await screen.findByRole('option', { name: 'Pantalón' });
    for (const [label, value] of [['Estilo', 'Pantalón'], ['Talla', '30'], ['Categoría', 'Mezclilla'], ['Buscar SKU, código o prenda', 'P-1'], ['Existencias', 'low_stock']]) {
      fireEvent.change(screen.getByLabelText(label), { target: { value } });
    }
    const expectedQuery = { storeId: 'master', groupBy: 'color_tela', estilo: 'Pantalón', size: '30', category: 'Mezclilla', search: 'P-1', stockFilter: 'low_stock' };
    await waitFor(() => expect(mocked.getInventorySummary).toHaveBeenLastCalledWith(expectedQuery));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Exportar CSV' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Exportar CSV' }));
    await waitFor(() => expect(mocked.downloadCsv).toHaveBeenCalledWith(csv));
    expect(mocked.exportInventorySummaryCsv).toHaveBeenCalledWith(expectedQuery, { storeId: report.storeId, offlineFallback: false });
    rerender(panel(['stock_local']));
    await waitFor(() => expect(mocked.getInventorySummary).toHaveBeenLastCalledWith({ ...expectedQuery, storeId: 'local' }));
    expect(screen.queryByLabelText('Sucursal')).not.toBeInTheDocument();
    rerender(panel([]));
    expect(screen.queryByRole('region', { name: 'Conteo / Resumen' })).not.toBeInTheDocument();
  });

  it('reports errors and ignores stale responses while loading new filters', async () => {
    let finish!: (report: InventorySummaryDto) => void;
    mocked.getInventorySummary.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    mocked.getInventorySummary.mockRejectedValueOnce(new Error('Sin conexión'));
    render(panel(['stock_local']));
    expect(screen.getByRole('status')).toHaveTextContent('Consultando');
    fireEvent.change(screen.getByLabelText('Agrupar por'), { target: { value: 'color' } });
    expect(await screen.findByRole('alert')).toHaveTextContent('Sin conexión');
    await act(async () => finish(report));
    expect(screen.queryByRole('button', { name: 'Stretch indigo' })).not.toBeInTheDocument();
    mocked.getInventorySummary.mockResolvedValueOnce({ ...report, offlineFallback: true });
    fireEvent.click(screen.getByRole('button', { name: 'Actualizar' }));
    await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Mostrando datos locales'));
  });

  it('distinguishes missing counts from negative physical stock and zero availability', async () => {
    mocked.getInventorySummary.mockResolvedValueOnce({
      ...report,
      rows: [{
        label: 'Bleach',
        totals: { ...totals, stockPartial: true, stockQty: -3, availableQty: 0 },
        items: [
          { ...item, stockQty: -3, availableQty: 0 },
          { ...item, productId: '2', stockMissing: true, stockQty: 0, availableQty: 0 },
        ],
      }],
    });
    render(panel(['stock_local']));
    fireEvent.click(await screen.findByRole('button', { name: 'Bleach' }));
    const detail = within(screen.getByRole('table', { name: 'Detalle SKU: Bleach' }));
    expect(screen.getByText('-3 (parcial)')).toBeInTheDocument();
    expect(detail.getByText('-3')).toBeInTheDocument();
    expect(detail.getAllByText('Sin dato')).toHaveLength(2);
  });

  it('renders more than 500 SKU rows without truncation', async () => {
    mocked.getInventorySummary.mockResolvedValueOnce({ ...report, rows: Array.from({ length: 501 }, (_, index) => ({ label: `SKU-${index}`, totals, items: [{ ...item, productId: String(index) }] })) });
    render(panel(['stock_local']));
    expect(await screen.findByRole('button', { name: 'SKU-500' })).toBeInTheDocument();
    expect(within(screen.getByRole('table')).getAllByRole('row')).toHaveLength(502);
  });
});
