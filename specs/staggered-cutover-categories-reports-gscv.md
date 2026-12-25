# GSCV: Staggered Cutover Reconciliation, Category/Name Normalization & Offline Executive/Production Reports

- **Stage:** `Mid-Project`
- **Task Slug:** `staggered-cutover-categories-reports`
- **Escalation Status:** `Proceed to Plan`

## Goal
Enable safe staggered 3-store cutover catch-up from newer satellite `PDVDATA.FDB` exports into a live Master PostgreSQL + SQLite deployment without overwriting Master or third-store live data; normalize product naming (`Color + Estilo + Talla`, fixing `Bombacho` and category splits) and `Fabricado / Servicios (Bastillas) / Reventa` classification across migration, live databases, and reporting; make `Reportes Consolidados` work offline from local SQLite across all 3 stores; and upgrade existing `Conteo / Resumen` and `Reportes` tabs (with zero new top-level tabs) to automate the owner's weekly/YTD/WhatsApp pacing, workshop `Programación` cross-checks, and 3-branch floor inventory checks.

## Scope
- **Create / Edit:**
  - `tools/fdb-migrator/src/main.rs`, `loader.rs`, `cleanup.rs` (plus new reconciliation module) — add `reconcile-store` subcommand for staggered satellite `PDVDATA.FDB` catch-up; normalize `Color + Estilo + Talla` word order (`cab bomb` -> `Bombacho`), clean category taxonomy, and `origin_type` (`manufactured` / `resale` / `service`); export all 3 stores' historical `sales_tickets`, `sales_ticket_items`, and `store_inventory` snapshots into every store's `pos-<store_code>.db`.
  - `tools/production-setup/` — add standalone optional PowerShell launcher for staggered satellite catch-up without adding steps to the normal installation flow.
  - `crates/pos-core/src/db/` (new SQLite + PostgreSQL migration) — add `origin_type` (with department default + product/department override), `idx_sales_ticket_items_ticket_id`, sargable `sold_at` index support, and idempotent backfill normalizing existing live product names (`Color + Estilo + Talla`), categories, and `origin_type`.
  - `crates/pos-core/src/reports.rs`, `inventory_report.rs`, `fabric_color.rs` — fixed day-of-month weekly buckets (`1–7`, `8–14`, `15–21`, `22–28`, `29–30/31`) with YoY comparisons, Jan-1 YTD cumulative & annual progress % vs prior-year full total per branch + global, branch share %, `Fabricado` vs `Servicios (Bastillas)` vs `Reventa` (both `$` and `piezas`), remaining `$` & daily pace vs explicit prior-year baseline, avg ticket & pieces/ticket, open layaways `$` pipeline, `Programación` line/wash grouping with cross-referenced 3-store stock + weeks of cover + size-curve breakdown, and 3-branch side-by-side / `Con apartados` / `Sin venta 60+ días` inventory summaries.
  - `apps/pos-desktop/src-tauri/src/commands/reports.rs`, `inventory.rs`, `sync_worker.rs` — allow local SQLite multi-store consolidated queries when offline (or for closed historical periods) using sargable `sold_at` range predicates, track per-store sync freshness timestamps, and support refreshing local SQLite with reconciled satellite archive rows.
  - `apps/master-server/src/routes/reports.rs` (and sync/archive catch-up support if needed) — align Master report API payloads and reconciliation archive propagation with the new report metrics and freshness metadata.
  - `apps/pos-desktop/src/components/SalesReportPanel.tsx`, `InventorySummaryPanel.tsx`, `apps/pos-desktop/src/lib/categories.ts` — integrate all new views/filters inside existing `Conteo / Resumen` and `Reportes` tabs (zero new top-level tabs), replacing redundant controls cleanly; add 1-click **"Copiar resumen para WhatsApp"**, per-store freshness header, inline expandable size-curve row in `Programación`, and side-by-side 3-store CSV/print export.
- **Read-Only (inspect only):**
  - `tools/fdb-migrator/src/firebird.rs` (`ticket_line_prices`, `extract_firebird_fdb` from commit `87f697f`) — preserve legacy v2 `PRECIO_USADO` ticket-line price resolution untouched.
  - `tools/fdb-migrator/src/reconcile_labels.rs` (`cbfd005`, `e7572f3`) — preserve validated UPC-E restoration and label reconciliation.
  - `apps/pos-desktop/src/components/InventoryView.tsx` — verify tab structure stays strictly unchanged (no new top-level tabs).
