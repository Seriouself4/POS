# Context Handoff — Lightweight Windows Clothing POS & 3-Store Migration

- **Handoff Generation:** 5
- **Workspace:** `/home/seriouself4/Data/Projects/POS` (Git branch `main`)
- **Plan & Spec Anchors:**
  - `docs/clothing-pos-windows-migration-plan.md`
  - `specs/clothing-pos-windows-migration-gscv.md`
  - `specs/firebird-15-schema-spike.md`
- **Root Coordinator Rule:** Keep root `<=100K` as a pure coordinator — delegate all code reads and file edits to subagents.
- **Note on Runtime Services:** Local PG 18.7 test cluster `/tmp/pos-pgdata` (socket `/tmp/pos-pgsock`, port `55432`, user `postgres`, trust auth) is **currently running**. `RUSTUP_HOME=/data/Apps/rustup` requires `BypassSandbox: true` for all `cargo` commands.

## Completed & Verified Phases
- **Phase 0 (Toolchain, Git & Workspace):** DONE (`rustc 1.100.1`, `node v26.13.1`, `pnpm 12.26.0`, `psql 18.7`, `age 1.4.0`, `zstd 1.6.0`, `Cargo.toml`, hardened `.github/workflows/build-windows.yml`, `/tmp/pos-pgdata` on `127.0.0.1:55432`).
- **Phase 1 (`crates/pos-core`):** DONE (`cargo test -p pos-core --all-features` 19/19 passed).
- **Phase 2 (`apps/master-server`):** DONE (`cargo test -p master-server`: 2 unit + 4 integration passed).
- **Phase 5 (`tools/store-port-wizard`):** DONE (`cargo test -p store-port-wizard`: 9/9 passed, 0 warnings).
- **Phase 4 (`tools/fdb-migrator`):** DONE (`cargo test -p fdb-migrator`: 13/13 passed — 8 unit + 5 integration against `pos_migrator_test` DB + exported `pos-master.db`, `pos-store2.db`, `pos-store3.db`, 0 warnings).
  - Read-only `inspect` smoke test against `/data/Downloads/PDVDATA.FDB` + 2 synthetic JSON stores verified: source SHA-256 unchanged (`fe87b3db26df5c9b7b0f3f6eda363fda588c7d9f4502b38f28e1fd7110c90a2d`), epoch `v2.x-active`, `39` depts, `3003` products, `16475` sales tickets, `2998` cortes, `965` cash movements, `311/393` pruned, `82` active (`74` `>365d` + `2` `no-open-ticket`, `3` `<=60d`, `3` `61-365d`), CP1252 NFC (`niña`, `dama rígido`, `Cubrebocas Médico`). Initial seeded `inventory_movements` use `reason = 'master_adjustment'` (`authorized_by_store_id = master_store_id`) to stay aligned with `pos-core`'s `0001_initial.sql`.
- **Phase 3B (`apps/pos-desktop` React/TS/Vitest Frontend):** DONE (`pnpm typecheck` 0 errors, `pnpm test` 7/7 passed in `src/__tests__/pos.test.tsx`, `pnpm build` built `apps/pos-desktop/dist/`).

