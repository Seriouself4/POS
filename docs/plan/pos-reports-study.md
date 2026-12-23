# Individual Sales, Interactive Heatmap, Semana, Inventory Color Tela and Full-App UI Study

[Source specification](../../specs/pos-reports-study-gscv.md) · Scope 4 of 4 · Planning baseline `d0cb712` (+ local Stage 1–3 working tree reconciling [`specs/pos-access-navigation-gscv.md`](../../specs/pos-access-navigation-gscv.md), [`specs/pos-input-products-gscv.md`](../../specs/pos-input-products-gscv.md), and [`specs/pos-payments-layaways-gscv.md`](../../specs/pos-payments-layaways-gscv.md))

## Scope

Deliver an accurate **`Por venta`** individual-transaction view and interactive weekday×hour heatmap in **F4 Inventario → Ventas / Reportes**, reproduce and fix the Windows WebView2 **`Semana`** input bug with direct ISO week/year keyboard entry and strict ISO-8601 validation, add a filterable/groupable **current inventory physical-count summary** supporting **`Color tela`** (fabric base-color grouping without `LIMIT 500` truncation), and conduct a **full-app integrated UI/UX study** on an installed Windows build with offline interactive Spanish HTML decision options under `docs/mockups/pos-ui-study/`.

- **Path shorthands**: `core` = `crates/pos-core`, `web` = `apps/pos-desktop/src`, `native` = `apps/pos-desktop/src-tauri/src`, `server` = `apps/master-server/src`, `study` = `docs/mockups/pos-ui-study`.
- **Editable during implementation**:
  - `core`: `src/reports.rs`, `src/fabric_color.rs` *(new)*, `src/inventory_report.rs` *(new)*, `src/lib.rs`, `Cargo.toml` (if adding `chrono-tz`), and unit tests.
  - `server`: `src/routes/reports.rs`, `src/routes/admin.rs` (if exposing grouped inventory summary route), and `apps/master-server/tests/integration_tests.rs`.
  - `native`: `src/commands/reports.rs`, `src/commands/inventory.rs`, `src/commands/catalog.rs` (unbounded inventory summary query helper), `src/lib.rs`, and `apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs`.
  - `web`: `src/lib/isoWeek.ts` *(new)*, `src/lib/ipc.ts`, `src/types/pos.ts`, `src/styles.css`, `src/components/IsoWeekSelector.tsx` *(new)*, `src/components/SalesHeatmap.tsx` *(new, after HTML mockup approval)*, `src/components/InventorySummaryPanel.tsx` *(new)*, `src/components/SalesReportPanel.tsx`, `src/components/InventoryView.tsx`, and `src/__tests__/`.
  - `study`: `docs/mockups/pos-ui-study/{index.html,study-report.md,heatmap-opcion-a-matriz-compacta.html,heatmap-opcion-b-analitica-interactiva.html,...}` (standalone offline Spanish HTML options + evidence).
- **Read-only investigation**: all other desktop screens (`SessionGate`, `InitialSetup`, `Accounts`, `SalesView`, `ClientsView`, `LayawayPaymentModal`, `LayawayDetailModal`, `CatalogView`, `CorteView`, `ConfigView`, `HistoryView`, `ExchangeModal`, `RestockQueuePanel`), hardware setup flows, sync projections, and `tools/fdb-migrator/`.
- **Excluded**: changing restock or accounting rules, mutating historical/migrated records, exposing customer-identifying data in sales reports or exports, and implementing extra UI study recommendations before explicit user selection.

## User review required (planning decisions & gates)

> [!IMPORTANT]
> **Mid-stage approval gate (Heatmap HTML options):** Per spec, standalone interactive Spanish HTML heatmap options (`docs/mockups/pos-ui-study/heatmap-opcion-*.html`) will be produced and presented **before** adopting the chosen heatmap layout into `SalesReportPanel.tsx`.
>
> **End-of-stage stop gate (Full-app UI study):** The integrated full-app UI study stops at delivering `study-report.md` and interactive HTML option pairs (`docs/mockups/pos-ui-study/index.html`) for user selection by stable option ID. No unapproved UI changes will be implemented.

> [!NOTE]
> **Key design choices made in this plan (confirm or adjust before execution):**
> 1. **`Color tela` storage & matching:** Pure deterministic classifier in `crates/pos-core/src/fabric_color.rs` (zero DB migrations, zero `SyncEvent`/`EventAuth` changes, identical online/offline behavior). Non-indigo base colors with wash modifiers (e.g., `"Khaki Suavizado Obscuro"`, observed in `tools/fdb-migrator/src/dedup.rs`) remain their own base tela rather than being folded into `Indigo`, and `"blanco"` maps to `White` alongside `"white"` (mirroring `"negro"` → `Black`).
> 2. **Migrated historical timestamp precision:** `tools/fdb-migrator` tags Firebird wall-clock timestamps as UTC (`Z`) without timezone offset shifting and sets migrated `paid` layaways' `paid_at = migration_now` (`is_readonly_archive = true`). Historical DB rows remain untouched; `Por venta` and the heatmap carry an explicit `timestamp_precision` flag (`exact` | `archive_approx` | `missing`) so users never see false hourly precision and can distinguish or filter approximate archive timestamps.
> 3. **Current inventory grouping placement:** Add a `Conteo / Resumen` subtab inside **F4 Inventario** alongside `Existencias`, `Por surtir`, and `Ventas / Reportes`, keeping the operational quick-restock/adjust view clean and preserving contiguous top-bar F-keys (`F1`–`F7`).

## Key codebase findings (baseline `d0cb712` + Stage 1–3 working tree)

1. **`RawSaleLine` drops transaction identity, time, folio, store, and archive flag**:
   - `core/src/reports.rs:23-33` defines `RawSaleLine` with only product metadata, `qty`, and `revenue_cents`. `SalesGroupBy` (`L14-19`) has only `Category`, `ProductColor`, `ProductColorSize`, `SkuDetail`.
   - Both `server/src/routes/reports.rs:127-212` (PostgreSQL) and `native/src/commands/reports.rs:143-239` (SQLite) run an identical 4-branch `UNION ALL`:
     1. Completed `sales_tickets` (`st.status = 'completed'`, timestamp `st.sold_at`; archived legacy tickets live in the same table with `is_readonly_archive = true/1`).
     2. Paid `layaways` (`l.status = 'paid'`, timestamp `COALESCE(l.paid_at, l.updated_at, l.opened_at)`). Partial deposits (`layaway_payments`) are already excluded.
     3. Replacement `inventory_movements` (`im.reason = 'exchange_out'`, `im.delta < 0`) where no linked `ex.new_ticket_id` exists in `sales_tickets`, timestamp `COALESCE(ex.created_at, im.created_at)`.
     4. Returned `exchange_returned_items` joined to `exchanges` (`-eri.quantity`, `-eri.line_total_cents`, timestamp `ex.created_at`).
   - All columns needed for `Por venta` (`st.id`, `st.ticket_number`, `st.store_id`, `st.sold_at`, `st.is_readonly_archive`, `l.id`, `l.ticket_number`, `l.store_id`, `l.paid_at`/`opened_at`, `l.is_readonly_archive`, `ex.id`, `ex.store_id`, `im.id`, `im.store_id`, `stores.name`) already exist in `0001_initial.sql` + `0004_layaway_payments_and_lifecycle.sql`. No `stores.timezone` column exists.
