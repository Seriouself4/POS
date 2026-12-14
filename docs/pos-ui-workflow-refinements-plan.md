# Implementation Plan: POS Desktop UI, Inventory & Payment Workflow Refinements

Anchored to immutable task spec: [pos-ui-workflow-refinements-gscv.md](file:///home/seriouself4/Data/Projects/POS/specs/pos-ui-workflow-refinements-gscv.md).

## Goal Description

Streamline cashier and Master operator workflows in `apps/pos-desktop` across 10 coordinated refinements without introducing any database schema migrations:

1. **Unified `Clientes` + `Apartados` workflow** (`ClientsView.tsx`, retiring `LayawaysView.tsx`).
2. **Eye-saving, low-glare light color scheme** in `styles.css` using the confirmed **Tailwind / Radix Warm Stone** palette (eliminating harsh `#ffffff` across panels, tables, modals, and inputs; previewed in [palette-preview.html](file:///home/seriouself4/Data/Projects/POS/docs/palette-preview.html)).
3. **Cleaner top navigation & 5-second auto-dismiss notices** in `App.tsx` (removing `Apartados`, `Historial`, and `F10 Imprimir` from the top bar; auto-clearing notices with timer reset).
4. **Aligned `Ventas` toolbar** with `F10 Reimprimir` and an in-app daily **`Historial` modal** (date picker defaulting to today, chronological order, sale detail inspection).
5. **Lookup-first `Productos` form** (`CatalogView.tsx`) replacing the 2-column layout, removing manual SKU input, switching `Guardar Prenda` $\rightarrow$ `Actualizar Prenda` on barcode/name match, and showing **cross-store stock** (read-only on Satellite, editable on Master; Satellites allowed price-only updates on existing products).
6. **Master scan-to-add inventory flow** (`InventoryView.tsx`) with a store dropdown and barcode scan $\rightarrow$ focus quantity $\rightarrow$ `Enter` commit flow.
7. **`Tarjeta` & `VALETODO` (`voucher`) payments** with exact-remaining-balance defaults, `Referencia / Confirmación` capture, mixed-payment support, localized ESC/POS receipt output, and `VALETODO` totals in `Corte de Caja`.
8. **Temporary zero-stock quick-add popup in `Ventas`** gated behind an isolated `TEMP_ALLOW_ZERO_STOCK_QUICK_ADD` flag in both desktop UI and `pos-core` authority validation.

---

## User Review Required

> [!TIP]
> **1. Low-Glare Color Theme Choice — CONFIRMED: Tailwind / Radix Warm Stone**
> Selected from [palette-preview.html](file:///home/seriouself4/Data/Projects/POS/docs/palette-preview.html). All semantic CSS custom properties in `styles.css` will adopt the zero-`#ffffff` **Tailwind / Radix Warm Stone** palette (`App #e7e5e4`, `Surface #efeeec`, `Panel #f5f5f4`, `Input #fafaf9`, `Header #292524` / `#44403c`, `Text #1c1917`, `Muted #57534e`, `Borders #c7c2be` / `#a8a29e`, AA-verified semantic accents `#1d4ed8` / `#15803d` / `#b45309` / `#b91c1c`).

> [!TIP]
> **2. Satellite Editing Behavior in `CatalogView.tsx` — CONFIRMED**
> `AGENTS.md` is authoritative:
> - **Master:** Full create/update of product fields + editable stock across all stores.
> - **Satellite:** Can look up any existing product, view all stores' stock read-only, and perform bidirectional **price-only** updates on existing products (updating `price_cents`, `price_updated_at`, `price_updated_by_store_id`), while product creation, non-price metadata edits, and all manual inventory adjustments remain strictly Master-only.
> - `test_satellite_rejects_master_inventory_and_catalog_mutations` in `desktop_backend_tests.rs` will be updated/expanded to verify that Satellites **can** update price on an existing product while still rejecting new product creation, non-price metadata edits, and standard inventory adjustments.

> [!NOTE]
> **3. Hotkey Continuity After Removing Top-Nav Tabs**
> Removing `Apartados` (`F5`) and `Historial` (`F7`) from the top nav bar leaves the visible top bar as:
> `F1 Venta` | `F2 Clientes` | `F3 Productos` | `F4 Inventario` | `F6 Corte` | `F8 Config` — plus action buttons `F9 Cambio`, `F11 Cajón`, `F12 Cobrar`.
> To keep cashier muscle memory intact and avoid dead keys:
> - `F5` switches to `Clientes` (and focuses the Apartados panel).
> - `F7` switches to `Ventas` and opens the daily `Historial` modal.
> - `F10` / `Ctrl+P` continues to trigger `Reimprimir` (matching the `F10 Reimprimir` button inside `Ventas`).

> [!NOTE]
> **4. Layaway Cancellation & Client Deletion Semantics**
> `layaways.status` already accepts `'cancelled'` in SQLite/Postgres (`CHECK (status IN ('open', 'paid', 'cancelled'))`), and `open_layaway_headless` currently deducts stock at open (`stock_already_deducted = 1`).
> The new `cancel_layaway` command will:
> - Transition an `'open'` layaway to `'cancelled'`.
> - Restore `store_inventory` quantities if `stock_already_deducted == 1`.
> - Keep the client record on cancellation (while fixing `record_layaway_payment_headless` to delete the client on final `'paid'` liquidation when no other open layaways remain, per `AGENTS.md`).

---

## Architecture & Flow Overview

```mermaid
flowchart LR
    subgraph UI["apps/pos-desktop (React + TS)"]
        App["App.tsx (6 tabs, 5s notice timer)"]
        Sales["SalesView.tsx (Aligned bar, Cobro mixed/ref, 0-stock popup)"]
        History["HistoryView.tsx (Daily modal + detail)"]
        Clients["ClientsView.tsx (Unified Clients + Layaways)"]
        Catalog["CatalogView.tsx (Lookup-first form + Cross-store stock)"]
        Inv["InventoryView.tsx (Master store selector + Scan->Qty->Enter)"]
        Corte["CorteView.tsx (+ VALETODO KPI)"]
    end

    subgraph Tauri["src-tauri (Rust + SQLite)"]
        CmdCatalog["commands/catalog.rs (barcode lookup, sku=barcode, list_stores, cross-store stock)"]
        CmdInv["commands/inventory.rs (store_id target, temp_zero_stock_pos_add)"]
        CmdSales["commands/sales.rs (ref persist, VALETODO receipt, date ASC, get_sale_detail)"]
        CmdLay["commands/layaways.rs (ref persist, cancel_layaway, payoff client delete)"]
        CmdCorte["commands/corte.rs (voucher_cents / VALETODO)"]
    end

    subgraph Core["crates/pos-core & master-server"]
        Auth["domain/inventory.rs (TEMP_ALLOW_ZERO_STOCK_QUICK_ADD)"]
        Sync["master-server/routes/sync.rs (push authority + pull projection)"]
    end

    Sales --> History
    Sales --> CmdSales
    Sales --> CmdInv
    Clients --> CmdLay
    Catalog --> CmdCatalog
    Catalog --> CmdInv
    Inv --> CmdCatalog
    Inv --> CmdInv
    Corte --> CmdCorte
    CmdInv -.outbox/sync.-> Auth
    Auth --> Sync
```

---

## Proposed Changes

### Layer 1: Shared Domain Authority & Master Sync (`crates/pos-core` & `apps/master-server`)

#### [MODIFY] [inventory.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/domain/inventory.rs)
- Introduce clearly marked temporary constants so the override can be deleted in one clean sweep later:
  ```rust
  /// TEMPORARY OVERRIDE (Item 10): Allows satellite stores to add positive stock
  /// exclusively when scanning a 0-stock item during a POS sale.
  /// Delete this flag and its branch in `validate_event_authority` once inventory counts stabilize.
  pub const TEMP_ALLOW_ZERO_STOCK_QUICK_ADD: bool = true;
  pub const TEMP_ZERO_STOCK_REASON: &str = "temp_zero_stock_pos_add";
  ```
- Update `validate_event_authority`:
  ```rust
  SyncEvent::InventoryAdjusted(payload) if origin_store_role == StoreRole::Satellite => {
      if TEMP_ALLOW_ZERO_STOCK_QUICK_ADD
          && payload.reason == TEMP_ZERO_STOCK_REASON
          && payload.delta > 0
      {
          Ok(())
      } else {
          Err(AuthorityError::SatelliteCannotAdjustInventory)
      }
  }
  ```
- Add unit tests verifying:
  - Satellite `InventoryAdjusted` with `"master_adjustment"` or negative delta is rejected (`SatelliteCannotAdjustInventory`).
  - Satellite `InventoryAdjusted` with `TEMP_ZERO_STOCK_REASON` and positive delta is accepted while `TEMP_ALLOW_ZERO_STOCK_QUICK_ADD` is `true`.

#### [MODIFY] [sync.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/src/routes/sync.rs)
- Update `pull_events` SQL filter so stores (both Master and Satellites) can receive `inventory_adjusted` events for cross-store inventory visibility (removing the restriction `AND (event_type <> 'inventory_adjusted' OR (payload_json->'data'->>'store_id')::uuid = $2)` so `store_inventory` stays up to date across stores).
- Verify `push_events` already delegates to `validate_event_authority` (it does) and add an integration/unit test confirming `temp_zero_stock_pos_add` passes from a satellite while regular `InventoryAdjusted` returns `403 FORBIDDEN`.

---

### Layer 2: Desktop Backend (`apps/pos-desktop/src-tauri`)

#### [MODIFY] [db.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/db.rs)
- Update existing DTOs (backward-compatible via `#[serde(default)]`):
  - `ProductUpsertInput`: change `sku: String` to `#[serde(default)] pub sku: Option<String>`.
  - `PaymentInput`: add `#[serde(default)] pub reference: Option<String>`.
  - `OpenLayawayInput`: add `#[serde(default)] pub reference: Option<String>`.
  - `CorteSummaryDto`: add `pub voucher_cents: i64`.
- Add new DTOs:
  - `StoreDto { id, code, name, role, is_active }`
  - `ProductStoreStockDto { store_id, store_code, store_name, role, stock_qty, apartados_qty }`
  - `SaleDetailItemDto { product_id, barcode, name, qty, unit_price_cents, line_total_cents }`
  - `SaleDetailDto { ticket_id, folio, created_at, cashier_name, total_cents, is_readonly_archive, items: Vec<SaleDetailItemDto>, payments: Vec<PaymentInput> }`

#### [MODIFY] [catalog.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/commands/catalog.rs)
- Add `list_stores_headless` / `#[tauri::command] pub fn list_stores`: queries active rows from `stores` ordered by `CASE WHEN role = 'master' THEN 0 ELSE 1 END, name ASC`.
- Add `list_product_store_inventories_headless` / `#[tauri::command] pub fn list_product_store_inventories(product_id: String)`: queries all active `stores` LEFT JOIN `store_inventory` (for `product_id`) + subquery for open `layaway_items` per store, returning `Vec<ProductStoreStockDto>`.
- Update `upsert_product_headless`:
  - Require non-empty `barcode` and `name` (instead of requiring `sku`).
  - Resolve `sku`: if `input.sku` is `None` or blank, default `sku = barcode.clone()`.
  - Lookup existing product by `input.id` (if provided) **or** exact `barcode` (`SELECT id, sku, name, ... FROM products WHERE barcode = ?1`).
  - Role check (**Decision #2 CONFIRMED**):
    - If `role == "master"`: allow full create or update of all product fields.
    - If `role == "satellite"`: allow bidirectional **price-only** updates on an existing product (updating `price_cents`, `price_updated_at`, `price_updated_by_store_id`, and emitting the price update outbox event); reject new product creation or any non-price metadata edits with a clear error message.
  - Ensure `store_inventory` row exists (`INSERT OR IGNORE`) for the active store (and all known stores on create) with `quantity = 0`.

#### [MODIFY] [inventory.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/commands/inventory.rs)
- Update `list_inventory_headless(state, query: Option<String>, store_id: Option<String>)`:
  - Resolve `target_store_id = store_id.unwrap_or(active_store_id)`. Validate store exists in `stores`. Return `query_product_stock(&conn, &target_store_id, ...)`.
- Update `adjust_inventory_headless(state, product_id: String, delta_qty: i64, reason: String, store_id: Option<String>)`:
  - Enforce `ensure_master(&conn)?`.
  - Allow Master to target any valid `store_id` (defaulting to active store). Update `store_inventory` for `(target_store_id, product_id)`, record `inventory_movements` (`store_id = target_store_id`, `authorized_by_store_id = active_store_id`, `reason = 'master_adjustment'`), and enqueue outbox event with `storeId = target_store_id`.
- Add `quick_add_zero_stock_headless` / `#[tauri::command] pub fn quick_add_zero_stock(product_id: String, qty: i64)`:
  - Guarded by `if !pos_core::domain::inventory::TEMP_ALLOW_ZERO_STOCK_QUICK_ADD { return Err(...); }`.
  - Requires `qty > 0`. Operates strictly on `active_store_id(&conn)?` (cannot target other stores).
  - Verifies current `store_inventory.quantity <= 0` (prevents misuse as general manual adjustment on satellites).
  - Upserts `store_inventory` (`quantity = current + qty`), inserts `inventory_movements` with `reason = 'master_adjustment'` (satisfying existing SQLite `CHECK` constraint without migration), and enqueues outbox event tagged with `reason = pos_core::domain::inventory::TEMP_ZERO_STOCK_REASON`.

#### [MODIFY] [sales.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/commands/sales.rs)
- Update `normalize_payment_method`: recognize `"voucher" | "vale" | "valetodo" => "voucher"`.
- Add `receipt_payment_label(method: &str, reference: Option<&str>) -> String`:
  - Maps `'cash'` $\rightarrow$ `"Efectivo"`, `'card'` $\rightarrow$ `"Tarjeta"`, `'transfer'` $\rightarrow$ `"Transferencia"`, `'voucher'` $\rightarrow$ `"VALETODO"`, `'credit_applied'` $\rightarrow$ `"Crédito"`.
  - If trimmed `reference` is non-empty, formats as `"{label} (Ref: {ref})"`.
- In `create_sale_headless`:
  - Persist `reference` (trimmed `Option<String>`), `tendered_cents`, and `change_cents` in `sales_mixed_payments`.
  - Pass formatted labels to `ReceiptDocument.payments`.
  - Include `reference` in the outbox payload and `SaleReceiptDto.payments`.
- Update `list_sales_history_headless(state, limit: Option<i64>, include_archive: Option<bool>, date_iso: Option<String>)`:
  - When `date_iso` (`YYYY-MM-DD`) is provided, filter `sales_tickets` where `substr(datetime(st.sold_at, 'localtime'), 1, 10) = ?` (or `substr(st.sold_at, 1, 10) = ?` if timestamp is non-UTC date-only) and sort **chronologically** (`ORDER BY st.sold_at ASC, st.ticket_number ASC`).
  - When `date_iso` is omitted, retain descending order for backward compatibility.
- Add `get_sale_detail_headless` / `#[tauri::command] pub fn get_sale_detail(ticket_id: String)`:
  - Loads ticket header + `sales_ticket_items` + `sales_mixed_payments` (including `reference`), returning `SaleDetailDto`.

#### [MODIFY] [layaways.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/commands/layaways.rs)
- Normalize `payment_method` (supporting `'cash'`, `'card'`, `'transfer'`, `'voucher'`/`'valetodo'`) in `open_layaway_headless` and `record_layaway_payment_headless`.
- Persist `reference` in `layaway_payments (..., reference, ...)`.
- In `record_layaway_payment_headless`: when `new_remaining == 0` (`status = 'paid'`), check remaining open layaways for `client_id` and `DELETE FROM clients WHERE id = ?1` when count is `0` (honoring `AGENTS.md` invariant).
- Add `cancel_layaway_headless` / `#[tauri::command] pub fn cancel_layaway(layaway_id: String)`:
  - Validates layaway exists and `status == 'open'`.
  - Updates `layaways SET status = 'cancelled', updated_at = ?1`.
  - If `stock_already_deducted == 1`, restores each `layaway_items.quantity` back into `store_inventory` and inserts `inventory_movements` + outbox entry.

#### [MODIFY] [corte.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/commands/corte.rs)
- Query `voucher_cents` from `sales_mixed_payments` (`payment_method = 'voucher'`) alongside `cash`, `card`, and `transfer`.
- Populate `CorteSummaryDto.voucher_cents`.
- In `close_corte_headless`, store `summary.transfer_cents + summary.voucher_cents` in `other_sales_cents`.

#### [MODIFY] [lib.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/lib.rs)
- Register new commands in `tauri::generate_handler![...]`: `list_stores`, `list_product_store_inventories`, `quick_add_zero_stock`, `get_sale_detail`, `cancel_layaway`.

---

### Layer 3: Frontend Foundation (`apps/pos-desktop/src`)

#### [MODIFY] [styles.css](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/styles.css)
- Replace `:root` tokens and all hardcoded `#ffffff` / `#f8fafc` / `#e2e8f0` hexes with the confirmed **Tailwind / Radix Warm Stone** palette from [palette-preview.html](file:///home/seriouself4/Data/Projects/POS/docs/palette-preview.html) (zero pure `#ffffff` on panels, tables, modals, or inputs; WCAG AA+ contrast verified):
  - Surfaces & Header: `--bg-app: #e7e5e4`, `--bg-surface: #efeeec`, `--bg-panel: #f5f5f4`, `--bg-input: #fafaf9`, `--bg-header: #292524`, `--bg-header-sub: #44403c`, `--bg-header-border: #1c1917`, `--text-on-dark: #fafaf9`, `--text-on-dark-muted: #d6d3d1`.
  - Text & Borders: `--text-primary: #1c1917`, `--text-muted: #57534e`, `--border: #c7c2be`, `--border-strong: #a8a29e`.
  - Accents & Controls: `--accent-blue: #1d4ed8` (hover `#1e40af`), `--accent-green: #15803d` (hover `#166534`), `--accent-amber: #b45309`, `--accent-red: #b91c1c` (hover `#991b1b`), `--nav-action-bg: #1e40af`, `--nav-action-border: #60a5fa`, `--bg-btn: #efeeec` (hover `#dfdcd9`), `--badge-master: #15803d`, `--badge-satellite: #1d4ed8`.
  - Table Rows & Semantic States: `--bg-row-alt: #efeeec`, `--bg-row-selected: #dbe7fb`, `--bg-cant: #d9f0e1`, `--text-cant: #14532d`, `--bg-warning: #f6ebd1`, `--border-warning: #b45309`, `--text-warning: #78350f`, `--bg-danger: #f5dcdc`, `--border-danger: #b91c1c`, `--text-danger: #7f1d1d`, `--bg-success: #d9f0e1`, `--border-success: #15803d`, `--text-success: #14532d`.
- Add `.sales-toolbar` layout matching `.sales-grid` (`display: grid; grid-template-columns: 2fr 1fr; gap: 10px; align-items: center`) so the search box + `Buscar / Agregar` + `INS Agregar` + `DEL Quitar` sit flush over the left `Ticket de Venta Actual` panel, while `F9 Cambio`, `F10 Reimprimir`, `Historial`, and `F11 Cajón` align cleanly over the right `Catálogo Rápido` column.
- Add `.notice-banner` flex layout (message + subtle dismiss button) and `.history-modal-grid` (`1.3fr 1fr`) for the daily history list + sale detail inspector.

#### [MODIFY] [pos.ts](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/types/pos.ts)
- `PaymentMethod = 'cash' | 'card' | 'transfer' | 'voucher'`
- `PosTab = 'ventas' | 'clientes' | 'productos' | 'inventario' | 'corte' | 'config'`
- `PaymentInput`: add `reference?: string | null`
- `OpenLayawayInput`: add `reference?: string | null`
- `CorteSummaryDto`: add `voucherCents: number`
- Add `StoreDto`, `ProductStoreStockDto`, `SaleDetailItemDto`, `SaleDetailDto`.

#### [MODIFY] [format.ts](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/lib/format.ts)
- Update `paymentMethodLabel(method: PaymentMethod)` to return `'VALETODO'` for `'voucher'`.
- Add `todayLocalIso(): string` (`YYYY-MM-DD` using local calendar year/month/day) and `formatLocalTime(iso: string): string` (`HH:mm`).

#### [MODIFY] [ipc.ts](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/lib/ipc.ts)
- Update `listInventory`, `adjustInventory`, `listSalesHistory`, `recordLayawayPayment` signatures with the new optional parameters (`storeId`, `dateIso`, `reference`).
- Add wrappers: `listStores`, `listProductStoreInventories`, `quickAddZeroStock`, `getSaleDetail`, `cancelLayaway`.

#### [MODIFY] [App.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/App.tsx) & [usePosHotkeys.ts](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/hooks/usePosHotkeys.ts)
- Remove `Apartados` (`F5`), `Historial` (`F7`), and `F10 Imprimir` from top navigation bar.
- Maintain `notice: { id: number; text: string; isError: boolean } | null` with a `useEffect` timer that clears `notice` after `5000ms` whenever `notice?.id` changes (cleaning up on unmount or subsequent `notify()` calls, so repeating `"No hay ticket reciente para reimprimir."` reliably resets the 5s timer).
- Add `historyOpen` state (passed to `SalesView`) and wire:
  - `F5` $\rightarrow$ `setActiveTab('clientes')`
  - `F7` $\rightarrow$ `setActiveTab('ventas'); setHistoryOpen(true);`
  - `F10` / `Ctrl+P` $\rightarrow$ `handleReprintLast()`
  - `Escape` $\rightarrow$ close `historyOpen` / `exchangeOpen` / `checkoutOpen`.
- Update overdue layaway banner button `"Ver en F2 Clientes"` $\rightarrow$ `setActiveTab('clientes')` (with optional `initialOnlyOverdue` trigger).
- Pass `storeStatus` to `CatalogView` and `cashierName` + `onLayawaysChanged` to unified `ClientsView`.

---

### Layer 4: Frontend Views (`apps/pos-desktop/src/components`)

#### [MODIFY] [ClientsView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/ClientsView.tsx) & [DELETE] [LayawaysView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/LayawaysView.tsx)
- Fold all layaway functionality into a cohesive single `Clientes` screen:
  - **Left Column — Clientes + Nuevo Apartado:**
    - Compact client search + selectable client list + inline `"+ Nuevo Cliente"` form (creating a client auto-selects it immediately so the cashier can open a layaway right away without switching views).
    - `"Abrir Apartado para {selectedClient.name}"` card: product search, draft items list, deposit amount, payment method (`Efectivo`, `Tarjeta`, `Transferencia`, `VALETODO`), and conditional `Referencia / Confirmación` input for `Tarjeta`/`VALETODO`.
  - **Right Column — Apartados Activos:**
    - Search + `"Solo vencidos (>60d)"` filter + table of active layaways with `Abonar` and `Cancelar` actions (with inline confirmation for cancellation).
    - Inline `"Registrar Abono"` panel supporting `VALETODO` + `Referencia / Confirmación` (defaulting `Tarjeta`/`VALETODO` amount to exact remaining balance).

#### [MODIFY] [SalesView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/SalesView.tsx)
- **Aligned Top Toolbar:** Replace flat `.panel > form.row` with `.sales-toolbar` (`2fr 1fr` grid):
  - Left track (aligned with `Ticket de Venta Actual`): barcode/search `<input>` + `Buscar / Agregar` + `INS Agregar` + `DEL Quitar`.
  - Right track (aligned with `Catálogo Rápido`): `F9 Cambio` + `F10 Reimprimir` + `Historial` (opens `<HistoryView>` modal) + `F11 Cajón`.
- **Cobro Modal (`Tarjeta`, `VALETODO`, Reference & Mixed Payments):**
  - Maintain `paymentLegs: PaymentInput[]` and `remainingCents = Math.max(0, totalCents - legsSum)`.
  - Selecting `Tarjeta` or `VALETODO` automatically sets `amountInput` to exact `(remainingCents / 100).toFixed(2)` (prefilled exact remaining, with optional partial amount edit if cashier wants mixed payment) and displays `Referencia / Confirmación` input (`#checkout-reference`).
  - Include `"+ Agregar pago parcial"` button so cashiers can split e.g. Efectivo + Tarjeta or Efectivo + VALETODO, displaying the added legs list with remove buttons and remaining balance.
  - Fast-path: if `paymentLegs` is empty and the current method covers `totalCents`, clicking `Confirmar Cobro` submits directly without requiring an extra click to add the leg.
- **Temporary Zero-Stock Quick-Add Popup (`export const TEMP_ALLOW_ZERO_STOCK_QUICK_ADD = true`):**
  - Wrap product addition (`handleAttemptAddProduct(product)`): when `TEMP_ALLOW_ZERO_STOCK_QUICK_ADD && product.stockQty <= 0`, open a narrow modal `"Sin existencia — Alta rápida temporal"` showing product name/barcode and focused numeric input `Cantidad a ingresar a inventario` (default `1`).
  - Submitting calls `quickAddZeroStock({ productId: product.id, qty })`, refreshes catalog results, and immediately adds `1` unit of the updated product to the cart.

#### [MODIFY] [HistoryView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/HistoryView.tsx)
- Refactor into a modal (`isOpen`, `onClose`, `onNotify`):
  - Renders inside `.modal-backdrop` + `.modal-card` (wider layout for list + detail split).
  - Header: `"Historial de Ventas del Día"`, `<input type="date" aria-label="Fecha del historial">` defaulting to `todayLocalIso()`, `Actualizar`, and `Cerrar` (`Esc`).
  - Calls `listSalesHistory({ dateIso: selectedDate, includeArchive: false, limit: 500 })` — chronological order (`ASC`).
  - Clicking a sale row calls `getSaleDetail({ ticketId })` and displays the right-hand detail panel: Folio, Hora, Cajero, itemized garments table, and payment breakdown (showing `VALETODO` and `Ref: ...`).

#### [MODIFY] [CatalogView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/CatalogView.tsx)
- Replace 2-column table+form with a single unified `Nueva Prenda` panel:
  - Remove `#prod-sku` input completely.
  - **Barcode input (`#prod-barcode`)** and **Name input (`#prod-name`)** with live suggestion dropdown / lookup on `onBlur` or selection:
    - When a matching product exists, display an inline info notice (`"Prenda existente encontrada — modo actualización"`), call `onNotify(...)`, pre-fill all form fields, load `listProductStoreInventories({ productId })`, and switch submit button from **`Guardar Prenda`** to **`Actualizar Prenda`** (plus a `"Limpiar / Nueva Prenda"` reset button).
  - **Role-Aware Editing (Decision #2 CONFIRMED):**
    - On **Master**: all product fields editable; can create new products or update existing ones.
    - On **Satellite**: when an existing product is loaded, keep non-price metadata inputs disabled/read-only and keep **`Precio`** editable with submit button **`Actualizar Precio`** (updating `price_cents`, `price_updated_at`, `price_updated_by_store_id` via `upsertProduct`); show read-only notice for creating new products.
  - **Cross-Store Stock Panel** (shown when an existing product is loaded):
    - Table listing every store (`Sucursal`, `Rol`, `Existencia`, `Apartados`).
    - On **Satellite**: read-only numeric display.
    - On **Master**: editable target quantity or `+/-` adjustment control per store calling `adjustInventory({ productId, storeId, deltaQty, reason: 'Ajuste desde catálogo Master' })` and refreshing stock.

#### [MODIFY] [InventoryView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/InventoryView.tsx)
- On **Master**:
  - Load stores via `listStores()` on mount; render `"Sucursal destino"` `<select id="inv-store-select">` defaulting to `storeStatus.storeId`. Changing store reloads `listInventory({ query, storeId: selectedStoreId })`.
  - Add **"Ingreso Rápido por Escáner (Master)"** bar:
    - Barcode input (`#inv-scan-barcode`): on `Enter`, searches for exact barcode match (using `searchProducts`), displays the matched garment (`name`, `size`/`color`, current stock in selected store), and calls `scanQtyRef.current?.focus()` + `.select()`.
    - Quantity input (`#inv-scan-qty`, default `1`): pressing `Enter` calls `adjustInventory({ productId, storeId: selectedStoreId, deltaQty: qty, reason: 'Ingreso por escaneo Master' })`, notifies success, refreshes inventory, clears matched product, and returns focus to `#inv-scan-barcode`.
- On **Satellite**: preserve read-only notice and hide store selector / scan-to-add / manual adjust actions.

#### [MODIFY] [CorteView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/CorteView.tsx)
- Add a dedicated **VALETODO** KPI card displaying `formatCents(summary.voucherCents)` alongside Efectivo, Tarjeta, and Transferencia.

---

### Layer 5: Automated Tests

#### [MODIFY] [pos.test.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/__tests__/pos.test.tsx)
- Update mocks for new IPC helpers (`listStores`, `listProductStoreInventories`, `quickAddZeroStock`, `getSaleDetail`, `cancelLayaway`) and `voucherCents`.
- Update existing hotkey/navigation tests for removed top-nav tabs (`Apartados`, `Historial`, `F10 Imprimir`).
- Add targeted tests for all workflows:
  1. 5-second auto-dismiss notice timer (using fake timers `vi.useFakeTimers()`), including repeating `"No hay ticket reciente para reimprimir."` resetting the timer.
  2. Unified `Clientes` view: inline client creation, opening a layaway with `VALETODO` + reference, paying a layaway, and cancelling a layaway.
  3. `Ventas` daily `Historial` modal: opening from `Ventas`, date picker defaulting to today, chronological listing, and clicking a sale to inspect detail + payment reference.
  4. `Ventas` Cobro modal: `Tarjeta` and `VALETODO` auto-defaulting to exact remaining balance, capturing `Referencia / Confirmación`, and mixed payment submission.
  5. `Ventas` temporary zero-stock popup: scanning/clicking a 0-stock product opens popup, entering `N` calls `quickAddZeroStock` and adds 1 unit to cart.
  6. `Productos` (`CatalogView`): no SKU input present, barcode/name lookup pre-fills and switches `Guardar Prenda` $\rightarrow$ `Actualizar Prenda`, cross-store inventory renders read-only on Satellite (with price-only update enabled on existing products) and fully editable on Master.
  7. `Inventario` (`InventoryView`): Master store dropdown switches target store; scan barcode $\rightarrow$ focuses qty input $\rightarrow$ pressing `Enter` commits `+N` to selected store.
  8. `Corte de Caja`: renders `VALETODO` KPI total.

#### [MODIFY] [desktop_backend_tests.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs)
- Update/expand `test_satellite_rejects_master_inventory_and_catalog_mutations` to verify that a Satellite **can** update `price_cents` (`price_updated_at`, `price_updated_by_store_id`) on an existing product while still rejecting new product creation, non-price metadata edits, and standard inventory adjustments.
- Add Rust backend tests covering:
  - `upsert_product_headless` without `sku` (defaults `sku = barcode`) and barcode-based update lookup.
  - `list_stores_headless`, `list_product_store_inventories_headless`, and Master cross-store `adjust_inventory_headless` (`store_id` targeting).
  - `create_sale_headless` persisting `reference` on `card` and `voucher` (`VALETODO`), receipt bytes containing `"VALETODO"` and reference, and `get_corte_summary_headless` returning `voucher_cents`.
  - `list_sales_history_headless` date filtering in chronological order (`ASC`) + `get_sale_detail_headless`.
  - `cancel_layaway_headless` restoring stock + `record_layaway_payment_headless` saving `reference` and deleting client on final payoff.
  - `quick_add_zero_stock_headless` working on Satellite when stock is 0 (and rejected when stock > 0), while normal `adjust_inventory_headless` remains rejected on Satellite.

---

## Verification Plan

### Automated Tests
1. **Frontend Typecheck:**
   ```bash
   pnpm --dir apps/pos-desktop typecheck
   ```
2. **Frontend Unit/Integration Tests (Vitest):**
   ```bash
   pnpm --dir apps/pos-desktop test
   ```
3. **Frontend Production Build:**
   ```bash
   pnpm --dir apps/pos-desktop build
   ```
4. **Rust Workspace Tests (`pos-core`, `pos-desktop/src-tauri`, `master-server`):**
   ```bash
   RUSTUP_HOME=/data/Apps/rustup cargo test
   ```

### Manual Verification
Launch `apps/pos-desktop` (`pnpm --dir apps/pos-desktop dev` or `tauri dev`) and verify visually:
- Confirmed **Tailwind / Radix Warm Stone** palette (`#e7e5e4` app, `#efeeec` surfaces, `#f5f5f4` panels, `#fafaf9` inputs, `#292524` / `#44403c` header, `#1c1917` text) applied across all panels, modals, inputs, and tables (zero harsh `#ffffff`, crisp WCAG AA contrast).
- Top nav bar has no `Apartados`, `Historial`, or `F10 Imprimir` buttons.
- Triggering `"No hay ticket reciente para reimprimir."` (F10) auto-dismisses after 5 seconds.
- `Ventas` top toolbar buttons align cleanly with the left ticket panel and right catalog panel; `Historial` button opens the daily modal with date picker and sale detail view.
- `Cobro` modal defaults `Tarjeta` and `VALETODO` to exact remaining total with reference capture and supports mixed payments.
- Scanning a 0-stock item in `Ventas` prompts for quantity `N`, updates stock, and adds 1 unit to cart.
- `Productos` displays the single lookup-first form without SKU, supports Satellite price-only updates on existing garments, and shows all stores' stock (editable on Master).
- `Inventario` on Master displays store dropdown + scan $\rightarrow$ qty $\rightarrow$ `Enter` add flow.
