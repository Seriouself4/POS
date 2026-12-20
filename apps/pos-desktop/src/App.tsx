import { SessionGate, SignedIn } from './components/SessionGate';
import { Accounts } from './components/Accounts';
import { useCan } from './lib/session';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  getOverdue60dLayaways,
  getStoreStatus,
  openCashDrawer,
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
import { ExchangeModal } from './components/ExchangeModal';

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
  isDefaultEmptyDb: false,
};

export const App: React.FC = () => (
  <SessionGate>{props => <Workspace {...props}/>}</SessionGate>
);

function Workspace({session, logout, refresh}: SignedIn) {
  const can = useCan();
  const [accountsModal, setAccountsModal] = useState<'accounts' | 'conflicts' | null>(null);
  const allowed: Record<PosTab,boolean> = {
    ventas: can('checkout') || can('history'),
    clientes: can('layaways') || can('clients'),
    inventario: can('checkout') || can('adjustments') || can('reports') || can('restock'),
    productos: can('catalog') || can('prices'),
    config: can('configuration'), corte: can('corte'),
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
  const [setupBannerDismissed, setSetupBannerDismissed] = useState(false);
  const [notice, setNotice] = useState<{
    id: number;
    text: string;
    isError: boolean;
  } | null>(null);
  const cashierName = session.account!.username;

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const noticeIdRef = useRef(0);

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

  const handleReprintLast = useCallback(async () => {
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
    }
  }, [notify]);

  const handleOpenDrawer = useCallback(async () => {
    try {
      const res = await openCashDrawer();
      notify(
        res.opened ? 'Cajón de dinero abierto.' : 'No se pudo abrir el cajón.',
        !res.opened,
      );
    } catch (err) {
      notify(
        err instanceof Error ? err.message : 'Error abriendo cajón de dinero',
        true,
      );
    }
  }, [notify]);

  const handleOpenCheckout = useCallback(() => {
    setActiveTab('ventas');
    if (cart.length === 0) {
      notify('Agrega al menos una prenda al ticket para cobrar.', true);
      return;
    }
    setCheckoutOpen(true);
  }, [cart.length, notify]);

  function permit(ok: boolean) {
    if (!ok) notify(session.offline ? 'Reconecta para realizar esta acción.' : 'Tu cuenta no tiene permiso para esta acción.', true);
    return ok;
  }
  usePosHotkeys(accountsModal !== null ? {} : {
    onF1: () => {
      if (!permit(allowed.ventas)) return;
      setActiveTab('ventas');
      setTimeout(() => searchInputRef.current?.focus(), 0);
    },
    onF2: () => {
      if (!permit(allowed.clientes)) return;
      setClientsInitialOnlyOverdue(false);
      setActiveTab('clientes');
    },
    onF3: () => permit(allowed.productos) && setActiveTab('productos'),
    onF4: () => permit(allowed.inventario) && setActiveTab('inventario'),
    onF5: () => {
      if (!permit(allowed.clientes)) return;
      setClientsInitialOnlyOverdue(false);
      setActiveTab('clientes');
    },
    onF6: () => permit(allowed.corte) && setActiveTab('corte'),
    onF7: () => {
      if (!permit(can('history'))) return;
      setActiveTab('ventas');
      setHistoryOpen(true);
    },
    onF8: () => permit(allowed.config) && setActiveTab('config'),
    onF9: () => permit(can('exchanges')) && setExchangeOpen(true),
    onF10: () => permit(can('history')) && void handleReprintLast(),
    onF11: () => permit(can('history')) && void handleOpenDrawer(),
    onF12: () => permit(canSell) && handleOpenCheckout(),
    onInsert: () => {
      if (canSell && activeTab === 'ventas') {
        handleIncrementSelected();
      }
    },
    onDelete: () => {
      if (canSell && activeTab === 'ventas') {
        handleRemoveSelected();
      }
    },
    onCtrlP: () => permit(can('history')) && void handleReprintLast(),
    onEscape: () => {
      if (historyOpen) {
        setHistoryOpen(false);
      } else if (exchangeOpen) {
        setExchangeOpen(false);
      } else if (checkoutOpen) {
        setCheckoutOpen(false);
      }
    },
  });

  const navItems: Array<{ tab: PosTab; label: string }> = [
    { tab: 'ventas', label: 'F1 Venta' },
    { tab: 'clientes', label: 'F2 Clientes' },
    { tab: 'productos', label: 'F3 Productos' },
    { tab: 'inventario', label: 'F4 Inventario' },
    { tab: 'corte', label: 'F6 Corte' },
    { tab: 'config', label: 'F8 Config' },
  ];

  if (accountsModal && can('accounts')) {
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
          <span>Por enviar: {storeStatus.syncPendingCount}</span>
          {session.conflicts > 0 && (
            can('accounts') ? (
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
          {can('accounts') && <button className="btn" onClick={() => setAccountsModal('accounts')}>Cuentas</button>}
          <button className="btn" onClick={() => {
            if (!cart.length || window.confirm('Se descartará la venta sin cobrar. ¿Cerrar sesión?')) logout();
          }}>Salir / cambiar</button>
        </div>
      </header>

      <nav className="pos-nav" aria-label="Navegación principal">
        {navItems.filter(item => allowed[item.tab]).map((item) => (
          <button
            key={item.tab}
            type="button"
            className={`nav-btn ${activeTab === item.tab ? 'active' : ''}`}
            onClick={() => {
              if (item.tab === 'clientes') {
                setClientsInitialOnlyOverdue(false);
              }
              setActiveTab(item.tab);
            }}
          >
            {item.label}
          </button>
        ))}
        {can('exchanges') && <button
          type="button"
          className="nav-btn action"
          onClick={() => setExchangeOpen(true)}
        >
          F9 Cambio
        </button>}
        {can('history') && <button
          type="button"
          className="nav-btn action"
          onClick={() => void handleOpenDrawer()}
        >
          F11 Cajón
        </button>}
        {canSell && <button
          type="button"
          className="nav-btn cobrar"
          onClick={handleOpenCheckout}
        >
          F12 Cobrar
        </button>}
      </nav>

      {allowed.config && storeStatus?.isDefaultEmptyDb && !setupBannerDismissed && (
        <div className="overdue-banner" role="region" aria-label="Configuración inicial">
          <span>
            Base de datos inicial vacía — importa tu archivo .db, store-profile.json o credenciales en F8 Config.
          </span>
          <div style={{ display: 'flex', gap: 8 }}>
            <button type="button" onClick={() => setActiveTab('config')}>
              Ir a F8 Config
            </button>
            <button
              type="button"
              onClick={() => setSetupBannerDismissed(true)}
              aria-label="Ocultar aviso inicial"
            >
              ×
            </button>
          </div>
        </div>
      )}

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
            Ver en F2 Clientes
          </button>
        </div>
      )}

      <main className="pos-main">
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
            searchInputRef={searchInputRef}
            cart={cart}
            selectedCartIdx={selectedCartIdx}
            onSelectCartIdx={setSelectedCartIdx}
            onAddProduct={handleAddProduct}
            onIncrementSelected={handleIncrementSelected}
            onRemoveSelected={handleRemoveSelected}
            onClearCart={() => setCart([])}
            checkoutOpen={canSell && checkoutOpen}
            onOpenCheckout={handleOpenCheckout}
            onCloseCheckout={() => setCheckoutOpen(false)}
            historyOpen={can('history') && historyOpen}
            onSetHistoryOpen={setHistoryOpen}
            onOpenExchange={() => setExchangeOpen(true)}
            onReprintLast={() => void handleReprintLast()}
            onOpenDrawer={() => void handleOpenDrawer()}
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
          <CatalogView storeStatus={storeStatus} onNotify={notify} />
        )}

        {allowed.inventario && activeTab === 'inventario' && (
          <InventoryView storeStatus={storeStatus} onNotify={notify} />
        )}

        {allowed.corte && activeTab === 'corte' && (
          <CorteView cashierName={cashierName} onNotify={notify} />
        )}

        {allowed.config && activeTab === 'config' && (
          <ConfigView
            storeStatus={storeStatus}
            onStatusUpdated={setStoreStatus}
            onNotify={notify}
          />
        )}
      </main>

      <footer className="pos-footer">
        <span className="hotkey-chip">
          <kbd>INS</kbd> +1 prenda
        </span>
        <span className="hotkey-chip">
          <kbd>DEL</kbd> Quitar línea
        </span>
        <span className="hotkey-chip">
          <kbd>CTRL+P</kbd> Reimprimir
        </span>
        <span className="hotkey-chip">
          <kbd>ESC</kbd> Cerrar modal
        </span>
      </footer>

      <ExchangeModal
        open={can('exchanges') && exchangeOpen}
        onClose={() => setExchangeOpen(false)}
        cashierName={cashierName}
        onNotify={notify}
        onExchangeCompleted={() => {
          void refreshStoreStatus();
        }}
      />
    </div>
  );
};

export default App;
