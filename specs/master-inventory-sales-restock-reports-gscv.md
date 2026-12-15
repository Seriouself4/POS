# GSCV: Master Inventory Sales Reports & Live Restock Queue

- **Stage:** `Mid-Project`
- **Task Slug:** `master-inventory-sales-restock-reports`
- **Escalation Status:** `Proceed to Plan`

## Goal
Add two Master-only subsections inside `InventoryView` (`F4 Inventario`): (1) a live **Restock Queue ("Por surtir")** for daily-restocked satellite stores that auto-refreshes with sold units and automatically deducts/clears items as Master adds stock to that store, and (2) a **Sales Report & CSV Export ("Ventas / Reportes")** supporting day/week/month/year periods (including historical month/year lookups such as prior-year April denim planning) with flexible product grouping (`Categoría`, `Producto + Color`, `Producto + Color + Talla`, and `Detalle por prenda/SKU`). Additionally, streamline `SalesView` checkout keyboard speed (ArrowLeft/ArrowRight payment-method cycling, numeric key auto-routing to amount vs. reference) and prominently display total item quantity in Ventas. Finally, revise `.github/workflows/build-windows.yml` (once the user confirms the in-flight CI fix has landed), add a plain-language bilingual (ES/EN) component & architecture explainer in `docs/architecture-and-components.md`, and add prominent per-PC prerequisite checklists (including exact Firebird Win32 DLLs) to `docs/cutover-runbook.md` and `docs/local-test-handbook.md`.

## Scope
- **Create / Edit:**
  - `apps/master-server/src/routes/admin.rs` (or new `apps/master-server/src/routes/reports.rs` wired in `apps/master-server/src/routes/mod.rs`) — Master-only `/api/v1/admin/reports/sales` and `/api/v1/admin/reports/restock-queue` (plus cutoff/reset endpoint or `app_settings` persistence) querying PostgreSQL across stores.
  - `apps/master-server/tests/integration_tests.rs` — Integration tests for sales grouping/period aggregation, net-sales semantics, and restock-queue deduction + cutoff reset.
  - `apps/pos-desktop/src-tauri/src/commands/inventory.rs` (or new `commands/reports.rs` registered in `src-tauri/src/lib.rs`) — Tauri commands to fetch sales reports, fetch/reset live restock queue (proxying `master-server` with Master-only local SQLite fallback when offline), persist pinned restock store & cutoff in `app_settings`, and export CSV.
  - `apps/pos-desktop/src/types/pos.ts` & `apps/pos-desktop/src/lib/ipc.ts` — TypeScript DTOs and IPC wrappers for sales reports, restock queue, cutoff reset, and CSV export.
  - `apps/pos-desktop/src/components/InventoryView.tsx` (and extracted subcomponents if kept clean, e.g. `RestockQueuePanel.tsx`, `SalesReportPanel.tsx`) — Master-only sub-tabs (`Existencias`, `Por surtir`, `Ventas / Reportes`), 10s live polling for `Por surtir`, store/period/grouping filters, and CSV download/save.
  - `apps/pos-desktop/src/components/SalesView.tsx` — Checkout (`Cobrar Venta`) keyboard shortcuts (`ArrowLeft`/`ArrowRight` payment-method cycling, digit auto-routing to amount for `cash`/`transfer` and to reference for `card`/`voucher`) plus prominent total item quantity display in the Venta summary and Cobrar modal.
  - `apps/pos-desktop/src/__tests__/` — Frontend unit tests covering Master-only visibility, grouping switches, restock queue updates, CSV export trigger, and `SalesView` checkout keyboard navigation & item count display.
  - `.github/workflows/build-windows.yml` — *(Gated on user confirmation that the in-flight CI fix has landed)* Revise and harden CI: verify `test-linux` `DATABASE_URL`/Postgres integration tests, replace silent `continue-on-error: true` on Firebird Win32 DLL bundling with explicit failure or clear missing-DLL manifest, and verify workflow permissions/hardening.
  - `docs/architecture-and-components.md` — New plain-language bilingual (ES/EN) guide explaining every project component's function and why it is used (Tauri v2, React/TS, Rust/Axum `master-server`, SQLite, PostgreSQL 16, Tailscale VPN, Firebird 1.5 legacy DB & Win32 `fbembed.dll`/`gbak.exe`, `zstd`/`age` backups, and GitHub Actions `build-windows.yml`).
  - `docs/cutover-runbook.md` & `docs/local-test-handbook.md` — Add a prominent top-of-document **"Requisitos por PC / Per-PC Requirements"** checklist explicitly listing required files/tools per machine (Master PC, Satellite PCs, Test PC), including exact Firebird Win32 Embedded DLLs (`fbembed.dll`, `gbak.exe`, ICU/intl) and how to obtain/place them.