2. **Historical timestamp caveats (`tools/fdb-migrator`)**:
   - `firebird.rs:431-447` (`parse_fb_timestamp`) parses Firebird `%Y-%m-%d %H:%M:%S[.f]` and tags it UTC without local-offset shift; date-only `%Y-%m-%d` becomes `00:00:00Z`.
   - `loader.rs:659-674` sets migrated `sales_tickets.is_readonly_archive = true`; `layaway_reconcile.rs:196-246` sets migrated paid `layaways.paid_at = Some(migration_now)` with `is_readonly_archive = true`.
3. **`Semana` input & validation defects (`web/components/SalesReportPanel.tsx`)**:
   - Uses a controlled `<input id="report-week-input" type="week" value={weekValue} onChange={(e) => setWeekValue(e.target.value)} />` (`L378-387`). In Edge WebView2 on Windows, native `<input type="week">` exposes shadow-DOM segments where partial typing emits `""` or fails to bind cleanly with React controlled state (exact VM symptom must still be reproduced and logged first).
   - `usePosHotkeys` (`web/hooks/usePosHotkeys.ts:6-42`) and `App.tsx:55-59` only intercept `F1`–`F12`, `Escape`, `Ctrl+P`, and `Delete` outside inputs; they do not intentionally swallow digits, though WebView2 focus/event routing must be confirmed in the VM.
   - `computeLocalPeriodRange` (`L79-108`) validates week regex `1..53` without checking `isoWeeksInYear(year)`, so invalid `2021-W53` silently computes `2022-W01` instead of rejecting. When `periodRange` is `null`, `loadReport` (`L206-229`) returns early without clearing stale `report` data.
4. **Inventory schema & `LIMIT 500` bottleneck**:
   - `products.color` and `products.size` are free-text `TEXT` columns (no `colors` table). Style/estilo is represented by `products.name` (normalized base name via `split_legacy_name_and_size` in `core/src/reports.rs:273-294`) and optional `product_groups.name`.
   - `native/src/commands/inventory.rs:32-44` (`list_inventory_headless`) calls `catalog.rs::query_product_stock(..., 500, false)` with a hard `LIMIT 500` and reads local SQLite only. `ProductStockDto` (`native/src/db.rs:770-788`) already includes `stock_qty`, `apartados_qty`, `reserved_un_deducted_qty`, `available_qty`, `color`, `size`, `category`.
   - Observed catalog/migrator color values include mixed case, whitespace (`'BLEACH\t\nAZUL'`), Spanish/English terms (`negro`, `black`, `azul`), typos (`blich`, `dirthi`, `suavisado`), and non-indigo washed colors (`"Khaki Suavizado Obscuro"`, `"Kaqui Suav Oscuro"`).
5. **Cross-stage baseline already present in working tree**:
   - Stage 1 contiguous top bar (`F1 Venta`, `F2 Clientes`, `F3 Productos`, `F4 Inventario`, `F5 Corte`, `F6 Configuración`, `F7 Historial`, plus `F9 Cambio`, `F10 Reimprimir`, `F12 Cobrar`) and 14-grant cashier authorization (`reports_local`, `reports`, `stock_local`, `stock_other`).
   - Stage 2 `CatalogView` parser/completion, `NumericInput`, `100%`–`150%` text scale (`pos.textScale`), and offline Spanish HTML mockup framework in `docs/mockups/pos-input-products/`.
   - Stage 3 `PaymentMethodControl`, `LayawayPaymentModal`, `LayawayDetailModal` (`Ver prendas`), `return_expired_layaway` (>60d), local-day `CorteView`, and `disputed_events` review in `Accounts`.

## Access decisions & cross-stage reconciliation

| Area / Surface | Reconciled contract (Stages 1–3 → Stage 4) | Enforcement |
| --- | --- | --- |
| Sales report (`Por venta`, existing groupings, heatmap, CSV) | Stage 1: Cashier (`reports_local`, no `reports`) sees **only own store** online, offline, and in CSV. Admin (`reports`) can select `Todas las sucursales` or a specific store when online; offline forces own store with explicit `offline_fallback` notice. | `server/routes/reports.rs` overrides `store_id` when `!account.allows("reports")`; `native/commands/reports.rs` uses `local_scope(&state, "reports")`. Permission denial never triggers SQLite fallback. |
| Sale dates vs payment dates & layaways | Stage 3: Sales reports count completed sales by `sales_tickets.sold_at` and paid layaways on payoff (`COALESCE(paid_at, updated_at, opened_at)`). Partial deposits (`layaway_payments`) stay in `Corte` only and are **never** counted as merchandise sales. Cancelled/expired-returned layaways (`status IN ('cancelled', 'expired_return')`) are excluded from sales. | 4-branch `UNION ALL` in both PG and SQLite filters `st.status = 'completed'` and `l.status = 'paid'`. |
| Exchanges & disputes | Stage 1 & 3: Unauthorized/unverifiable v2 events stay quarantined in `disputed_events` (excluded from `sales_tickets`/`exchanges`). Valid exchanges with linked `new_ticket_id` do not duplicate replacement lines; return/unlinked replacement lines are tagged `exchange_adjustment` so heatmap `sales_count` does not inflate transaction count while net revenue/units reconcile 100%. | `RawSaleLine.source_type` distinguishes `exchange_adjustment` from `sale`, `archive_sale`, and `layaway_payoff`. |
| Current inventory count/grouping & `Color tela` | Stage 1: Cashier (`stock_local`, no `stock_other`) sees own store only; Admin (`stock_other`) can inspect other stores online and falls back to own store offline. Uses Stage 3 `available_qty = MAX(0, si.quantity - reserved_un_deducted_qty)` alongside physical `stock_qty` and `apartados_qty`. | `native/commands/inventory.rs` enforces `stock_local` / `stock_other` via `check_stock`; online cross-store route uses `server/routes/admin.rs::restrict_stock`. |
| Top-bar F-keys & text scale | Stage 1 & 2: Keep visible top-bar F-keys strictly consecutive (`F1`–`F7`, `F9`, `F10`, `F12`; no `F8`, `F11`, `INS`, `Ctrl+P`). All new Stage 4 panels/modals respect `100%`–`150%` `pos.textScale` without horizontal clipping or broken focus. | Vitest key-bar assertion + 5-resolution × 100%–150% Windows VM walkthroughs. |
| Stage 2 & 3 UI continuity in study | Reuse `docs/mockups/pos-input-products/` Warm Stone tokens, viewport switcher, and scale toolbar. Study explicitly covers Stage 2 choices reuse and Stage 3 manual return of expired garments (`Devolver prendas a piso`) + later returning-customer claim lookup (`Ver prendas` / closed apartado search). | Tracked in `study-report.md` coverage matrix and `docs/mockups/pos-ui-study/index.html`. |

