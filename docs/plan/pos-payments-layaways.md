# Venta, Apartados and Corte

[Source specification](../../specs/pos-payments-layaways-gscv.md) · Scope 3 of 4 · Planning baseline `d0cb712` (Part 1 access/navigation landed in `98ea93a`; Part 2 [`specs/pos-input-products-gscv.md`](../../specs/pos-input-products-gscv.md) not yet committed)

## Scope

Show exact customer balances, tendered cash, and change across Venta and Apartados; support atomic mixed-method deposits, abonos, and liquidations; preserve searchable item/payment evidence across active, overdue, paid, cancelled, and expired-returned apartados; support explicit manual stock return of expired (>60-day) garments with accurate sellable availability; and reconcile local-day sales plus layaway receipts in Corte.

- **Path shorthands**: `core` = `crates/pos-core`, `web` = `apps/pos-desktop/src`, `native` = `apps/pos-desktop/src-tauri/src`, `server` = `apps/master-server/src`.
- **Editable during implementation**:
  - `core`: `migrations/sqlite/0004_layaway_payments_and_lifecycle.sql`, `migrations/postgres/0004_layaway_payments_and_lifecycle.sql`, `src/db.rs`, `src/sync/protocol.rs`, and unit tests.
  - `server`: `routes/sync.rs`, `routes/admin.rs`, and `apps/master-server/tests/integration_tests.rs`.
  - `native`: `commands/{sales,exchanges,catalog,layaways,corte}.rs`, `db.rs`, `lib.rs`, `sync_worker.rs`, and `apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs`.
  - `web`: `lib/{format.ts,ipc.ts,paymentMethods.tsx}`, `types/pos.ts`, `styles.css`, `components/{PaymentMethodControl,LayawayPaymentModal,LayawayDetailModal,StockReadout,SalesView,ClientsView,CorteView}.tsx`, and `__tests__/`.
- **Stage 2 forward-compatibility**: Because Part 2 (`specs/pos-input-products-gscv.md`) is not yet committed on `d0cb712`, Stage 3 introduces `parseStrictPesosToCents` (+ key/paste/drop helper) in `web/lib/format.ts` and the shared `.pos-total-due-amount` / `--pos-total-amount-size` CSS token in `web/styles.css` cleanly so Stage 2's `lib/numeric.ts` and typography work adopt them without merge conflicts or behavioral drift.
- **Excluded**: permanent deletion of layaways or payments, automatic customer refunds or deposit forfeiture, automatic stock release at day 61, altering client retention rules (auto-delete only on payoff when no other open layaways exist; retain on cancellation/expiry), and counting individual layaway abonos as merchandise sales.

## Key codebase findings (baseline `d0cb712`)

1. **Schema baseline**: Both `core/migrations/sqlite/` and `core/migrations/postgres/` currently end at `0003_product_label_text.sql`. `layaways.status` enforces `CHECK (status IN ('open', 'paid', 'cancelled'))`. `layaway_payments` lacks `batch_id`, `tendered_cents`, and `change_cents`; `layaway_items` lacks `size_snapshot` and `color_snapshot`; `layaways` lacks structured closure/audit columns and `client_phone_snapshot`.
2. **Sellable availability gap**: `native/commands/catalog.rs` (`PRODUCT_STOCK_SELECT`, `product_store_inventories_for`) exposes `stock_qty` (`si.quantity`) and `apartados_qty` (counting all `status = 'open'`, including migrated rows with `stock_already_deducted = 1`). `sales.rs`, `exchanges.rs`, and `layaways.rs` only validate against raw `si.quantity`, failing to subtract un-deducted open holds (`stock_already_deducted = 0`) and risking double-subtraction if `apartados_qty` were naively subtracted from migrated `stock_already_deducted = 1` stock.
3. **Gross cash inflation in sales & Corte**: `native/commands/sales.rs` writes gross tendered cash into `sales_mixed_payments.amount_cents` and `cash_movements.amount_cents` when cash overpayment is submitted, and `native/commands/corte.rs` sums `smp.amount_cents` without subtracting `change_cents`.
4. **Single-leg layaway lifecycle gaps**: `native/commands/layaways.rs` accepts only one payment method on open and abono, filters `list_layaways` to `status = 'open'` only, lacks a detail query for historical/closed records, restores migrated stock on cancel with `inventory_movements.reason = 'master_adjustment'` instead of `'layaway_cancelled'`, and lacks `return_expired_layaway`. `tools/fdb-migrator` `NoOpenTicket` accounts may have zero `layaway_items` rows and no variant snapshots.
5. **Corte UTC prefix & close mismatch**: `native/commands/corte.rs` defaults to `Utc::now()` and filters timestamps with `LIKE '{date}%'`, causing local-midnight drift versus `sales.rs:380` local-date filtering. `close_corte` does not accept `date_iso` (risking summary/close divergence), and `CorteSummaryDto` lacks `combined_receipts_cents` and per-method layaway/combined totals.
6. **Checkout UI & parsing gaps**: `SalesView.tsx` renders a separate `Saldo restante` KPI panel and renders `Total a cobrar` smaller than `Total a pagar` (`.sales-total-amount`). `web/lib/format.ts` `parsePesosToCents` silently coerces invalid text (`"abc"`) to `0` and accepts scientific notation or negatives.

