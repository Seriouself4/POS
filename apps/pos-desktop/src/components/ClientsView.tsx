import { actions } from '../lib/actions';
import { useCan } from '../lib/session';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  cancelLayaway,
  completeClients,
  completeProducts,
  createClient,
  getLayawayDetail,
  listClients,
  listLayaways,
  openLayaway,
  recordLayawayPayments,
  returnExpiredLayaway,
  searchProducts,
} from '../lib/ipc';
import { formatCents, formatLocalTime } from '../lib/format';
import type {
  ClientDto,
  LayawayDetailDto,
  LayawayDto,
  PaymentInput,
  ProductStockDto,
  SaleItemInput,
} from '../types/pos';
import { useTabCompletion } from '../hooks/useTabCompletion';
import { CompletionList, completionOptionId } from './CompletionList';
import { getLayawayStatusBadge, LayawayDetailModal } from './LayawayDetailModal';
import {
  LayawayPaymentModal,
  type LayawayPaymentMode,
} from './LayawayPaymentModal';
import { StockReadout } from './StockReadout';

interface ClientsViewProps {
  cashierName: string;
  initialOnlyOverdue?: boolean;
  onLayawaysChanged?: () => void;
  onNotify: (text: string, isError?: boolean) => void;
}

interface DraftLayawayLine {
  product: ProductStockDto;
  qty: number;
}

type LayawayStatusTab = 'open' | 'overdue' | 'paid' | 'cancelled_all' | 'all';

type ConfirmActionState = {
  kind: 'cancel' | 'expired_return';
  layaway: LayawayDto;
  detail: LayawayDetailDto | null;
  loadingDetail: boolean;
  error: string | null;
};

const STATUS_TABS: Array<{ id: LayawayStatusTab; label: string }> = [
  { id: 'open', label: 'Activos' },
  { id: 'overdue', label: 'Vencidos (>60 días)' },
  { id: 'paid', label: 'Liquidados' },
  { id: 'cancelled_all', label: 'Cancelados y devueltos' },
  { id: 'all', label: 'Todos' },
];

function stockEffectLabel(effect?: string | null): string {
  switch (effect) {
    case 'reservation_released':
      return 'Reservación liberada (sin cambio en existencia física)';
    case 'restored_deducted_stock':
      return 'Existencia previamente descontada restaurada';
    case 'no_stock_change':
      return 'Sin movimiento de inventario';
    default:
      return effect ?? 'No registrado';
  }
}

function formatDateTimeLocal(iso?: string | null): string {
  if (!iso) return '—';
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  const datePart = date.toLocaleDateString('es-MX', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
  });
  const timePart = formatLocalTime(iso);
  return timePart ? `${datePart} ${timePart}` : datePart;
}

function getClosureResolutionLabel(layaway: LayawayDto): string {
  if (layaway.closedReason === 'expired_return') {
    return 'Devolución por vencimiento (>60 días)';
  }
  if (layaway.status === 'cancelled') {
    return 'Cancelado';
  }
  if (layaway.status === 'paid') {
    return 'Liquidado';
  }
  return getLayawayStatusBadge(layaway).label;
}

