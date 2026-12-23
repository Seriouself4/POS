# Implementation Plan: POS Desktop UI/UX Fixes & Keyboard Ergonomics

[Source specification](../../specs/pos-desktop-ui-ux-fixes-gscv.md) · [Standalone HTML/CSS Layout Preview](../mockups/pos-desktop-ui-ux-fixes-preview.html) · Planning baseline anchored to `specs/pos-desktop-ui-ux-fixes-gscv.md` (immutable task anchor)

## Goal Description
Resolve 9 concrete UI/UX, layout, keyboard-navigation, and search defects in `apps/pos-desktop` (and its local SQLite client/layaway/inventory-filter handlers) so daily cashier workflows across Ventas (`F1`), Clientes (`F2`), Productos (`F3`), Inventario (`F4`), and Historial (`F7`) have crisp alignment, clean top chrome, immediate cursor focus on primary inputs, accent/`ñ`-insensitive search with wrap-cycling `Tab` suggestions, non-obstructive completion popovers, inline inventory adjustments, and selectable Conteo/Resumen filters.

## Scope
- **Editable:**
  - `apps/pos-desktop/src-tauri/src/commands/layaways.rs`
  - `apps/pos-desktop/src-tauri/src/commands/inventory.rs`
  - `apps/pos-desktop/src-tauri/src/lib.rs`
  - `apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs`
  - `apps/pos-desktop/src/lib/ipc.ts`
  - `apps/pos-desktop/src/types/pos.ts`
  - `apps/pos-desktop/src/hooks/useTabCompletion.ts`
  - `apps/pos-desktop/src/components/CompletionList.tsx`
  - `apps/pos-desktop/src/styles.css`
  - `apps/pos-desktop/src/App.tsx`
  - `apps/pos-desktop/src/components/CatalogView.tsx`
  - `apps/pos-desktop/src/components/SalesReportPanel.tsx`
  - `apps/pos-desktop/src/components/InventoryView.tsx`
  - `apps/pos-desktop/src/components/InventorySummaryPanel.tsx`
  - `apps/pos-desktop/src/components/HistoryView.tsx`
  - `apps/pos-desktop/src/components/SalesView.tsx`, `ClientsView.tsx`, `RestockQueuePanel.tsx`, `ExchangeModal.tsx` (only to bind `onFocus={comp.onFocus}` for focus-gated `useTabCompletion`)
  - `apps/pos-desktop/src/__tests__/` (`pos.test.tsx`, `engines.test.ts`, `pos_input_products.test.tsx`, `reports_and_checkout.test.tsx`, `inventory_summary.test.tsx`, `search_performance_and_guards.test.tsx`)
- **Read-Only:**
  - `apps/pos-desktop/src/components/ConfigView.tsx`
  - `crates/pos-core/src/search.rs`, `crates/pos-core/src/inventory_report.rs`
  - `apps/pos-desktop/src-tauri/src/commands/catalog.rs` (`list_product_store_inventories_headless` verified accurate)
- **Out of Scope:** Adding `Por enviar` to `F6 Configuración`, changing stock/apartados math, changing `F1`–`F7` key assignments, DB migrations, sync protocol changes, or `apps/master-server` edits.

## User Review Required