## Architecture & data contracts

### A. Shared `RawSaleLine`, `Por venta` (`by_sale`), timezone convention & CSV (`core`, `server`, `native`)

1. **Timezone & local-time resolution (no timezone guessing)**:
   - Add `chrono-tz` to `crates/pos-core/Cargo.toml` (pure Rust, static CRT compatible for Win10 LTSC 2021).
   - Extend `SalesReportQuery` (`server/routes/reports.rs`), `ReportQuery` (`native/commands/reports.rs`), and IPC `getSalesReport` / `exportSalesReportCsv` (`web/lib/ipc.ts`) with optional:
     - `tz_name: Option<String>` (IANA name from `Intl.DateTimeFormat().resolvedOptions().timeZone`, e.g., `"America/Mexico_City"`).
     - `tz_offset_minutes: Option<i32>` (fallback fixed offset from `-new Date().getTimezoneOffset()`, used only if `tz_name` is missing or unrecognized; defaults to system local offset in desktop or `0` UTC if neither is provided in direct API tests).
   - `core/src/reports.rs` resolves each transaction's `occurred_at_utc` into a concrete `DateTime<FixedOffset>` using `tz_name` (DST-accurate per timestamp) or `tz_offset_minutes`, emitting:
     - `occurred_at_utc: String` (RFC3339 `Z`)
     - `occurred_at_local: String` (RFC3339 with explicit offset, e.g., `"2026-12-21T14:35:12-06:00"`)
     - `local_date: String` (`"YYYY-MM-DD"`)
     - `local_time: String` (`"HH:MM:SS"`)
     - `local_weekday: u8` (`1` = Lun .. `7` = Dom, ISO-8601)
     - `local_hour: u8` (`0..=23`)
     - `resolved_timezone: String` on `SalesReportResponseDto` (e.g., `"America/Mexico_City"` or `"UTC-06:00"`).
   - Local weekday and hour are therefore stored explicitly AND derivable directly from `occurred_at_local` in UI and CSV without guessing the timezone.

2. **Enriched `RawSaleLine` & source classification (`core/src/reports.rs`)**:
   ```rust
   #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
   #[serde(rename_all = "snake_case")]
   pub enum SaleSourceType {
       Sale,
       ArchiveSale,
       LayawayPayoff,
       ExchangeAdjustment,
   }

   #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
   #[serde(rename_all = "snake_case")]
   pub enum TimestampPrecision {
       Exact,
       ArchiveApprox,
       Missing,
   }
   ```
   - Extend `RawSaleLine` with:
     - `tx_id: String` — stable transaction key across all lines of one transaction:
       - Branch 1 (`sales_tickets`): `format!("sale:{}", st.id)`
       - Branch 2 (`layaways`): `format!("layaway:{}", l.id)`
       - Branch 3 (`exchange_out` without linked `sales_tickets`): `ex.id.map(|id| format!("exchange:{id}")).unwrap_or_else(|| format!("exchange_mov:{}", im.id))`
       - Branch 4 (`exchange_returned_items`): `format!("exchange:{}", ex.id)`
       *(Branches 3 and 4 for the same `ex.id` collapse cleanly into one `exchange:{ex.id}` transaction row with net units and net amount; if an exchange created a new ticket `ex.new_ticket_id`, Branch 1 owns `sale:{new_ticket_id}` and Branch 4 owns `exchange:{ex.id}`, avoiding double-counting.)*
     - `source_type: SaleSourceType` (`ArchiveSale` when `st.is_readonly_archive` is true, else `Sale`; `LayawayPayoff` for Branch 2; `ExchangeAdjustment` for Branches 3 & 4).
     - `folio: Option<String>` (`st.ticket_number` or `l.ticket_number`, trimmed, `None` when empty or exchange). **Never** select `client_id`, `client_name_snapshot`, `client_phone_snapshot`, or customer notes.
     - `store_id: Uuid`, `store_name: String` (via `JOIN stores s ON s.id = ...` in both PG and SQLite).
     - `occurred_at_utc: Option<String>` (RFC3339 string from PG `to_char(... AT TIME ZONE 'UTC', ...)` / `DateTime<Utc>` and SQLite column).
     - `is_readonly_archive: bool` (true when migrated archive flag is set on `sales_tickets` or `layaways`).
   - `TimestampPrecision` rules:
     - `Missing`: `occurred_at_utc` is `None` or unparseable.
     - `ArchiveApprox`: `is_readonly_archive == true` (covers Firebird unshifted wall-clock timestamps, `00:00:00` date-only imports, and migrated `paid_at = migration_now`).
     - `Exact`: live POS transactions with valid UTC timestamp.

