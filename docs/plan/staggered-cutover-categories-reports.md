# Implementation Plan: Staggered Cutover Reconciliation, Category/Name Normalization & Offline Executive/Production Reports

- **Anchored Spec:** `specs/staggered-cutover-categories-reports-gscv.md`
- **Task Slug:** `staggered-cutover-categories-reports`
- **Stage:** `Mid-Project`

---

## 1. Goal & Architecture Overview

Deliver four tightly integrated capabilities across `pos-core`, `fdb-migrator`, `master-server`, `pos-desktop`, and `tools/production-setup/` without adding new top-level UI tabs or extra steps to the normal store installation workflow:

1. **Staggered 3-Store Satellite Catch-Up (`reconcile-store`)**: Safely ingest newer satellite `PDVDATA.FDB` exports into a live Master PostgreSQL + SQLite deployment—strictly scoped to one satellite `store_id`—appending missing gap sales/cortes/cash movements, replacing only that satellite's stock and layaways/clients, adding brand-new barcodes without ever overwriting Master's existing names/prices, re-exporting that satellite's 3-store SQLite DB, and propagating reconciled gap archives automatically to Master and already-running stores without reinstalling.
2. **Canonical Naming, Taxonomy & 3-Way Origin Classification**: Unify product normalization (`Color + Estilo + Talla`, mapping `cab bomb`/`bomb`/`bombacho` strictly to `Bombacho`), clean shop/workshop taxonomy, and `origin_type` (`manufactured` / `resale` / `service`) in a shared `pos-core` module used by initial migration, staggered catch-up, and an idempotent live-DB migration backfill.
3. **Offline All-Store Consolidated SQLite Reporting & Performance**: Ship all 3 stores' historical `sales_tickets`, `sales_ticket_items`, `store_inventory`, and open `layaways` in every store's `pos-<store_code>.db` (~53 MiB total across ~60.7K tickets / 88.3K items), add `idx_sales_ticket_items_ticket_id` + `idx_sales_ticket_items_product_id` + `idx_sales_tickets_sold_at`, eliminate `julianday(...)` predicates for indexable ISO-8601 range scans, and track per-store sync freshness timestamps.
4. **Executive, Workshop (`Programación`), and 3-Branch Floor Inventory Upgrades**: Upgrade existing `Ventas / Reportes` (`SalesReportPanel`) and `Conteo / Resumen` (`InventorySummaryPanel`) subtabs (zero new top-level tabs in `InventoryView`) with fixed day-of-month weekly buckets (`1–7`, `8–14`, `15–21`, `22–28`, `29–end`), YoY & Jan-1 YTD annual pacing, explicit remaining `$`/daily pace baseline, `Propio / Taller` (`Fabricado + Bastillas`) vs `Reventa`, 1-click WhatsApp Spanish summary, `Programación` line/wash grouping with 3-store stock cover and inline size-curve expansion, and `Todas (C / B / G)` / `Con apartados` / `Sin venta 60+ días` / `Origen` inventory filters.

```mermaid
flowchart LR
  FDB["Newer Satellite PDVDATA.FDB"] -->|"firebird::extract_store (read-only)"| REC["fdb-migrator reconcile-store"]
  REC -->|"1. Additive new barcodes\n2. Gap sales/cortes (DO NOTHING)\n3. Replace satellite stock+layaways\n4. Bump archive_revision"| PG["Master PostgreSQL"]
  REC -->|"Re-export 3-store archive"| SATDB["pos-<satellite>.db (USB)"]
  PG -->|"GET /api/v1/sync/pull (archive_revisions + freshness)\nGET /api/v1/sync/archive-catchup"| SYNC["Live Stores sync_worker"]
  SYNC -->|"Idempotent upsert\n(no reinstall)"| LOCALDB["Live pos-<store>.db (~53 MiB)"]
  LOCALDB -->|"Sargable sold_at + idx_sales_ticket_items_ticket_id"| UI["SalesReportPanel & InventorySummaryPanel\n(Offline + Online)"]
```

---

## 2. Key Design Decisions & Protected Invariants

1. **Protected Migration Code (Read-Only)**: `tools/fdb-migrator/src/firebird.rs` (`extract_firebird_fdb`, `ticket_line_prices` from `87f697f`) and `tools/fdb-migrator/src/reconcile_labels.rs` (`cbfd005`, `e7572f3`) are **never modified**. `reconcile-store` invokes `firebird::extract_store` verbatim.
2. **Real Catalog Edge Cases Verified Against `.linux-pos-test/prices24/`**:
   - **Precedence matters**: `Bastillas Vestidos` (52 `bast*` rows) must match `Servicios > Bastillas` (`service`) *before* `Vestidos`. `Am Cinto Bordado Vaquero` (49 `cinto` rows) must match `Reventa > Cintos` (`resale`) *before* `Vaquero`/`Bordado`.
   - **Misclassifications to fix**: `CAB BOM`/`BOMBACHO` (231 rows, 109 active; `Bomb`, `Bombacho`) -> `Caballero > Bombacho` with `Bombacho` in product names; `Suavizado Stretch Vaquero Moda 36` erroneously under `Caballero > Poliéster` -> `Caballero > Stretch` / `Caballero > Vaquero`; glued tokens (`ASChamarra`, `Damstone`, `33L36`, `L3633`, `Vaquero Stre 42`, `Siavizado`, `Vaqueri`, `Classico`, `Baggi`).
