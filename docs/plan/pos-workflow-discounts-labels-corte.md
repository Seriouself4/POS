# Implementation Plan: POS Ventas Workflow, Discounts, Product Delete, Label Reconciliation & Multi-Store Corte

[Source specification](../../specs/pos-workflow-discounts-labels-corte-gscv.md) · [Standalone HTML/CSS Layout Preview](../mockups/pos-workflow-discounts-labels-corte-preview.html) · Planning baseline anchored to `specs/pos-workflow-discounts-labels-corte-gscv.md` (immutable task anchor)

## Goal Description
Deliver five coordinated POS workflow, backend, sync, and tooling upgrades across `apps/pos-desktop`, `crates/pos-core`, `apps/master-server`, `tools/fdb-migrator`, and `tools/linux-pos`, with all new colored UI elements strictly adhering to the existing `:root` CSS palette in `apps/pos-desktop/src/styles.css`:
1. **`F1 Ventas` Top Bar (`F1`–`F7`), Bottom-Edge Cart-Attached Pending-Ticket Tabs & Rebuilt Footer:** Keep the global top navigation bar strictly consecutive `F1 Venta`–`F7 Historial` (removing `F12 Cobrar` and `F8 Pendiente` from the top bar), attach a compact horizontally scrollable sheet-tab pending-ticket bar directly to the **bottom edge** of the scanned-products cart box (inserting upward into the bottom rim of the product table, right above the Ventas footer — NOT on the top edge where they steal top space) for unlimited in-session tickets, reorganize the `F1 Ventas` footer with an item-count + `Cambiar`/`F8 Pendiente`/`Eliminar` + compact previous-ticket (`Total:` / `Pagó Con:` / `Cambio:`) bottom-left stack, a clean right-side `"TOTAL A PAGAR"` + net total amount + `F9 Cambio` / `F7 Historial` / `F12 Cobrar` action group (no `"Descuento aplicado"` or subtotal summary line inside `TOTAL A PAGAR`), and a pending-ticket logout guard.
2. **Per-Item `F11 Descuento` (Linked `$` / `%` Inputs) & Admin-PIN Gate:** Add per-item discounts on the selected cart line using linked **Descuento ($)** and **Descuento (%)** inputs (showing only `"Nuevo importe"`, without a separate `"Descuento aplicado"` box in the modal or inside the `TOTAL A PAGAR` footer; discounts are shown on the cart line and printed on the ESC/POS receipt), applied directly by admins or authorized via the store's Admin/Supervisor PIN for non-admin cashiers, persisted on `sales_tickets` / `sales_ticket_items`, printed on ESC/POS receipts, and synced cleanly via `SaleCompleted` without `disputed_events` quarantine.
3. **`F3 Productos` Soft-Delete & Last Transaction Date:** Add a right-aligned red `"Eliminar"` button on the `"Actualizar Prenda"` row, a lightweight `get_product_delete_info(product_id)` command (`catalog` grant) querying the exact `MAX(...)` timestamp across all verified transaction tables referencing `product_id`, and an `Eliminar <nombre de prenda>` confirmation modal displaying `Última transacción: <DD/MM/YYYY>` (or `Sin transacciones registradas` when none, without a historical-records notice), gated by the online `catalog` grant, rejecting deletion when any open layaway references the product, and syncing `is_active = 0` via `ProductUpserted`.
4. **Label Reconciliation OCR Isolation & Adaptive 50×25 mm EPL2/SVG:** Isolate only the upper description text ROI on legacy `.gif`/`.png` stickers (excluding price stamps, barcode bars, and HRI digits), include live DB `price_cents` and duplicate-`product_id` conflict detection in reconciliation CSVs, pass `--overwrite-existing` through `tools/linux-pos`, and replace the 28-char truncation limit with an adaptive auto-fit/2-line wrap layout in both Rust EPL2 and TypeScript SVG previews.
5. **`F5 Corte` Multi-Store Admin View & Post-Close `"Fondo de caja"`:** Add an admin-only read-only remote corte endpoint on `master-server`, a `Sucursal` selector in `CorteView` (keeping `Sucursal`, date, `Actualizar`, and summary metrics visible while hiding/disabling `"Cerrar Corte del Día"` and `"Fondo de caja"` for non-local stores, with no remote read-only notice banner), a post-close `"Fondo de caja"` modal + Tauri `onCloseRequested` close guard (required for non-admin cashiers, optional/skippable for admins), and synced `opening_cash_cents` carryover into the next shift's `expected_drawer_cents` without altering sales totals.

## Scope
- **Editable:**
  - `docs/mockups/pos-workflow-discounts-labels-corte-preview.html` (created in Phase 0 for pre-implementation approval)
  - `apps/pos-desktop/src/lib/actions.ts`, `apps/pos-desktop/src/hooks/usePosHotkeys.ts`, `apps/pos-desktop/src/App.tsx`
  - `apps/pos-desktop/src/types/pos.ts`, `apps/pos-desktop/src/lib/ipc.ts`, `apps/pos-desktop/src/styles.css`
  - `apps/pos-desktop/src/components/SalesView.tsx`, `CatalogView.tsx`, `CorteView.tsx`, `BarcodeLabelPreview.tsx`
  - `apps/pos-desktop/src/lib/barcodeSvg.ts`
  - `apps/pos-desktop/src-tauri/src/lib.rs`, `db.rs`, `sync_worker.rs`
  - `apps/pos-desktop/src-tauri/src/commands/cashier.rs`, `sales.rs`, `catalog.rs`, `layaways.rs`, `corte.rs`
  - `crates/pos-core/src/sync/protocol.rs`, `crates/pos-core/src/epl/mod.rs`
  - `apps/master-server/src/auth.rs`, `apps/master-server/src/routes/mod.rs`, `apps/master-server/src/routes/reports.rs`, `apps/master-server/src/routes/sync.rs`
  - `tools/fdb-migrator/src/reconcile_labels.rs`, `tools/linux-pos`
  - Test suites: `apps/pos-desktop/src/__tests__/`, `apps/pos-desktop/src-tauri/tests/`, `crates/pos-core/`, `apps/master-server/tests/`, `tools/fdb-migrator/`