export const ClientsView: React.FC<ClientsViewProps> = ({
  cashierName,
  initialOnlyOverdue = false,
  onLayawaysChanged,
  onNotify,
}) => {
  const canLayaway = useCan()('layaways');

  // Clients state
  const [clientQuery, setClientQuery] = useState('');
  const [clients, setClients] = useState<ClientDto[]>([]);
  const [selectedClient, setSelectedClient] = useState<ClientDto | null>(null);
  const [showNewClientForm, setShowNewClientForm] = useState(false);
  const [newName, setNewName] = useState('');
  const [newPhone, setNewPhone] = useState('');
  const [newNotes, setNewNotes] = useState('');
  const [savingClient, setSavingClient] = useState(false);

  // Open layaway draft state
  const [prodQuery, setProdQuery] = useState('');
  const [products, setProducts] = useState<ProductStockDto[]>([]);
  const [draftLines, setDraftLines] = useState<DraftLayawayLine[]>([]);
  const [submittingOpen, setSubmittingOpen] = useState(false);
  const prodSearchSeqRef = useRef(0);
  const prodTimerRef = useRef<number | null>(null);

  const clearProdTimer = useCallback(() => {
    if (prodTimerRef.current !== null) {
      window.clearTimeout(prodTimerRef.current);
      prodTimerRef.current = null;
    }
  }, []);

  useEffect(() => clearProdTimer, [clearProdTimer]);

  // Layaway history & filter state
  const [layawayQuery, setLayawayQuery] = useState('');
  const [statusTab, setStatusTab] = useState<LayawayStatusTab>(
    initialOnlyOverdue ? 'overdue' : 'open',
  );
  const [layaways, setLayaways] = useState<LayawayDto[]>([]);
  const [loadingLayaways, setLoadingLayaways] = useState(false);
  const listReqIdRef = useRef(0);

  // Payment modal state (shared for anticipo, abono, liquidation)
  const [paymentModal, setPaymentModal] = useState<{
    mode: LayawayPaymentMode;
    layaway?: LayawayDto;
  } | null>(null);
  const [paymentSubmitting, setPaymentSubmitting] = useState(false);
  const [paymentModalError, setPaymentModalError] = useState<string | null>(
    null,
  );

  // Detail modal state (triggered by clicking folio)
  const [detailModalOpen, setDetailModalOpen] = useState(false);
  const [detailTargetId, setDetailTargetId] = useState<string | null>(null);
  const [detailData, setDetailData] = useState<LayawayDetailDto | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<string | null>(null);
  const detailReqIdRef = useRef(0);

  // Explicit confirm modal state (cancel or expired return, NO PIN)
  const [confirmAction, setConfirmAction] = useState<ConfirmActionState | null>(
    null,
  );
  const [confirmBusy, setConfirmBusy] = useState(false);
  const actionLockRef = useRef(false);

  useEffect(() => {
    if (initialOnlyOverdue) {
      setStatusTab('overdue');
    }
  }, [initialOnlyOverdue]);

  const loadClients = useCallback(
    async (q: string) => {
      try {
        const list = await listClients({ query: q.trim() || undefined });
        setClients(list);
        setSelectedClient((prev) => {
          if (!prev) return null;
          return list.find((c) => c.id === prev.id) ?? (q.trim() ? prev : null);
        });
      } catch (err) {
        onNotify(
          err instanceof Error ? err.message : 'Error cargando clientes',
          true,
        );
      }
    },
    [onNotify],
  );

  const loadProducts = useCallback(
    async (q: string) => {
      const reqId = ++prodSearchSeqRef.current;
      try {
        const list = await searchProducts({ query: q.trim(), limit: 50 });
        if (reqId === prodSearchSeqRef.current) {
          setProducts(list);
        }
      } catch (err) {
        if (reqId === prodSearchSeqRef.current) {
          onNotify(
            err instanceof Error ? err.message : 'Error cargando prendas',
            true,
          );
        }
      }
    },
    [onNotify],
  );

  const loadLayaways = useCallback(
    async (opts?: { q?: string; tab?: LayawayStatusTab }) => {
      const q = (opts?.q ?? layawayQuery).trim();
      const tab = opts?.tab ?? statusTab;
      const reqId = ++listReqIdRef.current;
      setLoadingLayaways(true);
      try {
        const list = await listLayaways({
          statusFilter: tab,
          query: q || undefined,
        });
        if (reqId === listReqIdRef.current) {
          setLayaways(list);
        }
      } catch (err) {
        if (reqId === listReqIdRef.current) {
          onNotify(
            err instanceof Error ? err.message : 'Error cargando apartados',
            true,
          );
        }
      } finally {
        if (reqId === listReqIdRef.current) {
          setLoadingLayaways(false);
        }
      }
    },
    [layawayQuery, statusTab, onNotify],
  );

  useEffect(() => {
    void loadClients('');
    if (canLayaway) {
      clearProdTimer();
      void loadProducts('');
    }
  }, [canLayaway, clearProdTimer, loadClients, loadProducts]);

  useEffect(() => {
    if (!canLayaway) return;
    void loadLayaways({
      q: layawayQuery,
      tab: statusTab,
    });
  }, [canLayaway, statusTab, layawayQuery, loadLayaways]);

  async function refreshAllAfterMutation() {
    clearProdTimer();
    await Promise.all([
      loadLayaways(),
      loadClients(clientQuery),
      loadProducts(prodQuery),
    ]);
    onLayawaysChanged?.();
  }

  async function handleCreateClient(e: React.FormEvent) {
    e.preventDefault();
    if (!newName.trim()) {
      onNotify('El nombre del cliente es obligatorio.', true);
      return;
    }
    setSavingClient(true);
    try {
      const created = await createClient({
        name: newName.trim(),
        phone: newPhone.trim() || null,
        notes: newNotes.trim() || null,
      });
      setNewName('');
      setNewPhone('');
      setNewNotes('');
      setShowNewClientForm(false);
      setSelectedClient(created);
      onNotify(`Cliente "${created.name}" registrado y seleccionado.`);
      await loadClients(clientQuery);
      setSelectedClient(created);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error creando cliente',
        true,
      );
    } finally {
      setSavingClient(false);
    }
  }

  function handleAddDraftProduct(product: ProductStockDto) {
    setDraftLines((prev) => {
      const existing = prev.find((l) => l.product.id === product.id);
      if (existing) {
        return prev.map((l) =>
          l.product.id === product.id ? { ...l, qty: l.qty + 1 } : l,
        );
      }
      return [...prev, { product, qty: 1 }];
    });
  }

  const clientCompletion = useTabCompletion<ClientDto>({
    query: clientQuery,
    fetchSuggestions: (q) => completeClients(q, 20),
    getCanonicalText: (c) => c.name,
    onFillText: (text) => {
      setClientQuery(text);
      void loadClients(text);
    },
    onSelect: (c) => {
      setSelectedClient(c);
      setClientQuery(c.name);
      void loadClients(c.name);
    },
  });

  const layawayProductCompletion = useTabCompletion<ProductStockDto>({
    query: prodQuery,
    fetchSuggestions: (q) => completeProducts(q, 'sale_search', 20),
    getCanonicalText: (p) => p.name,
    onFillText: (text) => {
      clearProdTimer();
      setProdQuery(text);
      void loadProducts(text);
    },
    onSelect: (p) => {
      clearProdTimer();
      handleAddDraftProduct(p);
      setProdQuery('');
      void loadProducts('');
    },
    isBarcodeField: true,
    enabled: canLayaway && Boolean(selectedClient),
  });

  function handleRemoveDraftProduct(productId: string) {
    setDraftLines((prev) => prev.filter((l) => l.product.id !== productId));
  }

  const draftTotalCents = draftLines.reduce(
    (sum, line) => sum + line.qty * line.product.priceCents,
    0,
  );

  function handleRequestOpenLayaway(e: React.FormEvent) {
    e.preventDefault();
    if (!selectedClient) {
      onNotify('Selecciona un cliente para abrir el apartado.', true);
      return;
    }
    if (draftLines.length === 0) {
      onNotify('Agrega al menos una prenda al apartado.', true);
      return;
    }
    setPaymentModalError(null);
    setPaymentModal({ mode: 'anticipo' });
  }

  async function handleConfirmPaymentModal(payments: PaymentInput[]) {
    if (!paymentModal || actionLockRef.current) return;
    actionLockRef.current = true;
    setPaymentSubmitting(true);
    setPaymentModalError(null);

    try {
      if (paymentModal.mode === 'anticipo') {
        if (!selectedClient || draftLines.length === 0) {
          throw new Error('Selecciona un cliente y al menos una prenda.');
        }
        setSubmittingOpen(true);
        const items: SaleItemInput[] = draftLines.map((l) => ({
          productId: l.product.id,
          qty: l.qty,
          unitPriceCents: l.product.priceCents,
        }));
        const totalDepositCents = payments.reduce(
          (sum, leg) => sum + leg.amountCents,
          0,
        );
        const primaryLeg = payments[0];
        const created = await openLayaway({
          input: {
            clientId: selectedClient.id,
            items,
            depositCents: totalDepositCents,
            paymentMethod: primaryLeg?.method ?? 'cash',
            reference: primaryLeg?.reference ?? null,
            payments,
            cashierName,
          },
        });
        setDraftLines([]);
        setPaymentModal(null);
        onNotify(
          `Apartado ${created.folio} abierto para ${created.clientName}. Saldo: ${formatCents(created.balanceCents)}`,
        );
        await refreshAllAfterMutation();
      } else if (paymentModal.layaway) {
        const target = paymentModal.layaway;
        const updated = await recordLayawayPayments({
          layawayId: target.id,
          mode: paymentModal.mode === 'liquidation' ? 'liquidation' : 'abono',
          payments,
          expectedBalanceCents: target.balanceCents,
        });
        setPaymentModal(null);
        const msg =
          paymentModal.mode === 'liquidation' || updated.balanceCents === 0
            ? `Apartado ${updated.folio} liquidado.`
            : `Abono registrado en apartado ${updated.folio}. Saldo: ${formatCents(updated.balanceCents)}`;
        onNotify(msg);
        await refreshAllAfterMutation();
      }
    } catch (err) {
      const msg =
        err instanceof Error ? err.message : 'Error al registrar la operación';
      setPaymentModalError(msg);
      onNotify(msg, true);
      // Refresh list on possible stale-balance / concurrent state conflict
      void loadLayaways();
    } finally {
      setSubmittingOpen(false);
      setPaymentSubmitting(false);
      actionLockRef.current = false;
    }
  }

  async function openDetailModal(layawayId: string) {
    setDetailTargetId(layawayId);
    setDetailModalOpen(true);
    setDetailData(null);
    setDetailError(null);
    setDetailLoading(true);
    const reqId = ++detailReqIdRef.current;
    try {
      const detail = await getLayawayDetail(layawayId);
      if (reqId === detailReqIdRef.current) {
        setDetailData(detail);
      }
    } catch (err) {
      if (reqId === detailReqIdRef.current) {
        setDetailError(
          err instanceof Error
            ? err.message
            : 'No se pudo cargar el detalle del apartado',
        );
      }
    } finally {
      if (reqId === detailReqIdRef.current) {
        setDetailLoading(false);
      }
    }
  }

  async function openConfirmModal(
    kind: 'cancel' | 'expired_return',
    layaway: LayawayDto,
  ) {
    if (confirmBusy || actionLockRef.current) return;
    setConfirmAction({
      kind,
      layaway,
      detail: null,
      loadingDetail: true,
      error: null,
    });
    try {
      const detail = await getLayawayDetail(layaway.id);
      setConfirmAction((prev) =>
        prev && prev.layaway.id === layaway.id && prev.kind === kind
          ? { ...prev, detail, loadingDetail: false }
          : prev,
      );
    } catch (err) {
      const msg =
        err instanceof Error
          ? err.message
          : 'No se pudo consultar el detalle actualizado del apartado.';
      setConfirmAction((prev) =>
        prev && prev.layaway.id === layaway.id && prev.kind === kind
          ? { ...prev, loadingDetail: false, error: msg }
          : prev,
      );
    }
  }

  async function handleExecuteConfirmAction() {
    if (!confirmAction || confirmBusy || actionLockRef.current) return;
    const { kind, layaway } = confirmAction;
    actionLockRef.current = true;
    setConfirmBusy(true);
    setConfirmAction((prev) => (prev ? { ...prev, error: null } : null));

    try {
      if (kind === 'cancel') {
        const cancelled = await cancelLayaway({ layawayId: layaway.id });
        onNotify(
          `Apartado ${cancelled.folio} cancelado. Sin reembolso automático.`,
        );
      } else {
        const returned = await returnExpiredLayaway(layaway.id);
        onNotify(
          `Prendas de apartado ${returned.folio} devueltas a piso (>60 días). Sin reembolso automático.`,
        );
      }
      setConfirmAction(null);
      if (paymentModal?.layaway?.id === layaway.id) {
        setPaymentModal(null);
      }
      await refreshAllAfterMutation();
    } catch (err) {
      const msg =
        err instanceof Error
          ? err.message
          : kind === 'cancel'
            ? 'Error al cancelar apartado'
            : 'Error al devolver prendas a piso';
      setConfirmAction((prev) => (prev ? { ...prev, error: msg } : null));
      onNotify(msg, true);
      void loadLayaways();
    } finally {
      setConfirmBusy(false);
      actionLockRef.current = false;
    }
  }

  useEffect(() => {
    if (!confirmAction) return;
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key === 'Escape' && !confirmBusy) {
        e.preventDefault();
        e.stopPropagation();
        setConfirmAction(null);
      }
    }
    window.addEventListener('keydown', handleKeyDown, true);
    return () => window.removeEventListener('keydown', handleKeyDown, true);
  }, [confirmAction, confirmBusy]);

  const confirmStockEffectText = confirmAction?.detail
    ? confirmAction.detail.stockAlreadyDeducted
      ? 'Restaurará al inventario físico la existencia previamente descontada (una sola vez).'
      : 'Liberará la reservación del apartado sin aumentar la existencia física total (disponible para venta aumenta).'
    : confirmAction?.loadingDetail
      ? 'Calculando efecto exacto en inventario...'
      : 'El sistema aplicará automáticamente el efecto exacto según si el inventario fue descontado previamente.';

  return (
    <div className="clients-layout-grid" style={{ alignItems: 'start' }}>
      {/* Left column: Client Search + Select + Inline New Client + Open Layaway */}
      <div
        className="clients-col"
        style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
      >
        <div className="panel">
          <div className="panel-header">
            <h2>Clientes ({actions.F2})</h2>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => setShowNewClientForm((prev) => !prev)}
            >
              {showNewClientForm ? 'Cerrar Formulario' : '+ Nuevo Cliente'}
            </button>
          </div>

          {showNewClientForm && (
            <form
              onSubmit={handleCreateClient}
              style={{
                display: 'flex',
                flexDirection: 'column',
                gap: 8,
                padding: 10,
                marginBottom: 10,
                border: '1px solid var(--border-subtle, #cbd5e1)',
                borderRadius: 6,
                background: 'var(--bg-subtle, #f8fafc)',
              }}
            >
              <div className="grid-2">
                <div className="field">
                  <label htmlFor="client-name">Nombre completo *</label>
                  <input
                    id="client-name"
                    type="text"
                    value={newName}
                    onChange={(e) => setNewName(e.target.value)}
                    required
                  />
                </div>
                <div className="field">
                  <label htmlFor="client-phone">Teléfono</label>
                  <input
                    id="client-phone"
                    type="text"
                    value={newPhone}
                    onChange={(e) => setNewPhone(e.target.value)}
                  />
                </div>
              </div>
              <div className="field">
                <label htmlFor="client-notes">Notas</label>
                <input
                  id="client-notes"
                  type="text"
                  value={newNotes}
                  onChange={(e) => setNewNotes(e.target.value)}
                />
              </div>
              <div className="row">
                <button
                  type="submit"
                  className="btn btn-success"
                  disabled={savingClient}
                >
                  {savingClient ? 'Guardando...' : 'Guardar Cliente'}
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowNewClientForm(false)}
                >
                  Cancelar
                </button>
              </div>
            </form>
          )}

          <div className="row" style={{ marginBottom: 8 }}>
            <div
              className="completion-anchor"
              style={{ position: 'relative', flex: 1 }}
            >
              <input
                id="client-search-input"
                type="text"
                role="combobox"
                aria-autocomplete="list"
                aria-expanded={clientCompletion.isOpen}
                aria-controls="client-search-completion"
                aria-activedescendant={
                  clientCompletion.isOpen &&
                  clientCompletion.highlightedIdx >= 0
                    ? completionOptionId(
                        'client-search-completion',
                        clientCompletion.highlightedIdx,
                      )
                    : undefined
                }
                value={clientQuery}
                onChange={(e) => {
                  setClientQuery(e.target.value);
                  void loadClients(e.target.value);
                }}
                onKeyDown={clientCompletion.onKeyDown}
                onFocus={clientCompletion.onFocus}
                onBlur={clientCompletion.onBlur}
                placeholder="Buscar cliente por nombre o teléfono..."
                style={{ width: '100%' }}
              />
              <CompletionList<ClientDto>
                id="client-search-completion"
                items={clientCompletion.items}
                totalMatches={clientCompletion.totalMatches}
                truncated={clientCompletion.truncated}
                isOpen={clientCompletion.isOpen}
                highlightedIdx={clientCompletion.highlightedIdx}
                onHighlight={clientCompletion.setHighlightedIdx}
                onSelect={(c) => clientCompletion.selectItem(c)}
                getKey={(c) => c.id}
                ariaLabel="Sugerencias de clientes"
                renderItem={(c) => (
                  <div
                    style={{
                      display: 'flex',
                      justifyContent: 'space-between',
                      gap: 8,
                      width: '100%',
                    }}
                  >
                    <strong>{c.name}</strong>
                    <span
                      style={{ color: 'var(--text-muted)', fontSize: '0.9em' }}
                    >
                      {c.phone ?? 'Sin teléfono'}
                    </span>
                  </div>
                )}
              />
            </div>
            <button
              type="button"
              className="btn"
              onClick={() => void loadClients(clientQuery)}
            >
              Actualizar
            </button>
          </div>

          <div className="pos-table-wrap" style={{ maxHeight: 220 }}>
            <table className="pos-table">
              <thead>
                <tr>
                  <th>Nombre</th>
                  <th>Teléfono</th>
                  <th>Notas</th>
                  <th></th>
                </tr>
              </thead>
              <tbody>
                {clients.length === 0 ? (
                  <tr>
                    <td
                      colSpan={4}
                      style={{
                        textAlign: 'center',
                        color: 'var(--text-muted)',
                        padding: 16,
                      }}
                    >
                      Sin clientes activos. Crea uno nuevo para abrir un
                      apartado.
                    </td>
                  </tr>
                ) : (
                  clients.map((c) => {
                    const isSelected = selectedClient?.id === c.id;
                    return (
                      <tr
                        key={c.id}
                        onClick={() => setSelectedClient(c)}
                        style={{
                          cursor: 'pointer',
                          background: isSelected
                            ? 'var(--bg-selected, #dbeafe)'
                            : undefined,
                        }}
                      >
                        <td style={{ fontWeight: 600 }}>{c.name}</td>
                        <td>{c.phone ?? '—'}</td>
                        <td>{c.notes ?? '—'}</td>
                        <td>
                          <button
                            type="button"
                            className={`btn ${isSelected ? 'btn-primary' : ''}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              setSelectedClient(c);
                            }}
                          >
                            {isSelected ? 'Seleccionado' : 'Seleccionar'}
                          </button>
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>
        </div>

        {canLayaway && (
          <div className="panel">
            <div className="panel-header">
              <h2>
                {selectedClient
                  ? `Abrir Apartado para ${selectedClient.name}`
                  : 'Abrir Apartado'}
              </h2>
              {selectedClient && (
                <span style={{ fontWeight: 700, color: 'var(--accent-blue)' }}>
                  Total: {formatCents(draftTotalCents)}
                </span>
              )}
            </div>

            {!selectedClient ? (
              <div
                style={{
                  color: 'var(--text-muted)',
                  fontSize: 'calc(13px * var(--pos-text-scale, 1))',
                }}
              >
                Selecciona un cliente de la lista o registra uno nuevo con
                &quot;+ Nuevo Cliente&quot; para abrir un apartado.
              </div>
            ) : (
              <form
                onSubmit={handleRequestOpenLayaway}
                style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
              >
                <div className="field">
                  <label htmlFor="layaway-product-search">
                    Buscar prenda para apartar
                  </label>
                  <div
                    className="completion-anchor"
                    style={{ position: 'relative' }}
                  >
                    <input
                      id="layaway-product-search"
                      type="text"
                      role="combobox"
                      aria-autocomplete="list"
                      aria-expanded={layawayProductCompletion.isOpen}
                      aria-controls="layaway-product-completion"
                      aria-activedescendant={
                        layawayProductCompletion.isOpen &&
                        layawayProductCompletion.highlightedIdx >= 0
                          ? completionOptionId(
                              'layaway-product-completion',
                              layawayProductCompletion.highlightedIdx,
                            )
                          : undefined
                      }
                      value={prodQuery}
                      onChange={(e) => {
                        const next = e.target.value;
                        setProdQuery(next);
                        clearProdTimer();
                        prodTimerRef.current = window.setTimeout(() => {
                          prodTimerRef.current = null;
                          void loadProducts(next);
                        }, 120);
                      }}
                      onFocus={layawayProductCompletion.onFocus}
                      onKeyDown={(e) => {
                        layawayProductCompletion.onKeyDown(e);
                        if (e.key === 'Enter' && !e.defaultPrevented) {
                          clearProdTimer();
                          void loadProducts(prodQuery);
                        }
                      }}
                      onBlur={layawayProductCompletion.onBlur}
                      placeholder="Código, nombre, talla o color..."
                      style={{ width: '100%' }}
                    />
                    <CompletionList<ProductStockDto>
                      id="layaway-product-completion"
                      items={layawayProductCompletion.items}
                      totalMatches={layawayProductCompletion.totalMatches}
                      truncated={layawayProductCompletion.truncated}
                      isOpen={layawayProductCompletion.isOpen}
                      highlightedIdx={layawayProductCompletion.highlightedIdx}
                      onHighlight={layawayProductCompletion.setHighlightedIdx}
                      onSelect={(prod) =>
                        layawayProductCompletion.selectItem(prod)
                      }
                      getKey={(prod) => prod.id}
                      ariaLabel="Sugerencias de prendas para apartar"
                      renderItem={(prod) => (
                        <div
                          style={{
                            display: 'flex',
                            justifyContent: 'space-between',
                            gap: 8,
                            width: '100%',
                          }}
                        >
                          <span>
                            <strong>{prod.name}</strong>{' '}
                            <span
                              style={{
                                color: 'var(--text-muted)',
                                fontSize: '0.9em',
                              }}
                            >
                              {prod.barcode} · {prod.size} / {prod.color}
                            </span>
                          </span>
                          <span
                            style={{ fontWeight: 600, whiteSpace: 'nowrap' }}
                          >
                            {formatCents(prod.priceCents)}
                          </span>
                        </div>
                      )}
                    />
                  </div>
                </div>

                <div className="pos-table-wrap" style={{ maxHeight: 170 }}>
                  <table className="pos-table">
                    <thead>
                      <tr>
                        <th>Prenda</th>
                        <th className="num">Precio</th>
                        <th>Stock</th>
                        <th></th>
                      </tr>
                    </thead>
                    <tbody>
                      {products.map((prod) => (
                        <tr key={prod.id}>
                          <td>
                            <div style={{ fontWeight: 600 }}>{prod.name}</div>
                            <div
                              style={{
                                fontSize:
                                  'calc(11px * var(--pos-text-scale, 1))',
                                color: 'var(--text-muted)',
                              }}
                            >
                              {prod.size} / {prod.color}
                            </div>
                          </td>
                          <td className="num">{formatCents(prod.priceCents)}</td>
                          <td>
                            <StockReadout
                              stockKnown={prod.stockKnown}
                              stockQty={prod.stockQty}
                              apartadosQty={prod.apartadosQty}
                              reservedUnDeductedQty={prod.reservedUnDeductedQty}
                              availableQty={prod.availableQty}
                            />
                          </td>
                          <td>
                            <button
                              type="button"
                              className="btn btn-primary"
                              onClick={() => handleAddDraftProduct(prod)}
                            >
                              Agregar
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>

                {draftLines.length > 0 && (
                  <div className="pos-table-wrap">
                    <table className="pos-table">
                      <thead>
                        <tr>
                          <th>Prenda apartada</th>
                          <th>Cant.</th>
                          <th className="num">Subtotal</th>
                          <th></th>
                        </tr>
                      </thead>
                      <tbody>
                        {draftLines.map((line) => (
                          <tr key={line.product.id}>
                            <td>{line.product.name}</td>
                            <td className="cant-col">{line.qty}</td>
                            <td className="num">
                              {formatCents(line.qty * line.product.priceCents)}
                            </td>
                            <td>
                              <button
                                type="button"
                                className="btn btn-danger"
                                onClick={() =>
                                  handleRemoveDraftProduct(line.product.id)
                                }
                              >
                                Quitar
                              </button>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}

                <div className="row" style={{ justifyContent: 'space-between' }}>
                  <span
                    style={{
                      fontSize: 'calc(12px * var(--pos-text-scale, 1))',
                      color: 'var(--text-muted)',
                    }}
                  >
                    El anticipo (opcional, permite $0.00) y pagos mixtos se
                    capturan en el siguiente paso.
                  </span>
                  <button
                    type="submit"
                    className="btn btn-success"
                    disabled={submittingOpen || draftLines.length === 0}
                  >
                    {submittingOpen ? 'Abriendo...' : 'Abrir Apartado'}
                  </button>
                </div>
              </form>
            )}
          </div>
        )}
      </div>

      {/* Right column: Store-scoped Searchable Layaways History */}
      {canLayaway && (
        <div
          className="clients-col"
          style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
        >
          <div className="panel">
            <div className="panel-header">
              <h2>Apartados e Historial</h2>
              <span
                style={{
                  fontSize: 'calc(12px * var(--pos-text-scale, 1))',
                  color: 'var(--text-muted)',
                }}
              >
                {loadingLayaways
                  ? 'Actualizando...'
                  : `${layaways.length} apartado(s)`}
              </span>
            </div>

            <div
              className="layaway-status-tabs layaway-tabs"
              role="tablist"
              aria-label="Filtrar apartados por estado"
            >
              {STATUS_TABS.map((tab) => {
                const active = statusTab === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    role="tab"
                    aria-selected={active}
                    className={`btn layaway-tab-btn${active ? ' btn-primary is-active' : ''}`}
                    onClick={() => setStatusTab(tab.id)}
                  >
                    {tab.label}
                  </button>
                );
              })}
            </div>

            <div className="layaway-filter-bar">
              <input
                type="text"
                aria-label="Buscar apartado por folio, nombre o teléfono"
                value={layawayQuery}
                onChange={(e) => setLayawayQuery(e.target.value)}
                placeholder="Buscar por folio, cliente o teléfono..."
                style={{ flex: 1, minWidth: 180 }}
              />
              <button
                type="button"
                className="btn"
                onClick={() => void loadLayaways()}
              >
                Actualizar
              </button>
            </div>

            <div className="pos-table-wrap">
              <table className="pos-table">
                <thead>
                  <tr>
                    <th>Folio / Estado</th>
                    <th>Cliente</th>
                    <th>Días</th>
                    <th className="num">Total</th>
                    <th className="num">Abonado</th>
                    <th className="num">Saldo</th>
                    <th>Acciones</th>
                  </tr>
                </thead>
                <tbody>
                  {layaways.length === 0 ? (
                    <tr>
                      <td
                        colSpan={7}
                        style={{
                          textAlign: 'center',
                          color: 'var(--text-muted)',
                          padding: 16,
                        }}
                      >
                        No hay apartados que coincidan con el filtro actual.
                      </td>
                    </tr>
                  ) : (
                    layaways.map((l) => {
                      const badge = getLayawayStatusBadge(l);
                      const isOpen = l.status === 'open';
                      const hasClosureAudit =
                        l.status !== 'open' ||
                        Boolean(l.closedReason) ||
                        Boolean(l.closedAt) ||
                        Boolean(l.closedByName) ||
                        Boolean(l.closedStockEffect);
                      return (
                        <tr key={l.id}>
                          <td>
                            <div style={{ fontWeight: 700 }}>
                              <button
                                type="button"
                                className="btn-link"
                                onClick={() => void openDetailModal(l.id)}
                                aria-label={`Ver detalle y pagos de ${l.folio}`}
                              >
                                {l.folio}
                              </button>
                            </div>
                            <span className={badge.className}>
                              {badge.label}
                            </span>
                          </td>
                          <td>
                            <div>{l.clientName}</div>
                            <div
                              style={{
                                fontSize:
                                  'calc(11px * var(--pos-text-scale, 1))',
                                color: 'var(--text-muted)',
                              }}
                            >
                              {l.clientPhone ?? 'Sin teléfono'}
                            </div>
                            {l.items.length === 0 ? (
                              <div
                                style={{
                                  fontSize:
                                    'calc(11px * var(--pos-text-scale, 1))',
                                  color: 'var(--text-muted)',
                                }}
                              >
                                Sin prendas registradas
                              </div>
                            ) : (
                              <ul className="layaway-items-inline">
                                {l.items.map((item, idx) => {
                                  const variant = [
                                    item.sizeSnapshot,
                                    item.colorSnapshot,
                                  ]
                                    .filter(Boolean)
                                    .join(' · ');
                                  return (
                                    <li key={`${item.productId}-${idx}`}>
                                      {item.qty}× {item.productName}
                                      {variant ? ` (${variant})` : ''} —{' '}
                                      {formatCents(item.unitPriceCents)}
                                      {item.qty > 1
                                        ? ` (${formatCents(item.qty * item.unitPriceCents)})`
                                        : ''}
                                    </li>
                                  );
                                })}
                              </ul>
                            )}
                            {hasClosureAudit && (
                              <div
                                className="layaway-closure-audit-inline"
                                data-testid="layaway-closure-audit"
                              >
                                <div>
                                  <strong>{getClosureResolutionLabel(l)}</strong>
                                </div>
                                <div>
                                  <strong>Cerrado por:</strong>{' '}
                                  {l.closedByName ?? 'No registrado'}
                                </div>
                                <div>
                                  <strong>Fecha:</strong>{' '}
                                  {formatDateTimeLocal(l.closedAt)}
                                </div>
                                <div>
                                  <strong>Inventario:</strong>{' '}
                                  {stockEffectLabel(l.closedStockEffect)}
                                </div>
                                {l.status === 'cancelled' && (
                                  <div
                                    className="layaway-no-refund-notice"
                                    data-testid="no-auto-refund-notice"
                                  >
                                    Sin reembolso automático
                                  </div>
                                )}
                              </div>
                            )}
                          </td>
                          <td>{l.daysOpen}d</td>
                          <td className="num">{formatCents(l.totalCents)}</td>
                          <td className="num">{formatCents(l.paidCents)}</td>
                          <td className="num" style={{ fontWeight: 700 }}>
                            {formatCents(l.balanceCents)}
                          </td>
                          <td>
                            <div className="layaway-row-actions layaway-row-actions-stacked">
                              {isOpen && (
                                <>
                                  <button
                                    type="button"
                                    className="btn btn-primary"
                                    disabled={paymentSubmitting || confirmBusy}
                                    onClick={() => {
                                      setPaymentModalError(null);
                                      setPaymentModal({
                                        mode: 'abono',
                                        layaway: l,
                                      });
                                    }}
                                  >
                                    Abonar
                                  </button>
                                  <button
                                    type="button"
                                    className="btn btn-success"
                                    disabled={paymentSubmitting || confirmBusy}
                                    onClick={() => {
                                      setPaymentModalError(null);
                                      setPaymentModal({
                                        mode: 'liquidation',
                                        layaway: l,
                                      });
                                    }}
                                  >
                                    Liquidar
                                  </button>
                                  {l.isOverdue60d && (
                                    <button
                                      type="button"
                                      className="btn layaway-btn-return"
                                      disabled={confirmBusy}
                                      onClick={() =>
                                        void openConfirmModal(
                                          'expired_return',
                                          l,
                                        )
                                      }
                                    >
                                      Devolver prendas a piso
                                    </button>
                                  )}
                                  <button
                                    type="button"
                                    className="btn btn-danger layaway-btn-cancel"
                                    disabled={confirmBusy}
                                    onClick={() =>
                                      void openConfirmModal('cancel', l)
                                    }
                                  >
                                    Eliminar / Cancelar
                                  </button>
                                </>
                              )}
                            </div>
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      {/* Shared Venta-style payment modal (anticipo, abono, liquidación) */}
      <LayawayPaymentModal
        open={Boolean(paymentModal)}
        mode={paymentModal?.mode ?? 'abono'}
        folio={paymentModal?.layaway?.folio ?? null}
        customerName={
          paymentModal?.mode === 'anticipo'
            ? (selectedClient?.name ?? '')
            : (paymentModal?.layaway?.clientName ?? '')
        }
        customerPhone={
          paymentModal?.mode === 'anticipo'
            ? (selectedClient?.phone ?? null)
            : (paymentModal?.layaway?.clientPhone ?? null)
        }
        totalCents={
          paymentModal?.mode === 'anticipo'
            ? draftTotalCents
            : (paymentModal?.layaway?.totalCents ?? 0)
        }
        paidCents={
          paymentModal?.mode === 'anticipo'
            ? 0
            : (paymentModal?.layaway?.paidCents ?? 0)
        }
        balanceCents={
          paymentModal?.mode === 'anticipo'
            ? draftTotalCents
            : (paymentModal?.layaway?.balanceCents ?? 0)
        }
        expectedBalanceCents={paymentModal?.layaway?.balanceCents}
        submitting={paymentSubmitting}
        errorMessage={paymentModalError}
        onCancel={() => {
          if (!paymentSubmitting) {
            setPaymentModal(null);
            setPaymentModalError(null);
          }
        }}
        onConfirm={handleConfirmPaymentModal}
      />

      {/* Detail modal (triggered by clicking folio) */}
      <LayawayDetailModal
        open={detailModalOpen}
        detail={detailData}
        loading={detailLoading}
        error={detailError}
        onClose={() => {
          setDetailModalOpen(false);
          setDetailData(null);
          setDetailError(null);
          setDetailTargetId(null);
        }}
        onRetry={
          detailTargetId ? () => void openDetailModal(detailTargetId) : undefined
        }
      />

      {/* Explicit confirmation modal for Eliminar / Cancelar and Devolver prendas a piso (NO PIN) */}
      {confirmAction && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="layaway-confirm-title"
        >
          <div className="modal-card narrow layaway-confirm-modal">
            <div className="panel-header">
              <h2 id="layaway-confirm-title">
                {confirmAction.kind === 'cancel'
                  ? `Eliminar / Cancelar — ${confirmAction.layaway.folio}`
                  : `Devolver prendas a piso — ${confirmAction.layaway.folio}`}
              </h2>
              <button
                type="button"
                className="btn"
                disabled={confirmBusy}
                onClick={() => setConfirmAction(null)}
              >
                ESC Cancelar
              </button>
            </div>

            <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
              <div className="kpi-card">
                <div>
                  <strong>Folio:</strong> {confirmAction.layaway.folio}
                </div>
                <div>
                  <strong>Cliente:</strong> {confirmAction.layaway.clientName}
                </div>
                <div>
                  <strong>Pagado previo:</strong>{' '}
                  {formatCents(confirmAction.layaway.paidCents)}
                </div>
                <div>
                  <strong>Saldo pendiente:</strong>{' '}
                  {formatCents(confirmAction.layaway.balanceCents)}
                </div>
                {confirmAction.kind === 'expired_return' && (
                  <div>
                    <strong>Antigüedad:</strong>{' '}
                    {confirmAction.layaway.daysOpen} días (vencido &gt;60 días)
                  </div>
                )}
              </div>

              {confirmAction.kind === 'expired_return' && (
                <div className="pos-table-wrap" style={{ maxHeight: 160 }}>
                  <table className="pos-table">
                    <thead>
                      <tr>
                        <th>Prenda</th>
                        <th style={{ textAlign: 'center' }}>Cant. fija</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(
                        confirmAction.detail?.layaway.items ??
                        confirmAction.layaway.items
                      ).length === 0 ? (
                        <tr>
                          <td colSpan={2} className="empty-table-cell">
                            Sin líneas de prenda registradas.
                          </td>
                        </tr>
                      ) : (
                        (
                          confirmAction.detail?.layaway.items ??
                          confirmAction.layaway.items
                        ).map((item, idx) => (
                          <tr key={`${item.productId}-${idx}`}>
                            <td>
                              {item.productName}
                              {item.barcode ? ` (${item.barcode})` : ''}
                            </td>
                            <td className="cant-col">{item.qty}</td>
                          </tr>
                        ))
                      )}
                    </tbody>
                  </table>
                </div>
              )}

              <div className="layaway-info-banner">
                <strong>Efecto en inventario:</strong> {confirmStockEffectText}
              </div>

              <div
                className="layaway-no-refund-notice"
                data-testid="confirm-no-auto-refund"
              >
                <strong>Sin reembolso automático.</strong> El registro, las
                prendas y los pagos previos se conservarán en el historial para
                aclaraciones.
              </div>

              {confirmAction.error && (
                <div className="layaway-modal-error" role="alert">
                  {confirmAction.error}
                </div>
              )}

              <div
                className="row"
                style={{ justifyContent: 'flex-end', marginTop: 4 }}
              >
                <button
                  type="button"
                  className="btn"
                  disabled={confirmBusy}
                  onClick={() => setConfirmAction(null)}
                >
                  No, volver
                </button>
                <button
                  type="button"
                  className={
                    confirmAction.kind === 'cancel'
                      ? 'btn btn-danger'
                      : 'btn layaway-btn-return'
                  }
                  disabled={confirmBusy || confirmAction.loadingDetail}
                  onClick={() => void handleExecuteConfirmAction()}
                >
                  {confirmBusy
                    ? 'Procesando...'
                    : confirmAction.kind === 'cancel'
                      ? 'Confirmar Cancelación'
                      : 'Confirmar Devolución a Piso'}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