3. **`Por venta` (`SalesGroupBy::BySale`) & DTO contract**:
   - Add `BySale` (`"by_sale"`) to `SalesGroupBy`.
   - Add `IndividualSaleRowDto`:
     - `tx_id`, `folio: Option<String>`, `source_type: SaleSourceType`, `store_id: String`, `store_name: String`, `occurred_at_utc: Option<String>`, `occurred_at_local: Option<String>`, `local_date: Option<String>`, `local_time: Option<String>`, `local_weekday: Option<u8>`, `local_hour: Option<u8>`, `timestamp_precision: TimestampPrecision`, `line_count: i64`, `net_qty: i64`, `net_revenue_cents: i64`.
   - Aggregate `RawSaleLine` by `tx_id` (retaining `line_count` = number of underlying item lines merged into that single transaction; multi-line or mixed-payment tickets become **one row**).
   - **Deterministic chronological sort**: `(occurred_at_utc ASC NULLS LAST, store_id ASC, source_type ASC, folio ASC NULLS LAST, tx_id ASC)` — cleanly distinguishes simultaneous same-second sales, repeated folios at two stores, and distinct source types.
   - Keep `SalesReportResponseDto.rows` populated for the 4 existing groupings (`category`, `product_color`, `product_color_size`, `sku_detail`) unchanged for backward compatibility, and populate:
     - `individual_sales: Vec<IndividualSaleRowDto>` (always returned when `group_by == BySale`, AND available to drive the heatmap & drill-down from the exact same filtered/scoped query — so every grouping and the heatmap share the exact same period, authorized store scope, and underlying transactions without duplicate fetches!).
     - `heatmap: SalesHeatmapDto` (pre-aggregated from `individual_sales` in `core/src/reports.rs` so PG, SQLite, UI, and tests share one source of truth!).
     - `total_sale_transactions: i64` (count of `Sale` + `ArchiveSale` + `LayawayPayoff` rows; excludes `ExchangeAdjustment`), `approx_timestamp_count: i64`, `missing_timestamp_count: i64`, `resolved_timezone: String`.
   - **Pagination & large-export behavior**:
     - UI renders `Por venta` with client-side pagination (e.g., 100 rows per page + page controls + total row count) to keep DOM snappy at large periods/year ranges.
     - `export_sales_report_csv` (`sales_report_to_csv` in `core/src/reports.rs`) exports **all** qualifying `individual_sales` rows (never truncated to the UI page) with UTF-8 BOM, RFC-4180 quoting, Spanish headers:
       `ID transacción,Folio,Tipo,Sucursal,Fecha local,Hora local,Día semana (1-7),Hora (0-23),Marca temporal local,Marca temporal UTC,Precisión hora,Líneas,Unidades netas,Importe neto (MXN)` + final `Total` row (zero customer PII). Existing 4 grouping CSV formats remain unchanged.

---

### B. Interactive Heatmap & Pre-Adoption Spanish HTML Options (`core`, `web`, `study`)

1. **Metrics & reconciliation rules** (computed in `core/src/reports.rs` in `build_sales_heatmap(&[IndividualSaleRowDto], start_local, end_local)`):
   - **Grid axes**: 7 rows (`Lun`=1 .. `Dom`=7) × 24 columns (`00` .. `23`), or selectable compact view hiding empty outer hours while preserving access to all 24h.
   - **Cell state (`HeatmapCellState`)**:
     - `OutOfRange` (missing/not covered by selected period, e.g., Tue–Sun when viewing a single Monday, or unbucketed missing timestamps): rendered with neutral hatched pattern and `"—"` (distinct from zero!).
     - `Zero` (covered by selected period, zero activity): rendered with calm empty cell and `"0"` / `"$0"`.
     - `Active`: shaded scale + visible formatted value directly inside cell (never color-only!).
   - **Three switchable metrics**:
     - `sales_count` (**Número de ventas**): counts distinct `Sale`, `ArchiveSale`, and `LayawayPayoff` transactions **once** each regardless of line count or mixed payments. `ExchangeAdjustment` contributes `0` to `sales_count` (explicitly documented in legend: *"Los ajustes por cambio no suman al conteo de ventas, pero sí se reflejan en ingresos y prendas netas."*).
     - `revenue_cents` (**Ingresos**): sum of `net_revenue_cents` across all bucketed transactions (`Sale` + `ArchiveSale` + `LayawayPayoff` + `ExchangeAdjustment`), reconciling 100% with `total_net_revenue_cents` and CSV export.
     - `units_sold` (**Prendas vendidas**): sum of `net_qty` across all bucketed transactions, reconciling 100% with `total_net_qty` and CSV export.
   - **Approximate archive timestamps**:
     - Include both total bucket metrics and `approx_count` per cell (plus a toggle `"Incluir registros históricos con hora aproximada"` defaulted ON with a clear amber badge/footnote when `approx_timestamp_count > 0`, or OFF-able to inspect strictly exact POS timestamps — both modes reconcile visibly against the filtered `Por venta` list).
     - Any rows with `TimestampPrecision::Missing` are listed in a dedicated `"Sin hora registrada (N)"` footer pill with drill-down so totals never silently diverge from the export.
2. **Pre-adoption interactive HTML mockups (`docs/mockups/pos-ui-study/`)**:
   - Before writing `SalesHeatmap.tsx`, generate two zero-network Spanish HTML options sharing the exact same synthetic fixture dataset (multi-line tickets, mixed payments, same-second sales, repeated folios across 2 stores, paid layaway, exchange adjustment, approximate archive row, empty store, and single-day out-of-range cells):
     - **`heatmap-opcion-a-matriz-compacta.html`** (`HM-A`, conservative refinement): integrated Warm Stone card directly above the `Por venta` table, 3 metric pills, inline cell values, keyboard arrow-key navigation + focus readout bar, and collapsible bottom drill-down drawer showing contributing transactions.
     - **`heatmap-opcion-b-analitica-interactiva.html`** (`HM-B`, modern interactive analytics): split layout with metric KPI tabs, row/column marginal totals, active-hours vs 24h toggle, archive-precision filter pill, hover/focus rich tooltip, and persistent right-hand transaction drill-down panel with quick CSV/copy summary.
   - Pause at the **Heatmap Approval Gate** for the user to choose `HM-A`, `HM-B`, or a hybrid before building `web/components/SalesHeatmap.tsx`.

---

### C. `Semana` Investigation & ISO Week/Year Fix (`web/lib/isoWeek.ts`, `web/components/IsoWeekSelector.tsx`, `SalesReportPanel.tsx`)

1. **Mandatory Windows WebView2 reproduction first**:
   - On a disposable Windows VM build of the current baseline, open **F4 Inventario → Ventas / Reportes → Semana**, record:
     - Exact control rendered by Edge WebView2 for `<input id="report-week-input" type="week">`.
     - Focus behavior, digit typing, arrow keys, backspace, and whether React controlled `onChange` emits `""` or resets segments, plus whether `usePosHotkeys` intercepts any key event.
     - Save before-fix screenshot/notes as evidence.
2. **Pure ISO-8601 week module (`web/lib/isoWeek.ts`)**:
   - `isoWeeksInYear(year: number): 52 | 53` (true ISO rule: Dec 28 is always in the last ISO week of `year`, so check `dateToIsoWeek(year, 12, 28).week`; e.g., `2020 -> 53`, `2021 -> 52`, `2026 -> 53`).
   - `validateIsoWeek(yearText: string, weekText: string): IsoWeekValidation` — strict integer parsing, year `1970..=2100`, week `1..=isoWeeksInYear(year)`, returning specific Spanish error messages (e.g., `"El año 2021 solo tiene 52 semanas ISO (1–52)."`).
   - `isoWeekToLocalRange(year: number, week: number): { startLocal: Date; endLocal: Date; startUtc: string; endUtc: string; labelEs: string }` — exact local Monday `00:00:00.000` inclusive to next local Monday `00:00:00.000` exclusive (e.g., `2025-W01` → `2024-12-30 00:00` local to `2025-01-06 00:00` local), converted via `.toISOString()` so local dates crossing UTC midnight (e.g., Sunday 22:00 UTC-6 = Monday 04:00Z) stay strictly inside the correct local week.
   - `dateToIsoWeek(localDate: Date): { year: number; week: number }` and `stepIsoWeek(year, week, delta: -1 | 1)` for prev/next navigation and calendar date-jump fallback.