3. **Archive Catch-Up Without Bloating `sync_events`**:
   - Existing live deployments and live stores receiving a staggered catch-up should not replay 30K–60K historical rows through `sync_events`.
   - Instead, Master tracks a monotonic per-store `archive_revision` (in PG `app_settings` key `archive_rev:<store_id>`) and exposes a paginated `GET /api/v1/sync/archive-catchup` endpoint returning compressed/paginated historical `sales_tickets`, `sales_ticket_items`, `store_inventory` snapshot, and open `layaways`/`layaway_items` for a given store.
   - `GET /api/v1/sync/pull` includes additive `archive_revisions` and `store_freshness` metadata. Whenever a live store's local `sync_state['archive_rev:{store_id}']` lags Master (including `0` on pre-existing live DBs), `sync_worker` automatically streams `archive-catchup` in background batches and marks `archive_rev:{store_id}` synced.
4. **Sargable SQLite Date Filtering**:
   - All `sales_tickets.sold_at` timestamps are UTC RFC3339 (`YYYY-MM-DDTHH:MM:SS...Z`). Precomputing `[start - 24h, end + 24h)` in Rust (to preserve `is_readonly_archive` wall-clock recovery tolerance) and querying `st.sold_at >= ?1 AND st.sold_at < ?2` enables SQLite to use `idx_sales_tickets_sold_at` / `idx_sales_tickets_store_sold`, while exact `[start, end)` filtering stays in Rust (`populate_sales`).
5. **Standard Install Workflow Unchanged**:
   - `tools/production-setup/` keeps `1-`, `2-`, `3-` launchers untouched. Adding top-level `Opcional-Actualizar-Sucursal-Rezagada.bat` + `reconcile-staggered-store.ps1` is automatically picked up by the existing `*.bat` / `*.ps1` globs in `.github/workflows/build-windows.yml` (`L295-302`).

---

## 3. Proposed Changes by Dependency Layer

### Layer 1: Shared Schema, Normalization & Core Report Engine (`crates/pos-core`)

#### [NEW] `crates/pos-core/migrations/sqlite/0005_origin_type_indexes_and_freshness.sql`
#### [NEW] `crates/pos-core/migrations/postgres/0005_origin_type_indexes_and_freshness.sql`
- **Columns** (idempotent `ADD COLUMN IF NOT EXISTS` in PG; `ensure_columns` helper in SQLite `db.rs`):
  - `departments.origin_type TEXT NOT NULL DEFAULT 'manufactured' CHECK (origin_type IN ('manufactured', 'resale', 'service'))`
  - `products.origin_type TEXT NULL CHECK (origin_type IS NULL OR origin_type IN ('manufactured', 'resale', 'service'))` (override when non-null; effective origin = `COALESCE(p.origin_type, d.origin_type, 'manufactured')`)
  - `stores.last_sync_at TEXT` (SQLite) / `TIMESTAMPTZ` (PostgreSQL)
- **Indexes** (both SQLite and PostgreSQL):
  - `CREATE INDEX IF NOT EXISTS idx_sales_ticket_items_ticket_id ON sales_ticket_items(ticket_id);`
  - `CREATE INDEX IF NOT EXISTS idx_sales_ticket_items_product_id ON sales_ticket_items(product_id);`
  - `CREATE INDEX IF NOT EXISTS idx_sales_tickets_sold_at ON sales_tickets(sold_at);`
  - `CREATE INDEX IF NOT EXISTS idx_layaways_status_paid_at ON layaways(status, paid_at);`

#### [NEW] `crates/pos-core/src/catalog_normalize.rs`
- Shared deterministic normalization library imported by `crates/pos-core/src/db.rs` (backfill), `tools/fdb-migrator/src/cleanup.rs`, and `tools/fdb-migrator/src/reconcile_store.rs`.
- **Types**:
  - `pub enum OriginType { Manufactured, Resale, Service }` (`snake_case` serde, `as_str()`, `from_str()`).
  - `pub struct NormalizedCatalogItem { pub name: String, pub category: String, pub origin_type: OriginType, pub color: Option<String>, pub size: Option<String>, pub wash_group: String }`.
- **Canonical Taxonomy** (aligned across `pos-core`, `fdb-migrator`, and `apps/pos-desktop/src/lib/categories.ts`):
  - **Servicios (`service`)**: `Servicios > Bastillas`
  - **Caballero (`manufactured`)**: `Caballero > Vaquero`, `Caballero > Bombacho`, `Caballero > Stretch`, `Caballero > L36"`, `Caballero > Gabardina`, `Caballero > Bermuda`, `Caballero > Bordado`, `Caballero > Moda`, `Caballero > Poliéster`
  - **Dama (`manufactured`)**: `Dama > Clásico`, `Dama > Stretch`, `Dama > Campana`, `Dama > Pata de Elefante`, `Dama > Cargo`, `Dama > Gabardina`, `Dama > Bordado`, `Dama > Pescador / Short`, `Dama > Moda`
  - **Infantil Pantalón (`manufactured`)**: `Niño > Pantalón`, `Niña > Pantalón`
  - **Reventa (`resale`)**: `Reventa > Camisas`, `Reventa > Playeras / Polos`, `Reventa > Chamarras`, `Reventa > Blusas`, `Reventa > Vestidos y Faldas`, `Reventa > Infantil Arriba`, `Reventa > Cintos`, `Reventa > Botas`, `Reventa > Accesorios`
