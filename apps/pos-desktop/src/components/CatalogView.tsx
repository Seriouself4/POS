import {
  CATEGORY_PATHS,
  CATEGORY_SEPARATOR,
  DEPARTMENTS,
  ORIGIN_LABELS,
  categoryPath,
  defaultOriginForCategory,
} from '../lib/categories';
import { useCan } from '../lib/session';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  adjustInventory,
  applyProductPriceAutofill,
  getProductSiblings,
  completeCatalogField,
  completeProducts,
  generateProductBarcode,
  getCatalogParseVocab,
  getProductDeleteInfo,
  listProductStoreInventories,
  onCatalogUpdated,
  printProductLabel,
  softDeleteProduct,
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
import { PriceAutofillDialog } from './PriceAutofillDialog';
import { NumericInput } from './NumericInput';
import type {
  CatalogParseVocabDto,
  OriginType,
  ProductDeleteInfo,
  ProductStockDto,
  ProductSiblingsDto,
  ProductPriceChange,
  ProductStoreStockDto,
  ProductUpsertInput,
  StoreStatusDto,
} from '../types/pos';

function formatTransactionDate(iso: string): string {
  const dateOnly = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso.trim());
  if (dateOnly) {
    return `${dateOnly[3]}/${dateOnly[2]}/${dateOnly[1]}`;
  }
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) {
    const prefix = /^(\d{4})-(\d{2})-(\d{2})/.exec(iso.trim());
    return prefix ? `${prefix[3]}/${prefix[2]}/${prefix[1]}` : iso;
  }
  const dd = String(d.getUTCDate()).padStart(2, '0');
  const mm = String(d.getUTCMonth() + 1).padStart(2, '0');
  const yyyy = d.getUTCFullYear();
  return `${dd}/${mm}/${yyyy}`;
}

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
  originType: '' | OriginType;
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
  category: '',
  originType: '',
  size: '',
  color: '',
  pricePesos: '0.00',
  costPesos: '0.00',
  active: true,
};

function productForm(p: ProductStockDto): typeof EMPTY_FORM {
  return {
    id: p.id,
    barcode: p.barcode,
    name: p.name,
    labelText: p.labelText ?? '',
    category: p.category,
    originType: p.originType ?? '',
    size: p.size,
    color: p.color,
    pricePesos: (p.priceCents / 100).toFixed(2),
    costPesos: (p.costCents / 100).toFixed(2),
    active: p.active,
  };
}