- **Out of Scope / Non-Goals:**
  - Adding new top-level tabs, BI chart dashboards, AI/statistical forecasting models, workshop BOM/payroll/machine tracking, or multi-step transfer approval workflows.
  - Adding extra steps to the standard first-time store installation workflow.
  - In-app POS UI file-picker for importing `.FDB` catch-up files (operator uses CLI + optional `.ps1` launcher).
  - Overwriting Master's live product names/prices during satellite catch-up.

## Constraints
1. **Preserve Protected Migration Logic:** Do not modify or regress `ticket_line_prices` / `extract_firebird_fdb` (`87f697f`) price resolution; historical ticket revenue totals per category must remain accurate after both initial migration and staggered catch-up.
2. **Staggered Catch-Up Isolation & Idempotency (`reconcile-store`):**
   - Scoped strictly to the specified satellite `store_id`; never mutate Master's or the third store's `store_inventory`, `layaways`, `sales_tickets`, or `cortes`.
   - Append only missing/gap `sales_tickets`, `sales_ticket_items`, `sales_mixed_payments`, `cortes`, and `cash_movements` (idempotent on re-run via deterministic IDs / legacy ticket numbers).
   - Replace **only** that satellite store's `store_inventory` (recording audit `inventory_movements`) and `layaways`/`layaway_items`/`layaway_payments`/`clients` from its newer FDB snapshot.
   - Insert brand-new satellite barcodes into Master's catalog (normalized), but **never overwrite** existing Master product names or prices.
   - Re-export that satellite's `pos-<store_code>.db` (with all 3 stores' archive) and propagate the reconciled gap sales & satellite stock snapshot so Master's and other live stores' local SQLite DBs reflect the catch-up without reinstalling.
3. **Canonical Naming, Taxonomy & Origin Classification:**
   - Normalize product naming/display to **`Color + Estilo + Talla`** (e.g., `Bleach Vaquero 32`, `Stone Vaquero Stretch 32`, `Suavizado Vaquero Stretch 32`). Map `cab bomb` / `bomb` strictly to **`Bombacho`**.
   - Fix category misclassifications so lines align with real shop/workshop taxonomy (`Caballero > Vaquero`, `Caballero > Bombacho`, `Caballero > Stretch`, `Caballero > L36"`, `Caballero > Gabardina / Bermuda / Bordado`, `Dama > Stretch / Campana / Pata de Elefante / Cargo / Gabardina / Bordado`, `Reventa` lines like Camisas/Playeras/Polos/Chamarras/Cintos/Botas, and `Servicios > Bastillas`).
   - Store 3-value `origin_type`: `manufactured` (jeans/pantalones), `service` (bastillas/hemming), and `resale` (bought merchandise), derived automatically from department/category with a DB override column on departments/products.
   - In owner revenue (`$`) reports, group `Fabricado + Bastillas` (`Propio / Taller`) vs `Reventa` while displaying `Bastillas` separately enough that `Programación` garment unit counts (`piezas`) only count manufactured jeans (never inflated by hemming services).
4. **Offline All-Store SQLite Consolidation & Performance:**
   - Every store's SQLite (`pos-<store_code>.db`) holds all 3 stores' historical `sales_tickets`, `sales_ticket_items`, and `store_inventory` (~53 MiB total per PC).
   - Add `idx_sales_ticket_items_ticket_id` and replace `julianday(st.sold_at)` filtering with indexable ISO-8601 `sold_at` bounds so consolidated local queries stay fast (~15–30 ms).
   - `get_sales_report_with_timezone` must query all stores locally from SQLite when offline (or for closed historical periods) instead of hardcoding `local_store`, and display a compact per-store sync freshness header (`Actualizado: Carranza (…) · Blanco (…) · Gómez (… ⚠️)`).
