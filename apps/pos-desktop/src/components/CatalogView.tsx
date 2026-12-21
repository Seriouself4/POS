import { actions } from '../lib/actions';
import { useCan } from '../lib/session';
import React, { useEffect, useRef, useState } from 'react';
import {
  adjustInventory,
  generateProductBarcode,
  listProductStoreInventories,
  printProductLabel,
  searchProducts,
  upsertProduct,
} from '../lib/ipc';
import { MAX_LABEL_TEXT_CHARS } from '../lib/barcodeSvg';
import { formatCents, parsePesosToCents } from '../lib/format';
import { BarcodeLabelPreview } from './BarcodeLabelPreview';
import type {
  ProductStockDto,
  ProductStoreStockDto,
  ProductUpsertInput,
  StoreStatusDto,
} from '../types/pos';

interface CatalogViewProps {
  storeStatus: StoreStatusDto | null;
  onNotify: (text: string, isError?: boolean) => void;
}

const EMPTY_FORM: {
  id: string | null;
  barcode: string;
  name: string;
  labelText: string;
  category: string;
  size: string;
  color: string;
  pricePesos: string;
  costPesos: string;
  active: boolean;
} = {
  id: null,
  barcode: '',
  name: '',
  labelText: '',
  category: 'Ropa',
  size: 'M',
  color: 'Negro',
  pricePesos: '0.00',
  costPesos: '0.00',
  active: true,
};

