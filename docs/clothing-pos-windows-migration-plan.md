# Implementation Plan: Lightweight Windows Clothing POS & 3-Store Migration

> **Spec Anchors:** [clothing-pos-windows-migration-gscv.md](file:///home/seriouself4/Data/Projects/POS/specs/clothing-pos-windows-migration-gscv.md) · [firebird-15-schema-spike.md](file:///home/seriouself4/Data/Projects/POS/specs/firebird-15-schema-spike.md)  
> **UI Reference Inspected:** `/home/seriouself4/Downloads/2026-12-13 14-47-56.mp4` (*Abarrotes Punto de Venta* v2.x layout, Spanish labels, and keyboard workflow)  
> **Repo Mirror Copy:** [docs/clothing-pos-windows-migration-plan.md](file:///home/seriouself4/Data/Projects/POS/docs/clothing-pos-windows-migration-plan.md)

## Goal Description

Build a lightweight, keyboard-first Windows 10/11 POS tailored for 3 clothing stores that preserves the familiar ergonomics, Spanish labels, and hotkeys of *Abarrotes Punto de Venta* (eleventa v2.x), eliminates legacy Firebird 1.5 instability with an **offline-first per-store SQLite + Master PostgreSQL sync architecture** over Tailscale VPN, and delivers a safe 3-store cutover via:

1. **`crates/pos-core/`** — Shared Rust domain rules, exact `i64` centavos money arithmetic, SQLite & PostgreSQL schemas, sync protocol, ESC/POS receipt engine, and Ed25519-signed `store-profile.json` verification.
2. **`apps/master-server/`** — Rust (`axum`) + PostgreSQL sync API over Tailscale, Master-only inventory authority enforcer, signed Tauri auto-updater server, and daily encrypted local + Google Drive cloud-synced off-site backup service hosted on the Master store PC.
3. **`apps/pos-desktop/`** — Tauri v2 (Rust + React/TypeScript) Windows 10/11 desktop POS with *Abarrotes PDV* keyboard parity (`F1`–`F4`, `F5`–`F8`, `F10`–`F12`, `INS`, `CTRL+P`, `DEL`, `ESC`) plus clothing workflows (**Exchanges/`Cambios`** with PIN-gated no-receipt mode, **Layaways/`Apartados`** with stock-on-payoff, read-only `Apartados: N` count, auto client deletion & `>60d` alerts, **Size/Color variants**, **Promotions/Discounts**).
4. **`tools/fdb-migrator/`** — Two-phase (`inspect` -> human-reviewable CSV/JSON manifest -> `apply`) Firebird 1.5 (ODS 10.1 / Win32 x86 `Implementation ID = 16`) 3-store migrator with `CP1252` decoding, dual-epoch auto-detection (v2.x vs v4/v5), most-recently-sold barcode deduplication, customer pruning, and read-only historical archive loading.
5. **`tools/store-port-wizard/`** — Standalone zero-install portable Windows CLI/wizard that discovers legacy *Abarrotes PDV*/*eleventa* Registry + `.ini`/`.cfg`/`.xml` hardware/ticket settings, enumerates Win32 printers/COM/USB ports/scanners, runs live interactive print/drawer/scan checks, and exports a signed `store-profile.json` imported in 1 click by `pos-desktop`.

```mermaid
flowchart LR
    subgraph MasterPC["Master Store PC (Windows 10/11 + Tailscale)"]
        MPOS["pos-desktop (Master Role)\nLocal SQLite WAL"]
        MAPI["master-server (axum)\nSync API + Signed Updater"]
        PG[("PostgreSQL 16\nAuthoritative Store")]
        BK["Daily Encrypted Backup\nLocal + Google Drive Sync"]
        MPOS <-->|"Loopback HTTPS/HTTP"| MAPI
        MAPI <--> PG
        PG --> BK
    end

    subgraph Sat2["Satellite Store 2 PC"]
        SPOS2["pos-desktop (Satellite Role)\nLocal SQLite WAL"]
        HW2["ESC/POS Printer + Drawer\nHID/COM Barcode Scanner"]
        SPOS2 <--> HW2
    end

    subgraph Sat3["Satellite Store 3 PC"]
        SPOS3["pos-desktop (Satellite Role)\nLocal SQLite WAL"]
        HW3["ESC/POS Printer + Drawer\nHID/COM Barcode Scanner"]
        SPOS3 <--> HW3
    end

    SPOS2 <-->|"Tailscale Outbox Push / Seq Pull\n+ Signed Auto-Updates"| MAPI
    SPOS3 <-->|"Tailscale Outbox Push / Seq Pull\n+ Signed Auto-Updates"| MAPI
```

---

## User Review Required

> [!IMPORTANT]
> **Ready for Final Sign-Off to Start Phase 0:** All architectural and workflow questions have been resolved below. Please review this updated plan and confirm when you are ready to begin Phase 0 (local Arch Linux toolchain/git bootstrap and workspace scaffolding).

## Confirmed Design Decisions

1. **Delta-Based Inventory Sync (Offline-Safe Convergence):** Inventory changes sync as idempotent signed delta events (`inventory_movements` with UUID `event_id`: `-qty` for sales/layaway payoffs, `+qty`/`-qty` for exchanges, `±delta` for Master-only manual adjustments) rather than absolute snapshots, ensuring offline satellite sales and Master adjustments converge cleanly.
2. **Flat SKU Compatibility + Optional Variant Grouping:** Every sellable barcode is a first-class row in `products` with optional `group_id`, `size` (`Talla`), and `color` (`Color`) columns, preserving zero-friction scanning for all `3,001` migrated flat SKUs while supporting grouped clothing style/size/color matrices for new items in `F3 Productos`.
3. **Atomic Client Deletion on Layaway Payoff (`client_name_snapshot`):** When a layaway reaches `$0.00` balance (and no other open layaways exist for that client), the `clients` row is deleted atomically in the same transaction as stock deduction, while `client_name_snapshot` is preserved on `layaways` so historical cortes and ticket reprints stay intact without dangling foreign keys.
4. **PIN-Gated No-Receipt Exchanges (`Cambio`):** Exchanges linked to an original ticket proceed normally; no-receipt exchanges (direct barcode scan of a returned garment without an original ticket) **must** be authorized with a valid admin/authorized cashier PIN before completion (`exchanges.no_receipt = true`, `pin_authorized_by` recorded).
5. **Read-Only Layaway Reservation Visibility (`Apartados: N`):** Official inventory (`store_inventory.quantity`) never decrements until final payment, while the UI displays a derived read-only `Apartados: N` count (sum of open `layaway_items.quantity` for that store/product) alongside `Existencia` in `F1 Ventas`, `F3 Productos`, and `F4 Inventario`.
6. **Tailscale VPN Transport & Authentication:** All store-to-Master sync and auto-update traffic runs over **Tailscale** (Tailscale MagicDNS / `100.x.y.z` interface) with per-store Bearer tokens and optional HTTPS via `tailscale cert`.
7. **Encrypted Local + Google Drive Cloud-Synced Off-Site Backups:** Daily `pg_dump` archives encrypted via `age`/AES-256-GCM + SHA-256 checksum manifest are written atomically to a local backup folder and replicated to a **Google Drive for Desktop** local cloud-synced folder on the Master Windows PC (with optional `rclone` fallback), retaining a 30-day rotation.
8. **Phase 0 Arch Linux Toolchain & Git Bootstrap:** Phase 0 runs `git init` in `/home/seriouself4/Data/Projects/POS` and installs/configures `rustup` (stable + `x86_64-pc-windows-msvc` / `i686-pc-windows-msvc`), `nodejs` + `pnpm`, local `postgresql` (16+) for integration tests, and `age`/`zstd` alongside the already-installed `webkit2gtk-4.1`, `gtk3`, and `wine`.

---

## Proposed Changes

Implementation is ordered in 7 dependency-respecting phases. Each phase produces runnable, tested code before advancing.

---

### Phase 0: Workspace Bootstrap, Git & Windows CI Foundation

Initialize the local Arch Linux development environment, git repository, Rust/Node workspace, local PostgreSQL 16+ test instance, and GitHub Actions Windows cross-compilation pipeline (so Windows `.msi`/`.exe` artifacts and the `i686-pc-windows-msvc` Firebird reader compile reproducibly even while primary development runs on Arch Linux).

#### Local Arch Linux Dev Toolchain & Repository Setup
- Initialize git in `/home/seriouself4/Data/Projects/POS` (`git init`) before scaffolding files.
- Install and configure missing dev packages alongside the already-installed `webkit2gtk-4.1`, `gtk3`, and `wine`:
  - `rustup` with stable toolchain + `x86_64-pc-windows-msvc` and `i686-pc-windows-msvc` targets.
  - `nodejs` + `pnpm`.
  - Local `postgresql` (16+) cluster for Master server & migration integration tests.
  - `age` and `zstd` for backup encryption/compression verification.

#### [NEW] [Cargo.toml](file:///home/seriouself4/Data/Projects/POS/Cargo.toml)
Workspace manifest uniting all 5 Rust members (`crates/pos-core`, `apps/master-server`, `apps/pos-desktop/src-tauri`, `tools/fdb-migrator`, `tools/store-port-wizard`) with shared `[workspace.dependencies]` (`serde`, `chrono`, `uuid`, `sqlx`, `rusqlite`, `ed25519-dalek`, `encoding_rs`, `thiserror`, `tracing`).

#### [NEW] [rust-toolchain.toml](file:///home/seriouself4/Data/Projects/POS/rust-toolchain.toml)
Pins stable Rust toolchain and documents `x86_64-pc-windows-msvc` + `i686-pc-windows-msvc` targets for Windows CI builds.

#### [NEW] [.gitignore](file:///home/seriouself4/Data/Projects/POS/.gitignore)
Ignores `target/`, `node_modules/`, `dist/`, `*.fdb`, `*.fbk`, `*.db`, `*.db-wal`, `*.db-shm`, `migration-plan/`, `*.key`, and `.env` (strictly preventing real store PII or `.FDB` files from ever entering git).

#### [NEW] [.github/workflows/build-windows.yml](file:///home/seriouself4/Data/Projects/POS/.github/workflows/build-windows.yml)
GitHub Actions workflow (`windows-latest` + `ubuntu-latest`):
- Runs `cargo test --workspace` and frontend `pnpm test` / `pnpm typecheck`.
- Builds `apps/pos-desktop` Windows x64 NSIS/MSI installer (with Tauri updater signing when `TAURI_SIGNING_PRIVATE_KEY` secret is configured).
- Builds `tools/store-port-wizard` standalone Windows x64 `.exe`.
- Builds `tools/fdb-migrator` (including `i686-pc-windows-msvc` Firebird 2.5.9 Win32 embedded reader) and bundles Win32 `fbembed.dll` artifact instructions.

---

### Phase 1: Shared Domain Core, Schemas & Protocol (`crates/pos-core`)

Single source of truth for money, schemas, clothing business rules, sync events, ESC/POS formatting, and signed store profiles. Both `pos-desktop` and `master-server` execute the exact same validation and calculation code.

#### [NEW] [crates/pos-core/Cargo.toml](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/Cargo.toml)
Pure Rust library crate with optional feature flags (`sqlite`, `postgres`, `escpos`).

#### [NEW] [crates/pos-core/src/money.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/money.rs)
- `Money(pub i64)` representing exact integer centavos (`$59.00` == `5900`).
- `Money::from_legacy_f32(v: f32) -> Money` (`(v as f64 * 100.0).round() as i64`) specifically solving Firebird 32-bit `FLOAT` drift (`45855.77931213379` -> `4585578`).
- Percentage/basis-point discount math with half-up centavo rounding (`apply_discount_bps`).

#### [NEW] [crates/pos-core/migrations/sqlite/0001_initial.sql](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/migrations/sqlite/0001_initial.sql) & [crates/pos-core/migrations/postgres/0001_initial.sql](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/migrations/postgres/0001_initial.sql)
Aligned SQLite (per-store WAL mode) and PostgreSQL 16 (Master authoritative) schemas:

| Table Group | Tables | Sync / Authority Semantics |
|---|---|---|
| **Stores & Auth** | `stores`, `cashiers`, `app_settings` | Store role (`master` / `satellite`) immutable locally; provisioned via signed profile/token. |
| **Shared Catalog** | `departments`, `product_groups`, `products` (`barcode`, `group_id`, `size`, `color`, `cost_cents`, `price_cents`, `wholesale_cents`, `tracks_inventory`, `min_stock`, `price_updated_at`, `price_updated_by_store_id`), `price_change_audit`, `promotions` | **Bidirectional across all 3 stores.** Price updates from any store propagate with LWW (`price_updated_at`, `store_id` tie-breaker) and immutable `price_change_audit` rows. |
| **Per-Store Inventory** | `store_inventory (store_id, product_id, quantity, min_stock)`, `inventory_movements (event_id, store_id, product_id, delta, reason, authorized_by_store_id)` | **Per-store counts.** Satellites emit only `sale`, `exchange_in`, `exchange_out`, `layaway_complete`. Only `master` may emit `master_adjustment` (for itself or any satellite). |
| **Layaways (`Apartados`)** | `clients`, `layaways (..., stock_already_deducted BOOL, opened_at, paid_at)`, `layaway_items`, `layaway_payments` | Owned by originating store, replicated to Master. Official `store_inventory.quantity` stays untouched while `status = 'open'` (UI queries derived read-only `Apartados: N` = sum of open `layaway_items.quantity`). Final payment atomically decrements stock (if `!stock_already_deducted`) & deletes `clients` row if no other open layaways remain. |
| **Sales & Exchanges** | `sales_tickets (..., is_readonly_archive BOOL)`, `sales_ticket_items`, `sales_mixed_payments`, `exchanges (..., no_receipt BOOL, pin_authorized_by TEXT NULL)`, `exchange_returned_items` | Owned by originating store, replicated to Master. No-receipt exchanges (`no_receipt = true`) require valid admin/authorized cashier PIN (`pin_authorized_by`). Migrated history tagged `is_readonly_archive = true`. |
| **Cortes & Cash** | `cortes (..., is_readonly_archive BOOL)`, `cash_movements` | Per-store daily `Corte` + `F7 Entradas` / `F8 Salidas` / layaway payments. |
| **Sync Plumbing** | SQLite: `sync_outbox`, `sync_state` · Postgres: `sync_events (server_seq BIGSERIAL)` | Idempotent `event_id` UUID delivery + monotonic `server_seq` cursor pull. |

#### [NEW] [crates/pos-core/src/domain/layaway.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/domain/layaway.rs)
Pure state machine + invariant enforcement:
- `apply_layaway_payment(layaway, payment_cents, other_open_layaways_count) -> LayawayPaymentOutcome`:
  - Rejects `payment_cents <= 0` or `payment_cents > layaway.remaining_cents`.
  - If `new_remaining > 0`: `deduct_stock = false`, `delete_client = false`.
  - If `new_remaining == 0`: `deduct_stock = !layaway.stock_already_deducted`, `delete_client = (other_open_layaways_count == 0)`.
- `is_overdue_60_days(layaway, now) -> bool`: returns `true` when `status == Open && (now - opened_at) > Duration::days(60)`.

#### [NEW] [crates/pos-core/src/domain/exchange.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/domain/exchange.rs)
Pure calculation and authorization rules for clothing `Cambios`:
- `calculate_exchange(returned_total: Money, new_total: Money) -> ExchangeCalculation`:
  - `diff > 0` -> `ChargeDifference(diff)`
  - `diff == 0` -> `EvenExchange`
  - `diff < 0` -> `CustomerCredit { credit: -diff, options: [EvenExchangeWaiveCredit, ApplyCreditToExtraItem] }`
- `apply_exchange_with_extra_items(returned_total, replacement_and_extra_total, mode) -> ExchangeSettlement` guaranteeing zero negative cash refunds unless explicitly handled as even-waived or applied credit.
- `validate_exchange_authorization(no_receipt: bool, pin_authorized_by: Option<&str>) -> Result<(), ExchangeAuthError>`: exchanges linked to an original ticket (`no_receipt == false`) proceed normally; no-receipt exchanges (`no_receipt == true`, direct barcode scan of returned garment) require a validated admin/authorized cashier PIN and non-empty `pin_authorized_by` identity before completion.

#### [NEW] [crates/pos-core/src/domain/inventory.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/domain/inventory.rs) & [crates/pos-core/src/sync/protocol.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/sync/protocol.rs)
- `SyncEvent` enum covering: `ProductUpserted`, `PriceUpdated`, `DepartmentUpserted`, `PromotionUpserted`, `SaleCompleted`, `ExchangeCompleted`, `LayawayOpened`, `LayawayPaymentRecorded` (including atomic completion/client-delete flags), `InventoryAdjusted` (**requires `origin_role == StoreRole::Master`**), `CorteClosed`, `CashMovementRecorded`.
- `validate_event_authority(origin_store_role, event) -> Result<(), AuthorityError>` called identically on client UI guard and Master server API.

#### [NEW] [crates/pos-core/src/escpos/mod.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/escpos/mod.rs) & [crates/pos-core/src/profile.rs](file:///home/seriouself4/Data/Projects/POS/crates/pos-core/src/profile.rs)
- ESC/POS byte builder supporting 58mm (32-col) and 80mm (42/48-col) thermal paper, CP850/CP1252 Spanish accent mapping (`ñ`, `á`, `é`, `í`, `ó`, `ú`, `¿`, `¡`), configurable ticket header/footer lines, `include_unit_price` & `full_description` flags (matching the *Abarrotes PDV* `Ticket` preview screen), cut command, and configurable cash-drawer kick pulse (`ESC p 0 t1 t2` or custom hex sequence).
- `StoreProfile` JSON struct + `SignedStoreProfile { payload, signature_hex, public_key_hex }` verified via `ed25519-dalek` so `pos-desktop` rejects tampered profiles on 1-click import.

---

### Phase 2: Master Sync, Signed Updater & Backup Server (`apps/master-server`)

Lightweight single-binary Rust server running on the Master store Windows PC alongside PostgreSQL 16 over **Tailscale VPN**.

#### [NEW] [apps/master-server/src/main.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/src/main.rs) & [apps/master-server/src/auth.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/src/auth.rs)
- `axum` HTTP/HTTPS server binding to the configurable Tailscale interface (Tailscale MagicDNS hostname / `100.x.y.z:8443` with optional `tailscale cert` TLS, or behind a Tailscale-only Windows Firewall rule).
- Per-store Bearer token authentication mapping token hash -> `(store_id, StoreRole)`.

#### [NEW] [apps/master-server/src/routes/sync.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/src/routes/sync.rs)
- `POST /api/v1/sync/push`:
  - Accepts batch of `SyncEnvelope` events from a store.
  - Validates authority via `pos_core::domain::inventory::validate_event_authority`; returns `403 Forbidden` if a satellite attempts `InventoryAdjusted`.
  - Runs idempotently inside a PostgreSQL transaction (`ON CONFLICT (event_id) DO NOTHING`), updates authoritative tables (applying LWW timestamp check for `PriceUpdated` + writing `price_change_audit`), inserts into `sync_events`, and returns acknowledged `event_id`s + latest `server_seq`.
- `GET /api/v1/sync/pull?since_seq=N&limit=500`:
  - Returns ordered `sync_events` where `server_seq > N` and (`target_store_id IS NULL` OR `target_store_id == caller.store_id`) and `origin_store_id != caller.store_id`.
- `GET /api/v1/admin/inventory` & `POST /api/v1/admin/inventory/adjust` (Master-only): allows Master store UI to inspect live stock across all 3 stores and emit targeted `InventoryAdjusted` events to any store.

#### [NEW] [apps/master-server/src/routes/updater.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/src/routes/updater.rs)
- Implements the standard Tauri v2 static/dynamic updater JSON endpoint:
  - `GET /api/v1/updates/{target}/{arch}/{current_version}` -> returns `204 No Content` if up-to-date, or `200 OK` JSON `{ version, notes, pub_date, url, signature }` pointing to `/api/v1/updates/downloads/{filename}`.
  - Release bundles + `.sig` files live in a configurable `releases/` folder on the Master PC; Tauri's built-in Ed25519 signature verifier in `apps/pos-desktop` guarantees satellites only install authentically signed builds.

#### [NEW] [apps/master-server/src/backup.rs](file:///home/seriouself4/Data/Projects/POS/apps/master-server/src/backup.rs) & [apps/master-server/scripts/](file:///home/seriouself4/Data/Projects/POS/apps/master-server/scripts/)
- Built-in Tokio cron/scheduler (daily at configurable time, e.g., `22:30` after store close, plus manual trigger endpoint `POST /api/v1/admin/backup/run`):
  1. Invokes `pg_dump --format=custom` (or plain SQL + `zstd`) into a temp file.
  2. Encrypts with `age` / AES-256-GCM using a configured backup public key / passphrase.
  3. Writes an atomic verified copy + SHA-256 checksum manifest to `BACKUP_LOCAL_DIR` and replicates the already-encrypted archive + manifest to `BACKUP_OFFSITE_DIR` (configured to the **Google Drive for Desktop** local cloud-synced folder on the Master Windows PC, with an optional `rclone` fallback), maintaining 30-day retention rotation in both locations.
- Includes `verify-backup.sh` (Linux CI) and `verify-backup.ps1` (Windows) + `install-windows-service.ps1` to register `master-server` as an auto-starting Windows service.

---

### Phase 3: Desktop POS Client (`apps/pos-desktop`)

Tauri v2 desktop app (Rust backend + React 19 / TypeScript / Tailwind CSS frontend) delivering authentic *Abarrotes PDV* keyboard speed and visual clarity on Windows 10/11 (and runnable natively on Linux dev via `webkit2gtk-4.1`).

#### [NEW] [apps/pos-desktop/src-tauri/](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src-tauri/)
- **`db.rs`:** Local SQLite (`rusqlite` with bundled SQLite, `PRAGMA journal_mode = WAL`, `PRAGMA foreign_keys = ON`, `PRAGMA synchronous = NORMAL`). Runs `crates/pos-core/migrations/sqlite/` on startup. Every write command updates domain tables and enqueues a `sync_outbox` event inside **one atomic transaction**.
- **`sync_worker.rs`:** Background Tokio task polling every 5s (plus immediate wake on local write) to push unacked `sync_outbox` rows and pull `server_seq` deltas from Master over Tailscale VPN. Gracefully backs off when offline; exposes live sync status (`online` / `offline` / `pending_count` / `last_sync_at`) via Tauri event channel.
- **`hardware/mod.rs`, `win_spool.rs`, `mock_sink.rs`:**
  - Windows (`#[cfg(windows)]`): Raw ESC/POS output via Win32 `OpenPrinterW`/`StartDocPrinterW`/`WritePrinter` (works with USB thermal printers on standard Windows drivers), plus `serialport` for COM printers & RS-232 scanners.
  - Linux/Tests: `MockPrinterSink` capturing raw ESC/POS bytes, cash-drawer kick pulses, and rendered UTF-8 receipt text to an inspectable ring buffer/file so automated tests and Linux dev verify every ticket & drawer kick.
- **`commands/`:** Typed IPC handlers:
  - `sales.rs`: product lookup by barcode/fuzzy search (returning both official `Existencia` and derived read-only `Apartados: N` = sum of open `layaway_items.quantity` for the store), checkout (`Efectivo`, `Tarjeta`, `Vales`, `Mixto`, `Apartado`), reprint last ticket, daily sales & returns lookup.
  - `exchanges.rs`: `preview_exchange`, `verify_exchange_pin`, `complete_exchange` (handling pricier charge, cheaper-even, and cheaper-credit-applied-to-extra-item atomically; enforcing valid admin/authorized cashier PIN and recording `no_receipt = true` + `pin_authorized_by` whenever no original ticket is linked).
  - `layaways.rs`: `list_active_layaways`, `get_overdue_60d_layaways`, `create_client`, `open_layaway`, `record_layaway_payment` (atomically deducting stock if `!stock_already_deducted` and deleting client record when remaining balance reaches `0` and no other open layaways exist).
  - `catalog.rs`: create/edit/delete products, size/color variants, departments, promotions (displaying derived read-only `Apartados: N` alongside `Existencia`); any-store price update creating `PriceUpdated` + `price_change_audit`.
  - `inventory.rs`: read local stock, derived read-only `Apartados: N` count, & movements; `adjust_inventory` checks `store_role == Master` (returns hard error on satellites; on Master allows selecting target store).
  - `corte.rs`: open/close daily `Corte`, record `F7 Entrada` / `F8 Salida`, view read-only historical archive sales & cortes.
  - `config.rs`: **1-click `import_store_profile`** (verifies Ed25519 signature on `store-profile.json`, writes printer/drawer/scanner/ticket template/Master Tailscale URL settings immediately, and optionally runs a test print), printer/drawer test commands, Tauri updater trigger.

#### [NEW] [apps/pos-desktop/src/](file:///home/seriouself4/Data/Projects/POS/apps/pos-desktop/src/)
UI design faithful to `/home/seriouself4/Downloads/2026-12-13 14-47-56.mp4` (crisp light desktop chrome, high-contrast tabular grids, green-highlighted `Cant.` column, large bold blue total, zero web-app fluff) with a strict global keyboard router (`usePosHotkeys.ts`):

| Hotkey | Target / Action | Notes |
|---|---|---|
| `F1` | **Ventas** (`VENTA DE PRODUCTOS`) | Always refocuses `Código del Producto` barcode input when idle; displays derived read-only `Apartados: N` alongside `Existencia`. |
| `F2` | **Clientes / Apartados** | Displays overdue `>60 días` badge & filter banner at top. |
| `F3` | **Productos** | Catalog, Talla/Color variants, Departamentos, Promociones; displays derived read-only `Apartados: N` alongside `Existencia`. |
| `F4` | **Inventario** | Master: `Agregar a Inv.` / `Ajustes` (with store selector). Satellite: read-only stock & low-stock reports. Both show derived read-only `Apartados: N` alongside `Existencia`. |
| `F5` / `F6` | **Cambiar Ticket** / **Ticket Pendiente** | Instant multi-ticket switching without losing scanned items. |
| `F7` / `F8` | **Entradas** / **Salidas** de efectivo | Quick modal recording cash drawer in/out linked to active `Corte`. |
| `F9` | **Cambios** (Clothing Exchange) | Opens `Cambio` flow with automatic difference calculation & cheaper-item choice modal; ticket-linked exchanges proceed normally, while no-receipt barcode-scan exchanges require a valid admin/authorized cashier PIN prompt before completion. |
| `F10` | **Buscar** producto | Keyboard-navigable search by description, barcode, size, color, or department. |
| `F11` | **Mayoreo** | Toggles wholesale price (`Precio Mayoreo`) on selected cart row. |
| `F12` | **Cobrar** | Opens `COBRAR` modal (`←`/`→` switch `Efectivo`/`Apartado`/`Tarjeta`/`Vales`/`Mixto`, `F1` Cobrar e Imprimir, `F2` Solo Registrar, `F4` Notas, `ESC` Cancelar). |
| `INS` | **Varios** (Multiply quantity) | Sets quantity (`Cant.`) for next/selected item. |
| `CTRL+P` | **Artículo Común** | Ad-hoc item entry (description + price). |
| `DEL` | **Borrar Art.** | Confirmation modal (`Enter` = Sí, `ESC` = No) removing selected cart line. |

**Explicitly Excluded from UI (per GSCV Out of Scope):** No `Báscula`, no `A Granel`, no `Artículos Precargados`, no `CFDI Facturación`.

---

### Phase 4: Legacy Firebird 1.5 3-Store Migrator (`tools/fdb-migrator`)

One-time CLI tool built directly on every finding in [firebird-15-schema-spike.md](file:///home/seriouself4/Data/Projects/POS/specs/firebird-15-schema-spike.md).

```mermaid
flowchart TD
    FDB["3x Store PDVDATA.FDB\n(Read-Only Originals)"] -->|"Copy to private writable temp"| EXT["Win32 Firebird 2.5.9 Embedded\n(Windows: i686 helper / gbak.exe)\n(Linux CI: wine gbak.exe -> Linux gbak -c)"]
    EXT -->|"Raw NONE bytes -> CP1252 -> UTF-8 NFC\nFLOAT -> exact i64 centavos"| EPOCH["Auto-Detect Store Epoch\n(v2.x vs v4/v5 active tables)"]
    EPOCH --> DEDUP["3-Store Product Dedup\nKeep barcode w/ MAX(VENDIDO_EN)\n+ Layaway >365d Age Classifier"]
    DEDUP --> REV["Human-Reviewable Manifests\nproduct-merges.csv\nlayaway-review.csv\naudit-summary.json"]
    REV -->|"Owner edits & approves"| APPLY["fdb-migrator apply"]
    APPLY --> PG[("Master PostgreSQL\nLoaded Transactionally")]
    APPLY --> SQLITE["3x Pre-Seeded SQLite DBs\npos-master.db / pos-store2.db / pos-store3.db"]
```

#### [NEW] [tools/fdb-migrator/src/firebird.rs](file:///home/seriouself4/Data/Projects/POS/tools/fdb-migrator/src/firebird.rs)
- Copies each input `.FDB` to a private `tempfile::TempDir` with `0600` writable permissions (avoiding Firebird's read-only `444` rejection and guaranteeing originals are never mutated).
- **Windows backend:** Invokes bundled Win32 (`i686`) `fdb-reader-win32.exe` (linking Win32 `fbembed.dll` 2.5.9) or Win32 `gbak.exe` + `isql.exe` via WOW64—zero Firebird installation required.
- **Linux dev/CI backend:** Runs Win32 `gbak.exe -b -g` under `wine` -> `.fbk`, restores via Linux x64 Firebird 2.5.9 `gbak -c` -> native ODS 11.2 `.fdb`, then reads tables cleanly in raw `NONE` charset mode.

#### [NEW] [tools/fdb-migrator/src/cp1252.rs](file:///home/seriouself4/Data/Projects/POS/tools/fdb-migrator/src/cp1252.rs) & [tools/fdb-migrator/src/epoch.rs](file:///home/seriouself4/Data/Projects/POS/tools/fdb-migrator/src/epoch.rs)
- Decodes raw Firebird `NONE` bytes using `encoding_rs::WINDOWS_1252` and normalizes to Unicode NFC (`unicode-normalization`).
- Implements the verified epoch detector: compares `MAX(VENDIDO_EN)` of tickets with `CLIENTESV2_CREDITO_ID IS NOT NULL` vs overall `MAX(VENDIDO_EN)` to select v2.x (`PVENTA`, `DINVENTARIO`, `CLIENTES`, `OPERACIONES`) vs v4/v5 (`PFINAL` where `>0`, `CLIENTESV2_CREDITO`, cross-checked stock).
- Explicitly ignores `PRODUCTOS_BASE`, `PROVEEDORES_BASE`, `CLIENTESV2_FACTURACION`, and `INVENTARIO_BALANCES` (on v2.x-active DBs).

#### [NEW] [tools/fdb-migrator/src/dedup.rs](file:///home/seriouself4/Data/Projects/POS/tools/fdb-migrator/src/dedup.rs) & [tools/fdb-migrator/src/layaway_reconcile.rs](file:///home/seriouself4/Data/Projects/POS/tools/fdb-migrator/src/layaway_reconcile.rs)
- **Product deduplication across 3 stores:**
  1. Exact normalized barcode matches auto-group across stores.
  2. Cross-store similar descriptions (lowercased, accent-stripped, token-sorted Jaro-Winkler / Dice similarity above configurable threshold, e.g. `0.86`, within compatible price/department buckets) form merge candidates.
  3. Winner barcode selection: strictly `MAX(VENTATICKETS.VENDIDO_EN)` across closed, non-cancelled tickets (`ESTA_CANCELADO = 'f' AND ESTA_ABIERTO = 'f'`), with deterministic tie-breakers (`MAX(HISTORIAL_INVENTARIO.CUANDO_FUE)` -> `PRODUCTOS.CHECADO_EN` -> Master store precedence).
  4. Emits editable `product-merges.csv` showing winner/loser barcodes, descriptions, prices per store, last-sold timestamps, and `decision` (`MERGE` | `KEEP_SEPARATE`).
- **Layaway & customer pruning:**
  1. Prunes all customers with authoritative balance `<= 0.005` (`311/393` pruned immediately in sample store).
  2. Unions `ABONOS` across both `CLIENTE_ID` and `CLIENTESV2_CREDITO_ID` (via `CLIENTESV2.OLD_CLIENTE_ID`) so 2021–2022 v4/v5 payments aren't lost.
  3. Groups active-balance customers by age (`<=60d`, `61–365d`, `>365d`, `no-open-ticket`) in `layaway-review.csv` so the owner can approve `IMPORT` vs `WRITE_OFF` for stale `>365d` balances (`76/82` in sample).
  4. Tags every imported open layaway with `stock_already_deducted = true` to prevent double stock deduction on payoff.
- **Read-only historical archive:** Imports `VENTATICKETS` (skipping `ESTA_ABIERTO = 't'`), `VENTATICKETS_ARTICULOS` (using `PRECIO_USADO`, preserving orphaned historical barcodes/names verbatim), `PAGOS_MIXTOS`, `OPERACIONES`, and `MOVIMIENTOS` per store with `is_readonly_archive = true`.

#### [NEW] [tools/fdb-migrator/src/loader.rs](file:///home/seriouself4/Data/Projects/POS/tools/fdb-migrator/src/loader.rs)
- `fdb-migrator apply --plan ./migration-plan/ --postgres-url ... --export-sqlite-dir ./seed-dbs/`:
  - Applies reviewed merges, loads Master PostgreSQL transactionally (recording initial `store_inventory` per store with `migration_seed` movements), and exports 3 ready-to-deploy SQLite databases (`pos-master.db`, `pos-store2.db`, `pos-store3.db`) synchronized at `server_seq = 0`.

---

### Phase 5: Portable Windows Store Porting Wizard (`tools/store-port-wizard`)

Standalone single-file Windows `.exe` (zero installer, zero external DLLs/runtimes) run on each store's existing Windows PC prior to cutover.

#### [NEW] [tools/store-port-wizard/src/legacy_discovery.rs](file:///home/seriouself4/Data/Projects/POS/tools/store-port-wizard/src/legacy_discovery.rs)
- Probes Windows Registry (`HKCU\Software\Bambú Code`, `HKCU\Software\AbarrotesPDV`, `HKCU\Software\eleventa`, `HKLM\SOFTWARE\WOW6432Node\...`) and local config files (`%PROGRAMFILES(X86)%\AbarrotesPDV`, `%APPDATA%`, `%PROGRAMDATA%`, `C:\AbarrotesPDV`) to auto-discover:
  - `PDVDATA.FDB` file path (for clean backup/copy into migration).
  - Configured receipt printer name, paper width (58mm/80mm), ticket header/footer text, and cash drawer kick sequence (with guided manual entry fallback if registry/ini keys aren't present).

#### [NEW] [tools/store-port-wizard/src/hardware_probe.rs](file:///home/seriouself4/Data/Projects/POS/tools/store-port-wizard/src/hardware_probe.rs) & [interactive_test.rs](file:///home/seriouself4/Data/Projects/POS/tools/store-port-wizard/src/interactive_test.rs)
- Enumerates local Windows Print Spooler printers (`EnumPrintersW`), serial `COM*` ports (`serialport::available_ports()`), USB/LPT ports, and HID keyboard-wedge / serial barcode scanners.
- Runs interactive Spanish prompts:
  1. **Test Print:** Sends a formatted Spanish ESC/POS test ticket (verifying `ñ`, accents, paper width, and cutter) to the chosen printer.
  2. **Cash Drawer Test:** Fires the configured ESC/POS drawer kick pulse and asks the operator to confirm the drawer opened (allowing alternate kick-code selection if needed).
  3. **Barcode Scanner Test:** Prompts operator to scan any garment tag; measures keystroke/serial arrival and confirms decoded barcode string.
  4. **Store Identity & Tailscale Setup:** Captures Store Name, Role (`master` / `satellite`), Master Tailscale URL (MagicDNS / `100.x.y.z`, with optional `tailscale cert` HTTPS), and store Bearer API token.

#### [NEW] [tools/store-port-wizard/src/profile_export.rs](file:///home/seriouself4/Data/Projects/POS/tools/store-port-wizard/src/profile_export.rs)
- Signs the generated profile with Ed25519 (`crates/pos-core/src/profile.rs`) and writes `store-profile.json` ready for 1-click import inside `apps/pos-desktop` (`Configuración -> Importar Perfil de Tienda`).
- Includes a cross-platform `--mock` / `--non-interactive` mode so core profile generation, signing, and validation run in automated tests on Linux as well as Windows.

---

### Phase 6: End-to-End Verification, Cutover Runbook & `AGENTS.md` Promotion

#### [NEW] [docs/cutover-runbook.md](file:///home/seriouself4/Data/Projects/POS/docs/cutover-runbook.md)
Step-by-step Spanish/English deployment runbook for migrating all 3 clothing stores (running `store-port-wizard` on each PC, collecting the 3 `PDVDATA.FDB` copies, reviewing `product-merges.csv` + `layaway-review.csv` with the owner, running `fdb-migrator apply`, starting `master-server` + PostgreSQL + **Tailscale** + **Google Drive for Desktop** backup sync folder on Master PC, installing `pos-desktop` on all 3 PCs, importing `store-profile.json` in 1 click, and verifying first-day encrypted backup + Tailscale sync).

#### [NEW] [AGENTS.md](file:///home/seriouself4/Data/Projects/POS/AGENTS.md)
Per the GSCV `AGENTS.md Promotion Check`, once scaffolded, promote concise permanent repo-wide invariants (stack, offline-first SQLite + Master PostgreSQL authority rules, layaway stock/client-deletion rule, Firebird 1.5 ODS 10.1 Win32 extraction rule).

---

## Verification Plan

### Automated Tests

1. **Core Domain & Sync Protocol Unit Tests (`crates/pos-core`):**
   ```bash
   cargo test -p pos-core
   ```
   Verifies:
   - Exact `i64` centavos arithmetic & `f32` legacy rounding (`45855.77931213379 -> 4585578`).
   - Layaway state machine: stock untouched on creation and partial payments; final payment decrements stock atomically **and** marks client for deletion (only when no other open layaways remain); migrated `stock_already_deducted = true` layaways delete the client **without** deducting stock again.
   - `>60`-day overdue layaway detection boundary (`59d` false, `60d` false, `61d` true).
   - Exchange (`Cambio`) calculations for all 3 branches: pricier (`charge_diff`), cheaper-even (`even_waived_credit`), and cheaper-applied-to-extra-item (`applied_to_extra_item`), plus no-receipt exchange authorization validator asserting no-receipt exchanges reject without a valid admin/authorized cashier PIN and succeed with a valid PIN (while ticket-linked exchanges proceed normally).
   - Authority validator: rejects `InventoryAdjusted` from `StoreRole::Satellite`, allows from `StoreRole::Master`.
   - ESC/POS CP850/CP1252 Spanish encoding & drawer-kick byte sequences.
   - Ed25519 `store-profile.json` sign/verify + tamper rejection.

2. **Master Server & Multi-Store Offline Sync Integration Tests (`apps/master-server` + SQLite clients):**
   ```bash
   cargo test -p master-server
   ```
   Spins up test PostgreSQL database + `master-server` + simulated Master & 2 Satellite SQLite instances:
   - **Bidirectional price sync:** Satellite 2 updates a garment's price offline -> reconnects -> pushes `PriceUpdated` -> Master applies + writes `price_change_audit` -> Satellite 3 pulls new price.
   - **Master-only inventory enforcement:** Satellite 2 pushes `InventoryAdjusted` -> `403 Forbidden`; Master pushes `InventoryAdjusted` targeting Satellite 2 -> `200 OK` -> Satellite 2 pulls and converges with offline sales deltas.
   - **Signed Tauri updater endpoint:** `GET /api/v1/updates/windows-x86_64/x86_64/0.1.0` returns valid update manifest and verifiable `.sig` signature; up-to-date client receives `204 No Content`.
   - **Backup & Restore verification:** Runs backup script against test PostgreSQL DB, encrypts via `age`/AES-256-GCM, writes archive + SHA-256 manifest to both local and simulated Google Drive cloud-synced target directories (with 30-day rotation check), decrypts, restores into a fresh verification DB, and asserts row-count parity.

3. **Legacy Firebird 1.5 Migration Smoke & Audit (`tools/fdb-migrator`):**
   ```bash
   cargo test -p fdb-migrator
   # Plus real sample smoke test against read-only copy of /home/seriouself4/Downloads/PDVDATA.FDB
   # combined with 2 synthetic store FDBs/extracts containing overlapping names, prices, and layaways:
   cargo run -p fdb-migrator -- inspect \
     --store master:/tmp/pos-smoke/master.fdb \
     --store store2:/tmp/pos-smoke/store2.fdb \
     --store store3:/tmp/pos-smoke/store3.fdb \
     --out /tmp/pos-smoke/plan
   ```
   Verifies:
   - Source `.FDB` untouched (SHA-256 unchanged).
   - `CP1252` Spanish strings decode cleanly (`niña`, `dama rígido`, `Cubrebocas Médico`).
   - Dual-epoch detector identifies sample DB as `v2.x-active`.
   - Duplicate product picks barcode with `MAX(VENDIDO_EN)`.
   - Zero-balance customers (`311/393` in sample) are pruned; `>365d` balances are surfaced in `layaway-review.csv`; imported layaways carry `stock_already_deducted = true`.
   - Historical sales/cortes load with `is_readonly_archive = true`.

4. **Desktop Frontend Typecheck, Unit & Keyboard Flow Tests (`apps/pos-desktop`):**
   ```bash
   cd apps/pos-desktop && pnpm typecheck && pnpm test
   cargo test -p pos-desktop
   ```
   Verifies keyboard hotkey dispatcher (`F1`–`F4`, `F5`–`F8`, `F9`, `F10`–`F12`, `INS`, `CTRL+P`, `DEL`, `ESC`), multi-ticket state, exchange UI flows (asserting no-receipt `F9 Cambio` rejects without a valid PIN and succeeds with a valid admin/authorized cashier PIN), derived read-only `Apartados: N` display alongside `Existencia` in `F1 Ventas`, `F3 Productos`, and `F4 Inventario` (with official `store_inventory.quantity` unchanged until payoff), layaway `>60d` banner, satellite inventory lock UI, and Tauri backend commands against SQLite + `MockPrinterSink` (asserting generated ESC/POS receipt & drawer kick output).

5. **Store Porting Wizard Tests (`tools/store-port-wizard`):**
   ```bash
   cargo test -p store-port-wizard
   ```
   Verifies legacy config parser (mock Registry/INI fixtures), signed `store-profile.json` export, and 1-click import round-trip into `apps/pos-desktop`.

### Manual Verification

1. **Linux Dev Desktop Launch & End-to-End Keyboard Walkthrough:**
   - Launch `apps/pos-desktop` on Arch Linux (`pnpm tauri dev`) connected to local `master-server` + `MockPrinterSink`.
   - Walk through a full keyboard-only shift without touching the mouse: scan item -> `INS` qty -> `F11` mayoreo -> `F6` hold ticket -> `F5` switch -> `F12` Cobrar (`Efectivo`, `Apartado`, `Mixto`) -> verify read-only `Apartados: N` count alongside unchanged `Existencia` in `F1`, `F3`, `F4` -> `F9` Cambio (ticket-linked pricier + cheaper-even + cheaper-extra-item, plus no-receipt barcode scan enforcing valid PIN) -> `F2` Abonar & Liquidar (confirming stock deduction + client deletion + `>60d` banner) -> `F4` Inventario lock check on Satellite vs edit on Master -> `Corte`.
2. **Windows 10/11 Build & Real Hardware Validation (Pre-Cutover):**
   - Download Windows `.msi`/`.exe` artifacts from GitHub Actions (`build-windows.yml`) onto a Windows 10/11 PC (or VM + on-site store test PC).
   - Run portable `store-port-wizard.exe`: verify Windows Print Spooler/COM/USB printer detection, legacy *Abarrotes PDV* discovery, live thermal test print, cash-drawer kick, barcode scan capture, Tailscale Master URL capture, and `store-profile.json` export.
   - Install `pos-desktop` MSI, import `store-profile.json` in 1 click, verify live print/drawer/scan, offline disconnect/reconnect Tailscale sync to `master-server`, Google Drive cloud-synced encrypted backup delivery, and signed auto-update delivery from Master.