3. **Direct-entry `IsoWeekSelector` component (`web/components/IsoWeekSelector.tsx`)**:
   - Replaces raw `<input type="week">` with reliable standard text/numeric inputs immune to WebView2 shadow-DOM quirks:
     - **Año** (`inputMode="numeric"`, `maxLength={4}`, direct keyboard typing & selection).
     - **Semana** (`inputMode="numeric"`, `maxLength={2}`, direct keyboard typing `1`–`52/53`).
     - **`◀` / `▶`** week stepper buttons (`aria-label="Semana anterior"` / `"Semana siguiente"`).
     - **Calendar date-jump button/input** (`Elegir fecha en calendario` using `<input type="date">` synced to `dateToIsoWeek`, giving mouse users a visual picker that works reliably in WebView2 without depending on `type="week"`).
     - Inline resolved Spanish range preview (`Lun 30 dic 2024 – Dom 5 ene 2025`) or clear `role="alert"` validation error.
4. **Request ordering, stale-response & invalid-state handling (`SalesReportPanel.tsx`)**:
   - When `periodType === 'week'` and `IsoWeekValidation` is invalid/incomplete: **clear** `report` (never display stale previous-week totals alongside an invalid input), disable CSV export, and display the inline validation alert.
   - Retain monotonic `reportRequest.current` sequence guard (incremented on every period/store/group/week change) so rapid switching discards out-of-order responses and cancels stale loading spinners.
   - Preserve `Día`, `Mes`, and `Año` filters and existing `onChange` flows intact.

---

### D. Current Inventory Filtering/Grouping & `Color tela` (`core/src/fabric_color.rs`, `core/src/inventory_report.rs`, `native`, `server`, `web`)

1. **Storage & matching design decision**:
   - **Chosen design**: Pure deterministic classifier in `crates/pos-core/src/fabric_color.rs` (`classify_fabric_color(raw_color: Option<&str>) -> FabricColorClassification`), with **no DB migration and no sync protocol change**.
   - **Why**: `products.color` is already a free-text `TEXT` column across SQLite and PostgreSQL (`0001_initial.sql`). A pure classifier in `pos-core` classifies every legacy/migrated and newly created product immediately with zero backfill, zero `SyncEvent` v2 / `disputed_events` surface, and guaranteed parity between PostgreSQL and offline SQLite. (If runtime-editable custom rules are ever needed later, a synced rule table can layer on top of this pure default function without breaking callers.)
2. **`Color tela` classification rules (`core/src/fabric_color.rs`)**:
   - **Normalization**: NFD strip diacritics, lowercase, replace tabs/newlines/hyphens/underscores/slashes/punctuation with spaces, collapse whitespace, trim. Empty/`None` → `"Sin color"`.
   - **Token sets**:
     - `STRETCH_TOKENS`: `str`, `stretch`, `strech`
     - `INDIGO_WASH_TOKENS`: `bleach`, `blich`, `blech`, `blch`, `bleac`, `dirthy`, `dirty`, `dirthi`, `derty`, `suav`, `suavizado`, `suavisado`, `suabisado`, `suvizado`, `stone`, `indigo`
     - `HAND_SAND_TOKENS`: `hs`, `handsand` (and adjacent pair `hand` + `sand`) — recognized as wash modifier (retained in `has_hand_sand: bool` for transparency/diagnostics, never breaks Stretch indigo or Indigo matching!)
     - `BLACK_TOKENS`: `black`, `negro`, `negra`
     - `WHITE_TOKENS`: `white`, `blanco`, `blanca`
     - `OTHER_BASE_COLOR_TOKENS`: `khaki`, `kaki`, `kaqui`, `khaky`, `caqui`, `green`, `verde`, `rojo`, `red`, `cafe`, `marron`, `brown`, `gris`, `gray`, `grey`, `beige`, `vino`, `rosa`, `amarillo`, `naranja`, `morado`, `camel`, `arena`, `mostaza`, `oxido`, `militar`, `crema`, `hueso`, `guinda`, `tinto`, `olivo`, `coral`, `aqua`, `turquesa`, `lila`
   - **Precedence**:
     1. Empty → `"Sin color"`.
     2. Contains `BLACK_TOKENS` → `"Black"`.
     3. Contains `WHITE_TOKENS` → `"White"`.
     4. Contains `STRETCH_TOKENS` AND `INDIGO_WASH_TOKENS` (with or without `HAND_SAND_TOKENS` / `azul` / tone words, and without `OTHER_BASE_COLOR_TOKENS`) → `"Stretch indigo"`. *(Covers `str bleach`, `str dirthy`, `suav str`, `stone str`, and all `HS` versions regardless of token order, e.g., `str bleach hs`, `hs suav str`, `stone str hand sand`.)*
     5. Contains `INDIGO_WASH_TOKENS` (without `STRETCH_TOKENS` and without `OTHER_BASE_COLOR_TOKENS`) → `"Indigo"`. *(Covers `bleach`, `dirthy`, `suavizado`, `suav`, `stone`, plus common migrator typos.)*
     6. Fallback (all other unique colors, including `khaki`, `green`, or non-indigo washed colors like `Khaki Suavizado`) → **own tela** normalized with case/whitespace canonicalization (e.g., `"Khaki"`, `"Green"`, `"Khaki Suavizado"`) so case/whitespace variants fold into one group cleanly.