## Access decisions & invariants (Part 1 alignment)

| Action / Surface | Required grant | Offline allowed | Enforcement & notes |
| --- | --- | --- | --- |
| Venta checkout, mixed payments, initial print | `checkout` | Yes | Uses `available_qty`; net-applied cash recorded; initial receipt printing preserved; reprints remain `reprint`. |
| Layaway list, search, `Ver prendas` detail | `layaways` (or `clients` for client lookup) | Yes | Store-scoped to authenticated shop; accessible on open, overdue, paid, cancelled, and expired-returned records. |
| Layaway open (`anticipo`), `Abonar`, `Liquidar` | `layaways` | Yes | Atomic multi-leg commit; checks `available_qty` on open; stale-balance guard on abono/liquidar. |
| `Eliminar / Cancelar` & `Devolver prendas a piso` (>60d) | `layaways` | Yes (queued v2 event) | Both standard cashiers and admins authorized **without PIN**; fixed quantities from `layaway_items`; `return_expired_layaway` enforces `days_open > 60` (day 61+); never uses manual inventory adjustment grants. |
| Corte summary & final close | `corte` | No (online policy unchanged) | Store-scoped; local business day (`date_iso`); summary and close use identical query logic. |
| Top-bar navigation | Part 1 action map | Yes | Keep visible top-bar F-keys strictly consecutive: **F1 Venta · F2 Clientes · F3 Productos · F4 Inventario · F5 Corte · F6 Configuración · F7 Historial**, plus `F9 Cambio`, `F10 Reimprimir`, `F12 Cobrar`. No `F8`, `F11`, `INS`, `Ctrl+P`, or manual drawer controls. |

## Architecture & data contracts

### A. Database migrations (`0004_layaway_payments_and_lifecycle.sql`)

Create paired migrations in `core/migrations/sqlite/0004_layaway_payments_and_lifecycle.sql` and `core/migrations/postgres/0004_layaway_payments_and_lifecycle.sql`, plus idempotent `ALTER TABLE` / column-existence checks in `core/src/db.rs` for existing desktop SQLite upgrades.

- **`layaway_payments`**:
  - `batch_id` (`TEXT` SQLite / `UUID` Postgres, nullable) — groups legs posted in one atomic opening, abono, or liquidation.
  - `tendered_cents` (`INTEGER NOT NULL DEFAULT 0` / `BIGINT NOT NULL DEFAULT 0`).
  - `change_cents` (`INTEGER NOT NULL DEFAULT 0` / `BIGINT NOT NULL DEFAULT 0`).
  - Invariant: `amount_cents` **always** stores the exact net applied amount (`> 0`). For non-cash legs, `tendered_cents == amount_cents` and `change_cents == 0`; for cash legs, `tendered_cents >= amount_cents` and `change_cents == tendered_cents - amount_cents`. Legacy rows (`tendered_cents = 0, change_cents = 0`) remain readable with applied amount `amount_cents`.
- **`layaways`**:
  - Retain `status CHECK (status IN ('open', 'paid', 'cancelled'))` to avoid risky SQLite table rebuilds; distinguish manual expiry returns via `closed_reason`.
  - Add `closed_reason TEXT` (`NULL | 'cancelled' | 'expired_return'`), `closed_at` (`TEXT` / `TIMESTAMPTZ`), `closed_by_cashier_id` (`TEXT` / `UUID`), `closed_by_name TEXT`, `closed_stock_effect TEXT` (`NULL | 'reservation_released' | 'restored_deducted_stock' | 'no_stock_change'`), and `client_phone_snapshot TEXT`.
- **`layaway_items`**:
  - Add `size_snapshot TEXT`, `color_snapshot TEXT` (nullable).
  - Populated from `products.size` and `products.color` when a new layaway is opened. **Never** reconstructed by joining mutable live `products` rows for historical or migrated records. Migrated `NoOpenTicket` accounts with zero `layaway_items` rows render honest missing-data banners.

### B. Backward-compatible sync protocol v2 (`core/src/sync/protocol.rs`)

Preserve all existing fields so historical outbox items and older payloads deserialize cleanly:

- New struct `LayawayPaymentLegPayload { payment_id: Uuid, payment_method: String, amount_cents: MoneyCents, tendered_cents: MoneyCents, change_cents: MoneyCents, reference: Option<String> }`.
- `LayawayItemPayload`: add `#[serde(default)] size_snapshot: Option<String>`, `#[serde(default)] color_snapshot: Option<String>`.
- `LayawayOpenedPayload`: retain `initial_payment: Option<LayawayInitialPaymentPayload>`, add `#[serde(default)] initial_payments: Vec<LayawayPaymentLegPayload>` and `#[serde(default)] client_phone_snapshot: Option<String>`.
- `LayawayPaymentPayload`: retain all existing single-leg fields, add `#[serde(default)] batch_id: Option<Uuid>`, `#[serde(default)] legs: Vec<LayawayPaymentLegPayload>`.
- `LayawayCancelledPayload`: retain existing fields, add `#[serde(default)] reason: Option<String>`, `#[serde(default)] cashier_id: Option<Uuid>`, `#[serde(default)] cashier_name: Option<String>`, `#[serde(default)] stock_effect: Option<String>`, `#[serde(default)] stock_restored: Option<bool>`.

### C. Sellable inventory availability invariant

Define a single authoritative availability model across SQLite (`catalog.rs`, `sales.rs`, `exchanges.rs`, `layaways.rs`), PostgreSQL (`server/routes/admin.rs`), and UI (`StockReadout.tsx`, `SalesView.tsx`):

- `apartados_qty`: `SUM(li.quantity)` for `l.status = 'open'` at that store (all open holds, ordinary and migrated).
- `reserved_un_deducted_qty`: `SUM(li.quantity)` for `l.status = 'open' AND l.stock_already_deducted = 0` (Postgres: `FALSE`) at that store.
- `available_qty`: `MAX(0, COALESCE(si.quantity, 0) - reserved_un_deducted_qty)` (Postgres: `GREATEST(0, ...)`).

| Case (10 total units, 2 held in apartado) | `stock_already_deducted` | `si.quantity` before | `reserved_un_deducted_qty` before | `available_qty` before | Return / cancel effect | `si.quantity` after | `available_qty` after | Replay effect |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Ordinary open hold | `false` (`0`) | `10` | `2` | `8` | `reservation_released` (no `si.quantity` change) | `10` | `10` | No-op (`10`) |
| Migrated pre-deducted hold | `true` (`1`) | `8` | `0` | `8` (never `6`) | `restored_deducted_stock` (`+2` via idempotent `v5` movement, `reason = 'layaway_cancelled'`) | `10` | `10` | No-op (never `12`) |

### D. Shared payment UI, strict money parsing & equal total sizing (`web/`)

- **`web/lib/paymentMethods.tsx` & `web/components/PaymentMethodControl.tsx`**:
  - Single inline SVG icon map (no new npm package) and label registry for `cash` (`Efectivo`), `card` (`Tarjeta`), `transfer` (`Transferencia`), and `voucher` (`VALETODO`).
  - Accessible segmented control (`role="radiogroup"`, `role="radio"`, `aria-checked`, clear active contrast/ring), visible Spanish hint `Usa ← y → para cambiar método`, and caret-safe `ArrowLeft`/`ArrowRight` handling (never steals arrows while editing text inside an input unless focus is on the radiogroup or payment shortcut scope with selection safe).
  - Reused in Venta checkout, layaway `anticipo`/`Abonar`/`Liquidar`, and Corte method cards.
- **`web/lib/format.ts`**:
  - Add `parseStrictPesosToCents(raw: string): number | null` accepting only non-negative decimal values with up to 2 fractional digits (`^\d+(?:\.\d{1,2})?$`, optional leading/trailing whitespace trimmed, upper-bounded to `999_999_999` cents) and returning `null` for empty, negative, `abc`, `2x5`, `1e3`, multiple dots, or `>2` decimals. Never silently coerces invalid input to `$0.00`.
  - Add shared `validateMoneyInputChange` / `handleMoneyPasteOrDrop` helpers to block/flag invalid keystrokes, pastes, and drops cleanly.
- **`web/styles.css`**:
  - Define `--pos-total-amount-size: calc(32px * var(--pos-text-scale, 1));` and `.pos-total-due-amount { font-size: var(--pos-total-amount-size); font-weight: 800; line-height: 1.15; }` (matching Stage 2 plan). Apply to both `Total a pagar` (`.sales-total-amount`) and `Total a cobrar` in Venta checkout so computed sizes are identical across `100%`–`150%`.

### E. Returning-customer claims workflow contract (Stage 4 handoff)