- **Classification Precedence (`classify_category_and_origin(raw_name, raw_dept)`)**:
  1. `bastilla` / `bast` -> `("Servicios > Bastillas", Service)`
  2. Resale accessories/footwear/tops (`cinto`, `bota`, `sombrero`, `cartera`, `mochila`, `collar`, `aretes`, `camisa`/`camisola`, `playera`/`polo`, `chamarra`, `blusa`, `vestido`/`falda`, `infantil` tops) -> matching `Reventa > ...` (`Resale`)
  3. Kids pants (`niño`/`niña`/`infantil`/`bebe` + pant/short/campana/skinny) -> `Niño > Pantalón` / `Niña > Pantalón` (`Manufactured`)
  4. Mens/Womens jeans/pants lines:
     - `bomb`/`bom`/`bombacho` -> `Caballero > Bombacho`
     - `l36`/`l 36`/`largo 36` -> `Caballero > L36"`
     - `pata de elefante`/`wide leg`/`elefante` -> `Dama > Pata de Elefante`
     - `campana`/`camp`/`campan` -> `Dama > Campana`
     - `cargo` -> `Dama > Cargo`
     - `pescador`/`short` (dama) -> `Dama > Pescador / Short`; `bermuda`/`ber`/`berm` (caballero) -> `Caballero > Bermuda`
     - `gabardina`/`gab`/`gav` -> `{Caballero|Dama} > Gabardina`
     - `bordado`/`bordad` -> `{Caballero|Dama} > Bordado`
     - `stretch`/`str`/`stre` -> `{Caballero|Dama} > Stretch` (unless specifically `Bombacho`/`L36"`/`Campana`/`Pata de Elefante`/`Cargo` which own their line)
     - `poliéster`/`poliester` (only when actually poliéster and not denim/stretch/vaquero) -> `Caballero > Poliéster`
     - `vaquero`/`vaq`/`clásico`/`classico`/`cintura` -> `Caballero > Vaquero` or `Dama > Clásico`
     - fallback -> `{Caballero|Dama} > Moda`
- **Canonical Word Order (`normalize_product_name`) -> `Color + Estilo + Talla`**:
  - Fix typos/glued tokens (`cab bomb`/`bomb`/`bombacho` -> `Bombacho`, `vaqueri`/`vaq` -> `Vaquero`, `stre`/`str`/`strch` -> `Stretch`, `siavizado`/`suav` -> `Suavizado`, `blich`/`blch` -> `Bleach`, `classico` -> `Clásico`, `baggi` -> `Baggy`, `33L36`/`L3633` -> `L36" 33`, `ASChamarra` -> `Chamarra`, `Damstone` -> `Stone`).
  - Extract trailing or embedded size (`28..60`, `0..25`, `XS..3XL`, `L36"`), extract color/wash prefix (`[HS] [Dark|Global|Acid] <Bleach|Stone|Suavizado|Dirthy|Sky Blue|Black|Indigo|White|Khaki|Beige|...>`), extract style/line (`Vaquero`, `Vaquero Stretch`, `Bombacho`, `L36"`, `Pata de Elefante`, `Campana`, `Cargo`, `Gabardina`, `Bermuda`, `Bordado`, etc.), and reassemble cleanly as **`<Color/Wash> <Estilo> <Talla>`**:
    - `"vaquero stretch stone 32"` -> `"Stone Vaquero Stretch 32"`
    - `"vaquero suavizado stretch 32"` -> `"Suavizado Vaquero Stretch 32"`
    - `"HS Suavizado 12 Oz 40 Vaquero"` -> `"HS Suavizado Vaquero 12 Oz 40"`
    - `"cab bomb stone 34"` / `"HS Suavizado Bomb 12 Oz 32"` -> `"Stone Bombacho 34"` / `"HS Suavizado Bombacho 12 Oz 32"`
    - `"Bleach Vaquero 32"` -> `"Bleach Vaquero 32"`

#### [MODIFY] `crates/pos-core/src/db.rs`
- Register `0005_origin_type_indexes_and_freshness.sql` in both `sqlite::apply_migrations` and `postgres::apply_migrations`.
- Add idempotent `backfill_catalog_normalization_sqlite(conn)` and `backfill_catalog_normalization_postgres(pool)` guarded by `app_settings['catalog_norm_v1_applied'] = '1'`:
  - Renames/merges legacy departments (`CAB BOM`/`BOMBACHO` -> `Caballero > Bombacho`, `Caballero > Clásico / Vaquero` -> `Caballero > Vaquero`, `Caballero > L36` -> `Caballero > L36"`, `Dama > Cintura / Clásico` -> `Dama > Clásico`, `Caballero > Camisa` -> `Reventa > Camisas`, etc.), sets `departments.origin_type`, reclassifies misclassified products (keeping any explicit `products.origin_type` override intact), and normalizes `products.name` to `Color + Estilo + Talla`.

#### [MODIFY] `crates/pos-core/src/fabric_color.rs`
- Add `pub fn extract_wash_group(raw_color: Option<&str>, product_name: &str) -> String` to derive clean workshop wash/color labels (`Bleach`, `HS Bleach`, `Stone`, `HS Stone`, `Dark Stone`, `Suavizado`, `HS Suavizado`, `Dirthy`, `Acid Wash`, `Sky Blue`, `Black`, `Indigo`, `Khaki / Beige`, `Otro`) for `Programación` grouping without breaking existing `classify_fabric_color`.