- **Read-Only:**
  - `crates/pos-core/migrations/{sqlite,postgres}/0001_initial.sql`, `0002_accounts.sql`, `0003_product_label_text.sql`, `0004_layaway_payments_and_lifecycle.sql` (zero new SQL migrations required)
  - `crates/pos-core/src/escpos/mod.rs` (already renders `"Subtotal"` and `"Descuento"` when `discount != Money::ZERO`)
  - `~/Downloads/etiquetas.zip` and `~/Downloads/codigos.zip` (read-only OCR smoke verification only; never mutate originals)
- **Out of Scope:**
  - Persisting pending `F1 Ventas` tickets in SQLite across app restarts (in-session memory only)
  - Whole-ticket or automatic promotion-engine discounts
  - Hard-deleting product rows or cascading deletes across historical sales, layaways, or inventory tables
  - Non-image label archives (`.lbx`, `.lbl`, PDF) or exporting new `.gif`/`.png` files to disk
  - Allowing admins to close a remote store's corte or edit a remote store's `"Fondo de caja"`

## User Review Required

> [!IMPORTANT]
> **1. Pre-Implementation HTML/CSS Preview Gate (Constraint #1):** Open and inspect [pos-workflow-discounts-labels-corte-preview.html](../mockups/pos-workflow-discounts-labels-corte-preview.html) in a browser before approving implementation. It uses strictly the existing `:root` color palette from `apps/pos-desktop/src/styles.css` (no ad-hoc off-palette colors) and demonstrates all four UI surfaces: (a) strictly consecutive `F1`–`F7` top bar (no `Cobrar` or `Pendiente` in the top bar), **bottom-edge** cart-attached sheet-style pending-ticket tabs (inserting upward into the bottom rim of the scanned-products box, right above the Ventas footer), rebuilt `F1 Ventas` footer (`F8 Pendiente` in bottom-left row, compact previous-ticket summary, clean bottom-right `TOTAL A PAGAR` with only net total + `F9 Cambio`/`F7 Historial`/`F12 Cobrar` and no discount/subtotal summary line), and `F11 Descuento` modal with linked **Descuento ($)** / **Descuento (%)** inputs showing only `"Nuevo importe"`; (b) `F3 Productos` right-aligned red `"Eliminar"` button on the `"Actualizar Prenda"` row + `Eliminar <nombre de prenda>` confirmation dialog displaying `Última transacción: <DD/MM/YYYY>` (or `Sin transacciones registradas`, without a historical-records notice); (c) `F5 Corte` admin `Sucursal` selector in remote-store mode (no read-only banner; `"Cerrar Corte del Día"` and `"Fondo de caja"` hidden/disabled); and (d) `"Fondo de caja"` modal (cashier required vs. admin optional skip). No React, CSS, or Rust files will be edited until you explicitly approve this preview.

> [!NOTE]
> **2. Admin PIN Verification for Per-Item Discounts:** Non-admin cashiers authorize per-item `F11 Descuento` using the store's configured Supervisor/Admin PIN (`supervisor_pin_hash` / `supervisor_name` in `app_settings` via `db::verify_supervisor_pin_db`), staying consistent with the existing no-receipt exchange authorization flow and working seamlessly offline. Admins (`Account::is_admin()`) bypass the PIN prompt directly.
>
> **3. Legacy Sticker OCR Calibration Smoke-Run:** During Phase 4 implementation, we will run a read-only `reconcile-labels` smoke check against real legacy stickers in `~/Downloads/etiquetas.zip` / `~/Downloads/codigos.zip` (copying to a temporary directory, never modifying originals) to confirm clean description-only extraction without price or HRI digit bleed and legible 50×25 mm preview rendering.

## Key Codebase Findings
1. **Zero SQL Migrations Required (`crates/pos-core/migrations/{sqlite,postgres}/0001_initial.sql`, `0002_accounts.sql`, `0003_product_label_text.sql`, `0004_layaway_payments_and_lifecycle.sql`):** All required persistence columns and tables already exist:
   - `sales_tickets`: `subtotal_cents`, `discount_cents` (`DEFAULT 0`), `total_cents`, `sold_at`
   - `sales_ticket_items`: `ticket_id`, `product_id`, `unit_price_cents`, `discount_cents` (`DEFAULT 0`), `line_total_cents`
   - `products`: `is_active`, `label_text`, `price_cents`
   - `cortes`: `opening_cash_cents`, `expected_cash_cents`, `counted_cash_cents`, `difference_cents`
   - `app_settings`: `(store_id, key, value_json, updated_at)` with `PRIMARY KEY (store_id, key)` — already stores `supervisor_pin_hash` / `supervisor_name` and cleanly accommodates `"next_shift_opening_cash"` JSON.
   - Verified transaction tables referencing `product_id` for `get_product_delete_info(product_id)`:
     - `sales_ticket_items` (`product_id`) → `sales_tickets.sold_at`
     - `layaway_items` (`product_id`) → `layaways` (`status IN ('open','paid','cancelled')`, `opened_at`, `paid_at`, `closed_at` from `0004`) and `layaway_payments.paid_at`
     - `exchange_returned_items` (`product_id`) → `exchanges.created_at` (replacement items are stored on `sales_ticket_items` via `exchanges.new_ticket_id`)
     - `inventory_movements` (`product_id`) → `inventory_movements.created_at`
2. **Strict Project Color Palette (`apps/pos-desktop/src/styles.css`):** All UI surfaces and states already have defined `:root` tokens (`--bg-app`, `--bg-surface`, `--bg-panel`, `--bg-input`, `--bg-header`, `--bg-header-sub`, `--text-on-dark`, `--text-primary`, `--text-muted`, `--border`, `--border-strong`, `--accent-blue`, `--accent-blue-hover`, `--accent-green`, `--accent-green-hover`, `--accent-amber`, `--accent-red`, `--accent-red-hover`, `--bg-btn`, `--bg-btn-hover`, `--bg-row-alt`, `--bg-row-selected`, `--bg-warning`/`--border-warning`/`--text-warning`, `--bg-danger`/`--border-danger`/`--text-danger`, `--bg-success`/`--border-success`/`--text-success`). All new colored UI elements across Phases 0–5 must use these existing variables exclusively with zero ad-hoc off-palette colors.
3. **ESC/POS Receipt Discount Support Already Present (`crates/pos-core/src/escpos/mod.rs:358-371`):** `ReceiptDocument` already prints `"Subtotal"` and `"Descuento"` lines whenever `discount != Money::ZERO`. Passing real computed totals from `create_sale_headless` enables discounted receipts automatically.
4. **Inactive Product Billing Guards (`apps/pos-desktop/src-tauri/src/commands/sales.rs:314,333`, `layaways.rs:768`):** Product lookups during checkout and layaway creation must reject `is_active = 0` rows so soft-deleted products cannot be billed or placed on new layaways while historical reports remain intact.
5. **EPL2 / SVG 28-Char Truncation (`crates/pos-core/src/epl/mod.rs`, `apps/pos-desktop/src/lib/barcodeSvg.ts`):** Both renderers currently clamp `label_text` to `MAX_LABEL_TEXT_CHARS = 28`, and the SVG UPC-E HRI character width diverges slightly from EPL2 Font 4 (`14` dots/char). Raising the cap to `80` with an identical 5-tier adaptive layout inside the `y = 4..37` header region (above divider `y = 38` on the `400×200` dot canvas) guarantees zero overlap with the barcode and exact WYSIWYG parity.

---

## Proposed Changes

### Phase 0: Pre-Implementation HTML/CSS Preview Gate
- Present [docs/mockups/pos-workflow-discounts-labels-corte-preview.html](../mockups/pos-workflow-discounts-labels-corte-preview.html) covering all four new/updated layouts.
- Stop and await explicit user sign-off on layout proportions, button grouping, modal affordances, and colors before editing any application code.

---

### Phase 1: `F1 Ventas` Top Bar (`F1`–`F7`), Bottom-Edge Cart-Attached Pending-Ticket Tabs, Rebuilt Footer & Logout Guard

#### [MODIFY] `apps/pos-desktop/src/lib/actions.ts` & `apps/pos-desktop/src/hooks/usePosHotkeys.ts`
- Keep global top-bar `navigation` strictly consecutive `F1 Venta`–`F7 Historial` (`F1 Venta`, `F2 Clientes`, `F3 Productos`, `F4 Inventario`, `F5 Corte`, `F6 Configuración`, `F7 Historial`): remove `F12 Cobrar` from the top navigation bar and do NOT place `F8 Pendiente` in the top navigation bar.
- Keep `F8: 'Pendiente'` in `actions` (displayed on the bottom-left `F8 Pendiente` button in `SalesView`), `F11: 'Descuento'` in `actions`, and `F12: 'Cobrar'` in `actions` (rendered exclusively in the bottom-right Ventas footer action group, since checkout only applies when a ticket has items).
- Wire `F8` and `F11` in `usePosHotkeys.ts` with the existing modal/input focus guards intact so typing in inputs or open modals never hijacks function keys unexpectedly.

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/cashier.rs` & `apps/pos-desktop/src/types/pos.ts`
- Expose `is_admin: bool` (serialized as `isAdmin`) on `CashierSessionDto` / `SessionState`, derived directly from `Account::is_admin()`, so the UI consistently gates admin-direct discounts, remote-store corte browsing, and optional `"Fondo de caja"` skipping.

#### [MODIFY] `apps/pos-desktop/src/App.tsx`
- Replace single `cart: CartLine[]` state with multi-ticket session state:
  - `tickets: VentaTicket[]` where `VentaTicket = { id: string; number: number; items: CartLine[]; selectedIdx: number; discountAuthPin?: string }`
  - `activeTicketId: string`
  - `nextTicketNumber: number`
  - `lastSaleSummary: { totalCents: number; paidCents: number; changeCents: number }` (initializes to `{ totalCents: 0, paidCents: 0, changeCents: 0 }` at session start)
- Implement ticket lifecycle handlers:
  - `parkOrCycleTicket()` (`F8` hotkey / bottom-left `"F8 Pendiente"` button): if active ticket has items, park it and switch to an existing empty ticket or allocate a new empty ticket slot (`nextTicketNumber++`); if active ticket is empty and other tickets exist, cycle focus to the next ticket.
  - `switchNextTicket()` (`"Cambiar"`): cycle through open tickets in order.
  - `selectTicket(id)`: switch directly via the cart-attached pending-ticket tab bar click.
  - `discardActiveTicket()` (`"Eliminar"`): if active ticket has items, confirm via `window.confirm`; remove ticket (or reset to a clean empty slot if it was the only ticket).
- After `createSale` completes:
  - Update `lastSaleSummary` with `totalCents`, `paidCents = sum(p.tenderedCents ?? p.amountCents)`, and `changeCents`.
  - Remove the completed ticket if other tickets exist, or reset the lone ticket to an empty cart (clearing any cached `discountAuthPin`).
- Update logout / cashier-switch guard to check `tickets.some((t) => t.items.length > 0)` and warn with the count of pending tickets containing unbilled items.

#### [MODIFY] `apps/pos-desktop/src/components/SalesView.tsx` & `apps/pos-desktop/src/styles.css`
- Keep top-right Ventas toolbar focused on `F11 Descuento` and `F10 Reimprimir` (moving `F9 Cambio` cleanly into the bottom-right footer action group).
- **Bottom-edge cart-attached pending-ticket tab bar:** Attach a compact sheet-tab bar directly to the **bottom edge** of the scanned-products cart box — sheet-tab style inserting upward into the bottom rim of the product table, right above the Ventas footer (NOT on the top edge where it steals top vertical space) — horizontally scrollable (`overflow-x: auto`) for unlimited in-session tickets, showing `Ticket #N (M)` (and total) with the active tab visually joined upward into the cart box border.
- Rebuild `.sales-footer` into a structured two-column footer:
  - **Bottom-left stack:**
    1. Top: prominent blue total article quantity (sum of `item.qty`) alongside `"Productos en la venta actual."` / `"Total de artículos"`.
    2. Middle: compact horizontal button row — `"Cambiar"`, `"F8 Pendiente"`, `"Eliminar"`.
    3. Bottom: 3 side-by-side summary columns for the previous completed ticket — `"Total:"`, `"Pagó Con:"`, `"Cambio:"` using compact/smaller typography so the footer stays balanced (bold label stacked above blue currency amount, default `$0.00`).
  - **Bottom-right group:**
    - Keep `"TOTAL A PAGAR"` clean: render ONLY `"TOTAL A PAGAR"`, the net total amount, and the three primary action buttons `F9 Cambio`, `F7 Historial`, and `F12 Cobrar`. Do NOT render `"Descuento aplicado -$XX.XX"`, `"- Descuento"`, or a `"Subtotal"` summary line inside the `"TOTAL A PAGAR"` footer block (discounts are shown directly on the cart line and printed on the ESC/POS receipt).
- **Strict Color Palette (`apps/pos-desktop/src/styles.css`):** Style all new colored UI elements across Phases 1–5 (bottom-edge sheet tabs, buttons, badges, amounts, warnings, borders, modals) exclusively using the existing `:root` CSS variables in `apps/pos-desktop/src/styles.css` with no ad-hoc off-palette colors.

---

### Phase 2: Per-Item `F11 Descuento` (Linked `$` / `%` Inputs), Admin-PIN Gate, Sync & Receipt

#### [MODIFY] `apps/pos-desktop/src/types/pos.ts` & `apps/pos-desktop/src/lib/ipc.ts`
- Extend `CartLine` and `CreateSaleItemInput` with `discountCents: number`.
- Extend `CreateSaleInput` with `discountAuthPin?: string`.
- Add `verifyDiscountPin(pin: string): Promise<{ valid: boolean; authorizerName?: string }>` IPC wrapper.

#### [MODIFY] `apps/pos-desktop/src/components/SalesView.tsx`
- Wire `F11 Descuento` toolbar button and hotkey to open the per-item Discount modal for the currently selected cart line (disabled or informative toast if cart is empty / no line selected).
- Discount modal capabilities:
  - Two linked numeric inputs: **Descuento ($)** and **Descuento (%)**. Editing either field immediately recalculates and updates the other, clamped strictly to `[0, lineSubtotalCents]` / `[0, 100]` with centavo half-up rounding (`Math.round((lineSubtotalCents * pctBps) / 10000)` matching `pos-core`).
  - Display only the resulting `"Nuevo importe"` (do NOT show a separate `"Descuento aplicado (-$X.XX)"` line/box).
  - `"Quitar descuento"` button to reset `discountCents = 0`.
  - If `session.isAdmin`, `"Aplicar descuento"` applies immediately.
  - If `!session.isAdmin`, render `"PIN de administrador"` password input; on submit call `verifyDiscountPin(pin)` and cache the verified `discountAuthPin` in memory on the active `VentaTicket` so `createSale` can re-verify server/backend-side at checkout.
- Render a discount indicator/column directly on the cart line whenever any line has `discountCents > 0` (keeping the bottom-right `TOTAL A PAGAR` footer block clean with only the net total amount; ESC/POS receipts print `"Subtotal"` and `"Descuento"`).

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/sales.rs` & `apps/pos-desktop/src-tauri/src/lib.rs`
- Add `#[tauri::command] pub async fn verify_discount_pin(state, pin)` (and `_headless` helper): gated by `cashier::authorize(..., "checkout")`, validates `pin` via `db::verify_supervisor_pin_db`, returns authorizer display name / validity without leaking hash details. Register in `tauri::generate_handler!` in `lib.rs`.
- In `create_sale_headless`:
  - For each item: validate `0 <= item.discount_cents <= qty * unit_price_cents`; compute `line_total_cents = qty * unit_price_cents - item.discount_cents`.
  - Compute `subtotal_cents = sum(qty * unit_price_cents)`, `discount_cents = sum(item.discount_cents)`, `total_cents = subtotal_cents - discount_cents`.
  - If `discount_cents > 0`: require `actor.is_admin()` OR `discount_auth_pin` verified via `db::verify_supervisor_pin_db` (reject with clear Spanish authorization error otherwise).
  - Persist real `subtotal_cents`, `discount_cents`, `total_cents` on `sales_tickets` and `discount_cents`, `line_total_cents` on `sales_ticket_items`.
  - Pass real `subtotal`, `discount`, and `total` into `ReceiptDocument` (leveraging existing `crates/pos-core/src/escpos/mod.rs:358-371` `"Subtotal"` + `"Descuento"` printing).

#### [MODIFY] `crates/pos-core/src/sync/protocol.rs`, `apps/pos-desktop/src-tauri/src/sync_worker.rs`, `apps/master-server/src/routes/sync.rs`
- On `SaleCompletedPayload` in `protocol.rs`, add optional backwards-compatible field:
  ```rust
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub discount_authorized_by: Option<String>,
  ```
- In `sync_worker.rs` (`sale_snapshot`): when `discount_cents > 0`, populate `discount_authorized_by` with the actor's username (if admin) or `supervisor_name` from `app_settings` (falling back to `"admin-pin"` if configured without a display name).
- In `apps/master-server/src/routes/sync.rs` (`authorize()` for `SaleCompleted`):
  - Enforce exact discount arithmetic invariants for every line (`0 <= item.discount <= qty * unit_price`, `item.line_total == qty * unit_price - item.discount`) and ticket totals (`subtotal == sum(qty * unit_price)`, `discount == sum(item.discount)`, `total == subtotal - discount`).
  - Accept discounted sales submitted by cashiers with `"checkout"` grant when invariants hold (recording `discount_authorized_by` cleanly and avoiding `disputed_events` quarantine for valid PIN-authorized offline/online sales).

---

### Phase 3: `F3 Productos` Soft-Delete, Last Transaction Date & Open-Layaway Protection

#### [MODIFY] `apps/pos-desktop/src/components/CatalogView.tsx`, `apps/pos-desktop/src/styles.css`, `apps/pos-desktop/src/lib/ipc.ts`, `apps/pos-desktop/src/types/pos.ts`
- Add `ProductDeleteInfo = { lastTransactionAt: string | null; openLayawayCount: number }` in `types/pos.ts`, and `getProductDeleteInfo(productId: string)` + `softDeleteProduct(productId: string)` IPC wrappers in `ipc.ts`.
- In `CatalogView.tsx`, when editing an existing product (`form.id`) and `canEdit` is true:
  - Style the submit `.row` with `display: flex; justify-content: space-between; align-items: center;` placing `"Actualizar Prenda"` on the left and a red `.btn-danger` `"Eliminar"` button separated on the right.
  - Clicking `"Eliminar"` calls `getProductDeleteInfo(form.id)` and opens an explicit confirmation modal whose heading/confirm action uses `Eliminar <nombre de prenda>` (e.g. `Eliminar Stone Vaquero 32`) instead of generic `"Eliminar prenda"`, showing the product's `name`, `barcode`, and `Última transacción: <DD/MM/YYYY>` (or `Sin transacciones registradas` when `lastTransactionAt` is null) — without displaying a notice about preserving historical sales/inventory records (soft-delete still preserves records in DB as an implementation invariant).
  - On confirm: call `softDeleteProduct(form.id)`, reset the form, show a confirmation toast/banner, and refresh active product/search lists. Surface backend error messages (e.g., offline or open layaway block) directly in the modal/banner.

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/catalog.rs`, `lib.rs`, `sales.rs`, `layaways.rs`
- Add `ProductDeleteInfoDto { last_transaction_at: Option<String>, open_layaway_count: i64 }` (`#[serde(rename_all = "camelCase")]`), `get_product_delete_info_headless`, and `#[tauri::command] pub async fn get_product_delete_info(state, product_id, cashier_nonce)` in `catalog.rs` and register in `lib.rs`:
  - Authorize via `cashier::authorize(..., "catalog")`.
  - Compute `last_transaction_at` via a single `MAX(ts)` query across every verified transaction table referencing `product_id`:
    ```sql
    SELECT MAX(ts) FROM (
      SELECT st.sold_at AS ts
        FROM sales_ticket_items sti
        JOIN sales_tickets st ON st.id = sti.ticket_id
        WHERE sti.product_id = ?1
      UNION ALL
      SELECT COALESCE(l.closed_at, l.paid_at, l.opened_at) AS ts
        FROM layaway_items li
        JOIN layaways l ON l.id = li.layaway_id
        WHERE li.product_id = ?1
      UNION ALL
      SELECT lp.paid_at AS ts
        FROM layaway_items li
        JOIN layaway_payments lp ON lp.layaway_id = li.layaway_id
        WHERE li.product_id = ?1
      UNION ALL
      SELECT e.created_at AS ts
        FROM exchange_returned_items eri
        JOIN exchanges e ON e.id = eri.exchange_id
        WHERE eri.product_id = ?1
      UNION ALL
      SELECT im.created_at AS ts
        FROM inventory_movements im
        WHERE im.product_id = ?1
    )
    ```
  - Compute `open_layaway_count` via:
    ```sql
    SELECT COUNT(*)
    FROM layaway_items li
    JOIN layaways l ON l.id = li.layaway_id
    WHERE li.product_id = ?1 AND l.status = 'open'
    ```
- Add `soft_delete_product_headless` and `#[tauri::command] pub async fn soft_delete_product(state, product_id, cashier_nonce)` in `catalog.rs` and register in `lib.rs`:
  - Authorize via `cashier::authorize(..., "catalog")`, which triggers `cashier::refresh` and rejects offline sessions with `OFFLINE` (matching `ProductUpserted` rules).
  - Check open layaway references (`open_layaway_count > 0`); if any exist, return a clear error blocking deletion until open layaways are paid or cancelled.
  - Execute `UPDATE products SET is_active = 0, updated_at = ?1 WHERE id = ?2`, enqueue a `ProductUpserted` outbox event with `is_active: false` so the soft-delete replicates across all stores, and invalidate `CatalogSearchCache`.
- Guard checkout (`sales.rs:314,333`) and layaway creation (`layaways.rs:768`) to reject products where `is_active = 0`, while keeping historical sales/layaways/inventory reports unmodified.

---

### Phase 4: Label Reconciliation OCR Isolation, CSV Prices/Conflicts & Adaptive 50×25 mm EPL2/SVG

#### [MODIFY] `tools/fdb-migrator/src/reconcile_labels.rs` & `tools/linux-pos`
- **Description-Only ROI Isolation before OCR:**
  - Detect the barcode vertical start `barcode_y0` using two complementary signals:
    1. `rxing` barcode result points un-transformed back into source image coordinates.
    2. Horizontal black↔white pixel transition density scan (`>= 16` transitions per row across a contiguous band height `>= 12%` of image height).
  - Crop the image to the upper description band `[0 .. barcode_y0 - 2]` before passing it to OCR.
- **Token-Level Filtering & Exact Text Preservation:**
  - Invoke `tesseract <png> stdout --psm 6 -l spa+eng tsv` (gracefully falling back to plain stdout when a custom `--ocr-cmd` is provided).
  - Filter out any residual tokens located below `barcode_y0`, price tokens (`$320`, `$1,250.00`, isolated right-edge numeric price stamps), and decoded barcode HRI digit sequences.
  - Preserve exact remaining description words without 28-char clamping, normalizing whitespace and sanitizing to `MAX_LABEL_TEXT_CHARS = 80`.
- **Live DB Prices & Duplicate-`product_id` Conflict Protection:**
  - Load `products.price_cents` in `ProductIndex` and include `db_price_cents` and formatted `db_price_display` in `ReconcileRow` and reconciliation CSV reports.
  - Group matched rows by `product_id`: identical normalized texts deduplicate with an informational note; conflicting non-empty texts emit `CONFLICT_DUPLICATE_PRODUCT` into `reconcile-review.csv`, increment `duplicate_conflicts` in the summary JSON, and block silent overwrites during `apply_updates`.
- **`tools/linux-pos`:** Add `--overwrite-existing` passthrough flag to the `apply-labels` subcommand.

#### [MODIFY] `crates/pos-core/src/epl/mod.rs`, `apps/pos-desktop/src/lib/barcodeSvg.ts`, `apps/pos-desktop/src/components/BarcodeLabelPreview.tsx`
- Raise `MAX_LABEL_TEXT_CHARS` from `28` to `80` (CP1252-safe sanitization, no silent 28-char truncation).
- Implement an identical 5-tier adaptive 50×25 mm (`400×200` dots, printable width `368` dots, header region `y = 4..37` strictly above divider line `y = 38`) text layout engine in both Rust EPL2 (`epl/mod.rs`) and TypeScript SVG (`barcodeSvg.ts`):

| Preserved `label_text` Length | Lines | EPL Font | Char Width / Height | Vertical Placement (`y`) | Max Chars / Line |
| :--- | :---: | :---: | :---: | :---: | :---: |
| `<= 26` chars | 1 | Font 4 | `14` px / `24` px | `y = 8` | 26 |
| `27..=30` chars | 1 | Font 3 | `12` px / `20` px | `y = 10` | 30 |
| `31..=36` chars | 1 | Font 2 | `10` px / `16` px | `y = 12` | 36 |
| `37..=72` chars | 2 (word-wrap) | Font 2 | `10` px / `16` px | `y = 4` & `y = 21` | 36 |
| `73..=80` chars | 2 (word-wrap) | Font 1 | `8` px / `12` px | `y = 6` & `y = 20` | 46 |

- Always render live `products.price_cents` from the database in both EPL2 output and `BarcodeLabelPreview.tsx`.
- Align SVG UPC-E HRI `charWidth` (`14` px) with EPL2 Font 4 so preview and thermal print output match dot-for-dot.

---

### Phase 5: `F5 Corte` Multi-Store Read-Only Admin View & Post-Close `"Fondo de caja"` + Close Guard

#### Architecture Flow: Multi-Store Corte & `"Fondo de caja"` Carryover

```mermaid
flowchart LR
    subgraph LocalStore["POS Desktop (Local Store)"]
        CloseCorte["Cerrar Corte (local)"] --> RecordFloat["Modal: Fondo de caja"]
        RecordFloat -->|"Cashier: required ($0.00 ok)"| SaveLocal["SQLite app_settings\nnext_shift_opening_cash"]
        RecordFloat -->|"Admin: optional skip"| SkipFloat["Skip allowed (no block)"]
        CloseWindow["Window Close / Logout"] -->|"pendingFondoCorte && !isAdmin"| BlockClose["preventDefault() +\nFocus Fondo Modal"]
        CloseWindow -->|"isAdmin or recorded"| AllowClose["Close / Logout Allowed"]
        SaveLocal --> NextDay["Next Shift Corte:\nopening_cash_cents"]
        NextDay --> ExpectedDrawer["expected_drawer_cents =\nopening_cash + cash_sales + layaway_cash"]
        SaveLocal --> Outbox["Outbox: NextShiftFloatRecorded"]
    end

    subgraph MasterServer["master-server (PostgreSQL)"]
        Outbox -->|"Sync v2 (grant: corte)"| PgSettings["PG app_settings\nnext_shift_opening_cash"]
        PgSettings --> AdminCorteAPI["GET /api/v1/admin/reports/corte\n?store_id&date (is_admin)"]
    end

    subgraph RemoteAdmin["POS Desktop (Admin Remote View)"]
        AdminCorteAPI -->|"Read-only CorteSummaryDto"| CorteUI["CorteView (Sucursal != local)\nActualizar ON | Cerrar/Fondo OFF"]
    end
```

#### [MODIFY] `apps/master-server/src/auth.rs`, `routes/mod.rs`, `routes/reports.rs`
- Register `GET /api/v1/admin/reports/corte?store_id=<uuid>&date=<YYYY-MM-DD>` in `routes/mod.rs`.
- Map grant `"corte"` in `auth.rs` and enforce `principal.account.is_admin()` in the handler (returning `403 Forbidden` for non-admin accounts).
- Implement Postgres corte aggregation in `routes/reports.rs` matching desktop `compute_corte_summary`, including `opening_cash_cents` (from `cortes` row for `(store_id, date)` if closed, else `app_settings["next_shift_opening_cash"]` when `source_corte_date < date`, else `0`), returning `CorteSummaryDto` extended with `store_id`, `store_name`, `opening_cash_cents`, and `latest_corte_closed_at`.

#### [MODIFY] `crates/pos-core/src/sync/protocol.rs`, `apps/pos-desktop/src-tauri/src/sync_worker.rs`, `apps/master-server/src/routes/sync.rs`
- Add `SyncEvent::NextShiftFloatRecorded(NextShiftFloatPayload)` in `protocol.rs`:
  ```rust
  pub struct NextShiftFloatPayload {
      pub store_id: Uuid,
      pub source_corte_id: Uuid,
      pub source_corte_date: String,
      pub opening_cash_cents: Money,
      pub recorded_at: DateTime<Utc>,
      pub recorded_by: Option<Uuid>,
  }
  ```
- In `sync_worker.rs`, map local `"store_float"` outbox rows to `SyncEvent::NextShiftFloatRecorded`.
- In `master-server/src/routes/sync.rs`: authorize via `"corte"` grant + `payload.store_id == event_store_id`, and upsert into Postgres `app_settings (store_id, 'next_shift_opening_cash', value_json, updated_at)` (only advancing if `recorded_at` is newer).

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/corte.rs`, `db.rs`, `lib.rs`
- Extend `CorteSummaryDto` with `opening_cash_cents: i64` and optional `store_id`, `store_name`, `latest_corte_closed_at`.
- Implement deterministic `resolve_opening_cash_cents(conn, store_id, date)`:
  1. If a `cortes` row already exists for `(store_id, date)`, return its persisted `opening_cash_cents`.
  2. Otherwise check `app_settings` for `key = "next_shift_opening_cash"`; if `source_corte_date < date`, return `opening_cash_cents`.
  3. Otherwise return `0`.
- Compute `expected_drawer_cents = opening_cash_cents + total_cash_cents` while leaving `sales_total_cents` and `combined_receipts_cents` strictly unchanged.
- In `close_corte_headless`, persist resolved `opening_cash_cents` into `cortes.opening_cash_cents`.
- Update `get_corte_summary` to accept optional `store_id: Option<String>`: when `store_id` differs from the active local store, enforce `actor.is_admin()` + online session and proxy `GET {server_url}/api/v1/admin/reports/corte?store_id=...&date=...`.
- Add `record_next_shift_float_headless` and `#[tauri::command] pub async fn record_next_shift_float(state, source_corte_id, source_corte_date, opening_cash_cents, cashier_nonce)` (authorized by `"corte"`): upserts SQLite `app_settings["next_shift_opening_cash"]` and enqueues a `"store_float"` outbox event (`NextShiftFloatRecorded`). Register in `lib.rs`.

#### [MODIFY] `apps/pos-desktop/src/components/CorteView.tsx`, `App.tsx`, `lib/ipc.ts`, `types/pos.ts`
- Add `recordNextShiftFloat(...)` and optional `storeId` param on `getCorteSummary(date, storeId?)` in `ipc.ts` + updated DTO types in `types/pos.ts`.
- In `CorteView.tsx`:
  - For online admins, render a `Sucursal` `<select>` defaulting to the local store.
  - When viewing a remote store (`selectedStoreId !== activeStoreId`), do NOT render a remote read-only notice banner (e.g. `"Vista de solo lectura — ... Cambia a [tienda local]"`): simply keep `Sucursal`, date, `"Actualizar"`, and summary metrics visible while hiding/disabling the `"Cerrar Corte del Día"` form/button and `"Fondo de caja"` trigger.
  - Display `Fondo de caja inicial` KPI in the corte summary card alongside expected cash drawer.
- In `App.tsx`:
  - Maintain `pendingFondoCorte: { corteId: string; date: string } | null`.
  - Immediately after a local `closeCorte` succeeds, set `pendingFondoCorte` and open the `"Fondo de caja"` modal:
    - **Non-admin cashier:** required before dismissing/exiting; accepts `$0.00` via explicit confirmation; no skip button.
    - **Admin:** optional; includes an explicit `"Omitir por ahora"` button that clears `pendingFondoCorte`.
  - Wire Tauri `getCurrentWindow().onCloseRequested` (safely feature-detected so unit tests / browser previews never throw): if `pendingFondoCorte && !session.isAdmin`, call `event.preventDefault()`, bring the `"Fondo de caja"` modal to focus, and show a clear alert. Never block admins.
  - Also guard non-admin logout when `pendingFondoCorte` is active.

---

## Verification Plan

### 1. Pre-Implementation Gate
- [ ] User inspects and explicitly approves [docs/mockups/pos-workflow-discounts-labels-corte-preview.html](../mockups/pos-workflow-discounts-labels-corte-preview.html) before any code edits start.

### 2. Frontend Typecheck, Unit/Component Tests & Production Build
Run from repository root:
```bash
pnpm --dir apps/pos-desktop typecheck && pnpm --dir apps/pos-desktop test && pnpm --dir apps/pos-desktop build
```
New/updated test coverage in `apps/pos-desktop/src/__tests__/`:
- Strictly consecutive `F1`–`F7` top-bar F-keys (verifying neither `Cobrar` nor `Pendiente` appears in the top bar), `F8` hotkey + bottom-left `F8 Pendiente` button unlimited pending-ticket parking, bottom-edge cart-attached sheet-tab bar click switching, `"Cambiar"` cycling, `"Eliminar"` confirmation, logout pending-tickets warning, clean bottom-right `TOTAL A PAGAR` block (no `"Descuento aplicado"` or subtotal summary line inside `TOTAL A PAGAR`), and compact post-checkout `Total:` / `Pagó Con:` / `Cambio:` footer updates.
- `F11 Descuento` linked **Descuento ($)** and **Descuento (%)** inputs (bidirectional recalculation, `[0, lineSubtotal]` / `[0, 100]` clamping, half-up centavo rounding, displaying only `"Nuevo importe"` with no `"Descuento aplicado"` box in the modal or `TOTAL A PAGAR` footer), `"Quitar descuento"`, admin direct apply vs. non-admin PIN modal verification.
- `F3 Productos` right-aligned red `"Eliminar"` button visibility (`form.id && canEdit`), `Eliminar <nombre de prenda>` confirmation modal (verifying product name in title/confirm button, `Última transacción: <DD/MM/YYYY>` formatting when `lastTransactionAt` is present, `Sin transacciones registradas` fallback when null, and absence of historical-records notice), open-layaway error surface, and active-list removal.
- `F5 Corte` admin `Sucursal` selector remote-store mode (`Sucursal`, date, `Actualizar`, and summary metrics visible; no remote read-only notice banner; `"Cerrar Corte del Día"` & `"Fondo de caja"` hidden/disabled), `Fondo de caja inicial` KPI, post-close `"Fondo de caja"` modal (cashier required + `$0.00` confirm + close/logout block; admin optional `"Omitir por ahora"` + never blocked).
- `barcodeSvg.ts` adaptive layout parity for 1-line (`<=26`, `27..30`, `31..36`) and 2-line (`37..72`, `73..80`) label strings plus live DB price rendering.
- Verify all new styles in `apps/pos-desktop/src/styles.css` strictly reference existing `:root` color variables with no ad-hoc off-palette colors.

### 3. Full Rust Workspace Tests (Disposable PostgreSQL)
Run from repository root:
```bash
tools/test-workspace.sh
```
(Or targeted crate runs with `RUSTUP_HOME=/data/Apps/rustup cargo test -p <crate>` during iteration.)
New/updated Rust test coverage:
- `crates/pos-core`: per-item discount centavo arithmetic/invariants; `epl/mod.rs` rendering for all 5 adaptive tiers up to 80 chars (verifying zero overlap with `y = 38` divider / barcode) and live DB price formatting.
- `apps/pos-desktop/src-tauri`: `verify_discount_pin`, discounted `create_sale_headless` (admin vs. valid PIN vs. invalid/missing PIN rejection, `subtotal`/`discount`/`total` persistence, ESC/POS receipt `"Subtotal"` + `"Descuento"` lines); `get_product_delete_info_headless` (`MAX(...)` across `sales_ticket_items`/`sales_tickets.sold_at`, `layaway_items`/`layaways`/`layaway_payments`, `exchange_returned_items`/`exchanges.created_at`, and `inventory_movements.created_at`, returning `None` when no transactions exist, plus accurate `open_layaway_count`); `soft_delete_product_headless` (online gate, open-layaway rejection, `is_active = 0` + `ProductUpserted` outbox + billing/layaway rejection for inactive products); `record_next_shift_float_headless` + next-day `opening_cash_cents` carryover into `expected_drawer_cents` without modifying `sales_total_cents` or `combined_receipts_cents`.
- `apps/master-server`: discounted `SaleCompleted` sync acceptance for non-admin cashiers with valid invariants (zero `disputed_events` quarantine) + rejection of tampered discount math; `GET /api/v1/admin/reports/corte` (`403` for non-admin, accurate remote store totals + `opening_cash_cents` for admin); `NextShiftFloatRecorded` sync projection into Postgres `app_settings`.
- `tools/fdb-migrator`: synthetic cropped-region OCR tests verifying clean description extraction with zero price/barcode/HRI bleed, `db_price_cents` / `db_price_display` columns in CSV output, `CONFLICT_DUPLICATE_PRODUCT` reporting + overwrite blocking, and `--overwrite-existing` behavior.

### 4. Read-Only Real Sticker OCR Smoke Run
- Extract a temporary read-only copy of `~/Downloads/etiquetas.zip` / `~/Downloads/codigos.zip` under `/tmp` (never modifying originals under `~/Downloads/`), run `reconcile-labels` against a disposable SQLite copy, and verify clean description text, live DB prices in CSV output, and zero clipping in 50×25 mm SVG/EPL2 rendering.

### 5. Windows 10 LTSC 2021 End-to-End VM Verification (`AGENTS.md` Invariant)
- Because this change alters Windows runtime behavior in `apps/pos-desktop`, build the Windows binary and verify end to end in a thin qcow2 overlay of `/data/VMs/pos-win-test` (`disks/win10-pos.qcow2` `clean-base` snapshot via `scripts/vm.sh`; remove the temporary overlay under `/data/VMs/` afterward):
  - Strictly consecutive `F1`–`F7` top-bar keys (no `Cobrar` or `Pendiente` in top bar) + `F8` hotkey / bottom-left `F8 Pendiente` parking, bottom-edge cart-attached sheet-tab switching, clean `TOTAL A PAGAR` block, & compact previous-ticket footer updates
  - `F11 Descuento` linked **Descuento ($)** / **Descuento (%)** inputs (only `"Nuevo importe"`, no `"Descuento aplicado"` box in modal or `TOTAL A PAGAR` footer) + admin direct vs. non-admin PIN override + ESC/POS receipt output
  - `F3 Productos` soft-delete (`Eliminar <nombre de prenda>` confirmation displaying `Última transacción: <DD/MM/YYYY>` / `Sin transacciones registradas`, without historical-records notice) & open-layaway protection
  - `F5 Corte` admin remote-store view (no read-only banner; `"Cerrar Corte del Día"` / `"Fondo de caja"` hidden) + post-close `"Fondo de caja"` modal & native Windows `onCloseRequested` close guard (blocked for cashier until entered; never blocked for admin)
- Record exact build commit/artifact verification evidence. If any Windows packaging/setup files change, commit and push to `origin/main` so GitHub Actions refreshes `POS-LocalTest` and `POS-Production-Kit`.
