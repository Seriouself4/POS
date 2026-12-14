# GSCV: POS Desktop UI, Inventory & Payment Workflow Refinements

- **Stage:** `Mid-Project`
- **Task Slug:** `pos-ui-workflow-refinements`
- **Escalation Status:** `Proceed to Plan`

## Goal
Streamline cashier and Master operator workflows in `apps/pos-desktop` across 10 targeted UX, inventory, and payment refinements: merging Clients and Layaways into a single flow, softening the UI color palette, consolidating Reprint and daily History into `Ventas`, simplifying `Productos` into a lookup-first form with cross-store stock visibility, adding Master store-targeted scan-to-add inventory, supporting `Tarjeta` exact-total + reference and `VALETODO` payments, and adding a temporary zero-stock quick-add popup during sales.

## Scope
- **Create / Edit:**
  - `apps/pos-desktop/src/styles.css` — Replace ad-hoc harsh-white colors (`#ffffff`) with a proven, tried-and-tested eye-saving light color scheme (e.g., Catppuccin Latte, Rosé Pine Dawn, or Tailwind/Radix Warm Neutral/Stone) using cohesive semantic CSS tokens; fix Ventas top action bar visual alignment with the left-side panels.
  - `apps/pos-desktop/src/App.tsx` & `apps/pos-desktop/src/types/pos.ts` — Remove top-nav `Apartados`, `Historial`, and `F10 Imprimir` tabs/buttons; add 5-second auto-dismiss timer to status/error notices (including `"No hay ticket reciente para reimprimir."`); update `PaymentMethod` / `PaymentInput` types to include `voucher` (`VALETODO`) and optional `reference`.
  - `apps/pos-desktop/src/components/ClientsView.tsx` (and remove/retire `LayawaysView.tsx` or fold it into `ClientsView.tsx`) — Single unified `Clientes` view allowing inline client creation/selection, immediate layaway creation, and viewing/paying/cancelling active layaways.
  - `apps/pos-desktop/src/components/SalesView.tsx` — Align top toolbar buttons (`Buscar / Agregar`, `INS Agregar`, `DEL Quitar`, etc.) with left-side elements; keep `F10 Reimprimir` here; add daily `Historial` button spawning an in-app modal (`HistoryView.tsx`); update Cobro modal for `Tarjeta` and `VALETODO` (defaulting to exact remaining total + reference/confirmation input, still allowing mixed payments); add temporary zero-stock popup on scanning/adding a 0-stock product to input quantity `N` and add it to inventory + 1 unit to cart.
  - `apps/pos-desktop/src/components/HistoryView.tsx` — Refactor into a daily sales modal opened from `Ventas`, with a date picker (defaulting to today) showing that day's sales in chronological order with sale detail inspection.
  - `apps/pos-desktop/src/components/CatalogView.tsx` — Replace 2-column table+form with a single `Nueva Prenda` form: barcode/name search triggers existence lookup on blur/selection, notifies the user, pre-fills fields, and switches submit from `Guardar Prenda` to `Actualizar Prenda`; remove manual SKU input from UI; display stock across all stores (read-only on satellites, editable on Master).
  - `apps/pos-desktop/src/components/InventoryView.tsx` — On Master, add a store dropdown (`stores` list) and a barcode scan input that identifies the product, focuses a quantity-to-add input, and confirms with `Enter` to add stock to the selected store.
  - `apps/pos-desktop/src/components/CorteView.tsx` & `apps/pos-desktop/src/lib/format.ts` & `apps/pos-desktop/src/lib/ipc.ts` — Label `voucher` as `VALETODO`, include `VALETODO` in Corte de Caja totals, and wire new/updated IPC calls (`list_stores`, `list_product_store_inventories`, date-filtered `list_sales_history`, `reference` in payments, `store_id` in inventory adjustments, temporary zero-stock quick-add).
  - `apps/pos-desktop/src-tauri/src/commands/` (`catalog.rs`, `inventory.rs`, `sales.rs`, `layaways.rs`, `corte.rs`, `mod.rs`) & `src-tauri/src/db.rs` & `src-tauri/src/lib.rs` — Support barcode-first upsert (internally defaulting `sku` to `barcode` when omitted), cross-store inventory queries/edits on Master, `list_stores`, date-filtered chronological daily sales query, persisting `reference` on `sales_mixed_payments` and `layaway_payments`, aggregating `voucher` (`VALETODO`) in `corte.rs`, and temporary zero-stock quick-add (`temp_zero_stock_pos_add`).
  - `crates/pos-core/src/domain/inventory.rs` — Allow `SyncEvent::InventoryAdjusted` from `StoreRole::Satellite` **only** when tagged with the temporary zero-stock reason (`temp_zero_stock_pos_add`, guarded by a clearly marked constant/flag for easy future removal).
  - `apps/pos-desktop/src/__tests__/pos.test.tsx` & `apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs` — Update/add unit and integration tests for the 10 workflows.
