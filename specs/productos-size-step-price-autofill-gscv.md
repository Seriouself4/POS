# GSCV: Productos Size-Stepping Label Workflow & Autofill Price Changes

- **Stage:** `Mid-Project`
- **Task Slug:** `productos-size-step-price-autofill`
- **Escalation Status:** `Proceed to Plan`

## Goal
Speed up lavandería receiving and repricing in the `Productos` tab by letting staff step smoothly up/down through sibling sizes of a style+color (via Prev/Next buttons and `ArrowUp`/`ArrowDown`) with automatic focus on the label copies input for rapid `Enter`-to-print sticker batches, and by prompting an editable Autofill Price Change preview across sibling sizes and colors whenever a product's price changes.

## Scope
- **Create / Edit:**
  - `crates/pos-core/src/catalog_normalize.rs` — extract/expose a normalized sibling family key (style + fabric/weight qualifiers separated from size and color) and logical size sort key.
  - `crates/pos-core/src/db.rs` — add sibling lookup (ordered sizes for same style+color, plus other colors of the same style) and batch/multi-product price update helper reusing existing price-update persistence and sync outbox logic.
  - `apps/pos-desktop/src-tauri/src/commands/catalog.rs` — expose Tauri commands for fetching a product's sibling sizes/colors and applying confirmed autofill price updates under existing cashier `prices`/`catalog` grants.
  - `apps/pos-desktop/src/types/pos.ts` & `apps/pos-desktop/src/lib/ipc.ts` — add DTOs and IPC wrappers for sibling queries and autofill price apply.
  - `apps/pos-desktop/src/components/CatalogView.tsx` (and `NumericInput.tsx` if needed for key handling) — add Prev/Next size-stepping controls, `ArrowUp`/`ArrowDown` stepping with `#prod-label-copies` focus/select, `Enter`-to-print on `#prod-label-copies`, and the Autofill Price Change confirmation modal.
  - Unit & component tests in `crates/pos-core/`, `apps/pos-desktop/src-tauri/`, and `apps/pos-desktop/src/`.
- **Read-Only (inspect only):**
  - `crates/pos-core/src/fabric_color.rs` — reuse existing color/wash classification rules.
  - `crates/pos-core/src/sync/protocol.rs` & `crates/pos-core/migrations/` — preserve existing schema and `PriceUpdated` sync event contract (no migration or protocol bump).
  - `apps/pos-desktop/src/hooks/useTabCompletion.ts` — ensure autocomplete `ArrowUp`/`ArrowDown`/`Enter` precedence stays intact.
  - `.linux-pos-test/staggered-check/data/pos-blanco.db` — read-only reference for real Blanco naming, size, color, and price-tier patterns.
- **Out of Scope / Non-Goals:**
  - Database schema migrations, populating `product_groups`, or adding a manual style-grouping editor UI.
  - Hardcoded fixed surcharge lookup tables (autofill shifts by `±$Δ` from existing prices rather than overwriting relative size/color gaps with static formulas).
  - Auto-advancing to the next size immediately after printing (printing stays on the current size until the user presses Prev/Next or `ArrowUp`/`ArrowDown`).
  - Changes to EPL label layout/rendering (`crates/pos-core/src/epl/`) or top-bar F-key assignments.

## Constraints
1. **Automatic Sibling Matching & Logical Size Order:** Derive sibling groups on the fly from normalized name tokens, `size`, `color`, and top-level department (e.g., `Caballero`, `Dama`, `Infantil` — allowing siblings split across subcategories like `Caballero > Moda` and `Caballero > Vaquero` to match) while keeping distinct fabric/weight qualifiers (e.g., `12 Oz`, `Stretch`) separate. Sort sizes logically (numeric ascending/descending for numeric sizes `0, 1, 3..23`, `28..54`, `2..26`; canonical order `CH, S, M, L, G, XL` for letter sizes), not by legacy barcode order.
2. **Keyboard & Focus Ergonomics:** When a product with sibling sizes is loaded in `CatalogView.tsx`, both Prev/Next buttons and `ArrowUp`/`ArrowDown` (when no autocomplete dropdown is open and focus is not inside a native `<select>`) load the adjacent size of the same style+color and move focus + selection to `#prod-label-copies`. Pressing `Enter` inside `#prod-label-copies` prints the entered quantity and keeps focus on `#prod-label-copies` ready for the next arrow key; pressing `Enter` in the product form continues to step through/save the product. Guard against silently losing unsaved product form edits when stepping sizes.
3. **Autofill Price Change Formula & Modal UX:** When saving a price change (`new_price !== old_price`) on a product that has siblings, present an autofill confirmation dialog showing:
   - Each sibling's size, color/variant label, current price, and an individually editable proposed price initialized to `sibling_current_price + (new_price - old_price)` (clamped/validated `> 0`, preserving existing size step-ups and color/fabric premiums).
   - Same-style + same-color sizes checked by default; other colors of the same style grouped by color and unchecked/toggleable by default.
   - Explicit actions to apply the checked rows or save only the primary product without touching siblings.
4. **Authorization & Sync Compatibility:** Applying confirmed autofill prices must enforce the same cashier `prices` / `catalog` grant check as single-product edits, update prices atomically locally, and emit standard per-product `PriceUpdated` outbox events without breaking protocol v2 compatibility.
5. **Graceful Degradation:** Products without a parseable size or without siblings keep current single-product behavior (stepping controls disabled/hidden, no autofill prompt on price save).

## Verification
- [ ] `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core` passes new unit tests covering sibling style/fabric/color key extraction, logical numeric & letter size ordering, `12 Oz`/fabric separation, and cross-subcategory matching (including fixtures modeled on `Bombacho Bleach`, `Bombacho Stone`, `Black Bombacho`, `1/2 Campana Dark Stone`, and `Black Vaquero`).
- [ ] `tools/test-workspace.sh` passes Rust integration tests verifying sibling lookup IPC/DB queries, `±$Δ` batch price application, cashier `prices`/`catalog` permission enforcement, and `PriceUpdated` sync event emission per updated product.
- [ ] `pnpm typecheck && pnpm test && pnpm build` in `apps/pos-desktop` passes new `CatalogView` tests covering: Prev/Next & `ArrowUp`/`ArrowDown` stepping + `#prod-label-copies` focus/select, autocomplete `ArrowUp`/`ArrowDown` non-interference, `Enter` in `#prod-label-copies` printing without submitting the product form, `Enter` in the product form saving, dirty-edit guard on size step, and Autofill Price Change modal (`±$Δ` prefill, same-color checked / other-color toggleable, per-row price override, confirm vs single-only).
- [ ] Observable check in `tools/linux-pos` against a test session copy of the Blanco catalog: load a multi-size jean (e.g., `Bombacho Bleach 46`), step down through sizes with `ArrowDown` and Prev/Next while printing quantities via `Enter` in `#prod-label-copies`, then change a price and verify the autofill modal previews size step-ups + other colors, lets a row be edited, and persists only confirmed changes.

## Open Assumptions / Risks
- **Legacy name abbreviations:** A small number of legacy names abbreviate style words (e.g., `1/2 Camp Dark Stone 15` vs `1/2 Campana Dark Stone 15`); normalization should handle common known aliases where safe, while keeping false-positive merges conservative so unrelated styles never mix in autofill.
- **Dirty form guard on stepping:** If the user edits fields on the left form and presses Prev/Next or `ArrowUp`/`ArrowDown` before saving, we should warn/confirm rather than silently discarding edits.

---
**AGENTS.md Promotion Check:** None — all constraints are task-local.
