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

type MasterInventoryTab = 'stock' | 'restock' | 'reports';

interface InventoryViewProps {
  storeStatus: StoreStatusDto;
  onNotify: (msg: string, isError?: boolean) => void;
}

export const InventoryView: React.FC<InventoryViewProps> = ({
  storeStatus,
  onNotify,
}) => {
  const isMaster = storeStatus.role === 'master';

  const [activeTab, setActiveTab] = useState<MasterInventoryTab>('stock');
  const [pendingRestockCount, setPendingRestockCount] = useState<number | null>(
    null,
  );
  const [restockRefreshSignal, setRestockRefreshSignal] = useState(0);

  const [query, setQuery] = useState('');
  const [items, setItems] = useState<ProductStockDto[]>([]);
  const [stores, setStores] = useState<StoreDto[]>([]);
  const [selectedStoreId, setSelectedStoreId] = useState(storeStatus.storeId);

  // Manual row adjustment state (Master only)
  const [editingProduct, setEditingProduct] = useState<ProductStockDto | null>(
    null,
  );
  const [deltaQty, setDeltaQty] = useState('1');
  const [reason, setReason] = useState('Ajuste de inventario Master');
  const [submitting, setSubmitting] = useState(false);

  // Quick scanner restock state (Master only)
  const [scanBarcode, setScanBarcode] = useState('');
  const [scanQty, setScanQty] = useState('1');
  const [scannedProduct, setScannedProduct] = useState<ProductStockDto | null>(
    null,
  );
  const [scannedStoreStock, setScannedStoreStock] = useState<number | null>(
    null,
  );
  const [submittingScan, setSubmittingScan] = useState(false);

  const scanBarcodeRef = useRef<HTMLInputElement | null>(null);
  const scanQtyRef = useRef<HTMLInputElement | null>(null);

  async function loadInventory(q: string, storeId?: string) {
    try {
      const list = await listInventory({
        query: q.trim() || undefined,
        storeId: isMaster ? storeId : undefined,
      });
      setItems(list);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error cargando inventario',
        true,
      );
    }
  }

  useEffect(() => {
    setSelectedStoreId(storeStatus.storeId);
    void loadInventory('', storeStatus.storeId);
    if (isMaster) {
      let cancelled = false;
      void Promise.all([
        listStores(),
        getRestockPreferences().catch(() => ({ pinnedStoreId: null })),
      ])
        .then(([storeList, prefs]) => {
          if (cancelled) return;
          setStores(storeList);
          const defaultRestockStore = resolveDefaultRestockStoreId(
            storeList,
            prefs.pinnedStoreId,
            storeStatus.storeId,
          );
          if (defaultRestockStore) {
            void getRestockQueue({
              storeId: defaultRestockStore,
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
  }, [isMaster, storeStatus.storeId]);

  async function handleStoreChange(nextStoreId: string) {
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
        (p) => p.barcode.toLowerCase() === code.toLowerCase(),
      );
      if (!exact) {
        setScannedProduct(null);
        setScannedStoreStock(null);
        onNotify(`No se encontró prenda con código "${code}".`, true);
        return;
      }
      let storeStock = exact.stockQty;
      const inList = items.find((i) => i.id === exact.id);
      if (inList) {
        storeStock = inList.stockQty;
      } else {
        const storeItems = await listInventory({
          query: exact.barcode,
          storeId: selectedStoreId,
        });
        const foundInStore = storeItems.find((i) => i.id === exact.id);
        if (foundInStore) storeStock = foundInStore.stockQty;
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
    if (!isMaster || !scannedProduct) return;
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
        reason: 'Ingreso por escaneo Master',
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
    if (!isMaster || !editingProduct) return;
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
        reason: reason.trim() || 'Ajuste manual Master',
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
      {isMaster && (
        <div className="subtabs-bar" role="tablist" aria-label="Vistas de inventario Master">
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'stock'}
            className={`subtab-btn ${activeTab === 'stock' ? 'active' : ''}`}
            onClick={() => setActiveTab('stock')}
          >
            Existencias
          </button>
          <button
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
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'reports'}
            className={`subtab-btn ${activeTab === 'reports' ? 'active' : ''}`}
            onClick={() => setActiveTab('reports')}
          >
            Ventas / Reportes
          </button>
        </div>
      )}

      {!isMaster && (
        <div className="notice-readonly" role="status">
          Solo lectura en sucursal Satélite — ajustes únicamente en Master
        </div>
      )}

      {isMaster && activeTab === 'restock' && (
        <RestockQueuePanel
          storeStatus={storeStatus}
          stores={stores}
          onNotify={onNotify}
          onInventoryChanged={() => void loadInventory(query, selectedStoreId)}
          onPendingCountChange={setPendingRestockCount}
          refreshSignal={restockRefreshSignal}
        />
      )}

      {isMaster && activeTab === 'reports' && (
        <SalesReportPanel
          storeStatus={storeStatus}
          stores={stores}
          onNotify={onNotify}
        />
      )}

      {(!isMaster || activeTab === 'stock') && (
        <>
          {isMaster && (
        <div className="panel">
          <div className="panel-header">
            <h2>Ingreso Rápido por Escáner (Master)</h2>
            <span style={{ fontSize: 12, color: 'var(--text-muted)' }}>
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
                fontSize: 13,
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
                <strong>{scannedStoreStock ?? scannedProduct.stockQty}</strong>
              </span>
            </div>
          )}
        </div>
      )}

      <div className="panel">
        <div className="panel-header">
          <h2>Inventario de Sucursal (F4 Inventario)</h2>
          <span style={{ fontSize: 12, color: 'var(--text-muted)' }}>
            Sucursal: {selectedStoreLabel} ({isMaster ? 'Master' : 'Satélite'})
          </span>
        </div>

        <div className="row" style={{ marginBottom: 8 }}>
          {isMaster && (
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
                {isMaster && <th>Ajuste (Master)</th>}
              </tr>
            </thead>
            <tbody>
              {items.map((item) => (
                <tr key={item.id}>
                  <td>
                    <div>{item.barcode}</div>
                    <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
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
                      stockQty={item.stockQty}
                      apartadosQty={item.apartadosQty}
                    />
                  </td>
                  {isMaster && (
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

      {isMaster && editingProduct && (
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
