# Implementation Plan: Master Inventory Sales Reports, Live Restock Queue, Checkout UX & CI/Firebird Fixes

> **Task Anchor:** [specs/master-inventory-sales-restock-reports-gscv.md](file:///home/seriouself4/Data/Projects/POS/specs/master-inventory-sales-restock-reports-gscv.md)

## Goal Description

Add two Master-only operational tools inside `InventoryView` (`F4 Inventario`):
1. **Live Restock Queue (`Por surtir`)**: Tracks net units sold at a selected/pinned satellite store since a persisted cutoff timestamp (defaulting to the start of the current local day, with a manual *"Marcar todo surtido / Reiniciar corte"* reset), polls `master-server` every 10 seconds while active, and automatically deducts/clears items as Master scans or manually adjusts positive stock (`master_adjustment`) into that store. All queue math starts cleanly from 0 at the active cutoff with no pre-migration special cases.
2. **Sales Reports & CSV Export (`Ventas / Reportes`)**: Aggregates net sales across All Stores or a single Store for Day, Week, Month (including historical prior-year months like last year's April denim season), or Year periods, with four grouping modes (`Categoría`, `Producto + Color`, `Producto + Color + Talla`, `Detalle por prenda/SKU`), offline local-SQLite fallback for Master, and Excel-ready UTF-8 with BOM CSV export.

In parallel:
3. **Streamline `SalesView` Checkout UX**: Add `ArrowLeft`/`ArrowRight` payment-method cycling and digit auto-routing (`cash`/`transfer` → `checkout-amount`, `card`/`voucher` → `checkout-reference`) inside `Cobrar Venta`, and prominently display total item quantity (`sum(line.qty)`) in both the Ventas total box and the Cobrar modal.
4. **Bilingual Plain-Language Docs & Per-PC Checklists**: Create `docs/architecture-and-components.md` (ES/EN) and add prominent top-of-document *"Requisitos por PC / Per-PC Requirements"* checklists (including exact Firebird Win32 Embedded DLLs and tools) to `docs/cutover-runbook.md` and `docs/local-test-handbook.md`.
5. **CI & Firebird Win32 Bundling Fixes (`.github/workflows/build-windows.yml`, `tools/fdb-migrator`, `.ps1` scripts)**: Resolve every verified CI and Windows Firebird migration gap — push/validate the local `e7853b8` `postgres:18` alignment, add explicit `DATABASE_URL`/`TEST_DATABASE_URL`, make Firebird Win32 bundling fail-fast with SHA-256 verification and `MANIFEST.txt`, fix missing `isql.exe` + Windows `POS_FB_WIN32_DIR` default path fallback, upgrade the 4 Node 20-deprecated GitHub Actions to Node 24 SHA-pinned versions, and ensure efficient cached/targeted test execution.

---

## User Review Required

> [!IMPORTANT]
> **Verified CI Diagnosis (GitHub Actions Runs `49429396222` & `49431563196`):**
> - **Why `test-linux` failed on `origin/main`:** Run `49429396222` (`d89c778`) failed in `encrypted_backup_verify_rotate_and_restore` (`pg_dump` v17+/18 emitted `SET transaction_timeout = 0;` which `postgres:16` rejected on `pg_restore`). Run `49431563196` (`458957e`) then failed at `apt-get install postgresql-client-16` (`E: Unable to locate package postgresql-client-16` on `ubuntu-latest`). Local `HEAD` (`e7853b8`) switches the service to `postgres:18` + `postgresql-client`, **but is 1 commit ahead of `origin/main` (not yet pushed)**.
> - **Why `build-windows` has hidden runtime bugs despite passing:** In Run `49431563196` (Job `152157747916`, passed in 20m35s), Firebird 2.5.9 Win32 Embedded downloaded cleanly from GitHub (`01:01:25Z`), **but**: (1) `continue-on-error: true` hides future download failures and there is no SHA-256 checksum check; (2) `build-windows.yml` and both `.ps1` scripts omit `isql.exe`, which `tools/fdb-migrator/src/firebird.rs:199` invokes on Windows; (3) `firebird.rs:22-23,132-134` defaults `win32_dir` to a Linux scratch path when `POS_FB_WIN32_DIR` is unset (neither `.ps1` script sets it); and (4) 4 actions emit Node 20 deprecation warnings (forced onto Node 24).

> [!IMPORTANT]
> **Shared Report Logic in `crates/pos-core`:** To guarantee identical DTOs, net-sales grouping, legacy blank-`size` trailing-token stripping, and UTF-8 BOM CSV formatting between online `master-server` (PostgreSQL) and offline `pos-desktop` (SQLite), we will add a small pure-Rust module `crates/pos-core/src/reports.rs` (zero new dependencies). Both crates already depend on `pos-core`.

> [!WARNING]
> **Filename Reconciliation in `docs/local-test-handbook.md`:** `docs/local-test-handbook.md` currently references `3-Aplicar-Datos-Prueba.bat` and `4-Abrir-POS-Prueba.bat`, whereas the actual files in `tools/local-test/` are `3-Iniciar-Prueba-Local.bat` and `4-Probar-Migracion-FDB.bat`. We will reconcile those names when adding the Per-PC Requirements section.

### Confirmed Decisions

- **Component 6 Safety & Efficiency Bundle:** Confirmed in full — fail-fast Firebird Win32 download + SHA-256 checksum verification + `MANIFEST.txt`, `isql.exe` bundling, Windows `POS_FB_WIN32_DIR` exe-dir fallback in `fdb-migrator` and `.ps1` scripts, explicit `DATABASE_URL`/`TEST_DATABASE_URL`, Node 24 SHA-pinned action updates, and efficient test execution (CI/local caching and targeted crate verification).
- **Pre-Migration & Cutoff Behavior:** Confirmed — new restock behaviors start cleanly from `0` at the active cutoff (uniform net-sales math in `Por surtir` with no pre-migration special-casing), while historical `sales_tickets` remain retained and queryable for `Ventas / Reportes` prior-year lookups.
- **Git Push Approved:** Confirmed — push `e7853b8` plus verified implementation and workflow fixes to `origin/main` after local verification passes so GitHub Actions can validate `test-linux` and `build-windows`.

---

## Architecture & Data-Flow Overview

```mermaid
flowchart LR
    UI["InventoryView (Master only)\n- Existencias\n- Por surtir (10s poll)\n- Ventas / Reportes + CSV"]
    IPC["Tauri Commands\n(commands/reports.rs)\nensure_master()"]
    Core["pos-core::reports\nDTOs, Grouping, Legacy Size\nStripper, UTF-8 BOM CSV"]
    PG["master-server\n/api/v1/admin/reports/*\nAdminPrincipal + PostgreSQL"]
    SQLite["Local SQLite Fallback\n(Master-store data + app_settings:\npinned store & cutoffs)"]

    UI --> IPC
    IPC --> Core
    IPC -->|Online HTTP Bearer| PG
    PG --> Core
    IPC -->|Offline Fallback + Notice| SQLite
```

### Exact Net-Sales & Anti-Double-Count Math

Codebase research revealed two critical schema behaviors:
1. **Migrated Archive Data (`is_readonly_archive = true`)**: Historical Firebird `sales_tickets` / `sales_ticket_items` and `layaways` / `layaway_items` do **not** have per-sale rows in `inventory_movements`. Therefore, `Ventas / Reportes` **must** query line-item tables (`sales_ticket_items`, `layaway_items`, `exchange_returned_items`) so prior-year month/year lookups work seamlessly.
2. **Exchanges (`exchange_out` vs `sales_ticket_items`)**: In `pos-desktop` SQLite (`commands/exchanges.rs`), exchange replacements write **both** a `sales_tickets` (`CMB-...`) + `sales_ticket_items` row (`exchanges.new_ticket_id`) **and** `inventory_movements (reason = 'exchange_out')`. In `master-server` (`routes/sync.rs`), `ExchangeCompleted` writes `inventory_movements (reason = 'exchange_out')` and `exchange_returned_items`, without writing `sales_ticket_items`.

To guarantee **zero double-counting** and **zero missing items** in both PostgreSQL and SQLite — with uniform post-cutoff behavior starting cleanly from 0 (no pre-migration special-casing):
- **+ Completed Sales:** `sales_ticket_items` joined to `sales_tickets` where `status = 'completed'` and `sold_at` ∈ `[start_utc, end_utc)`. (Historical `sales_tickets` with `is_readonly_archive = true` remain queryable for `Ventas / Reportes` prior-year lookups; `status = 'voided'` is excluded.)
- **+ Paid Layaways:** `layaway_items` joined to `layaways` where `status = 'paid'` and `COALESCE(paid_at, updated_at, opened_at)` ∈ `[start_utc, end_utc)`. (Applied uniformly in both `Ventas / Reportes` and `Por surtir`, with no `stock_already_deducted` exclusion branch.)
- **+ Exchange Replacements (`exchange_out`) without linked ticket items:** `inventory_movements` (`reason = 'exchange_out'`, `qty = -delta`) joined to `exchanges` (`ex.id = im.reference_id`) where `ex.created_at` ∈ `[start_utc, end_utc)` **AND** `(ex.new_ticket_id IS NULL OR NOT EXISTS (SELECT 1 FROM sales_ticket_items sti WHERE sti.ticket_id = ex.new_ticket_id))`. Revenue uses `products.price_cents * (-im.delta)`.
- **- Exchange Returns (`exchange_in`):** `exchange_returned_items` joined to `exchanges` where `ex.created_at` ∈ `[start_utc, end_utc)` (`-quantity`, `-line_total_cents`).
- **Restock Queue Deduction (`Por surtir` — starts from 0 at cutoff):**
  - `effective_cutoff_utc = max(today_start_utc, persisted_store_cutoff_utc)` (auto-resets daily at local 00:00 while honoring intraday manual resets).
  - `net_sold_qty_since_cutoff` = uniform net sales since `effective_cutoff_utc` (`completed sales + paid layaways + exchange_out without linked ticket items - exchange_in`).
  - `master_restocked_qty = SUM(im.delta)` where `im.store_id = target_store_id AND im.reason = 'master_adjustment' AND im.delta > 0 AND im.created_at >= effective_cutoff_utc`.
  - `pending_qty = max(0, net_sold_qty_since_cutoff - master_restocked_qty_since_cutoff)`.

---

## Proposed Changes

### Component 1: Shared Report Domain, Grouping & CSV Builder (`crates/pos-core`)

#### [NEW] [reports.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/reports.rs)
#### [MODIFY] [lib.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/lib.rs)

- Export `pub mod reports;` in `crates/pos-core/src/lib.rs`.
- Define shared serde (`camelCase`) DTOs:
  - `SalesGroupBy`: `Category`, `ProductColor`, `ProductColorSize`, `SkuDetail` (`#[serde(rename_all = "snake_case")]`).
  - `RawSaleLine`: `{ product_id, barcode, sku, name, department_name, color, size, qty, revenue_cents }`.
  - `SalesReportRowDto`: `{ group_key, label, category, product_name, color, size, barcode, sku, net_qty, net_revenue_cents }`.
  - `SalesReportResponseDto`: `{ start_utc, end_utc, store_id, store_name, group_by, total_net_qty, total_net_revenue_cents, offline_fallback, offline_notice, rows }`.
  - `RestockQueueItemDto`: `{ product_id, barcode, sku, name, category, color, size, net_sold_qty, master_restocked_qty, pending_qty, current_stock_qty }`.
  - `RestockQueueResponseDto`: `{ store_id, store_name, cutoff_utc, refreshed_at_utc, total_pending_qty, offline_fallback, offline_notice, items }`.
- Implement deterministic legacy trailing-size stripper (`split_legacy_name_and_size(name: &str, explicit_size: Option<&str>) -> (String, Option<String>)`):
  - If `explicit_size` is present and non-empty: keep it as `resolved_size`, and strip a matching trailing size token (e.g., ` - 32`, ` T32`, ` XL`) from `name` for clean `product_color` grouping without mutating DB rows.
  - If `explicit_size` is blank (legacy Firebird item): match deterministic trailing tokens (case-insensitive) separated by whitespace, `-`, `/`, or `T.`/`TALLA `:
    - Letter tokens: `XXS`, `XS`, `S`, `M`, `L`, `XL`, `XXL`, `XXXL`, `2XL`, `3XL`, `CH`, `MD`, `GD`, `EG`, `EEG`, `UNI`, `UNITALLA`.
    - Numeric jean/apparel sizes: integer `0..=60` (e.g. `28`, `30`, `32`, `34`, `36`, `38`, `3`, `5`, `7`, `9`, `11`, `13`, `15`) or waist×length (`28X30`, `32/32`).
    - Return `(cleaned_base_name, extracted_size)`.
- Implement `aggregate_sales_lines(lines: Vec<RawSaleLine>, group_by: SalesGroupBy) -> Vec<SalesReportRowDto>`:
  - Filters out zero-net rows if `net_qty == 0 && net_revenue_cents == 0`, sorts descending by `net_qty` then `label`.
- Implement `sales_report_to_csv(report: &SalesReportResponseDto) -> String`:
  - Prepends UTF-8 BOM (`\u{FEFF}`), writes Spanish Excel-friendly headers adapted to `group_by`, RFC-4180 escapes quotes/commas/newlines, formats `net_revenue_cents` as `0.00` MXN decimals, and appends a summary totals row.
- Add thorough Rust unit tests in `reports.rs` for trailing-size stripping (numeric jeans, Spanish `CH/MD/GD`, `XL`, products without sizes like `"Cinturón Negro"` not over-stripped), all 4 grouping modes, and CSV BOM + Spanish accent + quote/comma escaping.

---

### Component 2: Master Server Admin Report Endpoints (`apps/master-server`)

#### [NEW] [reports.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/src/routes/reports.rs)
#### [MODIFY] [mod.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/src/routes/mod.rs)

- Wire three new Master-only routes in `build_router` (each extracting `_admin: AdminPrincipal`, which automatically returns `403 FORBIDDEN` for satellite tokens and `401 UNAUTHORIZED` for missing/invalid tokens):
  1. `GET /api/v1/admin/reports/sales`
     - Query params: `start_utc: DateTime<Utc>`, `end_utc: DateTime<Utc>`, `store_id: Option<Uuid>`, `group_by: SalesGroupBy`.
     - Validates `end_utc > start_utc`.
     - Executes the unified net-sales query across `sales_ticket_items` (`status = 'completed'`), `layaway_items` (`status = 'paid'`), `inventory_movements` (`reason = 'exchange_out'` guarded by `NOT EXISTS` in `sales_ticket_items`), and `exchange_returned_items` (negated), joining `products` and `LEFT JOIN departments`.
     - Feeds raw lines into `pos_core::reports::aggregate_sales_lines(...)` and returns `Json<SalesReportResponseDto>`.
  2. `GET /api/v1/admin/reports/restock-queue`
     - Query params: `store_id: Uuid`, `today_start_utc: DateTime<Utc>` (client's local start-of-day UTC timestamp).
     - Reads persisted cutoff from PostgreSQL `app_settings` (`store_id = target_store_id`, `key = 'restock_cutoff_utc'`). Computes `effective_cutoff = max(today_start_utc, persisted_cutoff)`.
     - Computes per-product `net_sold_qty` since `effective_cutoff` using clean, uniform math starting from 0 (completed sales + paid layaways + `exchange_out` without linked ticket items − `exchange_in`) and `master_restocked_qty` (`SUM(delta)` where `reason = 'master_adjustment' AND delta > 0 AND created_at >= effective_cutoff`), joins `products`, `departments`, and `store_inventory` (for `current_stock_qty`), computes `pending_qty = max(0, net_sold_qty - master_restocked_qty)`, and returns rows with `pending_qty > 0` sorted by `pending_qty DESC, name ASC`.
  3. `POST /api/v1/admin/reports/restock-queue/reset`
     - JSON body: `{ storeId: Uuid, cutoffUtc?: DateTime<Utc> }` (defaults to `Utc::now()`).
     - Upserts `app_settings (store_id, key = 'restock_cutoff_utc', value_json, updated_at)` in PostgreSQL and returns `{ storeId, cutoffUtc }`.

#### [MODIFY] [integration_tests.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/tests/integration_tests.rs)

Add comprehensive PostgreSQL integration tests using existing `TestDb::create()` + `spawn_server(...)` + `register_store(...)`:
- `test_admin_reports_rejects_satellite_token`: Verifies `403 FORBIDDEN` on `/sales`, `/restock-queue`, and `/restock-queue/reset` when called with a satellite bearer token.
- `test_admin_sales_report_periods_net_math_and_groupings`:
  - Seeds two stores (Master + Satellite), migrated archive ticket from April of prior year (`is_readonly_archive = true`), voided ticket (excluded), live completed sales, paid layaway, open/cancelled layaways (excluded), and an exchange (returned item subtracted, replacement item added once without double-count).
  - Seeds both structured (`size = "32"`) and legacy blank-`size` (`name = "Pantalón Mezclilla Azul 32"`, `size = NULL`) products.
  - Verifies Day, Week, historical Month (prior-year April), and Year filters; All Stores vs single-store filter; and all 4 grouping modes (`category`, `product_color`, `product_color_size`, `sku_detail`).
- `test_admin_restock_queue_deduction_and_cutoff_reset`:
  - Pushes satellite sales (e.g. 3 units of product A, 2 units of product B) plus a paid layaway and net exchange after cutoff.
  - Queries `restock-queue` -> verifies uniform `pendingQty` counts starting from 0 at cutoff.
  - Applies Master inventory adjustment (`+2` for A, `+2` for B) -> verifies A drops and B disappears (`0`).
  - Calls `POST /restock-queue/reset` -> verifies queue becomes empty (`totalPendingQty = 0`).
  - Records a new sale after reset -> verifies only the new unit appears.

---

### Component 3: Desktop Tauri Commands & Offline Fallback (`apps/pos-desktop/src-tauri`)

#### [NEW] [reports.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/commands/reports.rs)
#### [MODIFY] [mod.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/commands/mod.rs)
#### [MODIFY] [lib.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/src/lib.rs)

Follow the existing `*_headless` pattern so every command is directly unit-testable with `AppState::open_in_memory()`:
1. `get_sales_report` (`get_sales_report_headless`):
   - Locks SQLite, calls `ensure_master(&conn)?`, reads `server_url`, `sync_token`, `active_store_id`, `active_store_name`, drops DB lock before `.await`.
   - If `server_url` is configured, calls `GET {base_url}/api/v1/admin/reports/sales?...` with Bearer `sync_token` (`state.http`).
   - On network error / non-2xx / unconfigured `server_url`: falls back to querying Master's local SQLite (using identical net-sales + anti-double-count SQL with `datetime(...)` UTC comparison), aggregates via `pos_core::reports::aggregate_sales_lines`, and sets `offline_fallback: true` with a clear Spanish `offline_notice` explaining that only local Master-store data is shown while `master-server` is unreachable.
2. `get_restock_queue` (`get_restock_queue_headless`):
   - Calls `ensure_master(&conn)?`.
   - Reads local fallback cutoff `restock_cutoff:{store_id}` from `app_settings`.
   - If online, proxies `GET {base_url}/api/v1/admin/reports/restock-queue?store_id=...&today_start_utc=...`.
   - If offline, falls back to local SQLite for `store_id` (uniform net-sales math starting from 0 at cutoff; noting that satellite sales require `master-server` connectivity when viewing a satellite store offline) and sets `offline_fallback: true` + `offline_notice`.
3. `reset_restock_queue` (`reset_restock_queue_headless`):
   - Calls `ensure_master(&conn)?`.
   - Persists `restock_cutoff:{store_id}` locally in `app_settings` AND posts `POST {base_url}/api/v1/admin/reports/restock-queue/reset` when `server_url` is configured (returning offline notice if server couldn't be reached so local cutoff still updates).
4. `get_restock_preferences` / `set_restock_pinned_store`:
   - Calls `ensure_master(&conn)?`.
   - Reads/writes `restock_pinned_store_id` in `app_settings` via `get_setting`/`set_setting`.
5. `export_sales_report_csv` (`export_sales_report_csv_headless`):
   - Calls `ensure_master(&conn)?`.
   - Accepts `{ report: SalesReportResponseDto, filenameHint: String, outputDir?: Option<String> }`, builds UTF-8 BOM CSV via `pos_core::reports::sales_report_to_csv(&report)`, writes atomically to the user's `Downloads` folder (`USERPROFILE\Downloads` on Windows, `HOME/Downloads` on Linux, or `outputDir` in tests; fallback to `db_path` parent `exports/`), and returns `{ filename, savedPath, csvContent }`.
- Register all new commands in `src-tauri/src/lib.rs` (`tauri::generate_handler![...]`).

#### [MODIFY] [desktop_backend_tests.rs](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs)

Add Rust tests covering:
- Satellite role rejection (`ensure_master`) on all new report/restock/export commands.
- Offline local-SQLite fallback for `get_sales_report_headless` (completed sales, voided excluded, paid layaways, exchanges without double-counting, legacy blank-size `product_color` grouping, `offline_fallback == true`).
- Pinned store persistence (`set_restock_pinned_store_headless` / `get_restock_preferences_headless`) and offline restock queue deduction + cutoff reset.
- `export_sales_report_csv_headless`: verifies UTF-8 BOM (`\xEF\xBB\xBF`), Spanish accents (`Categoría`, `Pantalón`), RFC-4180 comma/quote escaping, and file written to temp `output_dir`.

---

### Component 4: Desktop Frontend — Master Inventory Sub-Tabs & SalesView Checkout UX (`apps/pos-desktop/src`)

#### [MODIFY] [pos.ts](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/types/pos.ts)
#### [MODIFY] [ipc.ts](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/lib/ipc.ts)

- Add TypeScript DTOs matching `pos-core::reports`: `SalesGroupBy`, `SalesPeriodType` (`'day' | 'week' | 'month' | 'year'`), `SalesReportRowDto`, `SalesReportResponseDto`, `RestockQueueItemDto`, `RestockQueueResponseDto`, `RestockPreferencesDto`, `CsvExportResultDto`.
- Add IPC wrappers in `src/lib/ipc.ts`:
  - `getSalesReport(args)`
  - `getRestockQueue(args)`
  - `resetRestockQueue(args)`
  - `getRestockPreferences()`
  - `setRestockPinnedStore(args)`
  - `exportSalesReportCsv(args)`

#### [NEW] [RestockQueuePanel.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/RestockQueuePanel.tsx)
#### [NEW] [SalesReportPanel.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/SalesReportPanel.tsx)
#### [MODIFY] [InventoryView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/InventoryView.tsx)
#### [MODIFY] [styles.css](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/styles.css)

- **Master-only Sub-tabs in `InventoryView.tsx`:**
  - When `isMaster` (`storeStatus.role === 'master'`), render a clean sub-tab bar at the top of `InventoryView`:
    - `Existencias` (default — preserves the exact existing Quick Scanner, Inventory Table, and Manual Adjustment flows)
    - `Por surtir` (shows live pending badge count when loaded)
    - `Ventas / Reportes`
  - When `storeStatus.role === 'satellite'`, render **only** the read-only Existencias view (sub-tabs are never rendered).
  - **Immediate Restock Sync Hook:** When Master completes a quick-scan or manual positive adjustment in `Existencias` OR directly via a quick *"Surtir (+N)"* button inside `Por surtir`, call `adjustInventory(...)`, trigger best-effort `triggerSync()` so `master-server` receives the `master_adjustment` immediately, and refresh the restock queue.
- **`RestockQueuePanel.tsx` (`Por surtir`):**
  - Store selector populated with `stores` (defaults to persisted `pinnedStoreId` from `getRestockPreferences()`, or first satellite store if unset).
  - **"Fijar como sucursal predeterminada" (Pin store)** toggle/auto-save on selection via `setRestockPinnedStore`, so the daily-restocked store loads automatically on open.
  - **10-second live polling** (`setInterval(..., 10_000)`) while `Por surtir` is mounted/active without resetting user store selection or search filter; displays `"Última actualización: HH:MM:SS"` + manual `"Actualizar"` button.
  - Displays offline fallback notice banner when `offlineFallback === true`.
  - Table columns: Código/SKU, Producto, Talla/Color, Vendidas desde corte, Surtidas por Master, **Por surtir (`pendingQty`)**, Existencia actual, plus a quick-restock action (`Surtir todo` / `Ingresar`) that invokes `adjustInventory` for that store & product (with scanner input right above the table too for barcode restock!).
  - **"Marcar todo surtido / Reiniciar corte"** button with inline confirmation (no native `window.confirm` blocking Tauri/tests) calling `resetRestockQueue`.
- **`SalesReportPanel.tsx` (`Ventas / Reportes`):**
  - Filter controls:
    - **Sucursal:** `Todas las sucursales` or individual store from `stores`.
    - **Periodo:** `Día` (date picker), `Semana` (ISO week picker), `Mes` (month dropdown + year input, e.g. Abril 2025), `Año` (year input). Converts local calendar bounds to exact `[startUtc, endUtc)` ISO strings using browser local timezone.
    - **Agrupar por:** `Categoría`, `Producto + Color`, `Producto + Color + Talla`, `Detalle por prenda/SKU`.
  - Summary KPI strip: Total Net Units (`totalNetQty`) + Total Net Sales (`formatCents(totalNetRevenueCents)`) + visible active period/store label.
  - Offline notice banner if `offlineFallback === true`.
  - Dynamic table columns adapting cleanly to the chosen `groupBy` mode.
  - **"Exportar CSV"** button calling `exportSalesReportCsv({ report, filenameHint })` (and also triggering a safe Blob download fallback if `savedPath` is empty), notifying the operator with the saved filename/path.

#### [MODIFY] [SalesView.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/components/SalesView.tsx)

- **Prominent Total Item Quantity:**
  - Compute `const totalItemQty = cart.reduce((sum, l) => sum + l.qty, 0);`.
  - Display prominently in `.sales-total-box` right alongside `TOTAL A PAGAR` (`data-testid="sales-total-qty"`, e.g. `{totalItemQty} {totalItemQty === 1 ? 'artículo' : 'artículos'}`).
  - Display prominently inside the `Cobrar Venta` modal header/summary (`data-testid="checkout-total-qty"`).
- **Cobrar Modal Keyboard Flow:**
  - Attach `amountInputRef` to `#checkout-amount` and `referenceInputRef` to `#checkout-reference`.
  - Define `const PAYMENT_METHODS: PaymentMethod[] = ['cash', 'card', 'transfer', 'voucher'];`.
  - Auto-focus & select target input whenever `checkoutOpen` opens or `payMethod` changes:
    - `cash` | `transfer` → `amountInputRef.current?.focus(); amountInputRef.current?.select();`
    - `card` | `voucher` → `referenceInputRef.current?.focus(); referenceInputRef.current?.select();`
  - Add modal-active `keydown` listener (`useEffect` while `checkoutOpen === true`):
    - **`ArrowRight` / `ArrowLeft`**:
      - Determine whether the active element is a text `<input>` where the user is actively moving the caret mid-string (i.e. `tagName === 'INPUT' && type === 'text'`, `value.length > 0`, selection is NOT spanning the entire value, and `(key === 'ArrowLeft' && selectionStart > 0) || (key === 'ArrowRight' && selectionEnd < value.length)`).
      - If mid-string caret movement, do not intercept.
      - Otherwise (`<select>`, button, checkbox, modal body, empty input, or fully selected input): `e.preventDefault()`, compute next wrapped index in `PAYMENT_METHODS`, call `handleMethodChange(nextMethod)` (which triggers auto-focus/select of the matching default input!).
    - **Numeric auto-routing (`0`–`9`, plus `.` for amount)**:
      - Ignore modified keys (`e.ctrlKey || e.metaKey || e.altKey`).
      - For `cash` / `transfer`: if `/^[0-9.]$/.test(e.key)` and `document.activeElement !== amountInputRef.current` (and active element is not `#checkout-reference`), `e.preventDefault()`, focus `#checkout-amount`, and update `amountInput` (if `amountInput` equals the initial auto-filled remaining total or wasn't manually edited yet, start cleanly with `e.key`; otherwise append).
      - For `card` / `voucher`: if `/^[0-9]$/.test(e.key)` and `document.activeElement !== referenceInputRef.current` and `document.activeElement !== amountInputRef.current` (so deliberate partial-payment typing in `#checkout-amount` is never hijacked), `e.preventDefault()`, focus `#checkout-reference`, and append/set `referenceInput` with `e.key`.

#### [MODIFY] [pos.test.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/__tests__/pos.test.tsx)
#### [NEW] [reports_and_checkout.test.tsx](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/__tests__/reports_and_checkout.test.tsx)

- Update `vi.mock('../lib/ipc', ...)` in `pos.test.tsx` to include the 6 new IPC exports so existing suites stay green.
- Add comprehensive Vitest + React Testing Library tests in `reports_and_checkout.test.tsx`:
  - Master vs Satellite sub-tab visibility (`Existencias`, `Por surtir`, `Ventas / Reportes` hidden on Satellite).
  - `Por surtir`: loads pinned store automatically, polls every 10s (via `vi.useFakeTimers()`), deducts/refreshes after restock action, and resets cutoff via *"Marcar todo surtido / Reiniciar corte"*.
  - `Ventas / Reportes`: period switches (`day`, `week`, `month` e.g. April prior year, `year`), store filter, all 4 grouping toggles, offline fallback notice rendering, and CSV export IPC invocation.
  - `SalesView`: total item quantity rendered in `.sales-total-box` and inside `Cobrar Venta`; `ArrowRight`/`ArrowLeft` cycles `cash -> card -> transfer -> voucher -> cash` and wraps backward; switching focuses `#checkout-reference` for `card`/`voucher` and `#checkout-amount` for `cash`/`transfer`; numeric keys auto-route to `#checkout-amount` (`cash`/`transfer`) and `#checkout-reference` (`card`/`voucher`) without breaking mid-string caret editing.

---

### Component 5: Bilingual Architecture Guide & Per-PC Prerequisite Checklists (`docs/`)

#### [NEW] [architecture-and-components.md](file:///home/seriouself4/Data/Projects/POS/docs/architecture-and-components.md)

Plain-language bilingual (ES/EN) guide structured for non-CI-familiar operators:
- Visual Mermaid diagram of Master PC, Satellite PCs, Tailscale VPN, PostgreSQL, SQLite, Backups, and GitHub Actions.
- Clear ES/EN table + plain-language cards explaining **What it is / Qué es**, **What it does / Qué hace**, and **Why we use it / Por qué se usa** for:
  1. **Tauri v2** (lightweight native Windows desktop wrapper)
  2. **React + TypeScript** (POS touch/keyboard UI)
  3. **Rust + Axum (`master-server`)** (central sync, inventory authority & report API)
  4. **SQLite** (local offline-first per-PC database)
  5. **PostgreSQL 16/18** (central multi-store Master database)
  6. **Tailscale VPN** (encrypted private mesh network between stores without router port-forwarding)
  7. **Firebird 1.5 Legacy DB & Win32 Embedded (`fbembed.dll`, `gbak.exe`, `isql.exe`, ICU/intl)** (read-only migration from legacy *Abarrotes PDV* / *eleventa*)
  8. **`store-port-wizard` & `fdb-migrator`** (hardware discovery & safe data migration tools)
  9. **`zstd` + `age` + Google Drive Backups** (fast compressed, encrypted daily off-site backups)
  10. **GitHub Actions (`build-windows.yml`)** (automated cloud testing on Linux and Windows `.zip`/`.exe` packaging — explaining clearly what CI does so the operator understands how kits are built without needing to compile locally).

#### [MODIFY] [cutover-runbook.md](file:///home/seriouself4/Data/Projects/POS/docs/cutover-runbook.md)
- Insert a prominent top-of-document section right after the language note: **`## 0. Requisitos por PC / Per-PC Requirements`**:
  - Clear side-by-side checklist for **PC Master**, **PC Sucursal 2 (Satélite)**, and **PC Sucursal 3 (Satélite)** listing OS, ZIP kit, Tailscale, PostgreSQL (Master only), `zstd` + `age` + Google Drive (Master only), exported legacy `PDVDATA.FDB` / `.fbk`, hardware, and exact **Firebird 2.5.9 Win32 Embedded + CLI files**:
    - `fbembed.dll`, `gbak.exe`, `isql.exe`, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `intl\fbintl.dll`, where to obtain them (`Firebird-2.5.9.27139-0_Win32_embed.zip` + `Firebird-2.5.9.27139-0_Win32.zip` for `gbak.exe`/`isql.exe` if needed), and exact folder placement (`fbembed\` and `fdb-migrator-win32\`) if not pre-bundled in the kit.
  - Reconcile `age-key.txt` vs `C:\POS\keys\backup-age-key.txt` note so operators know the exact path produced by `setup-master-production.ps1`.

#### [MODIFY] [local-test-handbook.md](file:///home/seriouself4/Data/Projects/POS/docs/local-test-handbook.md)
- Insert a prominent top-of-document section: **`## Requisitos de la PC de Prueba / Test PC Requirements`**:
  - Explicitly reassures the operator: **only 1 Windows PC** needed; **NO PostgreSQL, NO Tailscale, NO `zstd`/`age`, NO Google Drive** required.
  - Lists exact required items: `POS-LocalTest.zip`, a copy of `PDVDATA.FDB`/`.fbk`/`.zip`, optional ESC/POS printer + barcode scanner, and exact Firebird 2.5.9 Win32 files (`fbembed.dll`, `gbak.exe`, `isql.exe`, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `intl\fbintl.dll`) with download/placement instructions if not pre-bundled.
- Reconcile the `.bat` filenames in Section 2 & Section 4 to match the actual files in `tools/local-test/` (`3-Iniciar-Prueba-Local.bat`, `4-Probar-Migracion-FDB.bat`).

---

### Component 6: CI Workflow & Firebird Win32 Bundling Fixes

#### [MODIFY] [build-windows.yml](file:///home/seriouself4/Data/Projects/POS/.github/workflows/build-windows.yml)
#### [MODIFY] [firebird.rs](file:///home/seriouself4/Data/Projects/POS/tools/fdb-migrator/src/firebird.rs)
#### [MODIFY] [prepare-local-test.ps1](file:///home/seriouself4/Data/Projects/POS/tools/local-test/prepare-local-test.ps1)
#### [MODIFY] [prepare-production-migration.ps1](file:///home/seriouself4/Data/Projects/POS/tools/production-setup/prepare-production-migration.ps1)

Complete diagnosis of all remaining CI + Firebird bundling issues (verified against GitHub Actions runs `49429396222` and `49431563196`, plus `github-actions-hardening` audit):
- **Already strong:** Safe triggers (`push`, `pull_request`, `workflow_dispatch` — no `pull_request_target`), minimal top-level `permissions: contents: read`, `persist-credentials: false` on checkout, SHA-pinned third-party actions, and `postgres:18` service on port `55432` with healthcheck (in local commit `e7853b8`, ready to push after verification).
- **Fixes to apply:**
  1. **`test-linux` Postgres version alignment & explicit env (`build-windows.yml:19-89`):**
     - Retain `e7853b8`'s `postgres:18` service + `postgresql-client` alignment (fixing Run `49429396222`'s `SET transaction_timeout = 0` `pg_restore` mismatch and Run `49431563196`'s missing `postgresql-client-16` apt package) and push to `origin/main` so GitHub Actions verifies it end-to-end.
     - Explicitly set `DATABASE_URL: postgres://postgres@127.0.0.1:55432/postgres` and `TEST_DATABASE_URL: postgres://postgres@127.0.0.1:55432/postgres` on the `Run Rust workspace tests` step (`L87-88`) so Postgres integration tests never depend on implicit fallback URLs.
  2. **Fail-fast Firebird 2.5.9 Win32 bundling, SHA-256 verification, `isql.exe`, & `MANIFEST.txt` (`build-windows.yml:145-190,242-247,274-286`):**
     - Remove `continue-on-error: true` (`L147`) so production/test kits can **never** silently upload missing `fbembed.dll`.
     - Verify the downloaded `Firebird-2.5.9.27139-0_Win32_embed.zip` against its pinned **SHA-256 checksum** (mitigating supply-chain risk from external GitHub/SourceForge downloads).
     - Bundle **`isql.exe`** (and `gbak.exe`) alongside the 7 embedded runtime files (`fbembed.dll`, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `intl/fbintl.dll`). Because `Firebird-2.5.9.27139-0_Win32_embed.zip` omits CLI tools (`isql.exe`/`gbak.exe`), also download & SHA-256-verify the official `Firebird-2.5.9.27139-0_Win32.zip` archive from FirebirdSQL `R2_5_9` to extract `bin/isql.exe` and `bin/gbak.exe`, assert all 9 required files exist after extraction, and fail the job if any are missing.
     - Generate `dist-windows/fbembed/MANIFEST.txt` listing every bundled file and its SHA-256 hash, staged into both `POS-LocalTest` and `POS-Production-Kit` (`fbembed/` and `fdb-migrator-win32/`), and update `README-fbembed.txt` to list `gbak.exe` and `isql.exe`.
  3. **Fix Windows `POS_FB_WIN32_DIR` default & `.ps1` file lists (`firebird.rs`, `prepare-local-test.ps1`, `prepare-production-migration.ps1`):**
     - In `tools/fdb-migrator/src/firebird.rs:128-140`, when `POS_FB_WIN32_DIR` is unset on `#[cfg(windows)]`, default `win32_dir` to the directory containing `std::env::current_exe()` (falling back to current working dir) instead of the hardcoded Linux scratch path (`L22-23`). Add a unit test verifying `FirebirdPaths::from_env()` env-override & default resolution.
     - In `prepare-local-test.ps1:174` and `prepare-production-migration.ps1:137` (`Copy-FirebirdRuntimeFiles`), add `isql.exe` to the copied runtime file list and explicitly set `$env:POS_FB_WIN32_DIR` to the staged `fdb-migrator-win32` directory before invoking `fdb-migrator.exe`.
  4. **Eliminate Node.js 20 deprecation warnings & hardening polish (`build-windows.yml`):**
     - Upgrade the 4 Node 20-targeted actions flagged in Run `49431563196` (`actions/checkout`, `actions/setup-node`, `actions/upload-artifact`, `pnpm/action-setup`) to their latest Node 24-native major releases, strictly **full-SHA pinned** with version comments.
     - Annotate `dtolnay/rust-toolchain` commit SHA with date/version and add a concise top-of-file comment documenting the optional `TAURI_SIGNING_PRIVATE_KEY` / `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` secrets.
  5. **Efficient CI & local test execution:**
     - Keep `pnpm` store caching and `Swatinem/rust-cache` properly configured alongside the Node 24 SHA-pinned action bumps, and run targeted crate/suite checks locally during development before final workspace verification.

---

## Verification Plan

### Automated Tests
1. **Shared core & report unit tests:**
   ```bash
   RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core
   ```
2. **Master server integration tests** (requires local Postgres on `55432` or `TEST_DATABASE_URL`):
   ```bash
   RUSTUP_HOME=/data/Apps/rustup cargo test -p master-server
   ```
   Covers: day/week/month (prior-year April)/year filtering, All Stores vs single-store filter, net sold qty math (completed + paid layaways + exchange out − exchange in; voided excluded; no double-counting), all 4 grouping modes + legacy blank-`size` token stripping, restock queue `pending = max(0, sold - master_restocked)` deduction & cutoff reset (starting cleanly from 0 at cutoff), `403` rejection on satellite tokens, and `encrypted_backup_verify_rotate_and_restore` against matching Postgres server/client.
3. **Desktop Rust backend & migrator tests:**
   ```bash
   RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-desktop -p fdb-migrator
   ```
   Covers: Master-only guard, offline local-SQLite fallback, pinned store & cutoff persistence, UTF-8 BOM CSV serialization/escaping, and `fdb-migrator` `FirebirdPaths` resolution.
4. **Frontend typecheck, unit tests, and production build:**
   ```bash
   pnpm --dir apps/pos-desktop typecheck
   pnpm --dir apps/pos-desktop test
   pnpm --dir apps/pos-desktop build
   ```
   Covers: Master-only sub-tabs (`Existencias`, `Por surtir`, `Ventas / Reportes`), grouping toggles, 10s polling auto-refresh, CSV export action, `SalesView` `ArrowLeft`/`ArrowRight` payment cycling, numeric input auto-routing (`cash`/`transfer` → amount, `card`/`voucher` → reference), and prominent total item quantity display in Ventas & Cobrar.
5. **Git Push & End-to-End GitHub Actions Verification:**
   - Validate `.github/workflows/build-windows.yml` YAML syntax and SHA-pinned action refs locally.
   - **Push to `origin/main` (approved):** After local tests pass, push `e7853b8` + verified implementation and workflow fixes to `origin/main`.
   - Inspect the triggered GitHub Actions run via `gh run view` and verify both `test-linux` and `build-windows` are green:
     - `Workspace Tests & Frontend Checks` (`test-linux`) **passes** including `encrypted_backup_verify_rotate_and_restore` and all new `reports` integration tests.
     - `Build Windows Artifacts` (`build-windows`) **passes** with zero Node 20 deprecation warnings, verified Firebird SHA-256 download logs (no `continue-on-error`), and `fbembed/MANIFEST.txt` confirming all 9 Firebird Win32 files (`fbembed.dll`, `gbak.exe`, `isql.exe`, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `intl/fbintl.dll`) present in both `POS-LocalTest` and `POS-Production-Kit`.

### Manual Verification
1. **Live Restock Flow Smoke Check:** Run Master + Satellite against `master-server`; record a sale on the Satellite store, confirm it appears within ~10s in Master's `F4 Inventario → Por surtir`; scan/adjust that item into the Satellite store from Master and confirm the pending quantity drops/clears; click *"Marcar todo surtido / Reiniciar corte"* and verify the queue clears.
2. **Sales Report & Excel CSV Check:** Open `F4 Inventario → Ventas / Reportes`, switch between `Producto + Color` and `Producto + Color + Talla` for a historical month, export CSV, and open in LibreOffice Calc / Windows Excel to verify Spanish accents (`Categoría`, `Pantalón`) and totals match the table.
3. **Cobrar Keyboard Flow Check:** Add multiple items in `F1 Ventas`, verify total item count in the summary box and `Cobrar Venta` modal; press `ArrowRight`/`ArrowLeft` to cycle payment methods and type digits immediately to verify focus jumps to `Monto recibido` (`Efectivo`/`Transferencia`) or `Referencia` (`Tarjeta`/`VALETODO`).
4. **Docs Check:** Review `docs/architecture-and-components.md`, `docs/cutover-runbook.md`, and `docs/local-test-handbook.md` for plain-language ES/EN clarity, accurate `.bat` filenames, and complete 9-file Firebird Win32 checklists.