5. **Zero New Top-Level Tabs & Manager-Validated UX:**
   - Keep the existing `InventoryView` tabs unchanged; upgrade/replace existing controls inside `Reportes` and `Conteo / Resumen` only:
     - **In `Reportes`:** Fixed day-of-month weekly buckets (`1–7`, `8–14`, `15–21`, `22–28`, `29–30/31`) vs prior year (week-vs-week & month-vs-month), Jan-1 YTD cumulative & annual % vs prior-year full total per branch + global, branch share %, both `$` and `piezas`, explicit baseline label on remaining `$` & daily pace needed (e.g., *"Faltan $X para igualar Dic YYYY · $Y/día en N días restantes"*), green/red YoY variance, avg ticket & pieces/ticket, open layaways `$` pipeline, 1-click **"Copiar resumen para WhatsApp"** generating the owner's Spanish summary paragraph, side-by-side 3-store CSV/print export, and a `Programación` grouping preset with line/wash subtotals, branch % share, cross-referenced `Disponible (3 tiendas)` + `Semanas de cobertura`, and inline click-to-expand size-curve row (`28..42` `Vendido / Disponible`).
     - **In `Conteo / Resumen`:** Add `Todas (C / B / G)` in the `Sucursal` dropdown (side-by-side `Carranza | Blanco | Gómez | Total` columns highlighting 0-vs-4+ transfer gaps), add `Con apartados` and `Sin venta 60+ días` in the `Existencias` dropdown, and add an `Origen` (`Todos / Fabricado / Reventa / Servicios`) filter for clean workshop CSV exports.

## Verification
- [ ] **Staggered Catch-Up Replay Test:** Seed Master PG + SQLite from an initial 3-store snapshot, record live Master sales/price edits + third-store sales, run `fdb-migrator reconcile-store` with a newer satellite FDB containing gap sales, layaway changes, stock changes, and a new barcode (plus conflicting name/price on an existing barcode), and re-run it a second time to assert: (a) idempotency (zero duplicate tickets/items), (b) Master/third-store data and existing Master names/prices untouched, (c) satellite gap sales (`87f697f` prices intact), stock, layaways, and new barcode present in Master PG and refreshed SQLite.
- [ ] **Naming, Category & Origin Tests:** Unit + backfill migration tests verifying `Bleach Vaquero`, `vaquero stretch stone`, `vaquero suavizado stretch`, and `cab bomb` normalize deterministically to `Color + Estilo + Talla` with `Bombacho`, accurate `origin_type` defaults + DB overrides, and `Bastillas` excluded from manufactured garment `piezas` while included in workshop revenue summary.
- [ ] **Fixed Weekly Buckets, YTD, WhatsApp & Programación Tests:** Unit/component tests covering 28/29/30/31-day months (`1–7`, `8–14`, `15–21`, `22–28`, `29–end`), YoY %/delta, Jan-1 YTD vs prior-year full total, explicit remaining `$`/daily pace string, WhatsApp summary formatter, `Programación` subtotals + stock cover + inline size-curve expansion, and `Conteo / Resumen` `Todas (C / B / G)` / `Con apartados` / `Sin venta 60+ días` / `Origen` filters (with zero added top-level tabs).
- [ ] **Offline Consolidated Report & Query Plan Check:** With `master-server` stopped, run consolidated 3-store sales reports (current + prior year) against a 3-store SQLite DB; assert all 3 branches return accurate totals, per-store freshness timestamps render accurately, and `EXPLAIN QUERY PLAN` uses `idx_sales_ticket_items_ticket_id` and `sold_at` index (no full scan of `sales_ticket_items`).
- [ ] **Normal Install Regression Check:** Verify existing `tools/production-setup/` standard installation workflow requires zero additional steps.

## Open Assumptions / Risks
- Existing live deployments created before this change will need a one-time sync/backfill pass (either via `reconcile-store` refresh or a sync archive backfill endpoint/flag) to populate the other 2 stores' historical tickets into their already-deployed SQLite files; planning should design that upgrade path cleanly alongside fresh `export_store_sqlite` runs.
- Legacy FDB descriptions have edge-case abbreviations beyond the examples seen so far; backfill rules should be verified against the full real 3-store catalog in `.linux-pos-test/` (read-only copy) before locking patterns.

---
**AGENTS.md Promotion Check:** Candidate to promote after completion: every store's SQLite carries all 3 stores' historical `sales_tickets`/`store_inventory` (~53 MiB) for offline consolidated reporting (requiring `idx_sales_ticket_items_ticket_id` and sargable `sold_at` queries), and canonical catalog naming is `Color + Estilo + Talla` (`cab bomb` = `Bombacho`, 3-way `origin_type`: `manufactured`/`resale`/`service`).
