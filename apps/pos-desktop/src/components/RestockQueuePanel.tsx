import { useCan } from '../lib/session';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  adjustInventory,
  completeProducts,
  getRestockPreferences,
  getRestockQueue,
  resetRestockQueue,
  searchProducts,
  setRestockPinnedStore,
  triggerSync,
} from '../lib/ipc';
import type {
  ProductStockDto,
  RestockQueueItemDto,
  RestockQueueResponseDto,
  StoreDto,
  StoreStatusDto,
} from '../types/pos';
import { useTabCompletion } from '../hooks/useTabCompletion';
import { MAX_QTY, numericErrorMessage, parseUint } from '../lib/numeric';
import { CompletionList, completionOptionId } from './CompletionList';
import { NumericInput } from './NumericInput';

interface RestockQueuePanelProps {
  storeStatus: StoreStatusDto;
  stores: StoreDto[];
  onNotify: (msg: string, isError?: boolean) => void;
  onInventoryChanged?: () => void;
  onPendingCountChange?: (count: number) => void;
  refreshSignal?: number;
}

export function getTodayLocalStartUtc(): string {
  const now = new Date();
  return new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
    0,
    0,
    0,
    0,
  ).toISOString();
}

export function resolveDefaultRestockStoreId(
  stores: StoreDto[],
  pinnedStoreId: string | null | undefined,
  fallbackStoreId: string,
): string {
  if (
    pinnedStoreId &&
    (stores.length === 0 || stores.some((s) => s.id === pinnedStoreId))
  ) {
    return pinnedStoreId;
  }
  const firstSatellite = stores.find((s) => s.role !== 'master');
  if (firstSatellite) {
    return firstSatellite.id;
  }
  return fallbackStoreId || stores[0]?.id || '';
}

function formatLocalHms(iso: string | undefined): string {
  if (!iso) return '--:--:--';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '--:--:--';
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  const ss = String(d.getSeconds()).padStart(2, '0');
  return `${hh}:${mm}:${ss}`;
}