3. **Unbounded inventory summary query & grouping (`core/src/inventory_report.rs`, `native/commands/inventory.rs`, `server/routes/admin.rs`)**:
   - Remove the `LIMIT 500` ceiling for physical-count summaries by adding a dedicated query returning all active (or filter-selected) inventory rows for the authorized store with:
     - `product_id`, `sku`, `barcode`, `name`, `estilo` (`COALESCE(NULLIF(TRIM(pg.name), ''), base_name)` where `base_name` uses `split_legacy_name_and_size` from `core/src/reports.rs`), `category` (`d.name`), `color`, `color_tela` (from `classify_fabric_color`), `size`, `stock_qty` (`si.quantity`), `apartados_qty`, `reserved_un_deducted_qty`, `available_qty`, `min_stock`, `store_id`, `store_name`.
   - **Groupings (`InventoryGroupBy`)**:
     - `color_tela` (`Color tela`)
     - `color` (`Color`)
     - `estilo` (`Estilo`)
     - `color_size` (`Color + Talla`)
     - `estilo_color_size` (`Estilo + Color + Talla`)
     - `sku_detail` (`Detalle por SKU` — unbounded)
   - **Filters**: `store_id` (store-scoped by `stock_other` / `stock_local`), `color_tela`, `color`, `estilo`, `size`, `category`, `stock_filter` (`all` | `in_stock` | `zero_stock` | `low_stock`), and free-text `search`.
   - **Online + Offline Parity**:
     - Desktop Tauri commands `get_inventory_summary` and `export_inventory_summary_csv` authorize `stock_local` / `stock_other`. When online and querying another store (admin), fetch from Master `GET /api/v1/admin/reports/inventory` (with `restrict_stock`); for own store or offline, run the identical `core/src/inventory_report.rs` aggregator on local SQLite (`offline_fallback` flag accurately set if online cross-store requested while disconnected).
   - **UI (`web/components/InventorySummaryPanel.tsx` in `InventoryView.tsx`)**:
     - Added as subtab **`Conteo / Resumen`** inside `F4 Inventario` (visible whenever `stock_local || stock_other`).
     - Mirror the clean filter/grouping bar + KPI summary cards (`SKUs`, `Existencia física`, `En apartados`, `Disponible para venta`) + sortable grouped table + expandable/drill-down SKU breakdown + CSV export for physical floor counting sheets.

---

### E. Full-App Integrated UI Study & Interactive HTML Decision Hub (`docs/mockups/pos-ui-study/`)

1. **Integrated baseline prerequisite**:
   - Run only **after** Stages 1–3 + Stage 4 reporting (`Por venta`, approved heatmap, `Semana` fix) and inventory `Color tela` summary are committed, built into Windows artifacts, and installed on a disposable Windows VM.
   - Record exact git SHA, build artifact hashes, guest OS/WebView2 version, and distinguish observed behavior from proposed or pending options.
2. **Complete screen, dialog & state coverage matrix**:
   - Audit every reachable view & modal in `apps/pos-desktop/src/`:
     - Setup & recovery (`InitialSetup.tsx`: `fresh`/`staged`/`hardware`, `RecoverConnection`)
     - Auth & accounts (`SessionGate.tsx`, `Accounts.tsx`: `Cuentas`, permission audit, `En revisión` / `disputed_events`)
     - Navigation & global bar (`App.tsx`: `F1`–`F7`, `F9`, `F10`, `F12`, offline/sync badges)
     - `F1 Venta` (`SalesView.tsx`, `CompletionList.tsx`, checkout modal `F12` with `PaymentMethodControl` + `NumericInput`, zero-stock quick-add modal, `F9` `ExchangeModal.tsx`, `F10` reprint)
     - `F2 Clientes` (`ClientsView.tsx`, `LayawayPaymentModal.tsx`, `LayawayDetailModal.tsx` `Ver prendas`, cancel & `Devolver prendas a piso` >60d confirmations, returning-customer claim lookup across closed/returned records)
     - `F3 Productos` (`CatalogView.tsx`, `BarcodeLabelPreview.tsx`, `StockReadout.tsx`)
     - `F4 Inventario` (`InventoryView.tsx`: `Existencias`, `Conteo / Resumen` with `Color tela`, `Por surtir` `RestockQueuePanel.tsx`, `Ventas / Reportes` `SalesReportPanel.tsx` with `Por venta`, `Semana`, heatmap, CSV)
     - `F5 Corte` (`CorteView.tsx` + `Cerrar Corte del Día`)
     - `F6 Configuración` (`ConfigView.tsx`: sync status, `Tamaño de texto` 100%–150%, credentials/server, supervisor PIN, thermal/label printers)
     - `F7 Historial` (`HistoryView.tsx`)
   - Inspect required states across surfaces: empty, loading, long-list, invalid input, permission denied (cashier vs admin), offline, reconnect/sync error/conflict, destructive confirmation, success, and recovery.
3. **Walkthrough matrix**:
   - Roles: **Cajero** and **Administrador**.
   - Input modes: keyboard + barcode scanner simulation, and mouse.
   - Resolutions & scales: **1920×1080** (standard), **1366×768**, **1280×800**, **1280×720**, **1024×768** × text scale **100% through 150%** + common Windows DPI scales (100%, 125%, 150%).
   - Use synthetic fixtures only; separate **observed issues** from **hypotheses requiring operator feedback**; explicitly record untested hardware/data/role combinations.
4. **Deliverables under `docs/mockups/pos-ui-study/`**:
   - `study-report.md`: build provenance, coverage matrix, walkthrough notes, prioritized findings (`ID`, scenario, evidence, severity, affected role, suggested change, tradeoffs, dependencies, measurable validation), and untested gaps.
   - `index.html`: offline zero-network Spanish HTML hub with:
     - Shared Warm Stone design tokens (reusing `docs/mockups/pos-input-products/` conventions), viewport simulator (`1920×1080`–`1024×768`), text scale (`100%`–`150%` + reset), keyboard navigation, and synthetic fixtures.
     - Stable option IDs per decision (`D1-BASE` / `D1-A` / `D1-B`, `D2-...`, including heatmap `HM-A`/`HM-B`, Stage 2 reuse reconciliation, and Stage 3 expired garment return + claim lookup workflow) linking the **current baseline**, **Option A (Refinamiento conservador)**, and **Option B (Rediseño moderno)**.
     - Interactive selection summary allowing the user to pick/combine compatible option IDs or keep baseline, stopping cleanly at user review.

## Ordered tasks

### 1. Reproduce Windows WebView2 `Semana` bug & record baseline evidence
- Run the installed Windows baseline in a disposable VM via `/data/VMs/pos-win-test/scripts/vm.sh`.
- Capture exact `<input type="week">` control rendering, focus/typing behavior, DevTools/event observations, and screenshot/notes for before/after comparison.

### 2. Core reporting engine: enriched `RawSaleLine`, `Por venta`, timezone resolution, heatmap aggregator & CSV (`core`)
- Add `chrono-tz` to `crates/pos-core/Cargo.toml` (verify static CRT compatibility).
- Update `crates/pos-core/src/reports.rs`: add `SaleSourceType`, `TimestampPrecision`, `SalesGroupBy::BySale`, `IndividualSaleRowDto`, `SalesHeatmapDto`, `HeatmapCellDto`, timezone resolver (`tz_name` + `tz_offset_minutes`), deterministic chronological sort, `build_sales_heatmap`, and `sales_report_to_csv` for `BySale` (no PII).
- Add comprehensive unit tests covering multi-line/mixed-payment sales, same-second transactions, repeated folios across stores, archive timestamps (`ArchiveApprox`), missing timestamps, paid layaways, exchange adjustments, DST/UTC-midnight crossings, and exact heatmap-to-CSV reconciliation across all 3 metrics.