- **Read-Only (inspect only):**
  - `crates/pos-core/migrations/postgres/0001_initial.sql` & `crates/pos-core/migrations/sqlite/0001_initial.sql` — Verify columns/indexes on `sales_tickets`, `sales_ticket_items`, `layaways`, `layaway_items`, `exchanges`, `exchange_returned_items`, `inventory_movements`, `products`, `departments`, and `app_settings`.
  - `apps/master-server/src/routes/sync.rs` — Verify how satellite `sale`, `layaway`, `exchange`, and `inventory_adjusted` events project into PostgreSQL tables (including `is_readonly_archive` migrated records).
  - `apps/pos-desktop/src-tauri/src/commands/catalog.rs` & `apps/pos-desktop/src-tauri/src/db.rs` — Reuse existing `ensure_master`, `get_setting`/`set_setting`, and HTTP client config (`serverUrl`, `syncToken`).
- **Out of Scope / Non-Goals:**
  - Exposing multi-store sales reports or the restock queue to Satellite stores (remain strictly Master-only).
  - Replicating all satellite `sales_ticket_items` / `inventory_movements` into Master's local SQLite via `sync_worker.rs`.
  - Adding new inventory transfer workflow states or changing existing stock-deduction rules for sales, exchanges, or layaways.
  - PDF/XLSX export formats (CSV only, UTF-8 with BOM for Windows Excel compatibility).

## Constraints
1. **Master-Only Access:** Both `master-server` endpoints (enforced via `AdminPrincipal`) and `pos-desktop` Tauri commands (`ensure_master`) + UI sub-tabs (`storeStatus.role === 'master'`) must reject or hide these features on Satellite nodes.
2. **Net Sold Units Definition:** Sales reports and restock demand count completed sales (`sales_tickets.status = 'completed'`, including migrated read-only archive tickets for historical month/year lookups) plus paid layaways (`layaway_complete`) plus net exchanges (`exchange_out` minus `exchange_in`), excluding `voided` tickets.
3. **Live Restock Queue Math & Auto-Deduction:** For the selected/pinned satellite store since the persisted cutoff timestamp (defaulting to start of current local day, with a manual `"Marcar todo surtido / Reiniciar corte"` action): `pending_qty = max(0, net_sold_qty_since_cutoff - master_restocked_qty_since_cutoff)`, where `master_restocked_qty` sums positive `master_adjustment` movements for that store. Applying a restock via Master's scanner or manual adjustment immediately reflects in the queue (and the view polls `master-server` every 10 seconds while active without resetting user filters).
4. **Pinned Store UX:** Persist the user's selected default store for `"Por surtir"` in `app_settings` so the daily-restocked store loads automatically on open without re-selecting every time.
5. **Four Grouping Modes & Legacy Size-Stripping Fallback:** Sales reports and CSV exports support:
   - `category` (`Categoría` / `departments.name`)
   - `product_color` (`Producto + Color` — strips size for fabric/denim purchasing totals)
   - `product_color_size` (`Producto + Color + Talla` — for per-size cutting plans)
   - `sku_detail` (`Detalle por prenda/SKU`)
   Grouping uses structured `products.department_id`, `products.name`, `products.color`, `products.size`; when `size` is empty on legacy migrated products, `product_color` applies a deterministic trailing-size-token strip on `name` (e.g., numeric jean sizes or `XS/S/M/L/XL/XXL/CH/MD/GD`) without mutating DB rows.