#### [MODIFY] `crates/pos-core/src/reports.rs`
- Extend `SalesGroupBy` with `Programacion`.
- Add `origin_type: OriginType` to `RawSaleLine` and `SalesReportRowDto`.
- Add new DTOs & pure aggregation helpers:
  - `StoreFreshnessDto { store_id, store_code, store_name, last_sync_at: Option<String>, is_stale: bool }`
  - `FixedWeekBucketDto { bucket_index: u8, label: String ("1–7", "8–14", "15–21", "22–28", "29–30"/"29–31"/"29"), start_day: u32, end_day: u32, current_revenue_cents, current_qty, prior_year_revenue_cents, prior_year_qty, yoy_delta_cents, yoy_pct: Option<f64>, by_branch: Vec<BranchPeriodMetricDto> }`
    - Helper `fixed_month_week_buckets(year: i32, month: u32) -> Vec<(u8, u32, u32, String)>`: generates 4 buckets for 28-day Feb (`1–7`, `8–14`, `15–21`, `22–28`) and 5 buckets for 29/30/31-day months (`29`, `29–30`, `29–31`).
  - `OriginBreakdownDto { propio_taller_revenue_cents, manufactured_revenue_cents, manufactured_qty, service_bastillas_revenue_cents, service_bastillas_qty, resale_revenue_cents, resale_qty }`
    - Invariant: `propio_taller_revenue_cents = manufactured_revenue_cents + service_bastillas_revenue_cents`; manufactured garment counts strictly exclude `OriginType::Service`!
  - `BranchYtdProgressDto { store_id, store_code, store_name, ytd_revenue_cents, ytd_qty, prior_year_full_revenue_cents, prior_year_ytd_revenue_cents, annual_progress_pct: Option<f64>, branch_share_pct: f64, open_layaways_cents: i64 }`
  - `ExecutiveSummaryDto`:
    - `prior_year_period_revenue_cents`, `prior_year_period_qty`, `yoy_revenue_delta_cents`, `yoy_revenue_pct`, `yoy_qty_delta`, `yoy_qty_pct`
    - `ytd_revenue_cents`, `ytd_qty`, `prior_year_full_revenue_cents`, `ytd_annual_progress_pct`
    - `remaining_to_match_prior_cents: i64`, `remaining_days_in_period: u32`, `daily_pace_needed_cents: i64`, `pace_baseline_label: String` (e.g. `"Faltan $42,500 para igualar Dic 2025 · $6,071/día en 7 días restantes"`, or `"Meta superada (+$X vs Dic 2025)"` when `<= 0`)
    - `avg_ticket_cents: i64`, `pieces_per_ticket: f64`
    - `open_layaways_total_cents: i64`
    - `branches: Vec<BranchYtdProgressDto>`
    - `origin_breakdown: OriginBreakdownDto`
    - `weekly_buckets: Vec<FixedWeekBucketDto>`
  - `SizeCurvePointDto { size: String, sold_qty: i64, available_stock_total: i64, by_branch_stock: Vec<BranchStockMiniDto> }`
  - `ProgramacionRowDto { group_key, line_label, wash_label, sold_qty (manufactured only!), sold_revenue_cents, branch_shares: Vec<BranchShareDto>, available_stock_3_stores: i64, by_branch_stock: Vec<BranchStockMiniDto>, weekly_run_rate: f64, weeks_of_cover: Option<f64>, size_curve: Vec<SizeCurvePointDto> }`
  - `format_whatsapp_summary(report: &SalesReportResponseDto, period_label: &str) -> String`: builds the owner's concise Spanish WhatsApp update (period total `$` + `piezas`, YoY `%`, per-branch breakdown & share `%`, `Propio/Taller` vs `Reventa`, `Bastillas`, YTD `%` vs prior year, remaining `$` & daily pace, open layaways `$`).
  - Update `sales_report_to_csv`: include side-by-side 3-store columns (`Carranza`, `Blanco`, `Gómez`, `Total`) when multi-store and `Programación` columns (`Línea`, `Lavado`, `Vendido (pzas)`, `Disponible (3 tiendas)`, `Semanas cobertura`, `Carranza`, `Blanco`, `Gómez`).

#### [MODIFY] `crates/pos-core/src/inventory_report.rs`
- Extend `StockFilter` with `WithLayaways` (`with_layaways`) and `NoSales60Days` (`no_sales_60d`).
- Extend `InventorySummaryQuery` with `origin_filter: Option<OriginType>` and `all_stores: bool` (or `store_id: None` / `Some("__all__")`).
- Extend `InventoryItem` with:
  - `origin_type: OriginType`
  - `last_sold_at: Option<String>`
  - `days_since_last_sale: Option<i64>`
  - `branch_stocks: Vec<BranchInventoryCellDto>` (`store_id`, `store_code`, `store_name`, `stock_qty`, `apartados_qty`, `available_qty`)
  - `has_transfer_gap: bool` (`min_available == 0 && max_available >= 4` across active branches)
- Update `aggregate_inventory`:
  - Support multi-store `Todas (C / B / G)` aggregation (grouping by `product_id` first to compute per-branch `Carranza | Blanco | Gómez | Total`, `has_transfer_gap`, and combined `last_sold_at`, then applying `origin_filter`, `WithLayaways`, `NoSales60Days`, and existing group-by modes).
  - Update `inventory_summary_to_csv` to output side-by-side `Carranza`, `Blanco`, `Gómez`, `Total`, `Apartados`, `Origen`, and `Brecha transferencia` columns when in multi-store mode.

#### [MODIFY] `crates/pos-core/src/sync/protocol.rs`
- Add `origin_type: Option<OriginType>` to `ProductUpsertPayload` and `DepartmentUpsertPayload` (`#[serde(default)]`).
- Add additive metadata to `PullEventsResponse` (`#[serde(default)]`):
  - `archive_revisions: BTreeMap<Uuid, i64>`
  - `store_freshness: Vec<StoreFreshnessDto>`
- Add `ArchiveCatchupResponse` DTO (`store_id`, `archive_revision`, `next_cursor`, `has_more`, `tickets`, `ticket_items`, `store_inventory_snapshot`, `open_layaways`, `open_layaway_items`).

---

### Layer 2: Migrator, Staggered Catch-Up & Optional Windows Launcher (`tools/fdb-migrator`, `tools/production-setup`)

#### [MODIFY] `tools/fdb-migrator/src/cleanup.rs`
- Replace `"Bombacho"` references in `normalize_record`, `category`, and `numeric_size` with `pos_core::catalog_normalize` (`Bombacho`, `Color + Estilo + Talla`, clean taxonomy, `origin_type`).
- Ensure `cleanup::propose` and `cleanup::approved` populate `origin_type` on departments/products and pass through real-world edge cases cleanly.