export const CatalogView: React.FC<CatalogViewProps> = ({
  onNotify, storeStatus,
}) => {
  const can = useCan();
  const [form, setForm] = useState(EMPTY_FORM);
  const [loadedProduct, setLoadedProduct] = useState<ProductStockDto | null>(null);
  const [storeInventories, setStoreInventories] = useState<ProductStoreStockDto[]>([]);
  const [barcodeSuggestions, setBarcodeSuggestions] = useState<ProductStockDto[]>([]);
  const [nameSuggestions, setNameSuggestions] = useState<ProductStockDto[]>([]);
  const [saving, setSaving] = useState(false);
  const [storeDeltas, setStoreDeltas] = useState<Record<string, string>>({});
  const [adjustingStoreId, setAdjustingStoreId] = useState<string | null>(null);
  const [generatingBarcode, setGeneratingBarcode] = useState(false);
  const [copiesInput, setCopiesInput] = useState('1');
  const [printingLabel, setPrintingLabel] = useState(false);
  const [labelFeedback, setLabelFeedback] = useState<{
    text: string;
    isError: boolean;
  } | null>(null);

  const lookupSeqRef = useRef(0);
  const loadedProductIdRef = useRef<string | null>(null);
  const selectingSuggestionRef = useRef(false);
  const canEdit = can('catalog');

  async function loadStoreStocks(productId: string) {
    if (!can("stock_local") && !can("stock_other")) return;
    try {
      const stocks = await listProductStoreInventories({ productId });
      if (loadedProductIdRef.current !== productId) return;
      setStoreInventories(can('stock_other') ? stocks : stocks.filter(stock => stock.storeId === storeStatus?.storeId));
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'Error cargando existencias por sucursal',
        true,
      );
    }
  }

  async function selectExistingProduct(p: ProductStockDto) {
    if (loadedProductIdRef.current === p.id) return;
    loadedProductIdRef.current = p.id;
    setStoreInventories([]);
    setLoadedProduct(p);
    setForm({
      id: p.id,
      barcode: p.barcode,
      name: p.name,
      labelText: p.labelText ?? '',
      category: p.category,
      size: p.size,
      color: p.color,
      pricePesos: (p.priceCents / 100).toFixed(2),
      costPesos: (p.costCents / 100).toFixed(2),
      active: p.active,
    });
    setBarcodeSuggestions([]);
    setNameSuggestions([]);
    setLabelFeedback(null);
    onNotify('Prenda existente encontrada — modo actualización');
    await loadStoreStocks(p.id);
  }

  function handleReset() {
    lookupSeqRef.current += 1;
    loadedProductIdRef.current = null;
    selectingSuggestionRef.current = false;
    setForm(EMPTY_FORM);
    setLoadedProduct(null);
    setStoreInventories([]);
    setBarcodeSuggestions([]);
    setNameSuggestions([]);
    setStoreDeltas({});
    setCopiesInput('1');
    setLabelFeedback(null);
  }

  async function runSuggestions(
    query: string,
    target: 'barcode' | 'name',
  ) {
    const trimmed = query.trim();
    if (!trimmed || form.id) {
      if (target === 'barcode') setBarcodeSuggestions([]);
      else setNameSuggestions([]);
      return;
    }
    const seq = ++lookupSeqRef.current;
    try {
      const matches = await searchProducts({ query: trimmed, limit: 8 });
      if (seq !== lookupSeqRef.current) return;
      if (target === 'barcode') setBarcodeSuggestions(matches);
      else setNameSuggestions(matches);
    } catch {
      // ignore live suggestion errors
    }
  }

  async function handleBarcodeBlur() {
    setTimeout(() => setBarcodeSuggestions([]), 150);
    if (
      selectingSuggestionRef.current ||
      loadedProductIdRef.current ||
      form.id ||
      !form.barcode.trim()
    ) {
      return;
    }
    const code = form.barcode.trim();
    try {
      const matches = await searchProducts({ query: form.barcode.trim(), limit: 10 });
      if (selectingSuggestionRef.current || loadedProductIdRef.current) return;
      const exact = matches.find((p) => p.barcode === code);
      if (exact) {
        await selectExistingProduct(exact);
      }
    } catch {
      // ignore blur lookup failure
    }
  }

  async function handleNameBlur() {
    setTimeout(() => setNameSuggestions([]), 150);
    if (
      selectingSuggestionRef.current ||
      loadedProductIdRef.current ||
      form.id ||
      !form.name.trim()
    ) {
      return;
    }
    const nameLower = form.name.trim().toLowerCase();
    try {
      const matches = await searchProducts({ query: form.name.trim(), limit: 10 });
      if (selectingSuggestionRef.current || loadedProductIdRef.current) return;
      const exact = matches.find((p) => p.name.toLowerCase() === nameLower);
      if (exact) {
        await selectExistingProduct(exact);
      }
    } catch {
      // ignore blur lookup failure
    }
  }

  useEffect(() => {
    if (loadedProduct?.id) {
      void loadStoreStocks(loadedProduct.id);
    }
  }, [loadedProduct?.id]);

  async function handleSave(e: React.FormEvent) {
    e.preventDefault();
    if (!canEdit && !can('prices')) return;
    if ((!canEdit || !can('prices')) && !form.id) {
      onNotify(
        'Necesitas permiso para crear prendas.',
        true,
      );
      return;
    }
    if (!form.name.trim() || !form.barcode.trim()) {
      onNotify('Código de barras y descripción son obligatorios.', true);
      return;
    }
    setSaving(true);
    try {
      const input: ProductUpsertInput = {
        id: form.id,
        sku: loadedProduct ? loadedProduct.sku : form.barcode.trim(),
        barcode: form.barcode.trim(),
        name: form.name.trim(),
        labelText: form.labelText.trim() || null,
        category: form.category.trim() || 'General',
        size: form.size.trim(),
        color: form.color.trim(),
        priceCents: parsePesosToCents(form.pricePesos),
        costCents: parsePesosToCents(form.costPesos),
        active: form.active,
      };
      const saved = await upsertProduct({ input });
      loadedProductIdRef.current = saved.id;
      setLoadedProduct(saved);
      setForm({
        id: saved.id,
        barcode: saved.barcode,
        name: saved.name,
        labelText: saved.labelText ?? '',
        category: saved.category,
        size: saved.size,
        color: saved.color,
        pricePesos: (saved.priceCents / 100).toFixed(2),
        costPesos: (saved.costCents / 100).toFixed(2),
        active: saved.active,
      });
      onNotify(
        form.id
          ? canEdit
            ? `Prenda "${saved.name}" actualizada.`
            : `Precio actualizado para "${saved.name}".`
          : `Prenda "${saved.name}" guardada.`,
      );
      await loadStoreStocks(saved.id);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error guardando prenda',
        true,
      );
    } finally {
      setSaving(false);
    }
  }

  async function handleStoreAdjust(storeStock: ProductStoreStockDto) {
    if (!can('adjustments') || !form.id) return;
    const raw = storeDeltas[storeStock.storeId] ?? '';
    const parsedDelta = parseInt(raw, 10);
    if (!Number.isFinite(parsedDelta) || parsedDelta === 0) {
      onNotify('Ingresa una cantidad de ajuste distinta de 0.', true);
      return;
    }
    setAdjustingStoreId(storeStock.storeId);
    try {
      await adjustInventory({
        productId: form.id,
        storeId: storeStock.storeId,
        deltaQty: parsedDelta,
        reason: 'Ajuste desde catálogo',
      });
      setStoreDeltas((prev) => ({ ...prev, [storeStock.storeId]: '' }));
      onNotify(
        `Existencia ajustada en ${storeStock.storeName} (${parsedDelta > 0 ? `+${parsedDelta}` : parsedDelta}).`,
      );
      await loadStoreStocks(form.id);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error ajustando existencia',
        true,
      );
    } finally {
      setAdjustingStoreId(null);
    }
  }

  function clampCopies(raw: string): number {
    const parsed = Math.round(Number(raw));
    if (!Number.isFinite(parsed) || parsed < 1) return 1;
    if (parsed > 100) return 100;
    return parsed;
  }

  async function handleGenerateBarcode() {
    if (!canEdit) return;
    setGeneratingBarcode(true);
    setLabelFeedback(null);
    try {
      const result = await generateProductBarcode({
        size: form.size.trim() || null,
      });
      setForm((prev) => ({ ...prev, barcode: result.barcode }));
      const msg = `Código generado: ${result.barcode}.`;
      setLabelFeedback({ text: msg, isError: false });
      onNotify(msg);
    } catch (err) {
      const msg =
        err instanceof Error ? err.message : 'Error generando código';
      setLabelFeedback({ text: msg, isError: true });
      onNotify(msg, true);
    } finally {
      setGeneratingBarcode(false);
    }
  }

  async function handlePrintLabel() {
    if (!form.id) {
      const msg = 'Guarda la prenda antes de imprimir la etiqueta.';
      setLabelFeedback({ text: msg, isError: true });
      onNotify(msg, true);
      return;
    }
    const copies = clampCopies(copiesInput);
    setCopiesInput(String(copies));
    setPrintingLabel(true);
    setLabelFeedback(null);
    try {
      const result = await printProductLabel({
        productId: form.id,
        copies,
      });
      const msg = `Enviada${result.copies === 1 ? '' : 's'} ${result.copies} etiqueta${result.copies === 1 ? '' : 's'} a ${result.printerName}.`;
      setLabelFeedback({ text: msg, isError: false });
      onNotify(msg);
    } catch (err) {
      const msg =
        err instanceof Error ? err.message : 'Error imprimiendo etiqueta';
      setLabelFeedback({ text: msg, isError: true });
      onNotify(msg, true);
    } finally {
      setPrintingLabel(false);
    }
  }

  let previewPriceCents = 0;
  try {
    previewPriceCents = parsePesosToCents(form.pricePesos);
  } catch {
    previewPriceCents = 0;
  }

  const labelPrinterName =
    storeStatus?.labelPrinter?.labelPrinterName?.trim() || '';

  const nonPriceDisabled = !canEdit && Boolean(form.id);
  const metadataDisabled = !canEdit;

  const submitLabel = saving
    ? 'Guardando...'
    : form.id
      ? canEdit
        ? 'Actualizar Prenda'
        : 'Actualizar Precio'
      : 'Guardar Prenda';

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      {!canEdit && (
        <div className="notice-readonly" role="status">
          {can('prices') ? 'Solo puedes cambiar precios. Busca una prenda existente por código o descripción.' : 'Solo lectura. Busca una prenda existente por código o descripción.'}
        </div>
      )}

      <div className="catalog-layout-grid">
      <div className="panel">
        <div className="panel-header">
          <h2>
            {form.id
              ? canEdit
                ? `Actualizar Prenda (${actions.F3})`
                : `Actualizar Precio (${actions.F3})`
              : !canEdit ? `Buscar Prenda (${actions.F3})` : `Nueva Prenda (${actions.F3})`}
          </h2>
          <button type="button" className="btn" onClick={handleReset}>
            {canEdit ? 'Limpiar / Nueva Prenda' : 'Buscar otra prenda'}
          </button>
        </div>

        <form
          onSubmit={handleSave}
          style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
        >
          <div className="grid-2">
            <div className="field" style={{ position: 'relative' }}>
              <label htmlFor="prod-barcode">Código de barras *</label>
              <input
                id="prod-barcode"
                type="text"
                value={form.barcode}
                onChange={(e) => {
                  const val = e.target.value;
                  setForm((prev) => ({ ...prev, barcode: val }));
                  void runSuggestions(val, 'barcode');
                }}
                onBlur={() => void handleBarcodeBlur()}
                disabled={nonPriceDisabled}
                required
                autoComplete="off"
              />
              {barcodeSuggestions.length > 0 && (
                <div
                  className="panel"
                  style={{
                    position: 'absolute',
                    top: '100%',
                    left: 0,
                    right: 0,
                    zIndex: 20,
                    padding: 4,
                    maxHeight: 200,
                    overflowY: 'auto',
                  }}
                >
                  {barcodeSuggestions.map((p) => (
                    <button
                      key={p.id}
                      type="button"
                      className="btn"
                      style={{
                        width: '100%',
                        justifyContent: 'space-between',
                        textAlign: 'left',
                        marginBottom: 2,
                      }}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        selectingSuggestionRef.current = true;
                        void selectExistingProduct(p).finally(() => {
                          selectingSuggestionRef.current = false;
                        });
                      }}
                    >
                      <span>
                        <strong>{p.barcode}</strong> — {p.name}
                      </span>
                      <span>{formatCents(p.priceCents)}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>

            <div className="field" style={{ position: 'relative' }}>
              <label htmlFor="prod-name">Descripción de la prenda *</label>
              <input
                id="prod-name"
                type="text"
                value={form.name}
                onChange={(e) => {
                  const val = e.target.value;
                  setForm((prev) => ({ ...prev, name: val }));
                  void runSuggestions(val, 'name');
                }}
                onBlur={() => void handleNameBlur()}
                disabled={nonPriceDisabled}
                required
                autoComplete="off"
              />
              {nameSuggestions.length > 0 && (
                <div
                  className="panel"
                  style={{
                    position: 'absolute',
                    top: '100%',
                    left: 0,
                    right: 0,
                    zIndex: 20,
                    padding: 4,
                    maxHeight: 200,
                    overflowY: 'auto',
                  }}
                >
                  {nameSuggestions.map((p) => (
                    <button
                      key={p.id}
                      type="button"
                      className="btn"
                      style={{
                        width: '100%',
                        justifyContent: 'space-between',
                        textAlign: 'left',
                        marginBottom: 2,
                      }}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        selectingSuggestionRef.current = true;
                        void selectExistingProduct(p).finally(() => {
                          selectingSuggestionRef.current = false;
                        });
                      }}
                    >
                      <span>
                        <strong>{p.name}</strong> ({p.barcode})
                      </span>
                      <span>{formatCents(p.priceCents)}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          </div>

          <div className="grid-3">
            <div className="field">
              <label htmlFor="prod-category">Categoría</label>
              <input
                id="prod-category"
                type="text"
                value={form.category}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, category: e.target.value }))
                }
                disabled={metadataDisabled}
              />
            </div>
            <div className="field">
              <label htmlFor="prod-size">Talla</label>
              <input
                id="prod-size"
                type="text"
                value={form.size}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, size: e.target.value }))
                }
                disabled={metadataDisabled}
              />
            </div>
            <div className="field">
              <label htmlFor="prod-color">Color</label>
              <input
                id="prod-color"
                type="text"
                value={form.color}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, color: e.target.value }))
                }
                disabled={metadataDisabled}
              />
            </div>
          </div>

          <div className="grid-2">
            <div className="field">
              <label htmlFor="prod-price">Precio Venta ($)</label>
              <input
                id="prod-price"
                disabled={!can('prices')}
                type="text"
                value={form.pricePesos}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, pricePesos: e.target.value }))
                }
              />
            </div>
            <div className="field">
              <label htmlFor="prod-cost">Costo ($)</label>
              <input
                id="prod-cost"
                type="text"
                value={form.costPesos}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, costPesos: e.target.value }))
                }
                disabled={metadataDisabled}
              />
            </div>
          </div>

          <label className="row" style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))' }}>
            <input
              type="checkbox"
              checked={form.active}
              onChange={(e) =>
                setForm((prev) => ({ ...prev, active: e.target.checked }))
              }
              disabled={metadataDisabled}
            />
            Prenda activa para venta
          </label>

          {(canEdit || can('prices')) && <div className="row">
            <button
              type="submit"
              className="btn btn-primary"
              disabled={saving || ((!canEdit || !can('prices')) && !form.id)}
            >
              {submitLabel}
            </button>
          </div>}
        </form>
      </div>

      <div className="panel label-card">
        <div className="panel-header">
          <h2>Etiqueta térmica (50×25 mm)</h2>
        </div>

        <div className="label-preview-frame">
          <BarcodeLabelPreview
            barcode={form.barcode}
            labelText={form.labelText}
            name={form.name}
            size={form.size}
            priceCents={previewPriceCents}
          />
        </div>

        <div className="label-controls">
          <div className="field">
            <div className="label-counter-row">
              <label htmlFor="prod-label-text">Texto de etiqueta</label>
              <span className="label-counter" aria-live="polite">
                {form.labelText.length}/{MAX_LABEL_TEXT_CHARS}
              </span>
            </div>
            <input
              id="prod-label-text"
              type="text"
              maxLength={MAX_LABEL_TEXT_CHARS}
              value={form.labelText}
              onChange={(e) =>
                setForm((prev) => ({
                  ...prev,
                  labelText: e.target.value.slice(0, MAX_LABEL_TEXT_CHARS),
                }))
              }
              disabled={metadataDisabled}
              placeholder="Ej. CAMISA OXFORD M"
              autoComplete="off"
            />
          </div>

          <div className="label-actions-row">
            <div className="field" style={{ width: 92 }}>
              <label htmlFor="prod-label-copies">Copias</label>
              <input
                id="prod-label-copies"
                type="number"
                min={1}
                max={100}
                value={copiesInput}
                onChange={(e) => setCopiesInput(e.target.value)}
                onBlur={() => setCopiesInput(String(clampCopies(copiesInput)))}
              />
            </div>

            {canEdit && (
              <button
                type="button"
                className="btn"
                onClick={() => void handleGenerateBarcode()}
                disabled={generatingBarcode}
              >
                {generatingBarcode ? 'Generando...' : 'Generar código'}
              </button>
            )}

            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handlePrintLabel()}
              disabled={printingLabel || !form.id}
            >
              {printingLabel ? 'Imprimiendo...' : 'Imprimir etiqueta'}
            </button>
          </div>

          <div className="label-printer-status">
            <span>Impresora de etiquetas:</span>{' '}
            <strong>{labelPrinterName || 'No configurada'}</strong>
          </div>

          {!form.id && (
            <div className="label-hint" role="note">
              Guarda la prenda para imprimir su etiqueta.
            </div>
          )}

          {labelFeedback && (
            <div
              className={
                labelFeedback.isError ? 'notice-error' : 'notice-success'
              }
              role="status"
            >
              {labelFeedback.text}
            </div>
          )}
        </div>
      </div>
      </div>

      {form.id && (can('stock_local') || can('stock_other')) && (
        <div className="panel">
          <div className="panel-header">
            <h2>Existencias por Sucursal</h2>
            <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
              {loadedProduct?.barcode} — {loadedProduct?.name}
            </span>
          </div>
          <div className="pos-table-wrap">
            <table className="pos-table">
              <thead>
                <tr>
                  <th>Sucursal</th>
                  <th>Rol</th>
                  <th className="num">Existencia</th>
                  <th className="num">Apartados</th>
                  {can('adjustments') && <th>Ajuste</th>}
                </tr>
              </thead>
              <tbody>
                {storeInventories.length === 0 ? (
                  <tr>
                    <td
                      colSpan={can('adjustments') ? 5 : 4}
                      style={{
                        textAlign: 'center',
                        color: 'var(--text-muted)',
                        padding: 16,
                      }}
                    >
                      Sin registros de inventario por sucursal.
                    </td>
                  </tr>
                ) : (
                  storeInventories.map((s) => (
                    <tr key={s.storeId}>
                      <td style={{ fontWeight: 600 }}>{s.storeName}</td>
                      <td>{s.role === 'master' ? 'Master' : 'Satélite'}</td>
                      <td className="num">{s.stockKnown === false ? 'Sin dato' : s.stockQty}</td>
                      <td className="num">{s.apartadosQty}</td>
                      {can('adjustments') && (
                        <td>
                          <div className="row" style={{ gap: 6 }}>
                            <input
                              type="number"
                              value={storeDeltas[s.storeId] ?? ''}
                              onChange={(e) =>
                                setStoreDeltas((prev) => ({
                                  ...prev,
                                  [s.storeId]: e.target.value,
                                }))
                              }
                              placeholder="+/-"
                              style={{ width: 80 }}
                            />
                            <button
                              type="button"
                              className="btn btn-primary"
                              disabled={adjustingStoreId === s.storeId}
                              onClick={() => void handleStoreAdjust(s)}
                            >
                              {adjustingStoreId === s.storeId
                                ? '...'
                                : 'Ajustar'}
                            </button>
                          </div>
                        </td>
                      )}
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}
    </div>
  );
};
