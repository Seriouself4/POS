import { useCan } from '../lib/session';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  adjustInventory,
  completeCatalogField,
  completeProducts,
  generateProductBarcode,
  getCatalogParseVocab,
  listProductStoreInventories,
  onCatalogUpdated,
  printProductLabel,
  upsertProduct,
} from '../lib/ipc';
import { MAX_LABEL_TEXT_CHARS } from '../lib/barcodeSvg';
import { parseProductDescription } from '../lib/descriptionParser';
import { formatCents } from '../lib/format';
import {
  MAX_DELTA,
  MAX_MONEY_CENTS,
  numericErrorMessage,
  parseMoneyCents,
  parseSint,
  parseUint,
} from '../lib/numeric';
import { useTabCompletion } from '../hooks/useTabCompletion';
import { BarcodeLabelPreview } from './BarcodeLabelPreview';
import { CompletionList, completionOptionId } from './CompletionList';
import { NumericInput } from './NumericInput';
import type {
  CatalogParseVocabDto,
  ProductStockDto,
  ProductStoreStockDto,
  ProductUpsertInput,
  StoreStatusDto,
} from '../types/pos';

type FieldProvenance = 'default' | 'inferred' | 'manual' | 'loaded';

interface CatalogViewProps {
  storeStatus: StoreStatusDto | null;
  onNotify: (text: string, isError?: boolean) => void;
}