#### [MODIFY] `tools/fdb-migrator/src/loader.rs`
- Populate `departments.origin_type` and `products.origin_type` in `load_postgres` and `export_store_sqlite`.
- Set `stores.last_sync_at` during export and seed `app_settings['archive_rev:<store_id>'] = '1'` in PG and `sync_state['archive_rev:<store_id>'] = '1'` in exported SQLite.
- **3-Store Offline Archive in `export_store_sqlite`**:
  - Export **all 3 stores'** `store_inventory`, `sales_tickets`, `sales_ticket_items`, `sales_mixed_payments`, and open `layaways` + `layaway_items` into every `pos-<store_code>.db` (keeping `cortes`, `cash_movements`, `inventory_movements`, `clients`, and closed/paid `layaways` scoped to `target_store_id` or read-only archived where needed for sales reports—specifically export `paid` layaways + their `layaway_items` for all 3 stores too so `LayawayPayoff` revenue matches Master!).
  - Mark non-local stores' exported `sales_tickets` / `layaways` with `is_readonly_archive = 1` (or keep original flag on sales tickets while `store_id != target_store_id` naturally scopes writes to `active_store_id`).

#### [NEW] `tools/fdb-migrator/src/reconcile_store.rs`
#### [MODIFY] `tools/fdb-migrator/src/main.rs`
- Add CLI subcommand `reconcile-store`:
  ```text
  fdb-migrator reconcile-store
    --store-code <blanco|gomez|carranza>
    --fdb <path/to/PDVDATA.FDB>
    --postgres-url <postgres://...>
    [--export-sqlite-dir <dir>]
    [--server-url <https://...>]
    [--dry-run]
    [--allow-master]
  ```
- **Execution pipeline**:
  1. Look up target store in PG `stores` by `code`. Fail if not found or if `role == 'master' && !allow_master`.
  2. Call `firebird::extract_store(&fdb, &store_code, rank, Some(&store.name))` (**read-only** against `firebird.rs`, preserving `87f697f` `ticket_line_prices`).
  3. Normalize extracted catalog records with `pos_core::catalog_normalize` (`Color + Estilo + Talla`, `Bombacho`, clean taxonomy, `origin_type`).
  4. **Dry-run / Diff Summary** (printed to stdout & written to `reconcile-report-<store_code>.json`): counts of new barcodes to add, existing barcodes preserved untouched, gap `sales_tickets` / `sales_ticket_items` / `cortes` / `cash_movements` to append, `store_inventory` rows changing (with net unit delta), and `layaways` / `clients` to replace. Stop here if `--dry-run`.
  5. **Atomic PG Transaction**:
     - Insert missing `departments` (`ON CONFLICT (name) DO NOTHING`).
     - Insert ONLY brand-new `products` whose barcode is not in `products` (`ON CONFLICT (barcode) DO NOTHING`) — **never** `DO UPDATE` existing `name`, `price_cents`, `wholesale_cents`, or `department_id`.
     - Append missing `sales_tickets`, `sales_ticket_items`, `sales_mixed_payments`, `cortes`, `cash_movements` using `loader::deterministic_uuid` + `ON CONFLICT ... DO NOTHING` (strictly `store_id = target_store_id`).
     - Diff current PG `store_inventory WHERE store_id = $target` vs newer FDB quantities; upsert `store_inventory` strictly for `target_store_id`, recording `inventory_movements` (`reason = 'master_adjustment'`) for non-zero deltas using deterministic `event_id`s.
     - Replace `layaway_payments`, `layaway_items`, `layaways`, and `clients` strictly `WHERE store_id = $target_store_id` from the newer FDB snapshot (`stock_already_deducted = true`, applying expired layaway rules).
     - Increment `app_settings['archive_rev:<target_store_id>']` and update `stores.last_sync_at = NOW() WHERE id = $target_store_id`.
  6. **Re-Export Target Satellite SQLite** (when `--export-sqlite-dir` provided):
     - Build fresh `pos-<store_code>.db` directly from Master PG (all 3 stores' `sales_tickets`, `sales_ticket_items`, `sales_mixed_payments`, `store_inventory`, `layaways`/`layaway_items`, plus full catalog & target store's `cortes`/`cash_movements`/`clients`/`app_settings`/`sync_state`), writing `store-credentials-<store_code>.json` if needed without rotating an existing active store token unless explicitly requested! (Preserve existing `api_token_hash` so already-configured satellites keep authenticating.)