6. **Period Selection:** Support Day (specific date), Week (ISO/calendar week), Month (any month + year, e.g. April of last year), and Year (any year), filterable by All Stores or a single Store, with timezone-consistent local-day boundaries.
7. **Offline Fallback:** When `master-server` is unreachable, Master falls back to querying its own local SQLite for Master-store data and displays an explicit offline notice instead of failing silently.
8. **CSV Export:** Export the currently selected period, store filter, and grouping mode as a properly escaped UTF-8 (with BOM) CSV file so Spanish accents open cleanly in Windows Excel.
9. **Cobrar Modal Keyboard Flow & Venta Item Count (`SalesView`):**
   - While the `Cobrar Venta` modal is open, pressing `ArrowRight` or `ArrowLeft` once cycles `payMethod` through `['cash', 'card', 'transfer', 'voucher']` (wrapping around) without needing to focus the `<select>` first; if an input is already focused, avoid breaking caret movement only when editing text mid-string, or handle arrow cycling cleanly at modal level when not actively moving a text cursor (and always allow direct cycling from non-text controls or empty/selected inputs).
   - Pressing any numeric key (`0`–`9`, or `.` for amount) while the `Cobrar Venta` modal is open (when the target input is not already focused) focuses and updates:
     - `checkout-amount` (`Monto recibido`) when `payMethod` is `cash` or `transfer`.
     - `checkout-reference` (`Referencia / Confirmación`) when `payMethod` is `card` or `voucher` (Valetodo).
     Switching payment method via arrows also auto-focuses/selects the corresponding default input (`checkout-amount` for `cash`/`transfer`, `checkout-reference` for `card`/`voucher`) so immediate numeric typing works seamlessly.
   - Display the total quantity of items (`sum(line.qty)`) prominently in the Ventas checkout/total summary panel and inside the `Cobrar Venta` modal (in addition to the ticket header).
10. **CI Revision Gate:** Do not edit `.github/workflows/build-windows.yml` until the user confirms the currently in-flight CI fix has landed; once confirmed, audit `test-linux` (`DATABASE_URL` + Postgres tests), eliminate silent omission of Firebird Win32 DLLs in packaged kits, and check workflow permissions/secrets documentation.
11. **Plain-Language Bilingual Docs:** `docs/architecture-and-components.md` and the new `"Requisitos por PC / Per-PC Requirements"` checklists in `cutover-runbook.md` and `local-test-handbook.md` must be written in clear, non-jargon ES/EN so a non-CI-familiar operator understands what each tool/workflow does, why it exists, and exactly what each PC needs before running.

## Verification
- [ ] `RUSTUP_HOME=/data/Apps/rustup cargo test -p master-server` passes, including new tests for:
  - Day/week/month/year filtering (including historical year-ago month) across multiple stores and single-store filter.
  - Net sold quantity math (completed sales + paid layaways + exchange out - exchange in; voided excluded).
  - All 4 grouping modes including legacy blank-`size` trailing-token stripping for `product_color`.
  - Restock queue `pending = max(0, sold - master_restocked)` deduction on `master_adjustment` and cutoff reset.
  - Satellite token rejection (`403`) on new `/api/v1/admin/reports/*` endpoints.
- [ ] `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-desktop` passes, including tests for Master-only guard, offline local-SQLite fallback, and CSV serialization/escaping.
- [ ] `pnpm --dir apps/pos-desktop test` and `pnpm --dir apps/pos-desktop build` pass with tests verifying Master-only sub-tabs (`Existencias`, `Por surtir`, `Ventas / Reportes`), grouping toggle, auto-refresh, CSV export action, `SalesView` `ArrowLeft`/`ArrowRight` payment cycling, numeric input routing (`cash`/`transfer` -> amount, `card`/`voucher` -> reference), and prominent total item quantity display in Ventas/Cobrar.
- [ ] Manual/local smoke check: record a sale on a satellite store, confirm it appears within ~10s in Master's `Por surtir`, scan/adjust that item into the satellite store from Master, and confirm the pending quantity drops/clears; export CSV in `Producto + Color` and `Producto + Color + Talla` modes and verify totals match.
- [ ] After user confirms in-flight CI fix has landed, `.github/workflows/build-windows.yml` revision passes `test-linux` (including Postgres tests) and `build-windows`, and explicitly verifies or reports Firebird Win32 DLL presence in generated kits.
- [ ] Review `docs/architecture-and-components.md`, `docs/cutover-runbook.md`, and `docs/local-test-handbook.md` to confirm every core stack component (including GitHub Actions) has a clear ES/EN function + reason, and every PC role has an explicit top-level prerequisites checklist covering Firebird Win32 DLLs.

## Open Assumptions / Risks
- During `/plan`, verify in `apps/master-server/src/routes/sync.rs` that all synced satellite sales, layaway payoffs, and exchanges populate line-item tables (`sales_ticket_items`, `layaway_items`, `exchange_returned_items`) or `inventory_movements` in PostgreSQL consistently (including migrated Firebird archive data), so `master-server` report queries never double-count or miss line items.
- Confirm local store timezone handling (e.g., `America/Mexico_City` / client local offset passed as UTC start/end timestamps from desktop to `master-server`) so "today" and month boundaries align with store business hours.
- `.github/workflows/build-windows.yml` revision is explicitly gated on user confirmation that the parallel CI fix has completed so edits do not collide.

---
**AGENTS.md Promotion Check:** None — all constraints are task-local.
