import { applyTextScale } from "./lib/textScale";
import { SessionGate, SignedIn } from './components/SessionGate';
import { Accounts } from './components/Accounts';
import { actions, navigation, type ActionKey } from './lib/actions';
import { useCan } from './lib/session';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  getOverdue60dLayaways,
  getStoreStatus,
  reprintLastReceipt,
} from './lib/ipc';
import { usePosHotkeys } from './hooks/usePosHotkeys';
import type {
  LastSaleSummary,
  LayawayDto,
  PosTab,
  ProductStockDto,
  SaleReceiptDto,
  StoreStatusDto,
  VentaTicket,
} from './types/pos';
import { SalesView } from './components/SalesView';
import { ClientsView } from './components/ClientsView';
import { CatalogView } from './components/CatalogView';
import { InventoryView } from './components/InventoryView';
import { CorteView } from './components/CorteView';
import { ConfigView } from './components/ConfigView';
import { HistoryView } from "./components/HistoryView";
import { ExchangeModal } from './components/ExchangeModal';

const PRIMARY_CONTROL_SELECTORS: Partial<Record<PosTab, string>> = {
  clientes: '#client-search-input',
  productos: '#prod-barcode:not(:disabled), #prod-name:not(:disabled), #prod-price:not(:disabled)',
  inventario: '#inv-scan-barcode, #inv-filter-input, [role="tablist"] button[aria-selected="true"]',
  corte: 'input[aria-label="Fecha del corte"], #corte-counted',
  config: '#cfg-text-scale, #cfg-server-url, #cfg-printer-name',
};

const DEFAULT_STORE_STATUS: StoreStatusDto = {
  storeId: 'local',
  storeName: 'Sucursal Ropa',
  role: 'satellite',
  serverUrl: null,
  syncPendingCount: 0,
  lastSyncAt: null,
  lastSyncError: null,
  printerName: null,
  cashDrawerEnabled: false,
  hasSyncToken: false,
  labelPrinter: {
    labelPrinterName: '',
    widthDots: 400,
    heightDots: 200,
    gapDots: 24,
    xOffsetDots: 0,
    yOffsetDots: 0,
    rotation: 2,
    darkness: 8,
  },
};

export const App: React.FC = () => {
  const prevOfflineRef = useRef<boolean | null>(null);
  useEffect(() => {
    applyTextScale();
    const preventBrowserPrint = (event: KeyboardEvent) => {
      if (event.ctrlKey && event.key.toLowerCase() === 'p') event.preventDefault();
    };
    window.addEventListener('keydown', preventBrowserPrint, true);
    return () => window.removeEventListener('keydown', preventBrowserPrint, true);
  }, []);
  return (
  <SessionGate>{props => <Workspace key={JSON.stringify([props.session.account, props.session.nonce, props.session.offline])} prevOfflineRef={prevOfflineRef} {...props}/>}</SessionGate>
);
};