const EMPTY_VOCAB: CatalogParseVocabDto = {
  colors: [],
  sizes: [],
  models: [],
};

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
  size: '',
  color: '',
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

  const loadedProductIdRef = useRef<string | null>(null);
  const parseVocabRef = useRef<CatalogParseVocabDto>(EMPTY_VOCAB);
  const vocabSeqRef = useRef(0);
  const sizeProvRef = useRef<FieldProvenance>('default');
  const colorProvRef = useRef<FieldProvenance>('default');
  const formNameRef = useRef('');
  const formIdRef = useRef<string | null>(null);
  formNameRef.current = form.name;
  formIdRef.current = form.id;

  const canEdit = can('catalog');

  const applyParsedDescription = useCallback(
    (description: string, vocab: CatalogParseVocabDto) => {
      if (!canEdit || formIdRef.current) return;
      const parsed = parseProductDescription(description, vocab);
      setForm((prev) => {
        let nextSize = prev.size;
        let nextColor = prev.color;

        if (sizeProvRef.current === 'default' || sizeProvRef.current === 'inferred') {
          if (parsed.size !== null) {
            nextSize = parsed.size;
            sizeProvRef.current = 'inferred';
          } else if (sizeProvRef.current === 'inferred') {
            nextSize = '';
            sizeProvRef.current = 'default';
          }
        }

        if (colorProvRef.current === 'default' || colorProvRef.current === 'inferred') {
          if (parsed.color !== null) {
            nextColor = parsed.color;
            colorProvRef.current = 'inferred';
          } else if (colorProvRef.current === 'inferred') {
            nextColor = '';
            colorProvRef.current = 'default';
          }
        }

        if (nextSize === prev.size && nextColor === prev.color) {
          return prev;
        }
        return { ...prev, size: nextSize, color: nextColor };
      });
    },
    [canEdit],
  );

  const refreshParseVocab = useCallback(async () => {
    const seq = ++vocabSeqRef.current;
    try {
      const vocab = await getCatalogParseVocab();
      if (seq !== vocabSeqRef.current) return;
      parseVocabRef.current = vocab;
      if (formNameRef.current.trim() && !formIdRef.current) {
        applyParsedDescription(formNameRef.current, vocab);
      }
    } catch {
      // Ignore vocabulary refresh errors (e.g., offline/restricted permissions)
    }
  }, [applyParsedDescription]);

  // Refresh vocab on mount and window focus
  useEffect(() => {
    void refreshParseVocab();
    const handleWindowFocus = () => {
      void refreshParseVocab();
    };
    window.addEventListener('focus', handleWindowFocus);
    return () => {
      window.removeEventListener('focus', handleWindowFocus);
    };
  }, [refreshParseVocab]);

  // Refresh vocab on manual sync updates
  const lastSyncAt = storeStatus?.lastSyncAt ?? null;
  const prevSyncAtRef = useRef<string | null>(lastSyncAt);
  useEffect(() => {
    if (lastSyncAt && lastSyncAt !== prevSyncAtRef.current) {
      prevSyncAtRef.current = lastSyncAt;
      void refreshParseVocab();
    } else {
      prevSyncAtRef.current = lastSyncAt;
    }
  }, [lastSyncAt, refreshParseVocab]);

  // Refresh vocab on catalog:updated events from sync worker
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void onCatalogUpdated(() => {
      if (!cancelled) {
        void refreshParseVocab();
      }
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refreshParseVocab]);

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
    sizeProvRef.current = 'loaded';
    colorProvRef.current = 'loaded';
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
    setLabelFeedback(null);
    onNotify('Prenda existente encontrada — modo actualización');
    await loadStoreStocks(p.id);
  }

  function handleReset() {
    loadedProductIdRef.current = null;
    sizeProvRef.current = 'default';
    colorProvRef.current = 'default';
    setForm(EMPTY_FORM);
    setLoadedProduct(null);
    setStoreInventories([]);
    setStoreDeltas({});
    setCopiesInput('1');
    setLabelFeedback(null);
  }

  const nonPriceDisabled = !canEdit && Boolean(form.id);
  const metadataDisabled = !canEdit;

  const barcodeCompletion = useTabCompletion<ProductStockDto>({
    query: form.barcode,
    enabled: !nonPriceDisabled && !form.id,
    isBarcodeField: true,
    fetchSuggestions: (query) => completeProducts(query, 'barcode_or_name'),
    getCanonicalText: (item) => item.barcode,
    onFillText: (text) => setForm((prev) => ({ ...prev, barcode: text })),
    onSelect: (item) => {
      void selectExistingProduct(item);
    },
  });

  const nameCompletion = useTabCompletion<ProductStockDto>({
    query: form.name,
    enabled: !nonPriceDisabled && !form.id,
    fetchSuggestions: (query) => completeProducts(query, 'description'),
    getCanonicalText: (item) => item.name,
    onFillText: (text) => {
      setForm((prev) => ({ ...prev, name: text }));
      applyParsedDescription(text, parseVocabRef.current);
    },
    onSelect: (item) => {
      void selectExistingProduct(item);
    },
  });

  const categoryCompletion = useTabCompletion<string>({
    query: form.category,
    enabled: !metadataDisabled,
    fetchSuggestions: (query) => completeCatalogField('category', query),
    getCanonicalText: (item) => item,
    onFillText: (text) => setForm((prev) => ({ ...prev, category: text })),
    onSelect: (item) => setForm((prev) => ({ ...prev, category: item })),
  });

  const sizeCompletion = useTabCompletion<string>({
    query: form.size,
    enabled: !metadataDisabled,
    fetchSuggestions: (query) => completeCatalogField('size', query),
    getCanonicalText: (item) => item,
    onFillText: (text) => {
      sizeProvRef.current = 'manual';
      setForm((prev) => ({ ...prev, size: text }));
    },
    onSelect: (item) => {
      sizeProvRef.current = 'manual';
      setForm((prev) => ({ ...prev, size: item }));
    },
  });

  const colorCompletion = useTabCompletion<string>({
    query: form.color,
    enabled: !metadataDisabled,
    fetchSuggestions: (query) => completeCatalogField('color', query),
    getCanonicalText: (item) => item,
    onFillText: (text) => {
      colorProvRef.current = 'manual';
      setForm((prev) => ({ ...prev, color: text }));
    },
    onSelect: (item) => {
      colorProvRef.current = 'manual';
      setForm((prev) => ({ ...prev, color: item }));
    },
  });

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
    const parsedPrice = parseMoneyCents(form.pricePesos, {
      allowZero: true,
      minCents: 0,
      maxCents: MAX_MONEY_CENTS,
    });
    if (!parsedPrice.ok) {
      onNotify(
        numericErrorMessage(
          parsedPrice.reason,
          'Precio de venta',
          '$0.00–$9,999,999.99',
        ),
        true,
      );
      return;
    }
    const parsedCost = parseMoneyCents(form.costPesos, {
      allowZero: true,
      minCents: 0,
      maxCents: MAX_MONEY_CENTS,
    });
    if (!parsedCost.ok) {
      onNotify(
        numericErrorMessage(
          parsedCost.reason,
          'Costo',
          '$0.00–$9,999,999.99',
        ),
        true,
      );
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
        priceCents: parsedPrice.value,
        costCents: parsedCost.value,
        active: form.active,
      };
      const saved = await upsertProduct({ input });
      loadedProductIdRef.current = saved.id;
      sizeProvRef.current = 'loaded';
      colorProvRef.current = 'loaded';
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
      void refreshParseVocab();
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
    const parsedDeltaRes = parseSint(raw, {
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
    const parsedCopies = parseUint(copiesInput, {
      allowZero: false,
      min: 1,
      max: 100,
    });
    if (!parsedCopies.ok) {
      const msg = numericErrorMessage(parsedCopies.reason, 'Copias', '1–100');
      setLabelFeedback({ text: msg, isError: true });
      onNotify(msg, true);
      return;
    }
    const copies = parsedCopies.value;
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

  const previewPriceParsed = parseMoneyCents(form.pricePesos, {
    allowZero: true,
    minCents: 0,
    maxCents: MAX_MONEY_CENTS,
  });
  const previewPriceCents = previewPriceParsed.ok ? previewPriceParsed.value : 0;

  const labelPrinterName =
    storeStatus?.labelPrinter?.labelPrinterName?.trim() || '';

  const heading = form.id
    ? canEdit
      ? 'Actualizar Prenda / Modificar producto'
      : can('prices')
        ? 'Actualizar Precio / Modificar producto'
        : 'Consultar Prenda / Modificar producto'
    : !canEdit
      ? 'Buscar Prenda / Modificar producto'
      : 'Nueva Prenda / Modificar producto';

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
          <h2>{heading}</h2>
          <button type="button" className="btn" onClick={handleReset}>
            {canEdit ? 'Limpiar / Nueva Prenda' : 'Buscar otra prenda'}
          </button>
        </div>

        <form
          onSubmit={handleSave}
          style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
        >
          <div className="field">
            <label htmlFor="prod-barcode">Código o nombre de producto</label>
            <div className="completion-anchor">
              <input
                id="prod-barcode"
                type="text"
                role="combobox"
                aria-expanded={barcodeCompletion.isOpen}
                aria-controls="comp-prod-barcode"
                aria-autocomplete="list"
                aria-activedescendant={
                  barcodeCompletion.isOpen && barcodeCompletion.highlightedIdx >= 0
                    ? completionOptionId('comp-prod-barcode', barcodeCompletion.highlightedIdx)
                    : undefined
                }
                value={form.barcode}
                onChange={(e) => {
                  const val = e.target.value;
                  setForm((prev) => ({ ...prev, barcode: val }));
                }}
                onKeyDown={barcodeCompletion.onKeyDown}
                onFocus={() => void refreshParseVocab()}
                onBlur={barcodeCompletion.onBlur}
                disabled={nonPriceDisabled}
                required
                placeholder="Escanea código o escribe nombre (Tab completa)"
                autoComplete="off"
                style={{ width: '100%' }}
              />
              <CompletionList<ProductStockDto>
                id="comp-prod-barcode"
                ariaLabel="Sugerencias de código o producto"
                items={barcodeCompletion.items}
                totalMatches={barcodeCompletion.totalMatches}
                truncated={barcodeCompletion.truncated}
                isOpen={barcodeCompletion.isOpen}
                highlightedIdx={barcodeCompletion.highlightedIdx}
                onHighlight={barcodeCompletion.setHighlightedIdx}
                onSelect={barcodeCompletion.selectItem}
                getKey={(p) => p.id}
                renderItem={(p) => (
                  <>
                    <span className="completion-main">
                      {p.barcode} — {p.name}
                    </span>
                    <span className="completion-meta">
                      {formatCents(p.priceCents)}
                    </span>
                  </>
                )}
              />
            </div>
          </div>

          <div className="field">
            <label htmlFor="prod-name">Descripción de la prenda</label>
            <div className="completion-anchor">
              <input
                id="prod-name"
                type="text"
                role="combobox"
                aria-expanded={nameCompletion.isOpen}
                aria-controls="comp-prod-name"
                aria-autocomplete="list"
                aria-activedescendant={
                  nameCompletion.isOpen && nameCompletion.highlightedIdx >= 0
                    ? completionOptionId('comp-prod-name', nameCompletion.highlightedIdx)
                    : undefined
                }
                value={form.name}
                onChange={(e) => {
                  const val = e.target.value;
                  setForm((prev) => ({ ...prev, name: val }));
                  applyParsedDescription(val, parseVocabRef.current);
                }}
                onKeyDown={nameCompletion.onKeyDown}
                onFocus={() => void refreshParseVocab()}
                onBlur={nameCompletion.onBlur}
                disabled={nonPriceDisabled}
                required
                placeholder="Ej. Pantalón vaquero bleach 36"
                autoComplete="off"
                style={{ width: '100%' }}
              />
              <CompletionList<ProductStockDto>
                id="comp-prod-name"
                ariaLabel="Sugerencias de descripción"
                items={nameCompletion.items}
                totalMatches={nameCompletion.totalMatches}
                truncated={nameCompletion.truncated}
                isOpen={nameCompletion.isOpen}
                highlightedIdx={nameCompletion.highlightedIdx}
                onHighlight={nameCompletion.setHighlightedIdx}
                onSelect={nameCompletion.selectItem}
                getKey={(p) => p.id}
                renderItem={(p) => (
                  <>
                    <span className="completion-main">
                      {p.name} ({p.barcode})
                    </span>
                    <span className="completion-meta">
                      {formatCents(p.priceCents)}
                    </span>
                  </>
                )}
              />
            </div>
          </div>

          <div className="field">
            <label htmlFor="prod-category">Categoría</label>
            <div className="completion-anchor">
              <input
                id="prod-category"
                type="text"
                role="combobox"
                aria-expanded={categoryCompletion.isOpen}
                aria-controls="comp-prod-category"
                aria-autocomplete="list"
                aria-activedescendant={
                  categoryCompletion.isOpen && categoryCompletion.highlightedIdx >= 0
                    ? completionOptionId('comp-prod-category', categoryCompletion.highlightedIdx)
                    : undefined
                }
                value={form.category}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, category: e.target.value }))
                }
                onKeyDown={categoryCompletion.onKeyDown}
                onBlur={categoryCompletion.onBlur}
                disabled={metadataDisabled}
                placeholder="Ej. Ropa, Pantalón, Camisa"
                autoComplete="off"
                style={{ width: '100%' }}
              />
              <CompletionList<string>
                id="comp-prod-category"
                ariaLabel="Sugerencias de categoría"
                items={categoryCompletion.items}
                totalMatches={categoryCompletion.totalMatches}
                truncated={categoryCompletion.truncated}
                isOpen={categoryCompletion.isOpen}
                highlightedIdx={categoryCompletion.highlightedIdx}
                onHighlight={categoryCompletion.setHighlightedIdx}
                onSelect={categoryCompletion.selectItem}
                getKey={(item) => item}
                renderItem={(item) => (
                  <span className="completion-main">{item}</span>
                )}
              />
            </div>
          </div>

          <div className="field">
            <label htmlFor="prod-size">Talla</label>
            <div className="completion-anchor">
              <input
                id="prod-size"
                type="text"
                role="combobox"
                aria-expanded={sizeCompletion.isOpen}
                aria-controls="comp-prod-size"
                aria-autocomplete="list"
                aria-activedescendant={
                  sizeCompletion.isOpen && sizeCompletion.highlightedIdx >= 0
                    ? completionOptionId('comp-prod-size', sizeCompletion.highlightedIdx)
                    : undefined
                }
                value={form.size}
                onChange={(e) => {
                  sizeProvRef.current = 'manual';
                  setForm((prev) => ({ ...prev, size: e.target.value }));
                }}
                onKeyDown={sizeCompletion.onKeyDown}
                onBlur={sizeCompletion.onBlur}
                disabled={metadataDisabled}
                placeholder="Ej. 36, M, CH"
                autoComplete="off"
                style={{ width: '100%' }}
              />
              <CompletionList<string>
                id="comp-prod-size"
                ariaLabel="Sugerencias de talla"
                items={sizeCompletion.items}
                totalMatches={sizeCompletion.totalMatches}
                truncated={sizeCompletion.truncated}
                isOpen={sizeCompletion.isOpen}
                highlightedIdx={sizeCompletion.highlightedIdx}
                onHighlight={sizeCompletion.setHighlightedIdx}
                onSelect={sizeCompletion.selectItem}
                getKey={(item) => item}
                renderItem={(item) => (
                  <span className="completion-main">{item}</span>
                )}
              />
            </div>
          </div>

          <div className="field">
            <label htmlFor="prod-color">Color</label>
            <div className="completion-anchor">
              <input
                id="prod-color"
                type="text"
                role="combobox"
                aria-expanded={colorCompletion.isOpen}
                aria-controls="comp-prod-color"
                aria-autocomplete="list"
                aria-activedescendant={
                  colorCompletion.isOpen && colorCompletion.highlightedIdx >= 0
                    ? completionOptionId('comp-prod-color', colorCompletion.highlightedIdx)
                    : undefined
                }
                value={form.color}
                onChange={(e) => {
                  colorProvRef.current = 'manual';
                  setForm((prev) => ({ ...prev, color: e.target.value }));
                }}
                onKeyDown={colorCompletion.onKeyDown}
                onBlur={colorCompletion.onBlur}
                disabled={metadataDisabled}
                placeholder="Ej. Azul, Negro, Bleach"
                autoComplete="off"
                style={{ width: '100%' }}
              />
              <CompletionList<string>
                id="comp-prod-color"
                ariaLabel="Sugerencias de color"
                items={colorCompletion.items}
                totalMatches={colorCompletion.totalMatches}
                truncated={colorCompletion.truncated}
                isOpen={colorCompletion.isOpen}
                highlightedIdx={colorCompletion.highlightedIdx}
                onHighlight={colorCompletion.setHighlightedIdx}
                onSelect={colorCompletion.selectItem}
                getKey={(item) => item}
                renderItem={(item) => (
                  <span className="completion-main">{item}</span>
                )}
              />
            </div>
          </div>

          <div className="catalog-money-row">
            <div className="field">
              <label htmlFor="prod-price">Precio Venta ($)</label>
              <NumericInput
                id="prod-price"
                disabled={!can('prices')}
                kind="money"
                value={form.pricePesos}
                placeholder="0.00"
                onValueChange={(v) =>
                  setForm((prev) => ({ ...prev, pricePesos: v }))
                }
              />
            </div>
            <div className="field">
              <label htmlFor="prod-cost">Costo ($)</label>
              <NumericInput
                id="prod-cost"
                kind="money"
                value={form.costPesos}
                placeholder="0.00"
                onValueChange={(v) =>
                  setForm((prev) => ({ ...prev, costPesos: v }))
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
              <NumericInput
                id="prod-label-copies"
                kind="uint"
                value={copiesInput}
                onValueChange={setCopiesInput}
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
                            <NumericInput
                              kind="sint"
                              value={storeDeltas[s.storeId] ?? ''}
                              onValueChange={(v) =>
                                setStoreDeltas((prev) => ({
                                  ...prev,
                                  [s.storeId]: v,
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