export const CatalogView: React.FC<CatalogViewProps> = ({
  onNotify, storeStatus,
}) => {
  const can = useCan();
  const [form, setForm] = useState(EMPTY_FORM);
  const [loadedProduct, setLoadedProduct] = useState<ProductStockDto | null>(null);
  const [storeInventories, setStoreInventories] = useState<ProductStoreStockDto[]>([]);
  const [siblings, setSiblings] = useState<ProductSiblingsDto | null>(null);
  const [pendingSize, setPendingSize] = useState<ProductStockDto | null>(null);
  const [preview, setPreview] = useState<{
    primary: ProductUpsertInput;
    expectedPriceCents: number;
    siblings: ProductSiblingsDto;
  } | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const copiesRef = useRef<HTMLInputElement>(null);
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
  const [loadingDeleteInfo, setLoadingDeleteInfo] = useState(false);
  const [deleteModal, setDeleteModal] = useState<{
    product: ProductStockDto;
    info: ProductDeleteInfo;
  } | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);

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

  const stockRequest = useRef(0);
  async function loadStoreStocks(productId: string) {
    if (!can("stock_local") && !can("stock_other")) return;
    const request = ++stockRequest.current;
    try {
      const stocks = await listProductStoreInventories({ productId });
      if (request !== stockRequest.current || loadedProductIdRef.current !== productId) return;
      setStoreInventories(can('stock_other') ? stocks : stocks.filter(stock => stock.storeId === storeStatus?.storeId));
    } catch (err) {
      if (request !== stockRequest.current || loadedProductIdRef.current !== productId) return;
      onNotify(
        err instanceof Error
          ? err.message
          : 'Error cargando existencias por sucursal',
        true,
      );
    }
  }

  function loadProduct(p: ProductStockDto) {
    setSiblings(null);
    setStoreDeltas({});
    sizeCompletion.close();
    colorCompletion.close();
    loadedProductIdRef.current = p.id;
    sizeProvRef.current = 'loaded';
    colorProvRef.current = 'loaded';
    setStoreInventories([]);
    setLoadedProduct(p);
    setForm(productForm(p));
    setLabelFeedback(null);
  }

  function selectExistingProduct(p: ProductStockDto) {
    if (loadedProductIdRef.current === p.id) return;
    loadProduct(p);
    onNotify('Prenda existente encontrada — modo actualización');
  }

  function handleReset() {
    loadedProductIdRef.current = null;
    sizeProvRef.current = 'default';
    colorProvRef.current = 'default';
    barcodeCompletion.close();
    nameCompletion.close();
    sizeCompletion.close();
    colorCompletion.close();
    setSiblings(null);
    setForm(EMPTY_FORM);
    setLoadedProduct(null);
    setStoreInventories([]);
    setStoreDeltas({});
    setCopiesInput('1');
    setLabelFeedback(null);
    setDeleteModal(null);
    setDeleteError(null);
  }

  async function handleOpenDeleteModal() {
    if (!canEdit || !loadedProduct) return;
    const target = loadedProduct;
    setLoadingDeleteInfo(true);
    setDeleteError(null);
    try {
      const info = await getProductDeleteInfo(target.id);
      if (loadedProductIdRef.current !== target.id) return;
      setDeleteModal({ product: target, info });
    } catch (err) {
      onNotify(
        err instanceof Error
          ? err.message
          : 'Error consultando información de eliminación',
        true,
      );
    } finally {
      setLoadingDeleteInfo(false);
    }
  }

  async function handleConfirmDelete() {
    if (!deleteModal || deleteModal.info.openLayawayCount > 0 || deleting) return;
    const target = deleteModal.product;
    setDeleting(true);
    setDeleteError(null);
    try {
      await softDeleteProduct(target.id);
      handleReset();
      void refreshParseVocab();
      onNotify(`Prenda "${target.name}" eliminada.`);
    } catch (err) {
      setDeleteError(
        err instanceof Error ? err.message : 'Error eliminando prenda',
      );
    } finally {
      setDeleting(false);
    }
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

  const [department, subcategory = ''] = form.category.split(CATEGORY_SEPARATOR);
  const children = DEPARTMENTS.get(department) ?? [];
  const validCategory = CATEGORY_PATHS.includes(form.category);
  const legacyCategory = loadedProduct && loadedProduct.category === form.category && !validCategory;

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
    if (!loadedProduct) return;
    let cancelled = false;
    void loadStoreStocks(loadedProduct.id);
    void getProductSiblings(loadedProduct.id).then((result) => {
      if (!cancelled) setSiblings(result);
    }).catch((err) => {
      if (!cancelled) onNotify(err instanceof Error ? err.message : 'Error consultando tallas', true);
    });
    return () => { cancelled = true; };
  }, [loadedProduct]);

  const previous = siblings?.sameColor.find(p => p.id === siblings.previousId);
  const next = siblings?.sameColor.find(p => p.id === siblings.nextId);
  const editorBlocked = saving || Boolean(deleteModal || preview || pendingSize);
  const navigationBlocked = editorBlocked || generatingBarcode || loadingDeleteInfo;

  function focusCopies() {
    copiesRef.current?.focus();
    copiesRef.current?.select();
  }

  const focusAfterStep = useRef(false);
  useEffect(() => {
    if (focusAfterStep.current) {
      focusAfterStep.current = false;
      focusCopies();
    }
  }, [loadedProduct]);

  function changeSize(product: ProductStockDto) {
    focusAfterStep.current = true;
    setPendingSize(null);
    loadProduct(product);
  }

  function requestSize(product?: ProductStockDto) {
    if (!product || !loadedProduct || navigationBlocked) return;
    const baseline = productForm(loadedProduct);
    const fields = Object.keys(baseline) as (keyof typeof form)[];
    if (fields.some(key => form[key] !== baseline[key])) {
      setPendingSize(product);
      return;
    }
    changeSize(product);
  }

  function handleSizeKey(e: React.KeyboardEvent) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    if (!loadedProduct || navigationBlocked || e.nativeEvent.isComposing ||
        e.ctrlKey || e.metaKey || e.altKey || e.shiftKey ||
        e.target instanceof HTMLSelectElement || barcodeCompletion.isOpen ||
        nameCompletion.isOpen || sizeCompletion.isOpen || colorCompletion.isOpen) return;
    e.preventDefault();
    e.stopPropagation();
    requestSize(e.key === 'ArrowDown' ? previous : next);
  }

  async function handleSave(e: React.FormEvent) {
    e.preventDefault();
    if (saving || preview || pendingSize || deleteModal) return;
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
    if (!validCategory && !legacyCategory) {
      onNotify('Selecciona un departamento y, si corresponde, una subcategoría.', true);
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
        category: form.category,
        originType: form.originType ? form.originType : null,
        size: form.size.trim(),
        color: form.color.trim(),
        priceCents: parsedPrice.value,
        costCents: parsedCost.value,
        active: form.active,
      };
      if (loadedProduct && loadedProduct.priceCents !== input.priceCents) {
        const family = await getProductSiblings(loadedProduct.id, input);
        if (family.sameColor.length || family.otherColors.some(group => group.products.length)) {
          setPreviewError(null);
          setPreview({ primary: input, expectedPriceCents: loadedProduct.priceCents, siblings: family });
          return;
        }
      }
      const saved = await upsertProduct({ input });
      loadProduct(saved);
      onNotify(
        form.id
          ? canEdit
            ? `Prenda "${saved.name}" actualizada.`
            : `Precio actualizado para "${saved.name}".`
          : `Prenda "${saved.name}" guardada.`,
      );
      void refreshParseVocab();
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error guardando prenda',
        true,
      );
    } finally {
      setSaving(false);
    }
  }

  async function confirmPrices(changes: ProductPriceChange[]) {
    if (!preview || saving) return;
    setSaving(true);
    setPreviewError(null);
    try {
      const { product, updatedCount } = await applyProductPriceAutofill({
        primary: preview.primary,
        expectedPriceCents: preview.expectedPriceCents,
        siblings: changes,
      });
      setPreview(null);
      loadProduct(product);
      void refreshParseVocab();
      onNotify(`Prenda "${product.name}" actualizada. Otras prendas actualizadas: ${updatedCount}.`);
    } catch (err) {
      setPreviewError(err instanceof Error ? err.message : String(err));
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
      if (loadedProductIdRef.current !== form.id) return;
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
    if (printingLabel) return;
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
      if (loadedProductIdRef.current !== form.id) return;
      const msg = `Enviada${result.copies === 1 ? '' : 's'} ${result.copies} etiqueta${result.copies === 1 ? '' : 's'} a ${result.printerName}.`;
      setLabelFeedback({ text: msg, isError: false });
      onNotify(msg);
    } catch (err) {
      if (loadedProductIdRef.current !== form.id) return;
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
    <div onKeyDownCapture={handleSizeKey} style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      {!canEdit && (
        <div className="notice-readonly" role="status">
          {can('prices') ? 'Solo puedes cambiar precios. Busca una prenda existente por código o descripción.' : 'Solo lectura. Busca una prenda existente por código o descripción.'}
        </div>
      )}

      <div className="catalog-layout-grid" inert={editorBlocked}>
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
                onFocus={() => {
                  barcodeCompletion.onFocus();
                  void refreshParseVocab();
                }}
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
                onFocus={() => {
                  nameCompletion.onFocus();
                  void refreshParseVocab();
                }}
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
            <label htmlFor="prod-category">Departamento</label>
            <select
              id="prod-category"
              value={legacyCategory ? '' : department}
              disabled={metadataDisabled}
              onChange={(event) => {
                const category = categoryPath(event.target.value);
                setForm(prev => ({ ...prev, category }));
              }}
            >
              <option value="" disabled>
                {legacyCategory ? `Por revisar · ${form.category || 'Sin categoría'}` : 'Seleccionar…'}
              </option>
              {Array.from(DEPARTMENTS.keys(), name => <option key={name}>{name}</option>)}
            </select>
          </div>
          <div className="field">
            <label htmlFor="prod-subcategory">Subcategoría</label>
            <select
              id="prod-subcategory"
              value={legacyCategory ? '' : subcategory}
              disabled={metadataDisabled || !!legacyCategory || !children.length}
              onChange={(event) => {
                const category = categoryPath(department, event.target.value);
                setForm(prev => ({ ...prev, category }));
              }}
            >
              <option value="" disabled>{department && !children.length ? 'No aplica' : 'Seleccionar…'}</option>
              {children.map(name => <option key={name}>{name}</option>)}
            </select>
          </div>
          <div className="field">
            <label htmlFor="prod-origin">Origen</label>
            <select
              id="prod-origin"
              value={form.originType}
              disabled={metadataDisabled}
              onChange={(event) => {
                setForm(prev => ({ ...prev, originType: event.target.value as '' | OriginType }));
              }}
            >
              <option value="">{`Automático (${ORIGIN_LABELS[defaultOriginForCategory(form.category)]})`}</option>
              <option value="manufactured">{ORIGIN_LABELS.manufactured}</option>
              <option value="resale">{ORIGIN_LABELS.resale}</option>
              <option value="service">{ORIGIN_LABELS.service}</option>
            </select>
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
                onFocus={sizeCompletion.onFocus}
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
                onFocus={colorCompletion.onFocus}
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

          {(canEdit || can('prices')) && (
            <div
              className="row"
              style={{ justifyContent: 'space-between', alignItems: 'center' }}
            >
              <button
                type="submit"
                className="btn btn-primary"
                disabled={saving || ((!canEdit || !can('prices')) && !form.id)}
              >
                {submitLabel}
              </button>
              {canEdit && form.id && loadedProduct && (
                <button
                  type="button"
                  className="btn btn-danger"
                  disabled={loadingDeleteInfo || saving}
                  onClick={() => void handleOpenDeleteModal()}
                >
                  {loadingDeleteInfo ? 'Consultando...' : 'Eliminar'}
                </button>
              )}
            </div>
          )}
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

          {loadedProduct && (
            <div className="label-actions-row" style={{ alignItems: 'center' }}>
              <button type="button" className="btn" disabled={!previous || navigationBlocked}
                onClick={() => requestSize(previous)}>
                Talla anterior ↓
              </button>
              <strong aria-live="polite">{loadedProduct.size}</strong>
              <button type="button" className="btn" disabled={!next || navigationBlocked}
                onClick={() => requestSize(next)}>
                Talla siguiente ↑
              </button>
            </div>
          )}

          <div className="label-actions-row">
            <div className="field" style={{ width: 92 }}>
              <label htmlFor="prod-label-copies">Copias</label>
              <NumericInput
                id="prod-label-copies"
                ref={copiesRef}
                onKeyDown={(e) => {
                  if (e.key !== 'Enter' || e.nativeEvent.isComposing) return;
                  e.preventDefault();
                  e.stopPropagation();
                  if (!e.repeat && form.id) {
                    void handlePrintLabel();
                    focusCopies();
                  }
                }}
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
        <div className="panel" inert={editorBlocked}>
          <div className="panel-header">
            <h2>Existencias por Sucursal</h2>
            <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
              {loadedProduct?.barcode} — {loadedProduct?.name}
            </span>
          </div>
          <div className="pos-table-wrap">
            <table className="pos-table store-stock-table">
              <thead>
                <tr>
                  <th>Sucursal</th>
                  <th className="col-role">Rol</th>
                  <th className="num col-qty">Existencia</th>
                  <th className="num col-qty">Apartados</th>
                  {can('adjustments') && <th className="col-adjust">Ajuste</th>}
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
                      <td className="col-role">{s.role === 'master' ? 'Master' : 'Satélite'}</td>
                      <td className="num col-qty">{s.stockKnown === false ? 'Sin dato' : s.stockQty}</td>
                      <td className="num col-qty">{s.apartadosQty}</td>
                      {can('adjustments') && (
                        <td className="col-adjust">
                          <div className="adjust-cell">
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

      {preview && (
        <PriceAutofillDialog
          {...preview}
          busy={saving}
          error={previewError}
          onCancel={() => setPreview(null)}
          onConfirm={confirmPrices}
        />
      )}

      {pendingSize && (
        <div className="modal-backdrop">
          <div className="modal-card narrow" role="dialog" aria-modal="true"
            aria-labelledby="discard-size-title"
            onKeyDown={(e) => {
              if (e.key === 'Escape') setPendingSize(null);
            }}>
            <h2 id="discard-size-title">Hay cambios sin guardar</h2>
            <p>Si cambias a la talla {pendingSize.size}, se perderán los cambios de esta prenda.</p>
            <div className="row">
              <button type="button" className="btn" autoFocus onClick={() => setPendingSize(null)}>
                Cancelar
              </button>
              <button type="button" className="btn btn-danger" onClick={() => changeSize(pendingSize)}>
                Descartar cambios y cambiar talla
              </button>
            </div>
          </div>
        </div>
      )}

      {deleteModal && (
        <div
          className="modal-backdrop"
          role="presentation"
          onClick={() => {
            if (!deleting) {
              setDeleteModal(null);
              setDeleteError(null);
            }
          }}
        >
          <div
            className="modal-card narrow"
            role="dialog"
            aria-modal="true"
            aria-labelledby="delete-product-modal-title"
            onClick={(e) => e.stopPropagation()}
          >
            <div
              className="panel-header"
              style={{ borderBottomColor: 'var(--border-danger)' }}
            >
              <h2
                id="delete-product-modal-title"
                style={{ color: 'var(--text-danger)' }}
              >
                {`Eliminar ${deleteModal.product.name}`}
              </h2>
            </div>

            <div
              style={{
                display: 'flex',
                flexDirection: 'column',
                gap: 8,
                marginBottom: 12,
              }}
            >
              <div style={{ fontWeight: 700 }}>{deleteModal.product.name}</div>
              <div style={{ color: 'var(--text-muted)' }}>
                Código: {deleteModal.product.barcode}
              </div>
              <div>
                {deleteModal.info.lastTransactionAt ? (
                  <>
                    Última transacción:{' '}
                    <strong>
                      {formatTransactionDate(deleteModal.info.lastTransactionAt)}
                    </strong>
                  </>
                ) : (
                  'Sin transacciones registradas'
                )}
              </div>

              {deleteModal.info.openLayawayCount > 0 && (
                <div className="notice-error" role="alert">
                  No se puede eliminar esta prenda porque tiene{' '}
                  {deleteModal.info.openLayawayCount}{' '}
                  {deleteModal.info.openLayawayCount === 1
                    ? 'apartado abierto'
                    : 'apartados abiertos'}
                  .
                </div>
              )}

              {deleteError && (
                <div className="notice-error" role="alert">
                  {deleteError}
                </div>
              )}
            </div>

            <div
              className="row"
              style={{ justifyContent: 'flex-end', gap: 8 }}
            >
              <button
                type="button"
                className="btn"
                disabled={deleting}
                onClick={() => {
                  setDeleteModal(null);
                  setDeleteError(null);
                }}
              >
                Cancelar
              </button>
              <button
                type="button"
                className="btn btn-danger"
                disabled={deleting || deleteModal.info.openLayawayCount > 0}
                onClick={() => void handleConfirmDelete()}
              >
                {deleting
                  ? 'Eliminando...'
                  : `Eliminar ${deleteModal.product.name}`}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