export const RestockQueuePanel: React.FC<RestockQueuePanelProps> = ({
  storeStatus,
  stores,
  onNotify,
  onInventoryChanged,
  onPendingCountChange,
  refreshSignal = 0,
}) => {
  const can = useCan();
  const otherStock = can("stock_other");
  const [selectedStoreId, setSelectedStoreId] = useState<string>('');
  const [isPinned, setIsPinned] = useState(false);
  const [prefsLoaded, setPrefsLoaded] = useState(false);
  const [pinnedPrefId, setPinnedPrefId] = useState<string | null>(null);
  const userChangedStoreRef = useRef(false);

  const [queueData, setQueueData] = useState<RestockQueueResponseDto | null>(
    null,
  );
  const [loading, setLoading] = useState(false);
  const [searchFilter, setSearchFilter] = useState('');

  const [scanBarcode, setScanBarcode] = useState('');
  const [scanQty, setScanQty] = useState('1');
  const [scannedProduct, setScannedProduct] = useState<ProductStockDto | null>(
    null,
  );
  const [submittingScan, setSubmittingScan] = useState(false);
  const [busyProductId, setBusyProductId] = useState<string | null>(null);

  const [confirmResetOpen, setConfirmResetOpen] = useState(false);
  const [resetting, setResetting] = useState(false);

  const scanBarcodeRef = useRef<HTMLInputElement | null>(null);
  const scanQtyRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    let cancelled = false;
    async function loadPrefs() {
      let pinned: string | null = null;
      try {
        const prefs = otherStock ? await getRestockPreferences() : { pinnedStoreId: null };
        pinned = prefs.pinnedStoreId ?? null;
      } catch {
        pinned = null;
      }
      if (cancelled) return;
      setPinnedPrefId(pinned);
      setPrefsLoaded(true);
    }
    void loadPrefs();
    return () => {
      cancelled = true;
    };
  }, [otherStock]);

  useEffect(() => {
    if (!prefsLoaded || userChangedStoreRef.current) return;
    const resolved = !otherStock ? storeStatus.storeId : resolveDefaultRestockStoreId(
      stores,
      pinnedPrefId,
      storeStatus.storeId,
    );
    if (resolved) {
      setSelectedStoreId(resolved);
      setIsPinned(Boolean(pinnedPrefId && pinnedPrefId === resolved));
    }
  }, [prefsLoaded, pinnedPrefId, stores, storeStatus.storeId, otherStock]);

  const loadQueue = useCallback(
    async (storeId: string, silent = false) => {
      if (!storeId) return;
      if (!silent) setLoading(true);
      try {
        const data = await getRestockQueue({
          storeId,
          todayStartUtc: getTodayLocalStartUtc(),
        });
        setQueueData(data);
        onPendingCountChange?.(data.totalPendingQty);
      } catch (err) {
        if (!silent) {
          onNotify(
            err instanceof Error
              ? err.message
              : 'Error cargando cola por surtir',
            true,
          );
        }
      } finally {
        if (!silent) setLoading(false);
      }
    },
    [onNotify, onPendingCountChange],
  );

  useEffect(() => {
    if (!selectedStoreId) return;
    void loadQueue(selectedStoreId);
  }, [selectedStoreId, refreshSignal, loadQueue]);

  useEffect(() => {
    if (!selectedStoreId) return;
    const timer = window.setInterval(() => {
      void loadQueue(selectedStoreId, true);
    }, 10_000);
    return () => {
      window.clearInterval(timer);
    };
  }, [selectedStoreId, loadQueue]);

  async function handleStoreSelect(nextStoreId: string) {
    userChangedStoreRef.current = true;
    setSelectedStoreId(nextStoreId);
    setConfirmResetOpen(false);
    if (isPinned) {
      try {
        await setRestockPinnedStore({ storeId: nextStoreId });
      } catch (err) {
        onNotify(
          err instanceof Error
            ? err.message
            : 'No se pudo guardar sucursal fijada',
          true,
        );
      }
    }
  }

  async function handleTogglePin(checked: boolean) {
    setIsPinned(checked);
    try {
      await setRestockPinnedStore({
        storeId: checked ? selectedStoreId || null : null,
      });
      onNotify(
        checked
          ? 'Sucursal fijada para Por surtir.'
          : 'Sucursal desfijada de Por surtir.',
      );
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'No se pudo actualizar preferencia de sucursal',
        true,
      );
    }
  }

  async function resolveBarcodeProduct(
    code: string,
  ): Promise<ProductStockDto | null> {
    const matches = await searchProducts({ query: code, limit: 20 });
    const exact = matches.find(p => p.barcode === code) ?? matches.find(p => p.sku === code);
    return exact ?? null;
  }

  function selectScannedProduct(exact: ProductStockDto) {
    const inQueue = queueData?.items.find((i) => i.productId === exact.id);
    const suggestedQty =
      inQueue && inQueue.pendingQty > 0 ? String(inQueue.pendingQty) : '1';
    setScanBarcode(exact.barcode);
    setScannedProduct(exact);
    setScanQty(suggestedQty);
    setTimeout(() => {
      scanQtyRef.current?.focus();
      scanQtyRef.current?.select();
    }, 0);
  }

  const restockCompletion = useTabCompletion<ProductStockDto>({
    query: scanBarcode,
    fetchSuggestions: (q) => completeProducts(q, 'barcode_or_name', 20),
    getCanonicalText: (p) => p.barcode || p.name,
    onFillText: (text) => setScanBarcode(text),
    onSelect: (p) => selectScannedProduct(p),
    isBarcodeField: true,
  });

  async function handleBarcodeKeyDown(
    e: React.KeyboardEvent<HTMLInputElement>,
  ) {
    restockCompletion.onKeyDown(e);
    if (e.key !== 'Enter' || e.defaultPrevented) return;
    e.preventDefault();
    const code = scanBarcode.trim();
    if (!code) return;
    try {
      const exact = await resolveBarcodeProduct(code);
      if (!exact) {
        setScannedProduct(null);
        onNotify(`No se encontró prenda con código "${code}".`, true);
        return;
      }
      selectScannedProduct(exact);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error buscando código',
        true,
      );
    }
  }

  async function submitQuickScan() {
    if (!selectedStoreId) return;
    let target = scannedProduct;
    if (!target) {
      const code = scanBarcode.trim();
      if (!code) return;
      try {
        target = await resolveBarcodeProduct(code);
      } catch (err) {
        onNotify(
          err instanceof Error ? err.message : 'Error buscando código',
          true,
        );
        return;
      }
      if (!target) {
        onNotify(`No se encontró prenda con código "${code}".`, true);
        return;
      }
    }

    const parsedQty = parseUint(scanQty, {
      allowZero: false,
      min: 1,
      max: MAX_QTY,
    });
    if (!parsedQty.ok) {
      onNotify(
        numericErrorMessage(
          parsedQty.reason,
          'Cantidad a surtir',
          `1–${MAX_QTY}`,
        ),
        true,
      );
      return;
    }
    const qty = parsedQty.value;

    setSubmittingScan(true);
    try {
      if (!can('adjustments')) throw new Error('Sin permiso para ajustar inventario.');
      const updated = await adjustInventory({
        productId: target.id,
        storeId: selectedStoreId,
        deltaQty: qty,
        reason: 'master_adjustment',
      });
      void triggerSync().catch(() => undefined);
      onNotify(
        `Surtido registrado para "${updated.name}" (+${qty}). Existencia: ${updated.stockQty}`,
      );
      setScannedProduct(null);
      setScanBarcode('');
      setScanQty('1');
      await loadQueue(selectedStoreId);
      onInventoryChanged?.();
      setTimeout(() => {
        scanBarcodeRef.current?.focus();
      }, 0);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error registrando surtido',
        true,
      );
    } finally {
      setSubmittingScan(false);
    }
  }

  async function handleRestockRow(item: RestockQueueItemDto) {
    if (!selectedStoreId || item.pendingQty <= 0) return;
    setBusyProductId(item.productId);
    try {
      if (!can('adjustments')) throw new Error('Sin permiso para ajustar inventario.');
      const updated = await adjustInventory({
        productId: item.productId,
        storeId: selectedStoreId,
        deltaQty: item.pendingQty,
        reason: 'master_adjustment',
      });
      void triggerSync().catch(() => undefined);
      onNotify(
        `Surtido completo para "${item.name}" (+${item.pendingQty}). Existencia: ${updated.stockQty}`,
      );
      await loadQueue(selectedStoreId);
      onInventoryChanged?.();
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al surtir prenda',
        true,
      );
    } finally {
      setBusyProductId(null);
    }
  }

  async function handleConfirmResetCutoff() {
    if (!selectedStoreId) return;
    setResetting(true);
    try {
      const res = await resetRestockQueue({ storeId: selectedStoreId });
      setConfirmResetOpen(false);
      onNotify(
        res.offlineNotice
          ? `Corte reiniciado localmente. ${res.offlineNotice}`
          : 'Cola marcada como surtida y corte reiniciado.',
      );
      await loadQueue(selectedStoreId);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al reiniciar corte',
        true,
      );
    } finally {
      setResetting(false);
    }
  }

  const filteredItems = useMemo(() => {
    const items = queueData?.items ?? [];
    const term = searchFilter.trim().toLowerCase();
    if (!term) return items;
    return items.filter(
      (i) =>
        i.barcode.toLowerCase().includes(term) ||
        i.sku.toLowerCase().includes(term) ||
        i.name.toLowerCase().includes(term) ||
        i.category.toLowerCase().includes(term) ||
        i.color.toLowerCase().includes(term) ||
        i.size.toLowerCase().includes(term),
    );
  }, [queueData, searchFilter]);

  const storeOptions =
    otherStock && stores.length > 0
      ? stores
      : [
          {
            id: storeStatus.storeId,
            code: storeStatus.storeId,
            name: storeStatus.storeName,
            role: storeStatus.role,
          },
        ];

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      {queueData?.offlineFallback && (
        <div className="notice-warning" role="status">
          {queueData.offlineNotice ||
            'Mostrando datos locales (sin conexión al servidor Master).'}
        </div>
      )}

      <div className="panel">
        <div className="panel-header">
          <h2>Por surtir a sucursal</h2>
          <div className="row" style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
            <span>
              Última actualización: {formatLocalHms(queueData?.refreshedAtUtc)}
            </span>
            <button
              type="button"
              className="btn"
              onClick={() => void loadQueue(selectedStoreId)}
              disabled={loading || !selectedStoreId}
            >
              {loading ? 'Actualizando...' : 'Actualizar'}
            </button>
          </div>
        </div>

        <div className="row" style={{ alignItems: 'flex-end', marginBottom: 8 }}>
          <div className="field" style={{ minWidth: 220 }}>
            <label htmlFor="restock-store-select">Sucursal a surtir</label>
            <select
              id="restock-store-select"
              value={selectedStoreId}
              onChange={(e) => void handleStoreSelect(e.target.value)}
            >
              {storeOptions.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.name} ({s.role === 'master' ? 'Master' : 'Satélite'})
                </option>
              ))}
            </select>
          </div>

          {otherStock && <label
            className="row"
            style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', paddingBottom: 6, cursor: 'pointer' }}
          >
            <input
              type="checkbox"
              checked={isPinned}
              onChange={(e) => void handleTogglePin(e.target.checked)}
            />
            Fijar sucursal
          </label>}

          <div style={{ marginLeft: 'auto', display: 'flex', gap: 8 }}>
            {!confirmResetOpen ? (
              <button
                type="button"
                className="btn"
                onClick={() => setConfirmResetOpen(true)}
                disabled={!can('restock_reset') || !selectedStoreId || resetting}
              >
                Marcar todo surtido / Reiniciar corte
              </button>
            ) : (
              <div className="row" role="group" aria-label="Confirmar reinicio de corte">
                <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', fontWeight: 600 }}>
                  ¿Reiniciar corte de pendientes?
                </span>
                <button
                  type="button"
                  className="btn btn-danger"
                  onClick={() => void handleConfirmResetCutoff()}
                  disabled={resetting}
                >
                  {resetting ? 'Reiniciando...' : 'Confirmar reinicio'}
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => setConfirmResetOpen(false)}
                  disabled={resetting}
                >
                  Cancelar
                </button>
              </div>
            )}
          </div>
        </div>

        {/* Barcode quick-scanner */}
        <div className="row" style={{ alignItems: 'flex-end', marginBottom: 10 }}>
          <div className="field" style={{ flex: 1, minWidth: 220 }}>
            <label htmlFor="restock-scan-barcode">
              Escaneo rápido para surtir (Enter)
            </label>
            <div className="completion-anchor" style={{ position: 'relative' }}>
              <input
                ref={scanBarcodeRef}
                id="restock-scan-barcode"
                type="text"
                role="combobox"
                aria-autocomplete="list"
                aria-expanded={restockCompletion.isOpen}
                aria-controls="restock-scan-completion"
                aria-activedescendant={
                  restockCompletion.isOpen &&
                  restockCompletion.highlightedIdx >= 0
                    ? completionOptionId(
                        'restock-scan-completion',
                        restockCompletion.highlightedIdx,
                      )
                    : undefined
                }
                value={scanBarcode}
                onChange={(e) => {
                  setScanBarcode(e.target.value);
                  setScannedProduct(null);
                }}
                onKeyDown={(e) => void handleBarcodeKeyDown(e)}
                onBlur={restockCompletion.onBlur}
                placeholder="Escanea o escribe código de barras y presiona Enter..."
                style={{ width: '100%' }}
              />
              <CompletionList<ProductStockDto>
                id="restock-scan-completion"
                items={restockCompletion.items}
                totalMatches={restockCompletion.totalMatches}
                truncated={restockCompletion.truncated}
                isOpen={restockCompletion.isOpen}
                highlightedIdx={restockCompletion.highlightedIdx}
                onHighlight={restockCompletion.setHighlightedIdx}
                onSelect={(prod) => restockCompletion.selectItem(prod)}
                getKey={(prod) => prod.id}
                ariaLabel="Sugerencias de prendas para surtir"
                renderItem={(prod) => (
                  <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8, width: '100%' }}>
                    <span>
                      <strong>{prod.name}</strong>{' '}
                      <span style={{ color: 'var(--text-muted)', fontSize: '0.9em' }}>
                        {prod.barcode} · {prod.size} / {prod.color}
                      </span>
                    </span>
                  </div>
                )}
              />
            </div>
          </div>
          <div className="field">
            <label htmlFor="restock-scan-qty">Cantidad</label>
            <NumericInput
              ref={scanQtyRef}
              id="restock-scan-qty"
              kind="uint"
              value={scanQty}
              onValueChange={setScanQty}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  void submitQuickScan();
                }
              }}
              style={{ width: 96 }}
            />
          </div>
          <button
            type="button"
            className="btn btn-success"
            disabled={!can('adjustments') || (!scannedProduct && !scanBarcode.trim()) || submittingScan}
            onClick={() => void submitQuickScan()}
          >
            {submittingScan ? 'Aplicando...' : 'Ingresar'}
          </button>
        </div>

        <div className="row" style={{ marginBottom: 8 }}>
          <input
            type="text"
            value={searchFilter}
            onChange={(e) => setSearchFilter(e.target.value)}
            placeholder="Filtrar cola por código, producto, talla o color..."
            style={{ flex: 1 }}
            aria-label="Filtrar cola por surtir"
          />
          <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
            Total por surtir: <strong>{queueData?.totalPendingQty ?? 0}</strong> pzas
          </span>
        </div>

        <div className="pos-table-wrap">
          <table className="pos-table">
            <thead>
              <tr>
                <th>Código / SKU</th>
                <th>Producto</th>
                <th>Talla / Color</th>
                <th className="num">Vendidas desde corte</th>
                <th className="num">Surtidas</th>
                <th className="num">Por surtir</th>
                <th className="num">Existencia actual</th>
                <th>Acción</th>
              </tr>
            </thead>
            <tbody>
              {filteredItems.length === 0 ? (
                <tr>
                  <td
                    colSpan={8}
                    style={{
                      textAlign: 'center',
                      color: 'var(--text-muted)',
                      padding: 18,
                    }}
                  >
                    No hay prendas pendientes por surtir desde el corte actual.
                  </td>
                </tr>
              ) : (
                filteredItems.map((item) => (
                  <tr key={item.productId}>
                    <td>
                      <div>{item.barcode}</div>
                      <div style={{ fontSize: 'calc(11px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                        {item.sku}
                      </div>
                    </td>
                    <td>
                      <div style={{ fontWeight: 600 }}>{item.name}</div>
                      <div style={{ fontSize: 'calc(11px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                        {item.category}
                      </div>
                    </td>
                    <td>
                      {item.size} / {item.color}
                    </td>
                    <td className="num">{item.netSoldQty}</td>
                    <td className="num">{item.masterRestockedQty}</td>
                    <td className="num" style={{ fontWeight: 700 }}>
                      {item.pendingQty}
                    </td>
                    <td className="num">
                      {item.stockKnown === false ? 'Sin dato' : item.currentStockQty}
                    </td>
                    <td>
                      <button
                        type="button"
                        className="btn btn-primary"
                        disabled={!can('adjustments') ||
                          item.pendingQty <= 0 || busyProductId === item.productId
                        }
                        onClick={() => void handleRestockRow(item)}
                      >
                        {busyProductId === item.productId
                          ? 'Surtiendo...'
                          : 'Surtir todo'}
                      </button>
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
};