To keep Stage 4 (`specs/pos-reports-study-gscv.md`) grounded in real persisted evidence, Stage 3 guarantees the following claims retrieval contract on every closed apartado (`paid`, `cancelled`, `expired_return`):
- Searchable in `Clientes / Apartados` by folio, retained `client_name_snapshot`, `client_phone_snapshot`, status/closed-reason filter, and local date range — surviving restarts, product catalog edits, and client deletion after payoff.
- `LayawayDetailModal` (`Ver prendas`) exposes: folio, status + `closedReason` badge (`Cancelado` vs `Devuelto a piso (>60 días)`), `openedAt`, `closedAt`, `closedByName`, `closedStockEffect`, explicit "Sin reembolso automático" notice on cancelled/expired records, saved `layaway_items` snapshots (`product_name`, `barcode`, `qty`, `unit_price_cents`, `size_snapshot`, `color_snapshot`, plus honest missing-data banner when legacy items/variants are absent), and full chronological `payments` timeline (timestamp, method icon/label, applied amount, tendered/change when recorded, reference, cashier).

## Ordered tasks

### 1. Schema migrations and backward-compatible sync protocol (`core`)
- Add `core/migrations/sqlite/0004_layaway_payments_and_lifecycle.sql` and `core/migrations/postgres/0004_layaway_payments_and_lifecycle.sql` with the columns specified in Architecture A.
- Add idempotent SQLite column checks in `core/src/db.rs` so existing desktop databases upgrade cleanly without rebuilding `layaways`.
- Extend `core/src/sync/protocol.rs` with `LayawayPaymentLegPayload` and the `#[serde(default)]` fields on `LayawayItemPayload`, `LayawayOpenedPayload`, `LayawayPaymentPayload`, and `LayawayCancelledPayload`.
- Add `pos-core` serde round-trip tests proving legacy v2 single-method payloads and new multi-leg / lifecycle payloads both deserialize cleanly.

### 2. Master server sync projections and admin inventory availability (`server`)
- Update `server/routes/sync.rs` `authorize()` and `project_layaway_opened`:
  - Validate multi-leg `initial_payments` (sum == `initial_payment_cents`, each leg `amount_cents > 0`, method in `cash|card|transfer|voucher`, non-cash `change_cents == 0 && tendered_cents == amount_cents`, cash `tendered_cents >= amount_cents && change_cents == tendered_cents - amount_cents`); insert all legs (`ON CONFLICT (id) DO NOTHING`) with `batch_id`/`tendered_cents`/`change_cents`; persist `size_snapshot`, `color_snapshot`, `client_phone_snapshot`. Fall back to legacy `initial_payment` when `initial_payments` is empty.
- Update `server/routes/sync.rs` `authorize()` and `project_layaway_payment`:
  - Validate multi-leg `legs` (sum == `amount_cents`, same per-leg invariants); insert all legs with `batch_id`/`tendered_cents`/`change_cents`; perform ONE `layaways` balance/status update; on payoff, perform ONE idempotent stock deduction (`Uuid::new_v5` keyed on `event_id` when `!stock_already_deducted`) and delete the client record only when no other open layaways remain. Fall back to single legacy leg when `legs` is empty.
- Update `server/routes/sync.rs` `authorize()` and `project_layaway_cancelled`:
  - Require grant `"layaways"` only (both cashier and admin; no PIN).
  - Lock the layaway row `FOR UPDATE` where `status = 'open'`; if already closed, return idempotent no-op (protecting against payoff/cancel races and replay).
  - If `reason.as_deref() == Some("expired_return")`, enforce `(occurred_at - opened_at) > Duration::days(60)` (day 61+; reject day 60).
  - Write `status = 'cancelled'`, `closed_reason`, `closed_at`, `closed_by_cashier_id`, `closed_by_name`, `closed_stock_effect`.
  - Restore stock **only** when `stock_already_deducted == true`, using deterministic `Uuid::new_v5(&event_id, format!("cancel:{i}").as_bytes())` with `reason = 'layaway_cancelled'`; never restore twice on replay; never touch client deletion.
- Update `server/routes/admin.rs` (`get_inventory`, `get_store_inventory`) to compute `apartados_qty` (`status = 'open'`), `reserved_un_deducted_qty` (`status = 'open' AND stock_already_deducted = FALSE`), and `available_qty = GREATEST(0, si.quantity - reserved_un_deducted_qty)`.

### 3. Desktop Rust availability, net-applied sales cash, layaway lifecycle & sync worker (`native`)
- **Sellable availability (`native/commands/catalog.rs`, `sales.rs`, `exchanges.rs`, `layaways.rs`)**:
  - Extend `ProductStockDto` and `ProductStoreStockDto` with `reserved_un_deducted_qty` and `available_qty`. Update `PRODUCT_STOCK_SELECT` and `product_store_inventories_for`.
  - Add a shared transactional helper `query_available_qty(tx, store_id, product_id)` and enforce `available_qty >= requested_qty` inside `create_sale_headless`, `complete_exchange_headless`, and `open_layaway_headless`.