#### [NEW] `tools/production-setup/Opcional-Actualizar-Sucursal-Rezagada.bat`
#### [NEW] `tools/production-setup/reconcile-staggered-store.ps1`
- Optional standalone launcher (does **not** touch `1-`, `2-`, `3-` normal setup scripts).
- Reuses the exact `Resolve-Migrator`, `Ensure-FirebirdWin32Dlls`, and `OpenFileDialog` conventions from `prepare-production-migration.ps1`.
- Auto-discovers `DATABASE_URL` and `PUBLIC_BASE_URL` from Machine env or `HKLM:\SYSTEM\CurrentControlSet\Services\*\Environment` (prompting only if absent), runs `--dry-run` first, prints summary in Spanish, asks explicit `S/N` confirmation, executes `fdb-migrator.exe reconcile-store`, and outputs the updated `pos-<store>.db` into `C:\POS\usb-bundles\<store>\`.
- Commit & push to `origin/main` upon completion so GitHub Actions builds fresh `POS-Production-Kit` (per `AGENTS.md`).

---

### Layer 3: Master Server & Desktop Backend (`apps/master-server`, `apps/pos-desktop/src-tauri`)

#### [MODIFY] `apps/master-server/src/routes/sync.rs` & `apps/master-server/src/routes/mod.rs`
- Update `POST /api/v1/sync/push` and `GET /api/v1/sync/pull` to update `stores.last_sync_at = NOW() WHERE id = $auth.store_id`.
- Include `archive_revisions` (read from `app_settings WHERE key LIKE 'archive_rev:%'`) and `store_freshness` (from `stores`) in `PullEventsResponse`.
- Add `GET /api/v1/sync/archive-catchup` (`AuthenticatedStore`):
  - Query: `target_store_id: Uuid`, `cursor_sold_at?: DateTime<Utc>`, `cursor_ticket_id?: Uuid`, `limit?: i64 (default 500, max 2000)`, `include_snapshot: bool`.
  - Returns deterministic keyset-paginated `sales_tickets` + `sales_ticket_items` + `sales_mixed_payments` for `target_store_id` (and on the final/snapshot page, current `store_inventory` + `open`/`paid` `layaways` & `layaway_items` for `target_store_id`, plus `archive_revision`).

#### [MODIFY] `apps/master-server/src/routes/reports.rs` & `apps/master-server/src/routes/admin.rs`
- **`GET /api/v1/admin/reports/sales`**:
  - Select `COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type` in all 4 `UNION ALL` branches.
  - Fetch auxiliary datasets in parallel within the handler when building `SalesReportResponseDto`:
    1. Prior-year comparison lines (`[start - 1y, end - 1y)`) for YoY & fixed weekly buckets.
    2. Jan-1 YTD lines (`[Jan 1 current_year, end_of_selected_period)`) and prior-year full annual totals (`[Jan 1 prior_year, Jan 1 current_year)`) aggregated per branch (compact SQL `GROUP BY store_id`, fast!).
    3. Open layaways `$` pipeline per branch (`SELECT store_id, COALESCE(SUM(remaining_cents), 0) FROM layaways WHERE status = 'open' GROUP BY store_id`).
    4. When `group_by == Programacion`, current 3-store available stock by `(category, wash_group, size, store_id)` to compute `available_stock_3_stores`, `weeks_of_cover`, and `size_curve`.
    5. `store_freshness` from `stores`.
  - Populate `executive_summary`, `programacion_rows`, `store_freshness`, and `whatsapp_summary_text` via `pos_core::reports`.
- **`GET /api/v1/admin/reports/inventory`**:
  - Support `store_id = None` (when `account.allows("stock_other")`) to return all active stores' rows for `Todas (C / B / G)`.
  - Join `COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type` and `last_sale` subquery (`SELECT sti.product_id, MAX(st.sold_at) AS last_sold_at FROM sales_ticket_items sti JOIN sales_tickets st ON st.id = sti.ticket_id WHERE st.status = 'completed' GROUP BY sti.product_id`) — indexed via `idx_sales_ticket_items_product_id`!

#### [MODIFY] `apps/pos-desktop/src-tauri/src/sync_worker.rs`
- On every `sync/pull`:
  - Upsert `stores.last_sync_at` in local SQLite from `pull_body.store_freshness` (and update active store's `last_sync_at = now`).
  - Compare `pull_body.archive_revisions` against local `sync_state['archive_rev:{store_id}']` (default `0`). For any store where `master_rev > local_rev` (or `local_rev == 0` on first upgrade of an existing live DB), stream `GET /api/v1/sync/archive-catchup` in bounded pages, apply in short SQLite transactions (`INSERT OR IGNORE` for `sales_tickets`/`sales_ticket_items`/`sales_mixed_payments`, upsert for other-store `store_inventory` & `layaways`/`layaway_items`), and write `sync_state['archive_rev:{store_id}'] = master_rev`.
  - Ensure `LayawayOpened` / `LayawayPaymentRecorded` / `LayawayCancelled` pull events also keep lightweight remote `layaways` / `layaway_items` rows in sync (or update `remaining_cents`/`status` for remote stores) so offline `Con apartados` and open-layaways `$` pipeline remain accurate!

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/reports.rs`
- **Replace `julianday(...)` with sargable ISO-8601 bounds** in `query_sales_report_sqlite`:
  - Precompute `padded_start = (start_dt - Duration::hours(24)).to_rfc3339_opts(SecondsFormat::Millis, true)` and `padded_end = (end_dt + Duration::hours(24)).to_rfc3339_opts(SecondsFormat::Millis, true)`.
  - Query `WHERE st.status = 'completed' AND st.sold_at >= ?1 AND st.sold_at < ?2 AND (?3 IS NULL OR st.store_id = ?3)` (and same sargable bounds on `l.paid_at` / `ex.created_at` / `im.created_at`).
  - Select `COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type`.