### 3. Backend sales queries: PostgreSQL & SQLite parity (`server`, `native`)
- Update `apps/master-server/src/routes/reports.rs` and `apps/pos-desktop/src-tauri/src/commands/reports.rs` 4-branch `UNION ALL` queries to join `stores` and project `tx_id`, `source_type`, `folio`, `store_id`, `store_name`, `occurred_at_utc`, and `is_readonly_archive` (zero customer PII).
- Pass `tz_name` / `tz_offset_minutes` end-to-end on both online (`GET /api/v1/admin/reports/sales`) and offline SQLite paths, preserving strict cashier own-store scoping (`reports_local` vs `reports`) and `offline_fallback` notices.
- Add integration tests in `apps/master-server/tests/integration_tests.rs` and `apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs` asserting 1:1 PG vs SQLite parity across all required fixtures.

### 4. Core `Color tela` classifier & unbounded inventory summary (`core`, `server`, `native`)
- Create `crates/pos-core/src/fabric_color.rs` with NFD/case/whitespace normalization, Indigo / Stretch indigo (including `HS` variants) / Black / White / non-indigo wash protection / own-tela fallback, and thorough unit tests.
- Create `crates/pos-core/src/inventory_report.rs` for filtering, grouping (`color_tela`, `color`, `estilo`, `color_size`, `estilo_color_size`, `sku_detail`), and CSV export.
- Add unbounded `get_inventory_summary` and `export_inventory_summary_csv` in `apps/pos-desktop/src-tauri/src/commands/inventory.rs` (plus `GET /api/v1/admin/reports/inventory` in `apps/master-server/src/routes/admin.rs` with `restrict_stock`) and register commands in `native/src/lib.rs`.
- Add Rust unit & backend tests for every `Color tela` mapping, `>500` SKU counts, `available_qty` vs `stock_qty`, and cashier `stock_local` vs admin `stock_other` isolation.

### 5. Frontend `Semana` fix, `Por venta` view & `Conteo / Resumen` inventory UI (`web`)
- Add `web/lib/isoWeek.ts` and `web/components/IsoWeekSelector.tsx`; integrate into `SalesReportPanel.tsx` with strict ISO-8601 validation (`2020-W53` valid, `2021-W53` invalid, `2025-W01` starting `2024-12-30`), stale-report clearing on invalid input, rapid-switch sequence guarding, and preserved Day/Month/Year filters.
- Extend `web/types/pos.ts`, `web/lib/ipc.ts`, and `SalesReportPanel.tsx` with `Por venta` grouping, pagination (full CSV export), source/archive badges, unambiguous local date/time + offset display, and cashier own-store lock.
- Create `web/components/InventorySummaryPanel.tsx` and wire the `Conteo / Resumen` subtab into `web/components/InventoryView.tsx` (keeping top-bar F-keys strictly consecutive `F1`–`F7`).

### 6. Pre-adoption interactive Spanish HTML heatmap mockups (`study`) — **APPROVAL GATE 1**
- Create `docs/mockups/pos-ui-study/heatmap-opcion-a-matriz-compacta.html`, `heatmap-opcion-b-analitica-interactiva.html`, and initial `docs/mockups/pos-ui-study/index.html` using offline zero-network HTML/CSS/JS, Warm Stone tokens, resolution/text-scale controls, keyboard arrow navigation, hover/focus exact readouts, zero vs out-of-range states, archive timestamp footnote, and transaction drill-down.
- **Stop and present heatmap HTML options to the user for selection before Task 7.**

### 7. Implement selected in-app interactive heatmap (`web`)
- Build `web/components/SalesHeatmap.tsx` matching the user's selected option (`HM-A`, `HM-B`, or hybrid) and integrate it into `SalesReportPanel.tsx` sharing the exact period, grouping source, and authorized store scope.
- Support metric switching (`Número de ventas`, `Ingresos`, `Prendas vendidas`), keyboard grid navigation, hover/focus readouts, zero vs out-of-range cells, archive timestamp notice/filter, and click/Enter drill-down into contributing `Por venta` transactions.

### 8. Automated tests, build & Windows VM end-to-end verification
- Extend `apps/pos-desktop/src/__tests__/reports_and_checkout.test.tsx` and add focused Vitest specs for `isoWeek.ts`, `IsoWeekSelector`, `Por venta`, `SalesHeatmap` (reconciliation, keyboard navigation, drill-down, cashier scope), `InventorySummaryPanel` (`Color tela` + groupings), and consecutive top-bar F-keys (`F1`–`F7`, `F9`, `F10`, `F12`).
- Run all required local verification commands:
  ```sh
  pnpm --dir apps/pos-desktop typecheck
  pnpm --dir apps/pos-desktop test
  pnpm --dir apps/pos-desktop build
  RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core -p pos-desktop -p master-server
  ```
- Push any packaging/workflow/desktop changes needed to build fresh CI Windows artifacts (`POS-LocalTest` / `POS-Production-Kit`) if required, install on a disposable Windows VM via `/data/VMs/pos-win-test/scripts/vm.sh`, verify typing/editing week & year directly in WebView2, check resulting date ranges, `Por venta`, heatmap cells, CSV exports, and `Color tela` inventory counts, and record before/after evidence.

### 9. Full-app integrated UI study & HTML decision hub (`study`) — **STOP GATE 2**
- Run cashier and admin walkthroughs across all reachable views, modals, and states on the installed integrated Windows build at `1920×1080`, `1366×768`, `1280×800`, `1280×720`, and `1024×768` × `100%`–`150%` text scale using synthetic fixtures.
- Reconcile earlier Stage 2 HTML mockup choices (`docs/mockups/pos-input-products/`) and verify Stage 3 expired garment return (`Devolver prendas a piso`) and returning-customer claim lookup (`Ver prendas` / closed search).
- Publish `docs/mockups/pos-ui-study/study-report.md` and complete `docs/mockups/pos-ui-study/index.html` + conservative (`-A`) and modern (`-B`) interactive Spanish HTML option pages for every proposed design decision with stable option IDs, local-only assets, keyboard navigation, and enlarged-text support.
- Verify every HTML file opens locally with zero network dependencies across target scales; record untested combinations; **stop and deliver for user selection without implementing additional UI changes.**

## Verification matrix (1:1 with spec)