- **Net-applied sales cash (`native/commands/sales.rs`)**:
  - Add `tendered_cents: Option<i64>` to `PaymentInput`.
  - Validate every leg (`amount_cents > 0`, method valid, non-cash has `tendered_cents` absent or equal to `amount_cents` with `change_cents == 0`, cash has `tendered >= applied`, total applied equals `total_cents`, reject insufficient total tender or non-cash overpayment).
  - Store exact net `applied_cents` in `sales_mixed_payments.amount_cents` and cash `cash_movements.amount_cents`, plus exact `tendered_cents` and `change_cents = tendered_cents - applied_cents`.
- **Layaway commands (`native/commands/layaways.rs`, `native/lib.rs`, `native/db.rs`)**:
  - `open_layaway`: accept `payments: Option<Vec<PaymentInput>>` while preserving legacy single-method fields and `$0` opening without payment. Execute in one SQLite transaction: check `available_qty`, snapshot `size_snapshot`, `color_snapshot`, `client_phone_snapshot`, validate all legs (any failed leg rolls back entire opening — zero partial payments, orphaned layaways, stock movements, or outbox events), write net cash `cash_movements`, enqueue ONE `LayawayOpened` event.
  - `record_layaway_payments` (retain `record_layaway_payment_headless` wrapper for legacy callers/tests): accept `layaway_id`, `payments: Vec<PaymentInput>`, `expected_balance_cents: Option<i64>`, `is_liquidation: Option<bool>`, `cashier_name`. Inside one SQLite transaction: verify `status == 'open'`, enforce stale-balance guard (`expected_balance_cents` matches current remaining), reject zero/negative legs, invalid methods, non-cash overpayment/change, insufficient tender, abono > remaining, or liquidation != exact remaining; write N `layaway_payments` rows sharing `batch_id` with net `amount_cents`, `tendered_cents`, `change_cents`; update `layaways` once; write net cash `cash_movements`; on payoff (`new_balance == 0`) deduct stock once if `!stock_already_deducted` and delete client only if no other open layaways exist; enqueue ONE `LayawayPayment` event.
  - `list_layaways`: accept optional store-scoped filters `{ query, status_filter: "open" | "overdue" | "paid" | "cancelled" | "expired_return" | "all", date_from, date_to }` matching folio, retained client name, and phone snapshot, using local date boundaries.
  - `get_layaway_detail(layaway_id)`: store-scoped; returns `LayawayDetailDto` with saved item snapshots (never live product fallbacks), missing-items/missing-variant flags, chronological `payments` (with cashier name, method, net amount, tendered, change, reference, `batch_id`), closure metadata (`closedReason`, `closedAt`, `closedByName`, `closedStockEffect`), and `clientRecordDeleted`.
  - `cancel_layaway`: grant `"layaways"` (no PIN); atomic transaction verifying `status == 'open'`; sets `closed_reason = 'cancelled'`, `closed_at`, `closed_by_cashier_id`, `closed_by_name`, `closed_stock_effect` (`restored_deducted_stock` vs `reservation_released` vs `no_stock_change`); fixes migrated stock restoration `inventory_movements.reason` from `'master_adjustment'` to `'layaway_cancelled'`; logs `cashier_audit(action = 'layaway_cancel')`; preserves client record and all prior payments; enqueues `LayawayCancelled`.
  - `return_expired_layaway`: grant `"layaways"` (no PIN); enforces `days_between_now(&opened_at) > 60` (day 61+; rejects day 60); uses fixed `layaway_items` quantities only; delegates to the atomic cancellation core with `closed_reason = 'expired_return'`; logs `cashier_audit(action = 'layaway_expired_return')`; enqueues `LayawayCancelled` with `reason = Some("expired_return")` and `stock_restored`.
  - Register new commands (`record_layaway_payments`, `get_layaway_detail`, `return_expired_layaway`) in `native/lib.rs`.
- **Sync worker (`native/sync_worker.rs`)**:
  - Outbound: serialize multi-leg `initial_payments` / `legs`, item snapshots, and `LayawayCancelled` metadata (`reason`, `cashier_id`, `cashier_name`, `stock_effect`, `stock_restored`).
  - Inbound pull: handle `SyncEvent::LayawayCancelled` idempotently — update `layaways` closure columns and, only when `p.stock_restored == Some(true)` and not already applied, restore remote `store_inventory` with idempotent movement tracking.