> [!IMPORTANT]
> **Pre-Implementation Layout Preview Gate (Constraint #1):** Open and review [pos-desktop-ui-ux-fixes-preview.html](../mockups/pos-desktop-ui-ux-fixes-preview.html) in a browser before approving implementation. It interactively demonstrates all 5 required layout changes (cleaned top chrome & focus map, F3 Existencias por Sucursal alignment & unobstructed price/cost, F4 Ventas/Reportes zero-gap offline notice, F4 Inventario inline `"Ajustar"` expansion, and F4 Conteo/Resumen filter bar) plus F7 Historial arrow navigation.

> [!NOTE]
> **Design Decisions Confirmed in This Plan:**
> 1. **F4 Conteo/Resumen dropdowns (#9):** `Estilo`, `Talla`, and `Categoría` use uniform native `<select>` dropdowns populated by a new read-only `get_inventory_filter_options` IPC (in `inventory.rs`), returning deduplicated, sorted catalog values unaffected by active filter narrowing. Because `inventory_report.rs` matches `estilo`, `size`, and `category` by exact normalized equality, `<select>` eliminates partial-string zero-result misses while `"Buscar SKU, código o prenda"` remains free-text substring search. (If you prefer a searchable combobox specifically for `Estilo`, say so before approval.)
> 2. **F7 Historial initial focus (#7):** Removing `autoFocus` from `<input type="date">` and focusing the sales list container on open lets cashiers press `F7` then `ArrowDown`/`ArrowUp` immediately to browse today's sales. Focusing `<input type="date">` (via click or `Shift+Tab`) preserves native date-segment arrow editing, and pressing `Enter` in the date input returns focus to the sales list.
> 3. **`useTabCompletion` `Tab` / `Shift+Tab` contract (#5, #6):** Replaces legacy prefix-autocomplete-on-`Tab` with wrap-cycling highlight on `Tab` / `Shift+Tab` while open (`Enter` confirms, `Escape` closes so next `Tab` advances focus). Programmatic `query` updates while unfocused never open popovers. Existing `engines.test.ts` assertions for the old prefix-fill `Tab` flow will be updated to the new spec.

## Key Codebase Findings
1. **Numeric header specificity (`apps/pos-desktop/src/styles.css:275-323`):** `table.pos-table th` (`0,1,2`) sets `text-align: left`, overriding `.num` (`0,1,0`). Existencias por Sucursal (`CatalogView.tsx:953-1034`) has unconstrained column widths across 5 columns.
2. **Duplicate focus bar & top chrome (`apps/pos-desktop/src/App.tsx:28-42, 164-201, 309-360, 397-419`):** `useEffect` focuses `viewFocusRef` (`view-focus-heading`) instead of `PRIMARY_CONTROL_SELECTORS[activeTab]`. Top bar renders `network-status-pill`, `Por enviar: {syncPendingCount}`, secondary `session.offline` cap text, and `offline-capabilities-banner`. No `usePosHotkeys` shortcuts depend on `.view-focus-bar`.
3. **420px vertical gap in Ventas/Reportes (`styles.css:1652-1658`, `SalesReportPanel.tsx:262-311`):** `.offline-cap-grid` has `flex: 1 1 420px` inside a flex-column panel, pushing controls/KPIs down by ~420px, and renders a redundant `"Inventario CSV"` (`"Ir a Conteo / Resumen"`) card.
4. **Accent-sensitive client/layaway search (`apps/pos-desktop/src-tauri/src/commands/layaways.rs:128-174, 302-355, 362-472`):** `list_clients_headless` and `list_active_layaways_headless` use SQL `LIKE` (accent-sensitive); `list_layaways_headless` filters in Rust using `.to_lowercase().contains()` (accent-sensitive). `pos_core::search::normalize_text` (`crates/pos-core/src/search.rs:6-45`) already implements NFD mark-stripping (`ñ` → `n`, `á` → `a`).
5. **Unfocused popover opening (`useTabCompletion.ts:214-261`, `CatalogView.tsx:214-237, 279-302`):** `selectExistingProduct` programmatically updates `form.size`/`form.color`; `useTabCompletion` fetches and sets `isOpen = true` on `query` change regardless of DOM focus, covering `#prod-price`/`#prod-cost`.
6. **Off-screen adjustment form (`InventoryView.tsx:41-87, 111-145, 358-402, 691-723`):** `"Ajustar Existencia"` sits in a separate bottom `.panel` below the table; `NumericInput` (`#inv-delta`) already supports `forwardRef<HTMLInputElement>`.
7. **Missing `estilo` in `complete_catalog_field` (`catalog.rs:995-1081`, `InventorySummaryPanel.tsx:26-33, 186-214`):** `complete_catalog_field` only handles `"color" | "size" | "category"` and caps at 500; `inventory_report.rs:138-142` derives `estilo` via `split_legacy_name_and_size(&item.name, ...).0`.

---

## Proposed Changes

### Phase 1: Rust Backend — Accent/`ñ`-Insensitive Search & Distinct Inventory Filter Options

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/layaways.rs`
- Import `pos_core::search::normalize_text`.
- `list_clients_headless(state, query)`: When `query` trims to non-empty, compute `let q = normalize_text(trimmed);`, query clients ordered by `full_name ASC`, filter in Rust on `normalize_text(&full_name).contains(&q) || phone.as_deref().is_some_and(|p| normalize_text(p).contains(&q))`, and `.take(200)`. Keep `LIMIT 200` when `query` is empty/None.
- `list_active_layaways_headless(state, query)`: Fetch open layaways (`ORDER BY l.opened_at ASC`) and when `query` is non-empty, filter in Rust with `normalize_text` across `ticket_number`, `client_name_snapshot`, `client_phone_snapshot`, live `c.full_name`, and live `c.phone`.
- `list_layaways_headless(state, filter)`: Replace `.to_lowercase().contains(&q)` at lines 435–466 with `normalize_text(...)` across `folio`, `snap_name`, `snap_phone`, `live_name`, `live_phone`.

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/inventory.rs` & `apps/pos-desktop/src-tauri/src/lib.rs`
- Add `InventoryFilterOptionsDto { pub estilos: Vec<String>, pub sizes: Vec<String>, pub categories: Vec<String> }`.
- Add `get_inventory_filter_options_headless(state)` + `#[tauri::command] pub async fn get_inventory_filter_options(state)` (authorized via `"stock_local|stock_other"`):
  - Query active products (`name`, `size`, `category` / department join consistent with `get_inventory_summary`), derive `estilo` via `pos_core::inventory_report` / `split_legacy_name_and_size(&name, ...).0`, deduplicate case/accent-insensitively (`normalize_text`), and sort alphabetically with no 500-item cap.
- Register `commands::inventory::get_inventory_filter_options` in `tauri::generate_handler!` in `lib.rs`.

#### [MODIFY] `apps/pos-desktop/src/types/pos.ts` & `apps/pos-desktop/src/lib/ipc.ts`
- Add `InventoryFilterOptionsDto { estilos: string[]; sizes: string[]; categories: string[] }` and `getInventoryFilterOptions(): Promise<InventoryFilterOptionsDto>`.

#### [MODIFY] `apps/pos-desktop/src-tauri/tests/desktop_backend_tests.rs`
- Add integration tests verifying:
  - Searching `"nino"`, `"pena"`, `"peña"`, `"jose"`, `"josé"` matches `"Niño"`, `"Peña"`, `"Pena"`, `"José"` in `list_clients_headless`, `list_active_layaways_headless`, and `list_layaways_headless`.
  - `get_inventory_filter_options_headless` returns deduplicated sorted `estilos`, `sizes`, and `categories`.

---

### Phase 2: `useTabCompletion` Wrap-Cycling & Focus-Gated Popovers (#5, #6)

#### [MODIFY] `apps/pos-desktop/src/hooks/useTabCompletion.ts`
- Add focus tracking: `isFocusedRef = useRef(false)`, expose `onFocus: () => void` (sets `isFocusedRef.current = true`), update `onBlur` (sets `isFocusedRef.current = false` and calls `close()`).
- Gate the `[query, enabled, debounceMs]` `useEffect` and `executeFetch` result application on `isFocusedRef.current`: if `!isFocusedRef.current`, cancel pending timer, do not fetch, and keep `isOpen = false`.
- Update `onKeyDown`:
  - `Tab` (when `isOpen && items.length > 0`): `e.preventDefault()`, advance `highlightedIdx` forward wrapping `(prev < 0 || prev >= items.length - 1) ? 0 : prev + 1`.
  - `Shift+Tab` (when `isOpen && items.length > 0`): `e.preventDefault()`, move `highlightedIdx` backward wrapping `(prev <= 0) ? items.length - 1 : prev - 1`.
  - `Tab` / `Shift+Tab` (when `!isOpen` or `items.length === 0`): cancel pending fetch, do NOT `preventDefault()`, allowing native focus movement.
  - `Enter`: if `isOpen && highlightedIdx >= 0 && items[highlightedIdx]`, `e.preventDefault()`, confirm (`onSelect(item)` / fill canonical text) and close; preserve existing `isBarcodeField && highlightedIdx === -1` exact-barcode scan & 120ms dedup behavior.
  - `Escape`: when `isOpen || loading`, `e.preventDefault()`, `e.stopPropagation()`, close popover (`isOpen = false`, `highlightedIdx = -1`) without modifying input text so subsequent `Tab` moves focus normally.

#### [MODIFY] `apps/pos-desktop/src/components/CompletionList.tsx`
- Scroll the active highlighted option (`highlightedIdx`) into view (`el?.scrollIntoView?.({ block: 'nearest' })`) when `highlightedIdx` changes so keyboard `Tab`/`Shift+Tab`/`Arrow` cycling always keeps the selection visible.

#### [MODIFY] All 10 `useTabCompletion` call sites
- Wire `onFocus={comp.onFocus}` (composing with existing `onFocus` where present, e.g. `CatalogView` `refreshParseVocab()`) in:
  - `CatalogView.tsx` (`barcodeCompletion`, `nameCompletion`, `sizeCompletion`, `colorCompletion`) — also call `sizeCompletion.close(); colorCompletion.close();` inside `selectExistingProduct` defensively.
  - `SalesView.tsx` (`salesCompletion`)
  - `ClientsView.tsx` (`clientCompletion`, `layawayProductCompletion`)
  - `InventoryView.tsx` (`invCompletion`)
  - `RestockQueuePanel.tsx` (`restockCompletion`)
  - `ExchangeModal.tsx` (`exchangeCompletion`)

---

### Phase 3: Top Chrome, Direct Focus, Table Alignment & Ventas/Reportes Spacing (#1, #2, #3, #4)

#### [MODIFY] `apps/pos-desktop/src/styles.css`
- Fix numeric table header specificity:
  ```css
  table.pos-table th.num,
  table.pos-table td.num,
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  ```
- Add `.store-stock-table` column width & alignment classes (`.col-role`, `.col-qty`, `.col-adjust`, `.adjust-cell`) for Existencias por Sucursal.
- Replace `.offline-cap-grid` (`flex: 1 1 420px`) with `.report-offline-notice` (`flex: 0 0 auto; ...`) so zero vertical flex-basis gap appears in `SalesReportPanel`.
- Remove unused `.view-focus-bar`, `.view-focus-heading`, `.view-jump-btn`, `.offline-capabilities-banner` (grep `.status-pill` / `.offline-cap-*` first to avoid removing shared classes).
- Add styles for `.inv-row-editing`, `.inventory-inline-adjust-row`, `.inline-adjust-form`, `.history-list-wrap:focus`.

#### [MODIFY] `apps/pos-desktop/src/App.tsx`
- Remove `.view-focus-bar` (`view-focus-heading`, `viewFocusRef`, `"Ir al control principal"`, `VIEW_FOCUS_LABELS`). Keep a visually hidden `aria-live="polite"` region if desired for accessibility without visual chrome.
- Remove top-bar `network-status-pill`, `Por enviar: {storeStatus.syncPendingCount}`, secondary `session.offline` cap notice, and `offline-capabilities-banner`.
- Update the tab-change `useEffect` (`[activeTab, session]`, guarded when `!historyOpen && !exchangeOpen && !checkoutOpen`) to focus `PRIMARY_CONTROL_SELECTORS[activeTab]` directly (or `searchInputRef.current` for `ventas`), using a microtask/rAF fallback when the newly mounted view renders asynchronously.

#### [MODIFY] `apps/pos-desktop/src/components/CatalogView.tsx`
- Apply `className="pos-table store-stock-table"` and column classes (`col-role`, `num col-qty`, `col-adjust` + `.adjust-cell`) to the Existencias por Sucursal table (lines 953–1034).

#### [MODIFY] `apps/pos-desktop/src/components/SalesReportPanel.tsx`
- Remove the `"Inventario CSV"` (`"Ir a Conteo / Resumen"`) card from `showOfflineCapabilities` (lines 262–311) and render only the compact `.report-offline-notice` for `"Reportes consolidados / Ventas CSV"` (keeping `data-testid="report-offline-capabilities"` on the notice so tests can assert absence of `"Inventario CSV"` and presence of the local-only notice).

---

### Phase 4: Inline Inventory Adjustment, Conteo/Resumen Dropdowns & F7 Historial Arrows (#7, #8, #9)

#### [MODIFY] `apps/pos-desktop/src/components/InventoryView.tsx`
- Remove the bottom `"Ajustar Existencia"` `.panel` (lines 691–723).
- Update `handleEditProduct(item)` to toggle: `setEditingProduct((prev) => (prev?.id === item.id ? null : item))`, resetting `deltaQty('1')` and `reason('Ajuste de inventario')` when opening a row.
- In `InventoryTable` (lines 41–87), render each item as a `React.Fragment` with:
  - Product `<tr>` (`className={isEditing ? 'inv-row-editing' : undefined}`, button `aria-expanded={isEditing}`, label toggling `"Ajustar"` / `"Cerrar"` or keeping `"Ajustar"` with `aria-expanded` — keep `"Ajustar"` text or accessible name so existing/new queries find it cleanly).
  - Conditional inline `<tr className="inventory-inline-adjust-row" data-testid="inventory-inline-adjust-row"><td colSpan={canAdjust ? 6 : 5}>...</td></tr>` containing the adjustment `<form>` (`#inv-delta` with `ref={deltaInputRef}`, `#inv-reason`, `"Aplicar Ajuste"`, `"Cancelar"`).
- Add `useEffect` on `editingProduct?.id` to focus+select `deltaInputRef.current` (and scroll row into view via `?.scrollIntoView?.({ block: 'nearest' })`).
- Handle `Escape` in the inline form's `onKeyDown` (`e.preventDefault(); e.stopPropagation(); setEditingProduct(null);`).

#### [MODIFY] `apps/pos-desktop/src/components/InventorySummaryPanel.tsx`
- Remove `"Color tela"` and `"Color"` inputs from `FILTERS` and UI state/rendering.
- Fetch `getInventoryFilterOptions()` on mount, merging distinct values with `CATEGORY_PATHS` and (as fallback for mocked tests/initial rows) distinct `estilo`/`size`/`category` seen in loaded `report.rows` so dropdowns are always populated and never shrink when a filter is selected.
- Convert `"Estilo"`, `"Talla"`, and `"Categoría"` into `<select>` controls (`aria-label` / `<label>` preserved as `"Estilo"`, `"Talla"`, `"Categoría"`) with default `<option value="">Todos / Todas</option>`, updating immediately (no 120ms text debounce needed for selects; keep debounce only for `"Buscar SKU, código o prenda"`).

#### [MODIFY] `apps/pos-desktop/src/components/HistoryView.tsx`
- Remove `autoFocus` from `<input type="date">`; add `onKeyDown` on `<input type="date">` so `Enter` moves focus to `listContainerRef.current`.
- Add `ref={listContainerRef}`, `tabIndex={0}`, `aria-label="Lista de ventas del día"` to the sales `.pos-table-wrap`, and focus `listContainerRef.current` when `isOpen` becomes `true`.
- Add `ArrowDown` / `ArrowUp` handling on `.modal-card` (bailing out when `e.target` is `<input>`, `<select>`, or `<textarea>`):
  - `ArrowDown`: select index `0` if none selected, else `Math.min(idx + 1, sales.length - 1)`.
  - `ArrowUp`: select `sales.length - 1` if none selected, else `Math.max(idx - 1, 0)`.
  - Call `handleSelectSale(next.ticketId)` with a monotonic request-ID ref to drop stale out-of-order `getSaleDetail` responses, and scroll active row into view via `rowRefs.current.get(next.ticketId)?.scrollIntoView?.({ block: 'nearest' })`.

---

### Phase 5: Frontend Test Updates & Regression Coverage

#### [MODIFY] `apps/pos-desktop/src/__tests__/pos.test.tsx`
- Update `D4` (L1503–1512): assert `view-focus-heading` and `"Ir al control principal"` are NOT rendered, and switching `F1`–`F6` directly focuses `#sales-barcode-input`, `#client-search-input`, `#prod-barcode`, `#inv-scan-barcode`, `input[aria-label="Fecha del corte"]`, `#cfg-text-scale`.
- Update `D4-B` (L1540–1549): assert `network-status-pill`, `Por enviar`, secondary offline cap text, and `offline-capabilities-banner` are NOT rendered.
- Add tests for F7 Historial `ArrowDown`/`ArrowUp` stepping through sales & loading detail (and not hijacking `<input type="date">`), and F4 Inventario inline `"Ajustar"` expansion beneath the clicked row, `#inv-delta` focus, and `Escape` / `"Cancelar"` / re-click collapse.

#### [MODIFY] `apps/pos-desktop/src/__tests__/engines.test.ts`
- Bind `onFocus={comp.onFocus}` in `CompletionHarness` and focus input in typing tests.
- Update `Tab` / `Shift+Tab` tests to verify wrap-cycling highlighted suggestions while open, `Enter` confirmation, `Escape` closing so next `Tab` advances focus, and unfocused programmatic `query` changes never fetching or opening the popover.

#### [MODIFY] `apps/pos-desktop/src/__tests__/pos_input_products.test.tsx`
- Add regression test verifying F3 Enter load of an existing product updates `Talla`/`Color` without opening their popovers (keeping `#prod-price` / `#prod-cost` unobstructed), and verify Existencias por Sucursal renders `th.num` headers + `.store-stock-table` classes.

#### [MODIFY] `apps/pos-desktop/src/__tests__/reports_and_checkout.test.tsx`
- Update L802–803: assert `report-offline-capabilities` does NOT contain `"Inventario CSV"` or `"Ir a Conteo / Resumen"` while still surfacing `"Reportes consolidados / Ventas CSV"`.

#### [MODIFY] `apps/pos-desktop/src/__tests__/inventory_summary.test.tsx` & `search_performance_and_guards.test.tsx`
- Update filter assertions to confirm `"Color tela"` and `"Color"` inputs are absent, and test selecting options in `"Estilo"`, `"Talla"`, and `"Categoría"` dropdowns alongside `"Buscar SKU, código o prenda"`.

---

## Verification Plan

### Automated Tests
1. **Rust backend & search tests** (from `/data/Projects/POS`):
   ```bash
   RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core
   tools/test-workspace.sh
   ```
   (Or targeted desktop crate tests during iteration: `RUSTUP_HOME=/data/Apps/rustup cargo test --manifest-path apps/pos-desktop/src-tauri/Cargo.toml`.)
2. **Frontend typecheck, unit/component tests & build** (from `/data/Projects/POS/apps/pos-desktop`):
   ```bash
   pnpm typecheck && pnpm test && pnpm build
   ```

### Manual / Runtime Verification
- Review and approve [pos-desktop-ui-ux-fixes-preview.html](../mockups/pos-desktop-ui-ux-fixes-preview.html) before edits begin.
- Launch local POS desktop (`tools/linux-pos` for quick visual check; disposable Windows VM `/data/VMs/pos-win-test` if verifying Windows packaging/runtime) and confirm:
  1. F3 Existencias por Sucursal numeric headers and values align cleanly with `Ajuste`.
  2. Top bar omits offline pill, `Por enviar`, secondary offline notice, `offline-capabilities-banner`, and `.view-focus-bar`; switching F1–F6 immediately places cursor in the primary input.
  3. F4 Ventas/Reportes shows zero vertical whitespace gap and no `"Inventario CSV"` card.
  4. Searching `"nino"`, `"pena"`, `"jose"` finds `"Niño"`, `"Peña"`, `"José"` in Clients/Layaways; `Tab`/`Shift+Tab` wrap-cycles open popovers, `Enter` selects, `Escape` closes.
  5. F3 Enter loading an existing product keeps Talla/Color popovers closed over Precio/Costo.
  6. F7 Historial `ArrowDown`/`ArrowUp` steps through the day's sales with live detail preview; focusing the date input still edits dates normally.
  7. F4 Inventario `"Ajustar"` expands inline directly below the clicked row with `#inv-delta` focused and collapses on `Escape`, `"Cancelar"`, submit, or re-click.
  8. F4 Conteo/Resumen shows no `Color tela` / `Color` inputs and provides selectable `Estilo`, `Talla`, `Categoría` dropdowns alongside `Buscar`.

---

## Launcher Prompt

```text
Implement the 9 POS desktop UI/UX, keyboard-navigation, and accent/ñ-insensitive search fixes in /data/Projects/POS.
- Spec (immutable anchor): /data/Projects/POS/specs/pos-desktop-ui-ux-fixes-gscv.md
- Plan (full details & verification): /data/Projects/POS/docs/plan/pos-desktop-ui-ux-fixes.md
- Approved layout preview: /data/Projects/POS/docs/mockups/pos-desktop-ui-ux-fixes-preview.html
Follow the plan's phases, scope guardrails, and Rust/frontend verification commands, then run the promote-agents-md check at close.
```