- **Enable Offline & Historical Multi-Store SQLite Consolidation in `get_sales_report_with_timezone`**:
  - When `account.allows("reports")`:
    - Preserve requested `store_id` (`None` = all 3 stores!) even when `session_offline` or on Master HTTP fallback—**remove** the hardcoded `Some(&local_store)` override in fallback!
    - For **closed historical periods** (`end_dt < local_today_start_utc`) when local SQLite has all active stores' archive revisions synced, serve directly from local SQLite (~15–30 ms) without waiting on Master, attaching accurate `store_freshness` metadata.
    - For current/open periods, attempt Master HTTP first when online; fall back seamlessly to local all-store SQLite when offline or unreachable, setting `offline_fallback = true` and `store_freshness` with stale warnings.
  - Populate identical `executive_summary`, `programacion_rows`, `store_freshness`, and `whatsapp_summary_text` from SQLite queries (matching Master PG logic 1:1).

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/inventory.rs`
- Update `query_inventory_summary_sqlite` and `inventory_summary_authorized`:
  - Support `query.store_id == None` (`Todas (C / B / G)`) when `account.allows("stock_other")`, querying all active stores from local SQLite when offline (or Master when online, falling back to local all-store SQLite instead of forcing single-store).
  - Select `COALESCE(p.origin_type, d.origin_type, 'manufactured') AS origin_type` and `last_sold_at` (via `idx_sales_ticket_items_product_id`).
  - Pass `origin_filter` and new `StockFilter` variants (`with_layaways`, `no_sales_60d`) through to `pos_core::inventory_report::aggregate_inventory`.

---

### Layer 4: Desktop UI & Category Taxonomy (`apps/pos-desktop/src`)

#### [MODIFY] `apps/pos-desktop/src/lib/categories.ts`
- Update `DEPARTMENTS` and `CATEGORY_PATHS` to the canonical taxonomy (`Caballero > Vaquero`, `Caballero > Bombacho`, `Caballero > Stretch`, `Caballero > L36"`, `Caballero > Gabardina`, `Caballero > Bermuda`, `Caballero > Bordado`, `Caballero > Moda`, `Caballero > Poliéster`, `Dama > Clásico`, `Dama > Stretch`, `Dama > Campana`, `Dama > Pata de Elefante`, `Dama > Cargo`, `Dama > Gabardina`, `Dama > Bordado`, `Dama > Pescador / Short`, `Dama > Moda`, `Niño > Pantalón`, `Niña > Pantalón`, `Reventa > ...`, `Servicios > Bastillas`).
- Export `ORIGIN_BY_CATEGORY` helper so `CatalogView.tsx` shows the default `Origen` (`Fabricado / Reventa / Servicios`) and allows an optional per-product override without breaking existing form validation.

#### [MODIFY] `apps/pos-desktop/src/types/pos.ts` & `apps/pos-desktop/src/lib/ipc.ts`
- Add TypeScript types for `OriginType`, `StoreFreshnessDto`, `FixedWeekBucketDto`, `ExecutiveSummaryDto`, `OriginBreakdownDto`, `ProgramacionRowDto`, `SizeCurvePointDto`, `BranchInventoryCellDto`, `'programacion'` in `SalesGroupBy`, `'with_layaways' | 'no_sales_60d'` in `StockFilter`, and `originFilter` / `allStores` in `InventorySummaryQuery`.

#### [MODIFY] `apps/pos-desktop/src/components/SalesReportPanel.tsx`
- **Zero new top-level tabs** (confirmed against read-only `InventoryView.tsx`).
- **Freshness Header**: Compact status bar displaying `Actualizado: Carranza (hace 2 min) · Blanco (hace 5 min) · Gómez (hace 3 h ⚠️)` from `report.storeFreshness`.
- **Action Bar Upgrades**: Add 1-click **"Copiar resumen para WhatsApp"** button (copies `report.whatsappSummaryText` via `navigator.clipboard.writeText` with toast confirmation) and **"Imprimir"** button (`window.print()` with clean print stylesheet), alongside existing `Actualizar` and `Exportar CSV` (side-by-side 3-store columns).
- **Executive KPI & Pacing Strip** (replaces/upgrades existing 3-card strip cleanly):
  - `Venta neta` & `Piezas netas` with green/red YoY variance (`+$X / +Y%` vs año anterior).
  - `Propio / Taller` (`Fabricado + Bastillas` `$` & `piezas`, showing `Bastillas` breakdown inline) vs `Reventa` (`$` & `piezas`).
  - `Ticket promedio` & `Piezas / ticket`, plus `Apartados abiertos ($)` pipeline.
  - **YTD & Pace Banner**: Jan-1 YTD cumulative & annual progress `%` vs prior-year full total (global + per branch with branch share `%`), plus explicit baseline pace string (`"Faltan $X para igualar Dic YYYY · $Y/día en N días restantes"`).
- **Fixed Day-of-Month Weekly Buckets Table** (shown in `Mes` view, cleanly integrated above/alongside main breakdown): rows `1–7`, `8–14`, `15–21`, `22–28`, `29–end` with current `$`/`pzas`, prior year `$`/`pzas`, green/red YoY `%` & `$` delta, and branch split.
- **`Programación` Grouping Preset**: Add `'programacion'` (`Programación (Taller)`) to `#report-groupby-select`. Renders Line/Wash subtotals, manufactured `piezas` (excluding `Bastillas`), branch `%` share, `Disponible (3 tiendas)`, `Semanas de cobertura`, and click-to-expand inline size-curve row (`28..42` / active sizes showing `Vendido / Disponible` per size).

#### [MODIFY] `apps/pos-desktop/src/components/InventorySummaryPanel.tsx`
- **`Sucursal` Dropdown**: Add `Todas (C / B / G)` option (`value=""`) when `otherStock` grant is present. When selected, main table and SKU drill-down display side-by-side `Carranza | Blanco | Gómez | Total` columns, highlighting rows where one branch has `0` and another has `>= 4` (`Brecha traspaso`).
- **`Existencias` Dropdown**: Add `Con apartados` (`with_layaways`) and `Sin venta 60+ días` (`no_sales_60d`).
- **`Origen` Dropdown**: Add `Origen` filter (`Todos`, `Fabricado`, `Reventa`, `Servicios`) directly in the existing filter row; carried into CSV export and print view.
- Add **"Imprimir"** button beside `Exportar CSV`.

#### [READ-ONLY VERIFY] `apps/pos-desktop/src/components/InventoryView.tsx`
- Verify the 4-tab structure (`Existencias`, `Conteo / Resumen`, `Por surtir`, `Ventas / Reportes`) and top-bar F-keys remain completely unchanged.

