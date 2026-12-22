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
  CartLine,
  LayawayDto,
  PosTab,
  ProductStockDto,
  StoreStatusDto,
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

const VIEW_FOCUS_LABELS: Partial<Record<PosTab, string>> = {
  clientes: `${actions.F2} · Clientes y apartados`,
  productos: `${actions.F3} · Productos`,
  inventario: `${actions.F4} · Inventario`,
  corte: `${actions.F5} · Corte de caja`,
  config: `${actions.F6} · Configuración`,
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
    rotation: 0,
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
  const [cart, setCart] = useState<CartLine[]>([]);
  const [selectedCartIdx, setSelectedCartIdx] = useState(0);
  const [checkoutOpen, setCheckoutOpen] = useState(false);
  const [exchangeOpen, setExchangeOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [clientsInitialOnlyOverdue, setClientsInitialOnlyOverdue] = useState(false);
  const [notice, setNotice] = useState<{
    id: number;
    text: string;
    isError: boolean;
  } | null>(null);
  const cashierName = session.account!.username;

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const mainRef = useRef<HTMLElement | null>(null);
  const viewFocusRef = useRef<HTMLDivElement | null>(null);
  const modalOpenRef = useRef(false);
  const noticeIdRef = useRef(0);
  const historyFocus = useRef<HTMLElement | null>(null);
  const [focusAnnouncement, setFocusAnnouncement] = useState('');

  const isOffline = Boolean(session.offline || storeStatus?.lastSyncError);
  modalOpenRef.current = historyOpen || exchangeOpen;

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
    const label = VIEW_FOCUS_LABELS[activeTab];
    if (!label || modalOpenRef.current) return;
    const timer = setTimeout(() => {
      if (modalOpenRef.current) return;
      viewFocusRef.current?.focus();
      setFocusAnnouncement(label);
    }, 0);
    return () => clearTimeout(timer);
  }, [activeTab]);

  const handleAddProduct = useCallback(
    (product: ProductStockDto, qty = 1) => {
      setCart((prev) => {
        const idx = prev.findIndex((line) => line.product.id === product.id);
        if (idx >= 0) {
          setSelectedCartIdx(idx);
          return prev.map((line, i) =>
            i === idx ? { ...line, qty: line.qty + qty } : line,
          );
        }
        const next = [
          ...prev,
          { product, qty, unitPriceCents: product.priceCents },
        ];
        setSelectedCartIdx(next.length - 1);
        return next;
      });
    },
    [],
  );

  const handleIncrementSelected = useCallback(() => {
    setCart((prev) => {
      if (prev.length === 0) return prev;
      const idx = Math.min(selectedCartIdx, prev.length - 1);
      return prev.map((line, i) =>
        i === idx ? { ...line, qty: line.qty + 1 } : line,
      );
    });
  }, [selectedCartIdx]);

  const handleRemoveSelected = useCallback(() => {
    setCart((prev) => {
      if (prev.length === 0) return prev;
      const idx = Math.min(selectedCartIdx, prev.length - 1);
      const next = prev.filter((_, i) => i !== idx);
      setSelectedCartIdx((curr) => Math.max(0, Math.min(curr, next.length - 1)));
      return next;
    });
  }, [selectedCartIdx]);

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

  const modalOpen = accountsModal !== null || historyOpen || exchangeOpen || checkoutOpen;
  const permitted = (key: ActionKey) => {
    if (modalOpen || document.querySelector('[aria-modal="true"]')) return false;
    if (key === 'F7') return can('history');
    if (key === 'F9') return activeTab === 'ventas' && can('exchanges');
    if (key === 'F10') return activeTab === 'ventas' && can('reprint');
    if (key === 'F12') return canSell;
    const item = navigation.find(item => item.key === key);
    return Boolean(item && allowed[item.tab]);
  };
  function dispatch(key: ActionKey) {
    if (!permitted(key)) return;
    if (key === 'F7') { historyFocus.current = document.activeElement as HTMLElement; setHistoryOpen(true); return; }
    if (key === 'F9') { setExchangeOpen(true); return; }
    if (key === 'F10') { void handleReprintLast(); return; }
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
          <span
            className={isOffline ? 'status-pill status-offline' : 'status-pill status-online'}
            data-testid="network-status-pill"
          >
            {isOffline ? 'Sin conexión · Solo local' : 'En línea'}
          </span>
          <span>Por enviar: {storeStatus.syncPendingCount}</span>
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
          {session.offline && <span>Sin conexión · ventas y apartados hasta {session.expiresAt && new Date(session.expiresAt).toLocaleString('es-MX')}</span>}
          <button className="btn" onClick={() => {
            if (!cart.length || window.confirm('Se descartará la venta sin cobrar. ¿Cerrar sesión?')) logout();
          }}>Salir / cambiar</button>
        </div>
      </header>

      {isOffline && (
        <div
          className="offline-capabilities-banner"
          role="status"
          data-testid="offline-capabilities-banner"
        >
          <div className="offline-cap-grid">
            <div className="offline-cap-card">
              <span className="offline-cap-badge is-local">Local disponible</span>
              <span>Venta (F1), Apartados (F2), Inventario CSV (F4)</span>
            </div>
            <div className="offline-cap-card">
              <span className="offline-cap-badge is-offline">Requiere servidor</span>
              <span>Reportes consolidados, Sincronización entre cajas</span>
            </div>
          </div>
          {storeStatus?.lastSyncAt && (
            <span className="muted-note">
              Última sincronización: {new Date(storeStatus.lastSyncAt).toLocaleString('es-MX')}
            </span>
          )}
        </div>
      )}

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
        <button type="button" className="nav-btn cobrar" disabled={!permitted('F12')}
          title={!permitted('F12') ? 'Acción no disponible en esta sesión o vista.' : undefined}
          onClick={() => dispatch('F12')}>Cobrar</button>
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
        <div className="sr-only" aria-live="polite" role="status">
          {focusAnnouncement}
        </div>
        {VIEW_FOCUS_LABELS[activeTab] && (
          <div className="view-focus-bar">
            <div
              className="view-focus-heading"
              tabIndex={-1}
              ref={viewFocusRef}
              data-testid="view-focus-heading"
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  handleJumpToPrimaryControl();
                }
              }}
            >
              {VIEW_FOCUS_LABELS[activeTab]}
            </div>
            <button
              type="button"
              className="btn-link view-jump-btn"
              onClick={handleJumpToPrimaryControl}
            >
              Ir al control principal
            </button>
          </div>
        )}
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
            onClearCart={() => setCart([])}
            checkoutOpen={canSell && checkoutOpen}
            onOpenCheckout={() => dispatch("F12")}
            onCloseCheckout={() => setCheckoutOpen(false)}
            historyOpen={false}
            onSetHistoryOpen={open => open ? dispatch("F7") : closeHistory()}
            onOpenExchange={() => dispatch("F9")}
            onReprintLast={() => dispatch("F10")}
            cashierName={cashierName}
            onNotify={notify}
            onSaleCompleted={() => {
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
          <CorteView cashierName={cashierName} onNotify={notify} />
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