- **Read-Only (inspect only):**
  - `crates/pos-core/migrations/sqlite/0001_initial.sql` & `crates/pos-core/migrations/postgres/0001_initial.sql` — Confirm existing `voucher` enum and `reference TEXT` columns (no DB migration required).
  - `crates/pos-core/src/sync/protocol.rs` & `apps/master-server/src/routes/sync.rs` — Verify `reference` and `InventoryAdjusted` sync projection compatibility.
  - `apps/pos-desktop/src/hooks/usePosHotkeys.ts` — Ensure removed top tabs (`F5`, `F7`, `F10` top button) keep hotkey mappings consistent without dead shortcuts.
- **Out of Scope / Non-Goals:**
  - Database schema migrations (reuse existing `'voucher'` payment method and `reference` columns).
  - Separate native OS/Tauri windows for `Historial` (in-app modal only).
  - Permanent relaxation of Master-only manual inventory adjustments (Item 10 override must be strictly isolated and marked temporary).

## Constraints
1. **No Schema Migration for Payments:** Map `VALETODO` in UI, ESC/POS tickets, and Corte de Caja to the existing `'voucher'` `payment_method` value, and persist confirmation/reference numbers in the existing `reference` column on `sales_mixed_payments` and `layaway_payments`.
2. **Exact-Default Card & VALETODO UX:** When selecting `Tarjeta` or `VALETODO` in Cobro, default the payment amount to the exact remaining balance (no manual monto entry required for full payment) and present a `Referencia / Confirmación` field; still permit mixed payments if a partial payment was already added.
3. **Isolated Temporary Zero-Stock Override:** Item 10's zero-stock popup in `Ventas` must work on all stores (adding `N` units to that store's inventory via a synced `InventoryAdjusted` event with reason `"temp_zero_stock_pos_add"`, then adding 1 unit to the cart). Gate the satellite bypass in `validate_event_authority` and the desktop UI behind a clearly commented `TEMP_ALLOW_ZERO_STOCK_QUICK_ADD` flag so it can be deleted cleanly later without affecting standard Master-only inventory rejection.
4. **SKU Removal Without Breaking Sync:** Remove the manual SKU field from `CatalogView.tsx`. In backend upsert (`catalog.rs`), look up existing products by `barcode` (or `id`) and internally default `sku` to `barcode` when absent so existing DB/sync contracts remain intact.
5. **Master Scan-to-Add Flow:** In `InventoryView.tsx` on Master, scanning a barcode must first identify/display the product, then focus a numeric quantity input where pressing `Enter` commits the `+N` adjustment to the dropdown-selected store (not blind auto-increment on scan).
6. **Notice Auto-Dismissal:** Status/error banners in `App.tsx` (including `"No hay ticket reciente para reimprimir."`) must automatically clear after 5 seconds, resetting the timer whenever a new notice is triggered.
7. **Daily History Ordering:** The `Historial` modal inside `Ventas` must filter sales by the selected calendar date (local store date, defaulting to today) and display them in chronological order.
8. **Proven Eye-Saving Color Scheme:** Do not pick ad-hoc off-white hexes; adopt a proven, tried-and-tested low-glare light theme (such as **Catppuccin Latte**, **Rosé Pine Dawn**, or **Tailwind/Radix Stone + Slate** light tokens) mapped cleanly to CSS custom properties in `styles.css` with WCAG AA text/surface contrast, muted off-white panels/inputs (no pure `#ffffff`), and cohesive semantic accents (primary, success, warning, danger).

## Verification
- [ ] `pnpm --dir apps/pos-desktop typecheck` exits 0 with zero TypeScript errors.
- [ ] `pnpm --dir apps/pos-desktop test` passes, covering: merged Clients+Layaways flow, 5s notice auto-dismiss, daily History modal date filter, Products barcode/name lookup switching Save→Update without SKU field, Ventas button layout, Master store dropdown + scan→qty→Enter flow, Tarjeta/VALETODO reference capture, and temporary zero-stock popup.
- [ ] `pnpm --dir apps/pos-desktop build` succeeds cleanly.
- [ ] `cargo test` (across `pos-core`, `pos-desktop/src-tauri`, and `master-server`) passes, including tests for: `reference` persistence on `card` and `voucher` (`VALETODO`) payments, `Corte` including `VALETODO`, cross-store inventory read/write authority, satellite rejection of normal `InventoryAdjusted` vs. temporary allowance of `temp_zero_stock_pos_add`, and daily date-filtered sales history.
- [ ] Visual/manual smoke check in `apps/pos-desktop`: proven low-glare light color scheme applied consistently via CSS tokens (no harsh `#ffffff` panels, readable WCAG AA contrast), aligned Ventas toolbar, no top-bar `Imprimir`/`Apartados`/`Historial` tabs.

## Open Assumptions / Risks
- **Non-master product editing in `CatalogView`:** Currently `upsert_product_headless` calls `ensure_master`, while the user noted all stores see all inventories and Master can change inventories. During planning, verify whether satellite stores should remain read-only for product metadata (only editing price per `AGENTS.md`) or only be restricted on the inventory inputs.
- **Hotkey renumbering:** Removing `Apartados` (`F5`) and `Historial` (`F7`) from the top nav may leave gaps in F-key labels; keep existing F-key bindings stable or remap cleanly during planning and update `usePosHotkeys.ts` accordingly.

---
**AGENTS.md Promotion Check:** None — all constraints are task-local (and the zero-stock satellite override is explicitly temporary).