### 4. Desktop Rust Corte local-day alignment and combined receipts (`native`)
- Update `native/commands/corte.rs` and `native/db.rs`:
  - Replace UTC `Utc::now()` + `LIKE '{date}%'` with `chrono::Local::now().format("%Y-%m-%d")` default and SQLite local-date filtering `COALESCE(substr(datetime(..., 'localtime'), 1, 10), substr(..., 1, 10)) = ?2` across `sales_tickets.sold_at`, `layaway_payments.paid_at`, and `exchanges.created_at`.
  - Accept `date_iso: Option<String>` in **both** `get_corte_summary` and `close_corte`, reusing the exact same summary computation so preview and final close always match.
  - Apply defensive net-cash SQL on `sales_mixed_payments` (`CASE WHEN tendered_cents > 0 AND amount_cents = tendered_cents AND change_cents > 0 THEN amount_cents - change_cents ELSE amount_cents END`) so historical gross-overpayment rows never distort Corte.
  - Scope `layaway_payments` strictly by `lp.store_id = ?1 AND l.store_id = ?1` **without** filtering `l.status`, so prior payments on cancelled/expired layaways remain counted on their payment date and payoffs never add the full layaway value.
  - Extend `CorteSummaryDto` (preserving all existing fields) with:
    - `combined_receipts_cents` (`sales_total_cents + layaway_deposits_cents`, excluding `exchanges_net_cents`),
    - `layaway_cash_cents`, `layaway_card_cents`, `layaway_transfer_cents`, `layaway_voucher_cents`,
    - `total_cash_cents`, `total_card_cents`, `total_transfer_cents`, `total_voucher_cents`.

### 5. Shared payment controls, strict money parsing & Venta checkout (`web`)
- Add `web/lib/paymentMethods.tsx` (inline SVG icons + labels) and `web/components/PaymentMethodControl.tsx` (accessible segmented `radiogroup`, arrow-key hint, selected state, caret-safe `ArrowLeft`/`ArrowRight`).
- Add `parseStrictPesosToCents` + input/paste/drop guards in `web/lib/format.ts`; update `web/types/pos.ts` and `web/lib/ipc.ts` for new DTOs and IPC wrappers (`recordLayawayPayments`, `getLayawayDetail`, `returnExpiredLayaway`, `listLayaways` filters, `closeCorte` with `dateIso`, `availableQty`).
- Update `web/components/StockReadout.tsx` to display/use `availableQty` consistently alongside `stockQty` and `apartadosQty` (honoring `stock_local`).
- Refactor `web/components/SalesView.tsx` & `web/styles.css`:
  - Replace method buttons with `<PaymentMethodControl />`.
  - Remove the separate `Saldo restante` KPI panel. Before partial legs, `Total a cobrar` displays the full sale total; after `Agregar pago parcial`, display the inline arithmetic expression (e.g., `$700.00 − $200.00 − $50.00 = $450.00`) with the current due figure styled with `.pos-total-due-amount` (`calc(32px * var(--pos-text-scale, 1))`, matching `Total a pagar`).
  - Preserve item count, removable payment legs, immediate recalculation on edits/removal/method change, per-method reference/confirmation rules (`card`/`voucher` required + auto-focus; `transfer` optional without stealing amount focus; exact noncash defaults; no cash-change logic on noncash), strict money validation (blocking invalid paste/input, zero legs, short cash, noncash overpayment), net-applied payload with `tenderedCents`, double-submit/repeat-Enter lock, `availableQty` cart validation, and initial receipt printing.

### 6. Layaway payment modal, `Ver prendas`, searchable history, cancel & expired return (`web`)
- Create `web/components/LayawayPaymentModal.tsx`:
  - Shared Venta-style modal used for initial `anticipo` (preserving `$0` opening without payment where allowed), `Abonar`, and `Liquidar` (locked to exact `balanceCents`).
  - Displays folio/ticket, customer snapshot, current balance, intended payment, `<PaymentMethodControl />`, mixed-method partial legs (add/remove, per-method reference, running unpaid amount), cash tender & live change calculation (`$500` cash on `$250` abono -> `$250` change, posts `$250`, resulting balance `$350`), strict money validation (reject zero legs, insufficient tender, invalid paste, noncash change/overpayment, abono > remaining), Escape/Cancel no-op, and duplicate-submit guard + stale-balance conflict feedback.
- Create `web/components/LayawayDetailModal.tsx` (`Ver prendas`):
  - Accessible from any open, overdue, paid, cancelled, or expired-returned record.
  - Shows folio, status/closed-reason badge, customer snapshot (`clientRecordDeleted` indicator if removed on payoff), saved item table (`productName`, `barcode`, `qty`, `unitPriceCents`, subtotal, `sizeSnapshot`/`colorSnapshot`, with honest missing-data banners for legacy/migrated `NoOpenTicket` rows — never live catalog values), chronological payment timeline with shared payment icons, totals, and closure audit block (`closedByName`, `closedAt`, `closedStockEffect`, no-automatic-refund note).
