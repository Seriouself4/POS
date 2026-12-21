import { actions } from '../lib/actions';
import { useCan } from '../lib/session';
import React, { useEffect, useState } from 'react';
import {
  cancelLayaway,
  createClient,
  listActiveLayaways,
  listClients,
  openLayaway,
  recordLayawayPayment,
  searchProducts,
} from '../lib/ipc';
import { formatCents, parsePesosToCents, paymentMethodLabel } from '../lib/format';
import type {
  ClientDto,
  LayawayDto,
  PaymentMethod,
  ProductStockDto,
  SaleItemInput,
} from '../types/pos';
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

function needsReference(method: PaymentMethod): boolean {
  return method === 'card' || method === 'voucher';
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

  // Open layaway state
  const [prodQuery, setProdQuery] = useState('');
  const [products, setProducts] = useState<ProductStockDto[]>([]);
  const [draftLines, setDraftLines] = useState<DraftLayawayLine[]>([]);
  const [depositInput, setDepositInput] = useState('0.00');
  const [openMethod, setOpenMethod] = useState<PaymentMethod>('cash');
  const [openReference, setOpenReference] = useState('');
  const [submittingOpen, setSubmittingOpen] = useState(false);

  // Active layaways state
  const [layawayQuery, setLayawayQuery] = useState('');
  const [onlyOverdue, setOnlyOverdue] = useState(initialOnlyOverdue);
  const [layaways, setLayaways] = useState<LayawayDto[]>([]);
  const [confirmCancelId, setConfirmCancelId] = useState<string | null>(null);
  const [cancellingId, setCancellingId] = useState<string | null>(null);

  // Payment state
  const [payingLayaway, setPayingLayaway] = useState<LayawayDto | null>(null);
  const [payAmount, setPayAmount] = useState('');
  const [payMethod, setPayMethod] = useState<PaymentMethod>('cash');
  const [payReference, setPayReference] = useState('');
  const [submittingPay, setSubmittingPay] = useState(false);

  useEffect(() => {
    setOnlyOverdue(initialOnlyOverdue);
  }, [initialOnlyOverdue]);

  async function loadClients(q: string) {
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
  }

  async function loadProducts(q: string) {
    try {
      const list = await searchProducts({ query: q.trim(), limit: 50 });
      setProducts(list);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error cargando prendas',
        true,
      );
    }
  }

  async function loadLayaways(q: string) {
    try {
      const list = await listActiveLayaways({ query: q.trim() || undefined });
      setLayaways(list);
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error cargando apartados',
        true,
      );
    }
  }

  useEffect(() => {
    void loadClients('');
    if (canLayaway) {
      void loadProducts('');
      void loadLayaways('');
    }
  }, [canLayaway]);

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

  function handleRemoveDraftProduct(productId: string) {
    setDraftLines((prev) => prev.filter((l) => l.product.id !== productId));
  }

  async function handleOpenLayaway(e: React.FormEvent) {
    e.preventDefault();
    if (!selectedClient) {
      onNotify('Selecciona un cliente para abrir el apartado.', true);
      return;
    }
    if (draftLines.length === 0) {
      onNotify('Agrega al menos una prenda al apartado.', true);
      return;
    }
    const depositCents = parsePesosToCents(depositInput);
    if (depositCents < 0) {
      onNotify('El anticipo no puede ser negativo.', true);
      return;
    }
    const items: SaleItemInput[] = draftLines.map((l) => ({
      productId: l.product.id,
      qty: l.qty,
      unitPriceCents: l.product.priceCents,
    }));

    setSubmittingOpen(true);
    try {
      const created = await openLayaway({
        input: {
          clientId: selectedClient.id,
          items,
          depositCents,
          paymentMethod: openMethod,
          reference: needsReference(openMethod)
            ? openReference.trim() || null
            : null,
          cashierName,
        },
      });
      onNotify(
        `Apartado ${created.folio} abierto para ${created.clientName}. Saldo: ${formatCents(created.balanceCents)}`,
      );
      setDraftLines([]);
      setDepositInput('0.00');
      setOpenReference('');
      await Promise.all([
        loadLayaways(layawayQuery),
        loadProducts(prodQuery),
        loadClients(clientQuery),
      ]);
      onLayawaysChanged?.();
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'No se pudo abrir el apartado',
        true,
      );
    } finally {
      setSubmittingOpen(false);
    }
  }

  async function handleRecordPayment(e: React.FormEvent) {
    e.preventDefault();
    if (!payingLayaway) return;
    const amountCents = parsePesosToCents(payAmount);
    if (amountCents <= 0) {
      onNotify('El abono debe ser mayor a $0.00.', true);
      return;
    }
    setSubmittingPay(true);
    try {
      const updated = await recordLayawayPayment({
        layawayId: payingLayaway.id,
        amountCents,
        paymentMethod: payMethod,
        reference: needsReference(payMethod)
          ? payReference.trim() || null
          : null,
        cashierName,
      });
      onNotify(
        `Abono registrado en apartado ${updated.folio}. Saldo: ${formatCents(updated.balanceCents)}`,
      );
      setPayingLayaway(null);
      setPayAmount('');
      setPayReference('');
      await Promise.all([
        loadLayaways(layawayQuery),
        loadClients(clientQuery),
        loadProducts(prodQuery),
      ]);
      onLayawaysChanged?.();
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al registrar abono',
        true,
      );
    } finally {
      setSubmittingPay(false);
    }
  }

  async function handleConfirmCancel(layaway: LayawayDto) {
    setCancellingId(layaway.id);
    try {
      const cancelled = await cancelLayaway({ layawayId: layaway.id });
      onNotify(`Apartado ${cancelled.folio} cancelado.`);
      setConfirmCancelId(null);
      if (payingLayaway?.id === layaway.id) {
        setPayingLayaway(null);
        setPayAmount('');
        setPayReference('');
      }
      await Promise.all([
        loadLayaways(layawayQuery),
        loadClients(clientQuery),
        loadProducts(prodQuery),
      ]);
      onLayawaysChanged?.();
    } catch (err) {
      onNotify(
        err instanceof Error ? err.message : 'Error al cancelar apartado',
        true,
      );
    } finally {
      setCancellingId(null);
    }
  }

  const filteredLayaways = onlyOverdue
    ? layaways.filter((l) => l.isOverdue60d)
    : layaways;

  const draftTotalCents = draftLines.reduce(
    (sum, line) => sum + line.qty * line.product.priceCents,
    0,
  );

  return (
    <div className="grid-2" style={{ alignItems: 'start' }}>
      {/* Left column: Client Search + Select + Inline New Client + Open Layaway */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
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
            <input
              type="text"
              value={clientQuery}
              onChange={(e) => {
                setClientQuery(e.target.value);
                void loadClients(e.target.value);
              }}
              placeholder="Buscar cliente por nombre o teléfono..."
              style={{ flex: 1 }}
            />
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
                      Sin clientes activos. Crea uno nuevo para abrir un apartado.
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

        {canLayaway && <div className="panel">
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
            <div style={{ color: 'var(--text-muted)', fontSize: 'calc(13px * var(--pos-text-scale, 1))' }}>
              Selecciona un cliente de la lista o registra uno nuevo con &quot;+ Nuevo Cliente&quot; para abrir un apartado.
            </div>
          ) : (
            <form
              onSubmit={handleOpenLayaway}
              style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
            >
              <div className="field">
                <label htmlFor="layaway-product-search">
                  Buscar prenda para apartar
                </label>
                <input
                  id="layaway-product-search"
                  type="text"
                  value={prodQuery}
                  onChange={(e) => {
                    setProdQuery(e.target.value);
                    void loadProducts(e.target.value);
                  }}
                  placeholder="Código, nombre, talla o color..."
                />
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
                          <div style={{ fontSize: 'calc(11px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                            {prod.size} / {prod.color}
                          </div>
                        </td>
                        <td className="num">{formatCents(prod.priceCents)}</td>
                        <td>
                          <StockReadout
                            stockQty={prod.stockQty}
                            apartadosQty={prod.apartadosQty}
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

              <div className="grid-2">
                <div className="field">
                  <label htmlFor="layaway-deposit">Anticipo inicial ($)</label>
                  <input
                    id="layaway-deposit"
                    type="text"
                    value={depositInput}
                    onChange={(e) => setDepositInput(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="layaway-open-method">Método de pago</label>
                  <select
                    id="layaway-open-method"
                    value={openMethod}
                    onChange={(e) => {
                      const next = e.target.value as PaymentMethod;
                      setOpenMethod(next);
                      if (!needsReference(next)) {
                        setOpenReference('');
                      }
                    }}
                  >
                    <option value="cash">{paymentMethodLabel('cash')}</option>
                    <option value="card">{paymentMethodLabel('card')}</option>
                    <option value="transfer">
                      {paymentMethodLabel('transfer')}
                    </option>
                    <option value="voucher">
                      {paymentMethodLabel('voucher')}
                    </option>
                  </select>
                </div>
              </div>

              {needsReference(openMethod) && (
                <div className="field">
                  <label htmlFor="layaway-open-reference">
                    Referencia / Confirmación
                  </label>
                  <input
                    id="layaway-open-reference"
                    type="text"
                    value={openReference}
                    onChange={(e) => setOpenReference(e.target.value)}
                    placeholder="Folio o referencia de autorización"
                  />
                </div>
              )}

              <button
                type="submit"
                className="btn btn-success"
                disabled={submittingOpen || draftLines.length === 0}
              >
                {submittingOpen ? 'Abriendo...' : 'Abrir Apartado'}
              </button>
            </form>
          )}
        </div>}
      </div>

      {/* Right column: Active Layaways + Inline Payment */}
      {canLayaway && <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div className="panel">
          <div className="panel-header">
            <h2>Apartados Activos</h2>
            <span style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
              {filteredLayaways.length} apartados
            </span>
          </div>

          <div className="row" style={{ marginBottom: 8 }}>
            <input
              type="text"
              value={layawayQuery}
              onChange={(e) => {
                setLayawayQuery(e.target.value);
                void loadLayaways(e.target.value);
              }}
              placeholder="Buscar por folio, cliente o teléfono..."
              style={{ flex: 1 }}
            />
            <label className="row" style={{ fontSize: 'calc(12px * var(--pos-text-scale, 1))' }}>
              <input
                type="checkbox"
                checked={onlyOverdue}
                onChange={(e) => setOnlyOverdue(e.target.checked)}
              />
              Solo vencidos (&gt;60d)
            </label>
            <button
              type="button"
              className="btn"
              onClick={() => void loadLayaways(layawayQuery)}
            >
              Actualizar
            </button>
          </div>

          <div className="pos-table-wrap">
            <table className="pos-table">
              <thead>
                <tr>
                  <th>Folio</th>
                  <th>Cliente</th>
                  <th>Días</th>
                  <th className="num">Total</th>
                  <th className="num">Abonado</th>
                  <th className="num">Saldo</th>
                  <th>Acción</th>
                </tr>
              </thead>
              <tbody>
                {filteredLayaways.length === 0 ? (
                  <tr>
                    <td
                      colSpan={7}
                      style={{
                        textAlign: 'center',
                        color: 'var(--text-muted)',
                        padding: 16,
                      }}
                    >
                      No hay apartados activos que coincidan.
                    </td>
                  </tr>
                ) : (
                  filteredLayaways.map((l) => (
                    <tr key={l.id}>
                      <td style={{ fontWeight: 700 }}>{l.folio}</td>
                      <td>
                        <div>{l.clientName}</div>
                        <div style={{ fontSize: 'calc(11px * var(--pos-text-scale, 1))', color: 'var(--text-muted)' }}>
                          {l.clientPhone ?? 'Sin teléfono'} · {l.items.length}{' '}
                          prenda(s)
                        </div>
                      </td>
                      <td>
                        <span>{l.daysOpen}d</span>
                        {l.isOverdue60d && (
                          <span
                            className="apartados-badge"
                            style={{
                              marginLeft: 6,
                              background: 'var(--bg-danger)',
                              borderColor: 'var(--border-danger)',
                              color: '#7f1d1d',
                            }}
                          >
                            Vencido &gt;60d
                          </span>
                        )}
                      </td>
                      <td className="num">{formatCents(l.totalCents)}</td>
                      <td className="num">{formatCents(l.paidCents)}</td>
                      <td className="num" style={{ fontWeight: 700 }}>
                        {formatCents(l.balanceCents)}
                      </td>
                      <td>
                        {confirmCancelId === l.id ? (
                          <div className="row" style={{ gap: 4 }}>
                            <button
                              type="button"
                              className="btn btn-danger"
                              disabled={cancellingId === l.id}
                              onClick={() => void handleConfirmCancel(l)}
                            >
                              {cancellingId === l.id ? '...' : 'Confirmar'}
                            </button>
                            <button
                              type="button"
                              className="btn"
                              onClick={() => setConfirmCancelId(null)}
                            >
                              No
                            </button>
                          </div>
                        ) : (
                          <div className="row" style={{ gap: 4 }}>
                            <button
                              type="button"
                              className="btn btn-primary"
                              onClick={() => {
                                setConfirmCancelId(null);
                                setPayingLayaway(l);
                                setPayAmount((l.balanceCents / 100).toFixed(2));
                                setPayReference('');
                              }}
                            >
                              Abonar
                            </button>
                            <button
                              type="button"
                              className="btn btn-danger"
                              onClick={() => setConfirmCancelId(l.id)}
                            >
                              Cancelar
                            </button>
                          </div>
                        )}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </div>

        {payingLayaway && (
          <div className="panel">
            <div className="panel-header">
              <h2>
                Registrar Abono — {payingLayaway.folio} (
                {payingLayaway.clientName})
              </h2>
              <button
                type="button"
                className="btn"
                onClick={() => {
                  setPayingLayaway(null);
                  setPayReference('');
                }}
              >
                Cerrar
              </button>
            </div>
            <form
              onSubmit={handleRecordPayment}
              style={{ display: 'flex', flexDirection: 'column', gap: 8 }}
            >
              <div className="row">
                <div className="field">
                  <label htmlFor="layaway-pay-amount">Monto del abono ($)</label>
                  <input
                    id="layaway-pay-amount"
                    type="text"
                    value={payAmount}
                    onChange={(e) => setPayAmount(e.target.value)}
                    style={{ width: 130 }}
                  />
                </div>
                <div className="field">
                  <label htmlFor="layaway-pay-method">Método de pago</label>
                  <select
                    id="layaway-pay-method"
                    value={payMethod}
                    onChange={(e) => {
                      const next = e.target.value as PaymentMethod;
                      setPayMethod(next);
                      if (needsReference(next)) {
                        setPayAmount(
                          (payingLayaway.balanceCents / 100).toFixed(2),
                        );
                      } else {
                        setPayReference('');
                      }
                    }}
                  >
                    <option value="cash">{paymentMethodLabel('cash')}</option>
                    <option value="card">{paymentMethodLabel('card')}</option>
                    <option value="transfer">
                      {paymentMethodLabel('transfer')}
                    </option>
                    <option value="voucher">
                      {paymentMethodLabel('voucher')}
                    </option>
                  </select>
                </div>
                {needsReference(payMethod) && (
                  <div className="field" style={{ flex: 1, minWidth: 160 }}>
                    <label htmlFor="layaway-pay-reference">
                      Referencia / Confirmación
                    </label>
                    <input
                      id="layaway-pay-reference"
                      type="text"
                      value={payReference}
                      onChange={(e) => setPayReference(e.target.value)}
                      placeholder="Folio o referencia"
                    />
                  </div>
                )}
                <button
                  type="submit"
                  className="btn btn-success"
                  disabled={submittingPay}
                >
                  {submittingPay ? 'Registrando...' : 'Confirmar Abono'}
                </button>
              </div>
            </form>
          </div>
        )}
      </div>}
    </div>
  );
};