---

## 4. Implementation Sequence

1. **Phase 1 — `pos-core` Migration `0005`, `catalog_normalize`, & Unit Tests**: Implement `0005` SQLite/PG migrations, `catalog_normalize.rs` (verified against `.linux-pos-test/prices24/` edge cases), idempotent backfill, `fabric_color::extract_wash_group`, and new `reports.rs` / `inventory_report.rs` / `sync/protocol.rs` DTOs & pure aggregators.
2. **Phase 2 — `fdb-migrator` Updates & `reconcile-store` + Optional Launcher**: Wire `catalog_normalize` into `cleanup.rs`, upgrade `export_store_sqlite` to 3-store archive, implement `reconcile_store.rs` + CLI subcommand, add `Opcional-Actualizar-Sucursal-Rezagada.bat` + `reconcile-staggered-store.ps1`.
3. **Phase 3 — Master Server & Desktop Tauri Backend**: Implement `archive-catchup`, freshness tracking, sargable SQLite report queries, offline multi-store consolidated reports, and 3-branch / `Con apartados` / `Sin venta 60+ días` / `Origen` inventory summary queries.
4. **Phase 4 — Desktop UI & End-to-End Verification**: Update `categories.ts`, `types/pos.ts`, `ipc.ts`, `SalesReportPanel.tsx`, `InventorySummaryPanel.tsx`, and Vitest suites; run full workspace Rust + UI checks, EXPLAIN QUERY PLAN check, and Windows VM verification for the new launcher & installer artifacts.

---

## 5. Verification Plan

### Automated Tests (Rust + Vitest)
- **Full Rust Workspace (with disposable PostgreSQL)**:
  ```bash
  tools/test-workspace.sh
  ```
  - **Staggered Catch-Up Replay Test (`fdb-migrator` integration test)**: Seed Master PG + SQLite from initial 3-store fixture -> record live Master sales + price/name edits + Store 3 sales -> run `reconcile-store` with newer Store 2 FDB containing gap sales (`87f697f` prices), stock deltas, layaway changes, new barcode, and conflicting name/price on an existing barcode -> run `reconcile-store` a second time -> assert: (a) zero duplicate tickets/items on re-run, (b) Master & Store 3 data + Master existing names/prices untouched, (c) Store 2 gap sales, stock, layaways, and new barcode present in Master PG, re-exported Store 2 SQLite, and propagated via `archive-catchup` into Store 1/3 SQLite.
  - **Catalog Normalization & Backfill Tests (`pos-core`)**: Assert `Bleach Vaquero`, `vaquero stretch stone 32`, `vaquero suavizado stretch 32`, `cab bomb`, `HS Suavizado Bomb 12 Oz 32`, `Bastillas Vestidos`, `Am Cinto Bordado Vaquero`, and `Suavizado Stretch Vaquero Moda 36` normalize deterministically to `Color + Estilo + Talla`, `Bombacho`, accurate taxonomy, `origin_type` defaults + DB override precedence, and `Bastillas` excluded from manufactured `piezas` while included in `Propio / Taller` revenue.
  - **Fixed Weekly Buckets, YTD, WhatsApp & Programación Tests (`pos-core`)**: Cover 28/29/30/31-day months (`1–7`, `8–14`, `15–21`, `22–28`, `29–end`), YoY delta/`%`, Jan-1 YTD vs prior-year full total, explicit pace baseline string, WhatsApp formatter, `Programación` subtotals + stock cover + size curve, and `Todas (C / B / G)` 0-vs-4+ transfer-gap highlighting + `Con apartados` + `Sin venta 60+ días` + `Origen`.
  - **Offline Consolidated Report & `EXPLAIN QUERY PLAN` Test (`pos-desktop` Rust tests)**: With no Master server, query 3-store SQLite DB for current + prior year; assert all 3 branches aggregate accurately with freshness metadata, and assert `EXPLAIN QUERY PLAN` reports `idx_sales_ticket_items_ticket_id` and `idx_sales_tickets_sold_at` (no `SCAN sales_ticket_items`).
- **Desktop UI Typecheck, Tests & Build**:
  ```bash
  cd apps/pos-desktop && pnpm typecheck && pnpm test && pnpm build
  ```
  - Assert `InventoryView` still renders exactly the 4 existing subtabs (zero new tabs) and consecutive F-keys.
  - Test `SalesReportPanel` (freshness header, fixed weekly buckets, YoY green/red badges, YTD/pace banner, 1-click WhatsApp copy, `Programación` + inline expandable size-curve row, CSV/print) and `InventorySummaryPanel` (`Todas (C / B / G)` 0-vs-4+ highlight, `Con apartados`, `Sin venta 60+ días`, `Origen`).

### Manual & Windows VM Verification
1. **Normal Install Regression Check**: Confirm `1-Capturar-Hardware-Tienda.bat`, `2-Preparar-Migracion-3-Tiendas.bat`, and `3-Instalar-Servidor-Master.bat` are untouched and require zero extra steps.
2. **Real Catalog Spot-Check (Read-Only)**: Run normalization preview on a disposable copy in a new `.linux-pos-test/` session (never mutating originals under `~/Downloads/` or existing sessions) and verify zero `Bombacho`, accurate `Bastillas`/`Cintos`/`Vaquero` classifications, and query latency ~15–30 ms across all 60.7K tickets.
3. **Windows 10 LTSC 2021 VM Verification**: After pushing `origin/main` so GitHub Actions builds fresh `POS-Production-Kit`, verify `Opcional-Actualizar-Sucursal-Rezagada.bat` + offline 3-store reports in a thin qcow2 overlay of `/data/VMs/pos-win-test` (and remove the overlay after recording evidence).