## Remaining Work
1. **Phase 3A (`apps/pos-desktop/src-tauri/` Rust Backend) — Compiles 0 errors/0 warnings; only SQL schema alignment remains:**
   - All Rust modules (`db.rs`, `hardware/{mod,mock_sink,win_spool}.rs`, `sync_worker.rs`, `commands/{mod,config,catalog,inventory,sales,exchanges,layaways,corte}.rs`, `lib.rs`, `main.rs`, `tests/desktop_backend_tests.rs`) compile cleanly with 0 warnings, and `src/db.rs` `app_settings` is already aligned.
   - Split the remaining 9-file SQL alignment against `crates/pos-core/migrations/sqlite/0001_initial.sql` across **2 parallel leaf subagents** (so neither hits EoCC 60K):
     - **Worker A** (`src/db.rs`, `src/commands/{config,catalog,inventory}.rs`, `src/sync_worker.rs`):
       - `db.rs`: `enqueue_outbox` -> `sync_outbox(seq, event_id, event_type, payload_json, created_at, sent_at, acked_at, retry_count, last_error)`; `ensure_default_department` -> `departments(id, name, updated_at, deleted_at)`; `ensure_default_cashier` -> `cashiers(id, store_id, username, display_name, pin_hash, role, can_authorize_no_receipt_exchange, is_active, created_at, updated_at)`.
       - `commands/config.rs`: `SELECT COUNT(*) FROM sync_outbox WHERE acked_at IS NULL`.
       - `commands/catalog.rs`: `store_inventory.quantity`, `layaways.status = 'open'`, `layaway_items.quantity`, `products` NOT NULL `price_updated_at` & `price_updated_by_store_id`.
       - `commands/inventory.rs`: `store_inventory.quantity`, `inventory_movements(id, event_id, store_id, product_id, delta, reason, reference_id, authorized_by_store_id, cashier_id, created_at)`.
       - `sync_worker.rs`: `sync_state(key, value, updated_at)`, `sync_outbox WHERE acked_at IS NULL ORDER BY seq ASC` + `UPDATE ... SET acked_at = ?1 WHERE event_id = ?2`, align `departments`/`products`/`sales_tickets` in `apply_pulled_event`.
     - **Worker B** (`src/commands/{sales,exchanges,layaways,corte}.rs`, `tests/desktop_backend_tests.rs:177`):
       - `commands/sales.rs`: `sales_tickets(ticket_number, subtotal_cents, sold_at)`, `sales_ticket_items(barcode_snapshot, product_name_snapshot, quantity, line_total_cents)`, `sales_mixed_payments` (no `created_at`), `cash_movements(movement_type='in', reason, ...)`, `store_inventory.quantity`, `inventory_movements`.
       - `commands/exchanges.rs`: same ticket/payment/cash/inventory fixes + `exchanges(new_ticket_id, no_receipt, pin_authorized_by, returned_total_cents, difference_cents)` + `exchange_returned_items(id, exchange_id, product_id, barcode_snapshot, product_name_snapshot, quantity, unit_price_cents, line_total_cents)`.
       - `commands/layaways.rs` + `tests/desktop_backend_tests.rs:177`: `layaways(status IN ('open','paid','cancelled'), paid_at, client_name_snapshot, updated_at)` (update test line 177 to expect `"paid"`), `layaway_items(barcode_snapshot, product_name_snapshot, quantity, line_total_cents)`, `layaway_payments(store_id, paid_at)`, `store_inventory.quantity`, `cash_movements(movement_type='layaway_payment')`, `inventory_movements`.
       - `commands/corte.rs`: `sales_mixed_payments` join filters `st.created_at LIKE ?2`, `layaway_payments.paid_at LIKE ?2`, `exchanges` `SUM(difference_cents)`, `cortes(id, store_id, cashier_id, opened_at, closed_at, opening_cash_cents, cash_sales_cents, card_sales_cents, other_sales_cents, layaway_payments_cents, cash_in_cents, cash_out_cents, expected_cash_cents, counted_cash_cents, difference_cents, is_readonly_archive, notes)`.
   - Then run `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-desktop` and `cargo check -p pos-desktop` (`BypassSandbox: true`) -> 0 warnings, 7/7 passed.
2. **Phase 6 (Docs, `AGENTS.md`, Final Verification & PG Shutdown):**
   - Write `docs/cutover-runbook.md` (bilingual ES/EN 3-store cutover guide).
   - Follow `/home/seriouself4/.gemini/config/skills/promote-agents-md/SKILL.md` to create `AGENTS.md` from `specs/clothing-pos-windows-migration-gscv.md` + verified repo invariants and show its diff.
   - Run `RUSTUP_HOME=/data/Apps/rustup cargo test --workspace` (`BypassSandbox: true`, PG on `127.0.0.1:55432`), `cd apps/pos-desktop && pnpm typecheck && pnpm test`, `git status --short` (confirm zero `.fdb`/`.fbk`/`.db`/`.key`/`.env` files in workspace), and stop `/tmp/pos-pgdata` cleanly (`pg_ctl -D /tmp/pos-pgdata stop`).