- Refactor `web/components/ClientsView.tsx` & `web/styles.css`:
  - Store-scoped searchable history bar (folio, retained client name, phone), status filter tabs (`Activos`, `Vencidos (>60 días)`, `Liquidados`, `Cancelados y devueltos`, `Todos`), and local date range (`Desde` / `Hasta`).
  - Open records expose `Ver prendas`, `Abonar`, `Liquidar`, and a visually distinct `Eliminar / Cancelar` action; open records with `isOverdue60d` (`daysOpen > 60`) also expose `Devolver prendas a piso`. Paid, cancelled, and expired-returned records are read-only with `Ver prendas`.
  - Add explicit confirmation modals for both `Eliminar / Cancelar` and `Devolver prendas a piso` displaying folio, garments & quantities (for return), prior paid amount, remaining balance, exact stock consequence (`liberar apartado` vs `restaurar existencia descontada`), and explicit "Sin reembolso automático" notice. Zero PIN prompts.
  - Guard against stale selection, double activation, and concurrent payoff/cancellation errors (refresh list cleanly on conflict).

### 7. Corte UI reconciliation (`web`)
- Update `web/components/CorteView.tsx` & `web/styles.css`:
  - Add prominent `Total cobrado (Ventas + Apartados)` card showing `combinedReceiptsCents` with explicit subtitle noting exchange differences are excluded.
  - Preserve separate `Ventas`, `Cobros de Apartados`, `Neto Cambios`, and `Efectivo Esperado en Caja` cards.
  - Upgrade the four per-method cards (`Efectivo`, `Tarjeta`, `Transferencia`, `VALETODO`) to reuse the shared icon mapping from `web/lib/paymentMethods.tsx`, clearly displaying `Todos los cobros` (`total_*_cents`) as the headline figure with explicit `Ventas` and `Apartados` sub-figures.
  - Pass `summary.date` (`dateIso`) into `closeCorte`, and validate `Efectivo contado` with `parseStrictPesosToCents` (explicit `$0.00` allowed; invalid text blocked).

### 8. Automated tests, consecutive F-key check & disposable Windows VM acceptance
- **Frontend tests (`web/__tests__/`)**: extend `pos.test.tsx`, `reports_and_checkout.test.tsx`, and add focused `payments_layaways_corte.test.tsx` covering every UI scenario in the Verification Matrix below, plus literal consecutive top-bar F-key assertion (`F1`–`F7`, `F9`, `F10`, `F12`) and computed equal font-size assertion for `Total a cobrar` vs `Total a pagar` at `100%` and `150%`.
- **Rust unit & integration tests**:
  - `core`: protocol v2 legacy/multi-leg/cancelled serde & migration tests.
  - `native` (`desktop_backend_tests.rs`): availability math (ordinary vs migrated, 10 units / 2 held -> 8 before -> 10 after), net-applied cash sale & change, atomic mixed-method layaway open/abono/liquidar + second-leg rollback + stale balance + retry, day 60 reject vs day 61 accept on `return_expired_layaway`, both cashier & admin without PIN, client retention on cancel vs cleanup on payoff (single vs multiple open layaways), Corte local-midnight boundary, split dates, multi-store isolation, and cancelled layaway payment retention.
  - `server` (`integration_tests.rs` with isolated `TEST_DATABASE_URL`): multi-leg `LayawayOpened`/`LayawayPayment` projection, `LayawayCancelled` (`cancelled` & `expired_return`, day 60 reject vs day 61 accept, replay idempotency never yielding 12 units), and admin inventory `available_qty`.
- **Required commands (from repo root)**:
  ```sh
  pnpm --dir apps/pos-desktop typecheck
  pnpm --dir apps/pos-desktop test
  pnpm --dir apps/pos-desktop build
  RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core -p pos-desktop -p master-server
  ```
- **Windows packaging & disposable VM verification**:
  - If any change touches Windows installation, packaging, or setup launchers, commit and push to `origin/main` first so `.github/workflows/build-windows.yml` produces fresh `POS-LocalTest` and `POS-Production-Kit` artifacts for the exact revision.
  - Verify the exact installed Windows build in a disposable copy of `/data/VMs/pos-win-test/scripts/vm.sh` (preserving the original disk, isolated network/fixtures): run Venta mixed payment & cash change, layaway anticipo/abono/liquidar, day-61 manual return of expired garments, subsequent catalog/checkout stock lookup (`8` -> `10`), restart persistence, returning-customer claim lookup (`Ver prendas` on closed/expired record), Corte summary & final close, and offline sync replay. Record revision, artifact hashes, guest OS, steps, redacted evidence, and any untested paths.

## Verification matrix (1:1 with spec)