| Spec verification requirement | Automated coverage | Installed Windows VM / local review check |
| --- | --- | --- |
| Multi-line & mixed-payment sales, same-second sales, repeated folios at 2 stores, archived tickets, open/paid/cancelled apartados, linked/unlinked exchanges, empty store; UI vs CSV vs SQLite vs PG parity; heatmap cell reconciliation for all 3 metrics; metric/date/store switching, keyboard nav, drill-down, empty periods, cashier scope | `core` unit tests (`reports.rs`) + `server` `integration_tests.rs` + `native` `desktop_backend_tests.rs` + Vitest (`SalesReportPanel`, `SalesHeatmap`) | Verify in installed WebView2 app + exported CSV opened locally; test cashier vs admin store locks online & offline |
| Original `Semana` symptom, failing regression, and fix; Monday 00:00 inclusive, Sunday evening, next Monday excluded, UTC-midnight crossing, valid `2020-W53`, invalid `2021-W53`, `2025-W01` starting `2024-12-30`; rapid period/store switching; all groupings, totals, empty/error states, CSV | Vitest (`isoWeek.ts`, `IsoWeekSelector`, `SalesReportPanel`) + Rust range boundary tests | Record before-fix WebView2 symptom, then type/edit week & year directly in installed WebView2 build; verify range, rows, heatmap & CSV |
| Current inventory filtering/grouping by `color`, `estilo`, `color + talla`, and `Color tela` (Indigo, Stretch indigo + `HS`, Black, White, own-tela fallback, `>500` items, cashier vs admin scope) | `core` unit tests (`fabric_color.rs`, `inventory_report.rs`) + `native`/`server` tests + Vitest (`InventorySummaryPanel`) | Inspect `F4 Inventario → Conteo / Resumen` in Windows VM across all groupings, filters & CSV export |
| Desktop, Rust, sequential F-key bar (`F1`–`F7`, `F9`, `F10`, `F12`) & end-to-end Windows VM checks | `pnpm typecheck`, `pnpm test`, `pnpm build`, `cargo test -p pos-core -p pos-desktop -p master-server` + F-key bar test | Disposable VM run via `/data/VMs/pos-win-test/scripts/vm.sh` recording revision, artifact hashes, guest OS, and before/after evidence |
| Full-app UI study traceability (every screen → walkthrough, every recommendation → HTML options), zero-network local HTML index/variants, keyboard/mouse nav across 5 resolutions & 100%–150% scale, untested gaps documented, no unapproved extras | Automated HTML offline-asset check (no external `http(s)://` URLs) + broken-link check under `docs/mockups/pos-ui-study/` | Open `docs/mockups/pos-ui-study/index.html` and all options locally; inspect keyboard/mouse & 5 viewport sizes × 100%–150% text scale |

## Ready execution prompt

```text
Implement Stage 4 (Individual Sales, Interactive Heatmap, Semana Fix, Inventory Color Tela, and Full-App UI Study) following `/data/Projects/POS/docs/plan/pos-reports-study.md` and `/data/Projects/POS/specs/pos-reports-study-gscv.md`.

Orchestration rules:
- Act as a thin coordinator (<45K context): delegate read-only codebase/fixture lookups to `research` (`flash`) subagents and scoped implementation slices to `self` (`Workspace="inherit"`, concise <=200-word replies).
- Execute in two gated phases so the user reviews standalone HTML mockups before adopting in-app heatmap UI and before any post-study UX changes:

Phase 1 (Reproduce Semana + Backend/Core + Frontend Semana/Por venta/Inventory Color tela + Heatmap HTML Options):
1. Reproduce and record the exact Windows WebView2 `Semana` input symptom on the disposable VM (`/data/VMs/pos-win-test/scripts/vm.sh`) before changing code.
2. `crates/pos-core/Cargo.toml`, `crates/pos-core/src/{lib.rs,reports.rs,fabric_color.rs,inventory_report.rs}`: enrich `RawSaleLine` (tx_id, source_type, folio, store_id, store_name, occurred_at_utc, is_readonly_archive; zero customer PII), add `SalesGroupBy::BySale`, `chrono-tz` local timestamp/weekday/hour resolution, `build_sales_heatmap`, full `BySale` CSV export, deterministic `Color tela` classifier (Indigo, Stretch indigo + HS, Black, White, non-indigo wash protection, own-tela fallback), and unbounded inventory summary aggregator.
3. `apps/master-server/src/routes/{reports.rs,admin.rs}` and `apps/pos-desktop/src-tauri/src/{commands/{reports.rs,inventory.rs,catalog.rs},lib.rs}`: project full transaction fields in both PG and SQLite 4-branch `UNION ALL` queries, wire `tz_name`/`tz_offset_minutes`, add `get_inventory_summary` / `export_inventory_summary_csv` (no `LIMIT 500`), and preserve Stage 1 cashier own-store locks (`reports_local`/`reports`, `stock_local`/`stock_other`).
4. `apps/pos-desktop/src/{lib/isoWeek.ts,lib/ipc.ts,types/pos.ts,styles.css,components/{IsoWeekSelector.tsx,SalesReportPanel.tsx,InventorySummaryPanel.tsx,InventoryView.tsx}}`: replace `<input type="week">` with direct ISO year/week entry + strict ISO-8601 validation + date-jump fallback, add paginated `Por venta` view with full CSV export, and add `Conteo / Resumen` inventory subtab preserving consecutive top-bar F-keys (`F1`–`F7`, `F9`, `F10`, `F12`).
5. Create standalone offline Spanish HTML heatmap options under `/data/Projects/POS/docs/mockups/pos-ui-study/` (`heatmap-opcion-a-matriz-compacta.html`, `heatmap-opcion-b-analitica-interactiva.html`, initial `index.html`) and PAUSE for user approval of the heatmap option.

Phase 2 (After user selects heatmap option):
6. Implement `apps/pos-desktop/src/components/SalesHeatmap.tsx` matching the approved option and integrate into `SalesReportPanel.tsx`.
7. Add/update Vitest and Rust unit/integration tests across `apps/pos-desktop/src/__tests__/`, `crates/pos-core/`, `apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs`, and `apps/master-server/tests/integration_tests.rs`.
8. Run from `/data/Projects/POS`:
   - `pnpm --dir apps/pos-desktop typecheck`
   - `pnpm --dir apps/pos-desktop test`
   - `pnpm --dir apps/pos-desktop build`
   - `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core -p pos-desktop -p master-server` (with isolated `TEST_DATABASE_URL`)
9. Build/verify the integrated Windows app in a disposable VM via `/data/VMs/pos-win-test/scripts/vm.sh` (recording revision, artifact hashes, guest OS, Semana before/after evidence, Por venta/heatmap/CSV parity, and Color tela inventory counts).
10. Execute the full-app integrated UI study across all reachable views/modals/states at 1920x1080, 1366x768, 1280x800, 1280x720, and 1024x768 x 100%-150% text scale, and publish `/data/Projects/POS/docs/mockups/pos-ui-study/{study-report.md,index.html,...}` with offline interactive Spanish HTML conservative (`-A`) and modern (`-B`) options (including Stage 2 reuse and Stage 3 expired return + claim lookup). STOP at review without implementing unapproved UI recommendations.
```
