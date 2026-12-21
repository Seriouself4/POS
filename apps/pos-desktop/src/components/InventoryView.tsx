import { actions } from '../lib/actions';
import { useCan } from '../lib/session';
import React, { useEffect, useRef, useState } from 'react';
import {
  adjustInventory,
  getRestockPreferences,
  getRestockQueue,
  listInventory,
  listStores,
  searchProducts,
  triggerSync,
} from '../lib/ipc';
import { formatCents } from '../lib/format';
import type { ProductStockDto, StoreDto, StoreStatusDto } from '../types/pos';
import {
  getTodayLocalStartUtc,
  resolveDefaultRestockStoreId,
  RestockQueuePanel,
} from './RestockQueuePanel';
import { SalesReportPanel } from './SalesReportPanel';
import { StockReadout } from './StockReadout';

type InventoryTab = 'stock' | 'restock' | 'reports';

interface InventoryViewProps {
  storeStatus: StoreStatusDto;
  onNotify: (msg: string, isError?: boolean) => void;
}

export const InventoryView: React.FC<InventoryViewProps> = ({
  storeStatus,
  onNotify,
}) => {
  const can = useCan();
  const canAdjust = can('adjustments');
  const restock = can('restock');
  const reports = can('reports') || can('reports_local');
  const otherStock = can('stock_other');
  const stock = can('stock_local') || otherStock;

  const [activeTab, setActiveTab] = useState<InventoryTab>('stock');
  const [pendingRestockCount, setPendingRestockCount] = useState<number | null>(
    null,
  );
  const [restockRefreshSignal, setRestockRefreshSignal] = useState(0);

  const [query, setQuery] = useState('');
  const [items, setItems] = useState<ProductStockDto[]>([]);
  const [stores, setStores] = useState<StoreDto[]>([]);
  const [selectedStoreId, setSelectedStoreId] = useState(storeStatus.storeId);

  // Manual row adjustment state
  const [editingProduct, setEditingProduct] = useState<ProductStockDto | null>(
    null,
  );
  const [deltaQty, setDeltaQty] = useState('1');
  const [reason, setReason] = useState('Ajuste de inventario');
  const [submitting, setSubmitting] = useState(false);

  // Quick scanner restock state
  const [scanBarcode, setScanBarcode] = useState('');
  const [scanQty, setScanQty] = useState('1');
  const [scannedProduct, setScannedProduct] = useState<ProductStockDto | null>(
    null,
  );
  const [scannedStoreStock, setScannedStoreStock] = useState<number | null>(
    null,
  );
  const [submittingScan, setSubmittingScan] = useState(false);

  const inventoryRequest = useRef(0);
  const scanBarcodeRef = useRef<HTMLInputElement | null>(null);
  const scanQtyRef = useRef<HTMLInputElement | null>(null);

  async function loadInventory(q: string, storeId?: string) {
    if (!stock) return;
    const request = ++inventoryRequest.current;
    try {
      const list = await listInventory({
        query: q.trim() || undefined,
        storeId: otherStock ? storeId : storeStatus.storeId,
      });
      if (request === inventoryRequest.current) setItems(list);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error cargando inventario',
        true,
      );
    }
  }

  useEffect(() => {
    setSelectedStoreId(storeStatus.storeId);
    if (stock) void loadInventory('', storeStatus.storeId);
    else setActiveTab(reports ? 'reports' : 'restock');
    if (otherStock || restock || can('reports')) {
      let cancelled = false;
      void Promise.all([
        listStores(),
        !restock || !otherStock ? { pinnedStoreId: null } : getRestockPreferences().catch(() => ({ pinnedStoreId: null })),
      ])
        .then(([storeList, prefs]) => {
          if (cancelled) return;
          const scopedStores = otherStock || can("reports") ? storeList : storeList.filter(store => store.id === storeStatus.storeId);
          setStores(scopedStores);
          const defaultRestockStore = resolveDefaultRestockStoreId(
            scopedStores,
            otherStock ? prefs.pinnedStoreId : null,
            storeStatus.storeId,
          );
          if (restock && defaultRestockStore) {
            void getRestockQueue({
              storeId: otherStock ? defaultRestockStore : storeStatus.storeId,
              todayStartUtc: getTodayLocalStartUtc(),
            })
              .then((q) => {
                if (!cancelled) setPendingRestockCount(q.totalPendingQty);
              })
              .catch(() => undefined);
          }
        })
        .catch((err) => {
          if (!cancelled) {
            onNotify(
              err instanceof Error ? err.message : 'Error cargando sucursales',
              true,
            );
          }
        });
      return () => {
        cancelled = true;
      };
    } else {
      setActiveTab('stock');
      setPendingRestockCount(null);
    }
  }, [otherStock, stock, restock, reports, storeStatus.storeId]);

  async function handleStoreChange(nextStoreId: string) {
    setItems([]);
    setSelectedStoreId(nextStoreId);
    setEditingProduct(null);
    setScannedProduct(null);
    setScannedStoreStock(null);
    await loadInventory(query, nextStoreId);
  }

  async function handleBarcodeKeyDown(
    e: React.KeyboardEvent<HTMLInputElement>,
  ) {
    if (e.key !== 'Enter') return;
    e.preventDefault();
    const code = scanBarcode.trim();
    if (!code) return;
    try {
      const matches = await searchProducts({ query: code, limit: 20 });
      const exact = matches.find(
        (p) => p.barcode === code,
      );
      if (!exact) {
        setScannedProduct(null);
        setScannedStoreStock(null);
        onNotify(`No se encontró prenda con código "${code}".`, true);
        return;
      }
      let storeStock: number | null = null;
      const inList = items.find((i) => i.id === exact.id);
      if (inList) {
        storeStock = inList.stockKnown === false ? null : inList.stockQty;
      } else {
        const storeItems = await listInventory({
          query: exact.barcode,
          storeId: selectedStoreId,
        });
        const foundInStore = storeItems.find((i) => i.id === exact.id);
        if (foundInStore && foundInStore.stockKnown !== false) storeStock = foundInStore.stockQty;
      }
      setScannedProduct(exact);
      setScannedStoreStock(storeStock);
      setScanQty('1');
      setTimeout(() => {
        scanQtyRef.current?.focus();
        scanQtyRef.current?.select();
      }, 0);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error buscando código',
        true,
      );
    }
  }

  async function submitQuickScan() {
    if (!canAdjust || !scannedProduct) return;
    const qty = parseInt(scanQty, 10);
    if (!Number.isFinite(qty) || qty === 0) {
      onNotify('La cantidad debe ser un entero distinto de 0.', true);
      return;
    }
    setSubmittingScan(true);
    try {
      const updated = await adjustInventory({
        productId: scannedProduct.id,
        storeId: selectedStoreId,
        deltaQty: qty,
        reason: 'Ingreso por escaneo',
      });
      if (qty > 0) {
        void triggerSync().catch(() => undefined);
        setRestockRefreshSignal((n) => n + 1);
      }
      onNotify(
        `Ingreso registrado para "${updated.name}": Existencia ${updated.stockQty}`,
      );
      setScannedProduct(null);
      setScannedStoreStock(null);
      setScanBarcode('');
      setScanQty('1');
      await loadInventory(query, selectedStoreId);
      setTimeout(() => {
        scanBarcodeRef.current?.focus();
      }, 0);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al ingresar por escáner',
        true,
      );
    } finally {
      setSubmittingScan(false);
    }
  }

  async function handleScanQtyKeyDown(
    e: React.KeyboardEvent<HTMLInputElement>,
  ) {
    if (e.key !== 'Enter') return;
    e.preventDefault();
    await submitQuickScan();
  }

  async function handleAdjustSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!canAdjust || !editingProduct) return;
    const parsedDelta = parseInt(deltaQty, 10);
    if (!Number.isFinite(parsedDelta) || parsedDelta === 0) {
      onNotify('La cantidad de ajuste debe ser distinta de 0.', true);
      return;
    }
    setSubmitting(true);
    try {
      const updated = await adjustInventory({
        productId: editingProduct.id,
        storeId: selectedStoreId,
        deltaQty: parsedDelta,
        reason: reason.trim() || 'Ajuste manual',
      });
      if (parsedDelta > 0) {
        void triggerSync().catch(() => undefined);
        setRestockRefreshSignal((n) => n + 1);
      }
      onNotify(
        `Inventario actualizado para "${updated.name}": Existencia ${updated.stockQty}`,
      );
      setEditingProduct(null);
      setDeltaQty('1');
      await loadInventory(query, selectedStoreId);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al ajustar inventario',
        true,
      );
    } finally {
      setSubmitting(false);
    }
  }

  const selectedStoreLabel =
    stores.find((s) => s.id === selectedStoreId)?.name ?? storeStatus.storeName;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      {(restock || reports) && (
        <div className="subtabs-bar" role="tablist" aria-label="Vistas de inventario">
          {stock && <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'stock'}
            className={`subtab-btn ${activeTab === 'stock' ? 'active' : ''}`}
            onClick={() => setActiveTab('stock')}
          >
            Existencias
          </button>}
          {restock && <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'restock'}
            className={`subtab-btn ${activeTab === 'restock' ? 'active' : ''}`}
            onClick={() => setActiveTab('restock')}
          >
            Por surtir
            {pendingRestockCount !== null && (
              <span className="subtab-badge" data-testid="restock-pending-badge">
                {pendingRestockCount}
              </span>
            )}
          </button>}
          {reports && <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'reports'}
            className={`subtab-btn ${activeTab === 'reports' ? 'active' : ''}`}
            onClick={() => setActiveTab('reports')}
          >
            Ventas / Reportes
          </button>}
        </div>
      )}

      {!canAdjust && (
        <div className="notice-readonly" role="status">
          Solo lectura. Solicita permiso para ajustar inventario.
        </div>
      )}

      {restock && activeTab === 'restock' && (
        <RestockQueuePanel
          storeStatus={storeStatus}
          stores={stores}
          onNotify={onNotify}
          onInventoryChanged={() => void loadInventory(query, selectedStoreId)}
          onPendingCountChange={setPendingRestockCount}
          refreshSignal={restockRefreshSignal}
        />
      )}

      {reports && activeTab === 'reports' && (
        <SalesReportPanel
          storeStatus={storeStatus}
          stores={stores}
          onNotify={onNotify}
        />
      )}

      {stock && activeTab === 'stock' && (
        <>
          {canAdjust && (
        <div className="panel">
          <div className="panel-header">
            <h2>Ingreso Rápido por Escáner</h2>
            <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
              Destino: {selectedStoreLabel}
            </span>
          </div>
          <div className="row" style={{ alignItems: 'flex-end' }}>
            <div className="field" style={{ flex: 1, minWidth: 220 }}>
              <label htmlFor="inv-scan-barcode">Código de barras (Enter)</label>
              <input
                ref={scanBarcodeRef}
                id="inv-scan-barcode"
                type="text"
                value={scanBarcode}
                onChange={(e) => setScanBarcode(e.target.value)}
                onKeyDown={(e) => void handleBarcodeKeyDown(e)}
                placeholder="Escanea o escribe el código y presiona Enter..."
              />
            </div>
            <div className="field">
              <label htmlFor="inv-scan-qty">Cantidad (Enter)</label>
              <input
                ref={scanQtyRef}
                id="inv-scan-qty"
                type="number"
                value={scanQty}
                onChange={(e) => setScanQty(e.target.value)}
                onKeyDown={(e) => void handleScanQtyKeyDown(e)}
                style={{ width: 110 }}
              />
            </div>
            <button
              type="button"
              className="btn btn-success"
              disabled={!scannedProduct || submittingScan}
              onClick={() => void submitQuickScan()}
            >
              {submittingScan ? 'Aplicando...' : 'Ingresar'}
            </button>
          </div>
          {scannedProduct && (
            <div
              style={{
                marginTop: 8,
                fontSize: 'calc(13px * var(--pos-text-scale, 1))',
                display: 'flex',
                gap: 12,
                alignItems: 'center',
              }}
            >
              <strong>{scannedProduct.name}</strong>
              <span style={{ color: 'var(--text-muted)' }}>
                {scannedProduct.size} / {scannedProduct.color}
              </span>
              <span>
                Stock actual en {selectedStoreLabel}:{' '}
                <strong>{scannedStoreStock ?? 'Sin dato'}</strong>
              </span>
            </div>
          )}
        </div>
      )}

      <div className="panel">
        <div className="panel-header">
          <h2>Inventario de Sucursal ({actions.F4})</h2>
          <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
            Sucursal: {selectedStoreLabel}
          </span>
        </div>

        <div className="row" style={{ marginBottom: 8 }}>
          {otherStock && (
            <div className="field" style={{ minWidth: 220 }}>
              <label htmlFor="inv-store-select">Sucursal destino</label>
              <select
                id="inv-store-select"
                value={selectedStoreId}
                onChange={(e) => void handleStoreChange(e.target.value)}
              >
                {stores.length === 0 ? (
                  <option value={storeStatus.storeId}>
                    {storeStatus.storeName}
                  </option>
                ) : (
                  stores.map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.name} ({s.role === 'master' ? 'Master' : 'Satélite'})
                    </option>
                  ))
                )}
              </select>
            </div>
          )}
          <input
            type="text"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              void loadInventory(e.target.value, selectedStoreId);
            }}
            placeholder="Filtrar inventario por código, nombre, talla o color..."
            style={{ flex: 1 }}
          />
          <button
            type="button"
            className="btn"
            onClick={() => void loadInventory(query, selectedStoreId)}
          >
            Actualizar
          </button>
        </div>

        <div className="pos-table-wrap">
          <table className="pos-table">
            <thead>
              <tr>
                <th>Código / SKU</th>
                <th>Prenda</th>
                <th>Talla / Color</th>
                <th className="num">Precio</th>
                <th>Existencia y Apartados</th>
                {canAdjust && <th>Ajuste</th>}
              </tr>
            </thead>
            <tbody>
              {items.map((item) => (
                <tr key={item.id}>
                  <td>
                    <div>{item.barcode}</div>
                    <div style={{ fontSize: 'calc(11px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                      {item.sku}
                    </div>
                  </td>
                  <td style={{ fontWeight: 600 }}>{item.name}</td>
                  <td>
                    {item.size} / {item.color}
                  </td>
                  <td className="num">{formatCents(item.priceCents)}</td>
                  <td>
                    <StockReadout
                      stockKnown={item.stockKnown} stockQty={item.stockQty}
                      apartadosQty={item.apartadosQty}
                    />
                  </td>
                  {canAdjust && (
                    <td>
                      <button
                        type="button"
                        className="btn btn-primary"
                        onClick={() => setEditingProduct(item)}
                      >
                        Ajustar
                      </button>
                    </td>
                  )}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      {canAdjust && editingProduct && (
        <div className="panel">
          <div className="panel-header">
            <h2>Ajustar Existencia: {editingProduct.name}</h2>
            <button
              type="button"
              className="btn"
              onClick={() => setEditingProduct(null)}
            >
              Cancelar
            </button>
          </div>
          <form onSubmit={handleAdjustSubmit} className="row">
            <div className="field">
              <label htmlFor="inv-delta">Delta (+/- piezas)</label>
              <input
                id="inv-delta"
                type="number"
                value={deltaQty}
                onChange={(e) => setDeltaQty(e.target.value)}
                style={{ width: 120 }}
              />
            </div>
            <div className="field" style={{ flex: 1, minWidth: 220 }}>
              <label htmlFor="inv-reason">Motivo del ajuste</label>
              <input
                id="inv-reason"
                type="text"
                value={reason}
                onChange={(e) => setReason(e.target.value)}
                required
              />
            </div>
            <button
              type="submit"
              className="btn btn-success"
              disabled={submitting}
            >
              {submitting ? 'Aplicando...' : 'Aplicar Ajuste'}
            </button>
          </form>
        </div>
      )}
        </>
      )}
    </div>
  );
};