| Spec check | Automated coverage | Installed Windows VM check |
| --- | --- | --- |
| Every method by click & arrows, references, partials, removal, exact/overpay/short cash, invalid paste, repeat Enter, icons, focus, equal total size, scaled layouts | Vitest (`SalesView`, `PaymentMethodControl`, `format.ts`) + CSS computed-size assertion at 100% & 150% | Keyboard/mouse Venta checkout walkthrough at 100% and 150% |
| `$600` balance -> `$250` abono w/ `$500` cash (`$250` change, `$350` remaining, 1 `$250` receipt & cash movement) -> liquidate `$350` (`$0` due); rollback, stale state, retry | `desktop_backend_tests.rs` + Vitest (`LayawayPaymentModal`) | Real abono + liquidation + cash drawer / Corte check |
| Mixed anticipo/abono/liquidar (`$500` due w/ `$200` card + `$500` cash -> `$200` card + `$300` cash, `$200` change); fail 2nd leg -> full rollback | `desktop_backend_tests.rs` + `integration_tests.rs` + Vitest | Real mixed layaway payment + sync round-trip to isolated server |
| 2 held of 10 -> 8 sellable before manual return, 10 after (ordinary & migrated); day 61 alone no-op; both roles no PIN; replay never 12; closed record searchable | `desktop_backend_tests.rs` + `integration_tests.rs` + Vitest (`ClientsView`) | Expired return in installed app, immediate stock lookup (`10`), sync replay, claim retrieval |
| Current, migrated, overdue, paid, cancelled, multiple open layaways per client; day 60 vs 61; snapshots after product edit; cancel confirm/dismiss; search after restart; offline sync; no auto-refund | `desktop_backend_tests.rs` + `integration_tests.rs` + Vitest (`ClientsView`, `LayawayDetailModal`) | Edit product, close/cancel layaway, restart app, search & inspect `Ver prendas` |
| `$1,000` sales (`$400` cash) + `$250` cash abono + `$100` card payoff -> `$1,350` combined, `$350` layaway receipts, `$650` expected cash; multi-store, local midnight, split dates, cancelled prior payments, final close | `desktop_backend_tests.rs` + Vitest (`CorteView`) | Verify Corte summary figures and matching final close on local date |
| Desktop, Rust, sequential F-keys (`F1`–`F7`, `F9`, `F10`, `F12`) & Windows VM E2E | All 4 root test/build commands + literal key-bar test | Disposable VM run with recorded revision, hashes, and evidence |

## Ready execution prompt

```text
Implement Stage 3 (Venta, Apartados and Corte) strictly following `/data/Projects/POS/docs/plan/pos-payments-layaways.md` and `/data/Projects/POS/specs/pos-payments-layaways-gscv.md`.

Execution rules:
- Execute tasks 1 through 8 in order:
  1. `crates/pos-core/migrations/{sqlite,postgres}/0004_layaway_payments_and_lifecycle.sql`, `crates/pos-core/src/{db.rs,sync/protocol.rs}`.
  2. `apps/master-server/src/routes/{sync.rs,admin.rs}`.
  3. `apps/pos-desktop/src-tauri/src/{commands/{catalog,sales,exchanges,layaways}.rs,db.rs,lib.rs,sync_worker.rs}`.
  4. `apps/pos-desktop/src-tauri/src/commands/corte.rs`.
  5. `apps/pos-desktop/src/{lib/{format.ts,ipc.ts,paymentMethods.tsx},types/pos.ts,styles.css,components/{PaymentMethodControl,StockReadout,SalesView}.tsx}`.
  6. `apps/pos-desktop/src/components/{LayawayPaymentModal,LayawayDetailModal,ClientsView}.tsx`.
  7. `apps/pos-desktop/src/components/CorteView.tsx`.
  8. Tests across `apps/pos-desktop/src/__tests__/`, `apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs`, `crates/pos-core/`, and `apps/master-server/tests/integration_tests.rs`.
- Preserve Part 1 consecutive top-bar F-keys (`F1`–`F7`, `F9`, `F10`, `F12`) and Stage 2 forward-compatibility (`parseStrictPesosToCents`, `--pos-total-amount-size` / `.pos-total-due-amount`).
- Run from `/data/Projects/POS`:
  - `pnpm --dir apps/pos-desktop typecheck`
  - `pnpm --dir apps/pos-desktop test`
  - `pnpm --dir apps/pos-desktop build`
  - `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core -p pos-desktop -p master-server` (with isolated `TEST_DATABASE_URL`)
- Verify installed Windows behavior in a disposable VM via `/data/VMs/pos-win-test/scripts/vm.sh` (without mutating the base disk) and record exact revision, artifact hashes, and verification evidence before closing.
```
