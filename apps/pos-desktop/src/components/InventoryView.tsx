import { actions } from '../lib/actions';
import { useCan } from '../lib/session';
import React, { useEffect, useRef, useState } from 'react';
import {
  adjustInventory,
  completeProducts,
  getRestockPreferences,
  getRestockQueue,
  listInventory,
  listStores,
  searchProducts,
  triggerSync,
} from '../lib/ipc';
import { formatCents } from '../lib/format';
import { MAX_DELTA, numericErrorMessage, parseSint } from '../lib/numeric';
import type { ProductStockDto, StoreDto, StoreStatusDto } from '../types/pos';
import { useTabCompletion } from '../hooks/useTabCompletion';
import { CompletionList, completionOptionId } from './CompletionList';
import { NumericInput } from './NumericInput';
import {
  getTodayLocalStartUtc,
  resolveDefaultRestockStoreId,
  RestockQueuePanel,
} from './RestockQueuePanel';
import { SalesReportPanel } from './SalesReportPanel';
import { StockReadout } from './StockReadout';
import { InventorySummaryPanel } from './InventorySummaryPanel';

type InventoryTab = 'stock' | 'summary' | 'restock' | 'reports';

interface InventoryViewProps {
  storeStatus: StoreStatusDto;
  onNotify: (msg: string, isError?: boolean) => void;
  isOffline?: boolean;
}

export const InventoryView: React.FC<InventoryViewProps> = ({
  storeStatus,
  onNotify,
  isOffline,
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

  async function selectScannedProduct(exact: ProductStockDto) {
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
    setScanBarcode(exact.barcode);
    setScannedProduct(exact);
    setScannedStoreStock(storeStock);
    setScanQty('1');
    setTimeout(() => {
      scanQtyRef.current?.focus();
      scanQtyRef.current?.select();
    }, 0);
  }

  const invCompletion = useTabCompletion<ProductStockDto>({
    query: scanBarcode,
    fetchSuggestions: (q) => completeProducts(q, 'barcode_or_name', 20),
    getCanonicalText: (p) => p.barcode || p.name,
    onFillText: (text) => setScanBarcode(text),
    onSelect: (p) => {
      void selectScannedProduct(p).catch((err) => {
        onNotify(
          err instanceof Error ? err.message : 'Error buscando código',
          true,
        );
      });
    },
    isBarcodeField: true,
    enabled: stock && canAdjust && activeTab === 'stock',
  });

  async function handleBarcodeKeyDown(
    e: React.KeyboardEvent<HTMLInputElement>,
  ) {
    invCompletion.onKeyDown(e);
    if (e.key !== 'Enter' || e.defaultPrevented) return;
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
      await selectScannedProduct(exact);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error buscando código',
        true,
      );
    }
  }

  async function submitQuickScan() {
    if (!canAdjust || !scannedProduct) return;
    const parsedQty = parseSint(scanQty, {
      allowZero: false,
      min: -MAX_DELTA,
      max: MAX_DELTA,
    });
    if (!parsedQty.ok) {
      onNotify(
        numericErrorMessage(
          parsedQty.reason,
          'Cantidad',
          `-${MAX_DELTA}–${MAX_DELTA}, ≠ 0`,
        ),
        true,
      );
      return;
    }
    const qty = parsedQty.value;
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
    const parsedDeltaRes = parseSint(deltaQty, {
      allowZero: false,
      min: -MAX_DELTA,
      max: MAX_DELTA,
    });
    if (!parsedDeltaRes.ok) {
      onNotify(
        numericErrorMessage(
          parsedDeltaRes.reason,
          'Cantidad de ajuste',
          `-${MAX_DELTA}–${MAX_DELTA}, ≠ 0`,
        ),
        true,
      );
      return;
    }
    const parsedDelta = parsedDeltaRes.value;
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
      {(stock || restock || reports) && (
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
          {stock && <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'summary'}
            className={`subtab-btn ${activeTab === 'summary' ? 'active' : ''}`}
            onClick={() => setActiveTab('summary')}
          >
            Conteo / Resumen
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
          isOffline={isOffline}
          onOpenInventorySummary={() => setActiveTab('summary')}
        />
      )}

      {stock && activeTab === 'summary' && (
        <InventorySummaryPanel storeStatus={storeStatus} stores={stores} onNotify={onNotify} />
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
              <div className="completion-anchor" style={{ position: 'relative' }}>
                <input
                  ref={scanBarcodeRef}
                  id="inv-scan-barcode"
                  type="text"
                  role="combobox"
                  aria-autocomplete="list"
                  aria-expanded={invCompletion.isOpen}
                  aria-controls="inv-scan-completion"
                  aria-activedescendant={
                    invCompletion.isOpen && invCompletion.highlightedIdx >= 0
                      ? completionOptionId(
                          'inv-scan-completion',
                          invCompletion.highlightedIdx,
                        )
                      : undefined
                  }
                  value={scanBarcode}
                  onChange={(e) => setScanBarcode(e.target.value)}
                  onKeyDown={(e) => void handleBarcodeKeyDown(e)}
                  onBlur={invCompletion.onBlur}
                  placeholder="Escanea o escribe el código y presiona Enter..."
                  style={{ width: '100%' }}
                />
                <CompletionList<ProductStockDto>
                  id="inv-scan-completion"
                  items={invCompletion.items}
                  totalMatches={invCompletion.totalMatches}
                  truncated={invCompletion.truncated}
                  isOpen={invCompletion.isOpen}
                  highlightedIdx={invCompletion.highlightedIdx}
                  onHighlight={invCompletion.setHighlightedIdx}
                  onSelect={(prod) => invCompletion.selectItem(prod)}
                  getKey={(prod) => prod.id}
                  ariaLabel="Sugerencias de prendas para ingreso"
                  renderItem={(prod) => (
                    <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8, width: '100%' }}>
                      <span>
                        <strong>{prod.name}</strong>{' '}
                        <span style={{ color: 'var(--text-muted)', fontSize: '0.9em' }}>
                          {prod.barcode} · {prod.size} / {prod.color}
                        </span>
                      </span>
                      <span style={{ fontWeight: 600, whiteSpace: 'nowrap' }}>
                        {formatCents(prod.priceCents)}
                      </span>
                    </div>
                  )}
                />
              </div>
            </div>
            <div className="field">
              <label htmlFor="inv-scan-qty">Cantidad (Enter)</label>
              <NumericInput
                ref={scanQtyRef}
                id="inv-scan-qty"
                kind="sint"
                value={scanQty}
                onValueChange={setScanQty}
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
            id="inv-filter-input"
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
              <NumericInput
                id="inv-delta"
                kind="sint"
                value={deltaQty}
                onValueChange={setDeltaQty}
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