function Workspace({session, logout, refresh, prevOfflineRef}: SignedIn & { prevOfflineRef: React.MutableRefObject<boolean | null> }) {
  const can = useCan();
  const [accountsModal, setAccountsModal] = useState<'accounts' | 'conflicts' | null>(null);
  const allowed: Record<PosTab,boolean> = {
    ventas: can('checkout') || can('history') || can('exchanges') || can('reprint'),
    clientes: can('layaways') || can('clients'),
    inventario: can('stock_local') || can('stock_other') || can('reports_local') || can('reports') || can('restock'),
    productos: can('products_read') || can('catalog') || can('prices'),
    config: true, corte: can('corte'),
  };
  const canSell = can('checkout');
  const canLayaway = can('layaways');
  const [activeTab, setActiveTab] = useState<PosTab>('ventas');
  const [storeStatus, setStoreStatus] = useState<StoreStatusDto>(DEFAULT_STORE_STATUS);
  const [overdueLayaways, setOverdueLayaways] = useState<LayawayDto[]>([]);
  const [tickets, setTickets] = useState<VentaTicket[]>([
    { id: 'ticket-1', number: 1, items: [], selectedIdx: 0 },
  ]);
  const [activeTicketId, setActiveTicketId] = useState('ticket-1');
  const nextTicketNumberRef = useRef(2);
  const [lastSaleSummary, setLastSaleSummary] = useState<LastSaleSummary | null>(null);
  const [pendingFondoCorte, setPendingFondoCorte] = useState<{ corteId: string; date: string } | null>(null);
  const [checkoutOpen, setCheckoutOpen] = useState(false);
  const [discountOpen, setDiscountOpen] = useState(false);
  const [exchangeOpen, setExchangeOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [clientsInitialOnlyOverdue, setClientsInitialOnlyOverdue] = useState(false);
  const [notice, setNotice] = useState<{
    id: number;
    text: string;
    isError: boolean;
  } | null>(null);
  const cashierName = session.account!.username;
  const isSessionAdmin = Boolean(session.isAdmin ?? can('admin'));
  const activeTicket =
    tickets.find((t) => t.id === activeTicketId) ?? tickets[0];
  const cart = activeTicket.items;
  const selectedCartIdx = activeTicket.selectedIdx;

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const mainRef = useRef<HTMLElement | null>(null);
  const modalOpenRef = useRef(false);
  const noticeIdRef = useRef(0);
  const historyFocus = useRef<HTMLElement | null>(null);
  const pendingFondoRef = useRef(pendingFondoCorte);
  pendingFondoRef.current = pendingFondoCorte;
  const isSessionAdminRef = useRef(isSessionAdmin);
  isSessionAdminRef.current = isSessionAdmin;

  const isOffline = Boolean(session.offline || storeStatus?.lastSyncError);
  modalOpenRef.current =
    historyOpen || exchangeOpen || checkoutOpen || discountOpen || accountsModal !== null;

  const notify = useCallback((text: string, isError = false) => {
    noticeIdRef.current += 1;
    setNotice({ id: noticeIdRef.current, text, isError });
  }, []);

  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => {
      setNotice(null);
    }, 5000);
    return () => clearTimeout(timer);
  }, [notice?.id]);

  const refreshOverdue = useCallback(async () => {
    if (!canLayaway) return;
    try {
      const list = await getOverdue60dLayaways();
      setOverdueLayaways(list);
    } catch {
      // ignore background refresh error
    }
  }, [canLayaway]);

  const refreshStoreStatus = useCallback(async () => {
    try {
      const status = await getStoreStatus();
      setStoreStatus(status);
    } catch (err) {
      notify(
        err instanceof Error ? err.message : 'Error cargando estado de sucursal',
        true,
      );
    }
  }, [notify]);

  useEffect(() => {
    void refreshStoreStatus();
    void refreshOverdue();
  }, [refreshStoreStatus, refreshOverdue]);

  useEffect(() => {
    const prev = prevOfflineRef.current;
    if (prev === true && !isOffline) {
      notify('Conexión restablecida con el servidor Master.', false);
    }
    prevOfflineRef.current = isOffline;
  }, [isOffline, notify, prevOfflineRef]);

  useEffect(() => {
    if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) {
      return;
    }
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void import('@tauri-apps/api/window')
      .then(({ getCurrentWindow }) =>
        getCurrentWindow().onCloseRequested((event) => {
          if (pendingFondoRef.current && !isSessionAdminRef.current) {
            event.preventDefault();
            notify(
              'Debes registrar el fondo de caja del siguiente turno antes de cerrar.',
              true,
            );
          }
        }),
      )
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [notify]);

  const handleJumpToPrimaryControl = useCallback(
    (event?: React.MouseEvent<HTMLElement>) => {
      event?.preventDefault();
      const selector = PRIMARY_CONTROL_SELECTORS[activeTab];
      if (!selector) {
        if (activeTab === 'ventas' && searchInputRef.current) {
          searchInputRef.current.focus();
          searchInputRef.current.select();
          return;
        }
        mainRef.current?.focus();
        return;
      }
      const target = selector
        .split(',')
        .map((part) => mainRef.current?.querySelector<HTMLElement>(part.trim()))
        .find((el): el is HTMLElement => Boolean(el));
      if (target) {
        target.focus();
        if (
          target instanceof HTMLInputElement &&
          (target.type === 'text' || target.type === 'search')
        ) {
          target.select();
        }
      }
    },
    [activeTab],
  );

  useEffect(() => {
    if (modalOpenRef.current) return;
    const focusPrimary = () => {
      if (modalOpenRef.current) return true;
      if (activeTab === 'ventas') {
        if (searchInputRef.current) {
          searchInputRef.current.focus();
          return true;
        }
        return false;
      }
      const selector = PRIMARY_CONTROL_SELECTORS[activeTab];
      if (!selector) return false;
      const target = selector
        .split(',')
        .map((part) => mainRef.current?.querySelector<HTMLElement>(part.trim()))
        .find((el): el is HTMLElement => Boolean(el));
      if (target) {
        target.focus();
        return true;
      }
      return false;
    };
    if (focusPrimary()) return;
    const raf = window.requestAnimationFrame(() => {
      focusPrimary();
    });
    return () => window.cancelAnimationFrame(raf);
  }, [activeTab, session]);

  const setSelectedCartIdx = useCallback(
    (idx: number) => {
      setTickets((prev) =>
        prev.map((t) =>
          t.id === activeTicketId ? { ...t, selectedIdx: idx } : t,
        ),
      );
    },
    [activeTicketId],
  );

  const handleAddProduct = useCallback(
    (product: ProductStockDto, qty = 1) => {
      setTickets((prev) =>
        prev.map((t) => {
          if (t.id !== activeTicketId) return t;
          const idx = t.items.findIndex((line) => line.product.id === product.id);
          if (idx >= 0) {
            const nextItems = t.items.map((line, i) =>
              i === idx ? { ...line, qty: line.qty + qty } : line,
            );
            return { ...t, items: nextItems, selectedIdx: idx };
          }
          const nextItems = [
            ...t.items,
            { product, qty, unitPriceCents: product.priceCents, discountCents: 0 },
          ];
          return { ...t, items: nextItems, selectedIdx: nextItems.length - 1 };
        }),
      );
    },
    [activeTicketId],
  );

  const handleIncrementSelected = useCallback(() => {
    setTickets((prev) =>
      prev.map((t) => {
        if (t.id !== activeTicketId || t.items.length === 0) return t;
        const idx = Math.min(t.selectedIdx, t.items.length - 1);
        return {
          ...t,
          items: t.items.map((line, i) =>
            i === idx ? { ...line, qty: line.qty + 1 } : line,
          ),
        };
      }),
    );
  }, [activeTicketId]);

  const handleRemoveSelected = useCallback(() => {
    setTickets((prev) =>
      prev.map((t) => {
        if (t.id !== activeTicketId || t.items.length === 0) return t;
        const idx = Math.min(t.selectedIdx, t.items.length - 1);
        const nextItems = t.items.filter((_, i) => i !== idx);
        return {
          ...t,
          items: nextItems,
          selectedIdx: Math.max(0, Math.min(t.selectedIdx, nextItems.length - 1)),
        };
      }),
    );
  }, [activeTicketId]);

  const handleApplyLineDiscount = useCallback(
    (idx: number, discountCents: number, authPin?: string) => {
      setTickets((prev) =>
        prev.map((t) => {
          if (t.id !== activeTicketId || idx < 0 || idx >= t.items.length) return t;
          const nextItems = t.items.map((line, i) => {
            if (i !== idx) return line;
            const maxDiscount = line.qty * line.unitPriceCents;
            const clamped = Math.max(0, Math.min(discountCents, maxDiscount));
            return { ...line, discountCents: clamped };
          });
          return {
            ...t,
            items: nextItems,
            discountAuthPin:
              authPin !== undefined ? authPin : t.discountAuthPin,
          };
        }),
      );
    },
    [activeTicketId],
  );

  const handleClearCart = useCallback(() => {
    setTickets((prev) => {
      if (prev.length <= 1) {
        return [
          {
            ...prev[0],
            items: [],
            selectedIdx: 0,
            discountAuthPin: undefined,
          },
        ];
      }
      const idx = prev.findIndex((t) => t.id === activeTicketId);
      const next = prev.filter((t) => t.id !== activeTicketId);
      const nextActive = next[Math.min(Math.max(0, idx), next.length - 1)];
      setActiveTicketId(nextActive.id);
      return next;
    });
  }, [activeTicketId]);

  const selectTicket = useCallback((id: string) => {
    setActiveTicketId(id);
    setTimeout(() => searchInputRef.current?.focus(), 0);
  }, []);

  const switchNextTicket = useCallback(() => {
    setTickets((prev) => {
      if (prev.length <= 1) return prev;
      const idx = prev.findIndex((t) => t.id === activeTicketId);
      const nextIdx = (idx + 1) % prev.length;
      setActiveTicketId(prev[nextIdx].id);
      return prev;
    });
    setTimeout(() => searchInputRef.current?.focus(), 0);
  }, [activeTicketId]);

  const parkOrCycleTicket = useCallback(() => {
    const current = tickets.find((t) => t.id === activeTicketId) ?? tickets[0];
    if (current.items.length > 0) {
      const existingEmpty = tickets.find(
        (t) => t.id !== current.id && t.items.length === 0,
      );
      if (existingEmpty) {
        setActiveTicketId(existingEmpty.id);
      } else {
        const num = nextTicketNumberRef.current;
        nextTicketNumberRef.current += 1;
        const fresh: VentaTicket = {
          id: `ticket-${num}`,
          number: num,
          items: [],
          selectedIdx: 0,
        };
        setTickets((prev) => [...prev, fresh]);
        setActiveTicketId(fresh.id);
      }
      notify(`Ticket #${current.number} en espera.`);
    } else if (tickets.length > 1) {
      const idx = tickets.findIndex((t) => t.id === current.id);
      const nextTicket = tickets[(idx + 1) % tickets.length];
      setActiveTicketId(nextTicket.id);
    }
    setTimeout(() => searchInputRef.current?.focus(), 0);
  }, [activeTicketId, notify, tickets]);

  const discardActiveTicket = useCallback(() => {
    const current = tickets.find((t) => t.id === activeTicketId) ?? tickets[0];
    if (
      current.items.length > 0 &&
      !window.confirm(
        `¿Eliminar el Ticket #${current.number} y descartar sus ${current.items.length} línea(s)?`,
      )
    ) {
      return;
    }
    handleClearCart();
    setTimeout(() => searchInputRef.current?.focus(), 0);
  }, [activeTicketId, handleClearCart, tickets]);

  const reprinting = useRef(false);
  const handleReprintLast = useCallback(async () => {
    if (reprinting.current) return;
    reprinting.current = true;
    try {
      const res = await reprintLastReceipt();
      notify(
        res.reprinted
          ? `Ticket reimpreso (${res.ticketId ?? 'último'}).`
          : 'No hay ticket reciente para reimprimir.',
        !res.reprinted,
      );
    } catch (err) {
      notify(
        err instanceof Error ? err.message : 'Error al reimprimir ticket',
        true,
      );
    } finally { reprinting.current = false; }
  }, [notify]);

  const handleOpenCheckout = useCallback(() => {
    setActiveTab('ventas');
    if (cart.length === 0) {
      notify('Agrega al menos una prenda al ticket para cobrar.', true);
      return;
    }
    setCheckoutOpen(true);
  }, [cart.length, notify]);

  const handleOpenDiscount = useCallback(() => {
    if (cart.length === 0) {
      notify('Agrega al menos una prenda al ticket para aplicar descuento.', true);
      return;
    }
    setDiscountOpen(true);
  }, [cart.length, notify]);

  const modalOpen =
    accountsModal !== null || historyOpen || exchangeOpen || checkoutOpen || discountOpen;
  const permitted = (key: ActionKey) => {
    if (modalOpen || document.querySelector('[aria-modal="true"]')) return false;
    if (key === 'F7') return can('history');
    if (key === 'F8') return activeTab === 'ventas' && canSell;
    if (key === 'F9') return activeTab === 'ventas' && can('exchanges');
    if (key === 'F10') return activeTab === 'ventas' && can('reprint');
    if (key === 'F11') return activeTab === 'ventas' && canSell;
    if (key === 'F12') return canSell;
    const item = navigation.find(item => item.key === key);
    return Boolean(item && allowed[item.tab]);
  };
  function dispatch(key: ActionKey) {
    if (!permitted(key)) return;
    if (key === 'F7') { historyFocus.current = document.activeElement as HTMLElement; setHistoryOpen(true); return; }
    if (key === 'F8') { parkOrCycleTicket(); return; }
    if (key === 'F9') { setExchangeOpen(true); return; }
    if (key === 'F10') { void handleReprintLast(); return; }
    if (key === 'F11') { handleOpenDiscount(); return; }
    if (key === 'F12') { handleOpenCheckout(); return; }
    const item = navigation.find(item => item.key === key);
    if (!item) return;
    if (item.tab === 'clientes') setClientsInitialOnlyOverdue(false);
    setActiveTab(item.tab);
    if (item.tab === 'ventas') setTimeout(() => searchInputRef.current?.focus(), 0);
  }
  function closeHistory() {
    setHistoryOpen(false);
    setTimeout(() => {
      if (historyFocus.current?.isConnected) historyFocus.current.focus();
      else if (activeTab === 'ventas') searchInputRef.current?.focus();
    }, 0);
  }
  usePosHotkeys({
    ...Object.fromEntries(Object.keys(actions).map(key => [key, () => dispatch(key as ActionKey)])),
    Delete: () => { if (!modalOpen && canSell && activeTab === 'ventas') handleRemoveSelected(); },
    Escape: () => {
      if (historyOpen) closeHistory();
      else if (exchangeOpen) setExchangeOpen(false);
      else if (discountOpen) setDiscountOpen(false);
      else if (checkoutOpen) setCheckoutOpen(false);
    },
  });

  if (accountsModal && can('admin')) {
    return (
      <Accounts
        initialTab={accountsModal}
        close={() => setAccountsModal(null)}
        refresh={refresh}
      />
    );
  }
  return (
    <div className="pos-shell">
      <a
        className="skip-link"
        href="#pos-main-content"
        onClick={handleJumpToPrimaryControl}
      >
        Saltar al control principal
      </a>
      <header className="pos-topbar">
        <div className="pos-brand">
          <h1>Boutique PDV</h1>
          <span className={`role-badge ${storeStatus.role}`}>
            {storeStatus.role === 'master' ? 'Master' : 'Satélite'}
          </span>
        </div>
        <div className="pos-status-strip">
          <span>{storeStatus.storeName}</span>
          <span>Cajero: {cashierName}</span>
          {session.conflicts > 0 && (
            can('admin') ? (
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => setAccountsModal('conflicts')}
              >
                En revisión: {session.conflicts}
              </button>
            ) : (
              <span role="alert">En revisión: {session.conflicts}</span>
            )
          )}
          <button className="btn" onClick={() => {
            if (pendingFondoCorte && !isSessionAdmin) {
              notify(
                'Debes registrar el fondo de caja del siguiente turno antes de salir.',
                true,
              );
              return;
            }
            const hasOpenItems = tickets.some((t) => t.items.length > 0);
            if (!hasOpenItems || window.confirm('Se descartarán los tickets sin cobrar. ¿Cerrar sesión?')) logout();
          }}>Salir / cambiar</button>
        </div>
      </header>

      <nav className="pos-nav" aria-label="Navegación principal">
        {navigation.map(item => (
          <button key={item.key} type="button"
            className={`nav-btn ${activeTab === item.tab && item.key !== 'F7' ? 'active' : ''}`}
            disabled={!permitted(item.key)}
            title={!permitted(item.key) ? 'Acción no disponible en esta sesión o vista.' : undefined}
            onClick={() => dispatch(item.key)}>
            {actions[item.key]}
          </button>
        ))}
      </nav>

      {canLayaway && overdueLayaways.length > 0 && (
        <div className="overdue-banner" role="alert">
          <span>
            Apartados vencidos (&gt;60 días): {overdueLayaways.length}
          </span>
          <button
            type="button"
            onClick={() => {
              setClientsInitialOnlyOverdue(true);
              setActiveTab('clientes');
            }}
          >
            Ver en {actions.F2}
          </button>
        </div>
      )}

      <main
        className="pos-main"
        id="pos-main-content"
        tabIndex={-1}
        ref={mainRef}
        inert={historyOpen || exchangeOpen ? true : undefined}
      >
        {notice && (
          <div
            className={`notice-banner ${notice.isError ? 'notice-error' : 'notice-success'}`}
            role="status"
          >
            <span>{notice.text}</span>
            <button
              type="button"
              className="notice-dismiss"
              onClick={() => setNotice(null)}
              aria-label="Cerrar notificación"
            >
              ×
            </button>
          </div>
        )}

        {!allowed[activeTab] && <p className="notice-readonly">Selecciona una acción disponible o solicita permisos al administrador.</p>}
        {allowed.ventas && activeTab === 'ventas' && (
          <SalesView
            key={storeStatus.storeId}
            searchInputRef={searchInputRef}
            cart={cart}
            selectedCartIdx={selectedCartIdx}
            onSelectCartIdx={setSelectedCartIdx}
            onAddProduct={handleAddProduct}
            onIncrementSelected={handleIncrementSelected}
            onRemoveSelected={handleRemoveSelected}
            onClearCart={handleClearCart}
            tickets={tickets}
            activeTicketId={activeTicket.id}
            discountAuthPin={activeTicket.discountAuthPin}
            lastSaleSummary={lastSaleSummary}
            isAdmin={isSessionAdmin}
            discountOpen={canSell && discountOpen}
            onOpenDiscount={() => dispatch('F11')}
            onCloseDiscount={() => setDiscountOpen(false)}
            onSelectTicket={selectTicket}
            onSwitchNextTicket={switchNextTicket}
            onParkOrCycleTicket={() => dispatch('F8')}
            onDiscardActiveTicket={discardActiveTicket}
            onApplyLineDiscount={handleApplyLineDiscount}
            checkoutOpen={canSell && checkoutOpen}
            onOpenCheckout={() => dispatch("F12")}
            onCloseCheckout={() => setCheckoutOpen(false)}
            historyOpen={false}
            onSetHistoryOpen={open => open ? dispatch("F7") : closeHistory()}
            onOpenExchange={() => dispatch("F9")}
            onReprintLast={() => dispatch("F10")}
            cashierName={cashierName}
            onNotify={notify}
            onSaleCompleted={(_receipt: SaleReceiptDto, summary?: LastSaleSummary) => {
              if (summary) setLastSaleSummary(summary);
              void refreshStoreStatus();
            }}
          />
        )}

        {allowed.clientes && activeTab === 'clientes' && (
          <ClientsView
            cashierName={cashierName}
            initialOnlyOverdue={clientsInitialOnlyOverdue}
            onLayawaysChanged={() => void refreshOverdue()}
            onNotify={notify}
          />
        )}

        {allowed.productos && activeTab === 'productos' && (
          <CatalogView key={storeStatus.storeId} storeStatus={storeStatus} onNotify={notify} />
        )}

        {allowed.inventario && activeTab === 'inventario' && (
          <InventoryView
            key={storeStatus.storeId}
            storeStatus={storeStatus}
            onNotify={notify}
            isOffline={isOffline}
          />
        )}

        {allowed.corte && activeTab === 'corte' && (
          <CorteView
            cashierName={cashierName}
            onNotify={notify}
            isAdmin={isSessionAdmin}
            localStoreId={storeStatus?.storeId ?? null}
            localStoreName={storeStatus?.storeName ?? null}
            pendingFondoCorte={pendingFondoCorte}
            onCorteClosed={(corteId, date) => setPendingFondoCorte({ corteId, date })}
            onPendingFondoResolved={() => setPendingFondoCorte(null)}
          />
        )}

        {allowed.config && activeTab === 'config' && (
          <ConfigView
            storeStatus={storeStatus}
            onStatusUpdated={setStoreStatus}
            onAccounts={() => setAccountsModal("accounts")}
            onNotify={notify}
          />
        )}
      </main>

      <footer className="pos-footer">
        <span className="hotkey-chip">
          <kbd>DEL</kbd> Quitar línea
        </span>
        <span className="hotkey-chip">
          <kbd>ESC</kbd> Cerrar modal
        </span>
      </footer>

      {historyOpen && can("history") && <HistoryView isOpen onClose={closeHistory} onNotify={notify} />}
      {exchangeOpen && <ExchangeModal
        open={can('exchanges') && exchangeOpen}
        onClose={() => setExchangeOpen(false)}
        cashierName={cashierName}
        onNotify={notify}
        onExchangeCompleted={() => {
          void refreshStoreStatus();
        }}
      />}
    </div>
  );
};

export default App;
