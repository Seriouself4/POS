# GSCV: POS Desktop UI/UX Fixes & Keyboard Ergonomics

- **Stage:** `Mid-Project`
- **Task Slug:** `pos-desktop-ui-ux-fixes`
- **Escalation Status:** `Proceed to Plan`

## Goal
Resolve 9 concrete UI/UX, layout, keyboard-navigation, and search issues in `apps/pos-desktop` (and its local SQLite client/layaway search handlers) so daily cashier workflows across Ventas (F1), Clientes (F2), Productos (F3), Inventario (F4), and Historial (F7) have clean visual hierarchy, immediate keyboard focus on actionable inputs, reliable accent/`ñ`-insensitive search with Tab cycling, and functional stock adjustments.

## Scope
- **Create / Edit:**
  - `docs/mockups/<preview>.html` (or temporary standalone HTML/CSS preview path chosen in `/plan`) — lightweight standalone HTML/CSS layout preview of affected views for approval before editing app code
  - `apps/pos-desktop/src/styles.css` — fix `table.pos-table th.num` right-alignment specificity, tighten Existencias por Sucursal column alignment/widths, remove `.offline-cap-grid` vertical `flex: 1 1 420px` gap bug, clean up removed focus-bar/offline-banner styles, style inline Inventario adjustment row and Conteo/Resumen filter comboboxes
  - `apps/pos-desktop/src/App.tsx` — remove `.view-focus-bar` (`view-focus-heading` + `"Ir al control principal"`), remove `offline-capabilities-banner` (`"Local disponible"` / `"Requiere servidor"`), remove top-bar `network-status-pill` (`"Sin conexión · Solo local"`), `Por enviar` (`syncPendingCount`), and secondary `session.offline` amount-limit notice; focus `PRIMARY_CONTROL_SELECTORS[activeTab]` directly on tab entry
  - `apps/pos-desktop/src/components/CatalogView.tsx` — align Existencias por Sucursal table columns cleanly; ensure loading/modifying a product via Enter never leaves Talla/Color popovers open over price/cost inputs
  - `apps/pos-desktop/src/components/SalesReportPanel.tsx` — remove redundant `"Inventario CSV"` (`"Ir a Conteo / Resumen"`) card from the offline/fallback state and eliminate the vertical gap above `"Ventas / Reportes"` controls and KPI cards
  - `apps/pos-desktop/src/components/InventoryView.tsx` — replace off-screen bottom `"Ajustar Existencia"` panel with an inline adjustment form expanded directly beneath the clicked product row (auto-focusing `#inv-delta`, `Escape` / `"Cancelar"` / re-click `"Ajustar"` to collapse)
  - `apps/pos-desktop/src/components/InventorySummaryPanel.tsx` — remove `"Color tela"` and `"Color"` filter input boxes; convert `"Estilo"`, `"Talla"`, and `"Categoría"` into selectable dropdown/combobox inputs populated from catalog/summary values alongside `"Buscar SKU, código o prenda"`
  - `apps/pos-desktop/src/components/HistoryView.tsx` — add `ArrowUp` / `ArrowDown` keyboard navigation across the day's sales list with live detail preview and scroll-into-view
  - `apps/pos-desktop/src/hooks/useTabCompletion.ts` — change open-popover `Tab` / `Shift+Tab` behavior to wrap-cycle highlighted suggestions (`Enter` confirms, `Escape` closes so `Tab` advances focus normally); suppress opening popovers from programmatic `query` updates while the input lacks DOM focus
  - `apps/pos-desktop/src-tauri/src/commands/layaways.rs` — normalize client and layaway search filtering in `list_clients_headless`, `list_active_layaways_headless`, and `list_layaways_headless` with `pos_core::search::normalize_text` for accent- and `ñ`/`n`-insensitive matching
  - `apps/pos-desktop/src-tauri/src/commands/catalog.rs` and `apps/pos-desktop/src/lib/ipc.ts` (only if needed) — expose distinct `estilo` / `size` values for Conteo/Resumen filter comboboxes if existing completion/summary payloads do not already supply full distinct option lists
  - `apps/pos-desktop/src/__tests__/` (`pos.test.tsx`, `engines.test.ts`, `reports_and_checkout.test.tsx`, `inventory_summary.test.tsx`, `pos_input_products.test.tsx`, `search_performance_and_guards.test.tsx`) — update obsolete assertions (removed banners/focus heading/old Tab-autocomplete behavior) and add regression coverage for all 9 fixes
- **Read-Only (inspect only):**
  - `apps/pos-desktop/src/components/SalesView.tsx`, `apps/pos-desktop/src/components/ClientsView.tsx`, `apps/pos-desktop/src/components/ConfigView.tsx` — verify focus selectors, search completion wiring, and that `ConfigView` remains untouched
  - `crates/pos-core/src/search.rs`, `crates/pos-core/src/inventory_report.rs` — confirm existing NFD normalization (`ñ` → `n`) and exact filter matching semantics
  - `apps/pos-desktop/src-tauri/src/commands/catalog.rs` (`list_product_store_inventories_headless`) — already verified accurate; keep stock/apartados calculation intact
- **Out of Scope / Non-Goals:**
  - Adding `Por enviar` (`syncPendingCount`) to `F6 Configuración` (`ConfigView.tsx`) or any other tab
  - Changing stock/apartados calculation logic in `list_product_store_inventories` (verified accurate; issue #1 is table header/column alignment)
  - Changing `F1`–`F7` shortcut assignments or adding/removing top-bar tabs
  - Backend schema migrations, sync protocol changes, or `apps/master-server` changes

## Constraints
1. **Pre-Implementation Layout Preview Gate:** During `/plan` (after this spec is locked and before editing any `apps/pos-desktop` code), generate a lightweight standalone HTML/CSS preview covering the affected layouts (F3 Existencias por Sucursal table, cleaned top chrome + focus targets, F4 Ventas/Reportes header-to-KPI spacing, F4 Inventario inline row adjustment, and F4 Conteo/Resumen filter bar) for explicit user approval.
2. **Table Numeric Alignment (#1):** `table.pos-table th.num` must right-align to match `td.num` across `.pos-table` tables, and Existencias por Sucursal columns (`Existencia`, `Apartados`, `Ajuste`) must align tightly with their numeric values/controls without wide visual disconnection.
3. **Direct Tab Focus Without Duplicate Chrome (#2, #3):** Removing `.view-focus-bar` must not break keyboard tab entry; switching to F1–F6 must immediately focus each tab's primary actionable input (`PRIMARY_CONTROL_SELECTORS[activeTab]`). Top bar must omit `"Local disponible"` / `"Requiere servidor"`, `"Sin conexión · Solo local"`, `"Por enviar"`, secondary `session.offline` cap text, and `"Ir al control principal"` cross-platform.
4. **Ventas / Reportes Layout (#4):** Offline/fallback notice in `SalesReportPanel` must not render the `"Inventario CSV"` (`"Ir a Conteo / Resumen"`) card and must not introduce vertical `flex-basis` whitespace above the report controls and KPI cards.
5. **Accent/Ñ-Insensitive Search & Tab Cycling (#5):** Product, client, and layaway searches must treat accented characters and `ñ`/`n` equivalently via NFD normalization. Across all `useTabCompletion` popovers, when suggestions are open, `Tab` cycles highlight forward (wrapping), `Shift+Tab` cycles backward (wrapping), `Enter` confirms the highlighted item, and `Escape` closes the popover so subsequent `Tab` moves focus to the next form control.
6. **Focus-Gated Completion Popovers (#6):** Programmatic updates to `useTabCompletion` queries (e.g., loading a product in F3 Productos via Enter or auto-parsing name fields) must never open suggestion popovers when the target input is not focused, preventing Talla/Color popovers from covering price/cost fields.
7. **F7 Historial Arrow Navigation (#7):** `ArrowUp` and `ArrowDown` must move selection through the displayed day's sales and update the selected sale detail pane accordingly, keeping the active row visible in the scroll container.
8. **Inline Row Adjustment (#8):** Clicking `"Ajustar"` in F4 Inventario must expand an inline delta/reason editor directly beneath the clicked product row, focus `#inv-delta`, and collapse on `Escape`, `"Cancelar"`, successful submit, or toggling `"Ajustar"` again.
9. **Conteo / Resumen Filter Set (#9):** Remove `"Color tela"` and `"Color"` inputs from the filter bar while keeping `Agrupar por`, `Existencias`, `Sucursal` (when permitted), `"Buscar SKU, código o prenda"`, and selectable dropdown/combobox controls for `"Estilo"`, `"Talla"`, and `"Categoría"`.

## Verification
- [ ] User reviews and approves the standalone HTML/CSS layout preview before any React/CSS/Rust edits begin.
- [ ] Frontend typecheck, unit/component tests, and production build pass in `apps/pos-desktop`:
  - `pnpm typecheck && pnpm test && pnpm build`
  - Targeted suites verify: `pos.test.tsx` (removed chrome/banners, direct primary input focus on tab entry, F7 `ArrowUp`/`ArrowDown` sale navigation, F4 inline `"Ajustar"` expand + `Escape` collapse), `engines.test.ts` (`Tab`/`Shift+Tab` wrap cycling, `Enter` confirm, `Escape` close, no popup on unfocused programmatic `query` update), `pos_input_products.test.tsx` (F3 Enter load leaves Talla/Color popovers closed; `th.num`/`td.num` alignment), `reports_and_checkout.test.tsx` (no `"Inventario CSV"` card in `SalesReportPanel`), `inventory_summary.test.tsx` (no `Color tela`/`Color` inputs; `Estilo`, `Talla`, `Categoría` selectable options work).
- [ ] Rust tests pass for accent- and `ñ`/`n`-insensitive client/layaway search (e.g., searching `"nino"` / `"peña"` / `"jose"` matches `"Niño"` / `"Pena"` / `"José"` in `list_clients_headless`, `list_active_layaways_headless`, and `list_layaways_headless`):
  - `tools/test-workspace.sh` (or targeted `cargo test` in `apps/pos-desktop/src-tauri` + `pos-core`).
- [ ] Visual/runtime verification confirms: (1) Existencias por Sucursal headers and values align cleanly, (2) zero top-bar offline/pending/duplicate-tab chrome and immediate cursor focus on tab switch, (3) zero vertical gap in F4 Ventas/Reportes, (4) F3 Enter never obscures price inputs, (5) F7 arrows step through sales, (6) F4 `"Ajustar"` opens inline beneath the clicked row and collapses with `Escape`, (7) F4 Conteo/Resumen shows only selectable `Estilo`, `Talla`, `Categoría` + `Buscar`.

## Open Assumptions / Risks
- **Distinct filter values for `Estilo` and `Talla` (#9):** `InventorySummaryPanel` currently fetches grouped rows from `getInventorySummary` and static `CATEGORY_PATHS` for `Categoría`; during `/plan`, confirm whether `Estilo` and `Talla` dropdown options should be populated via existing `completeCatalogField` (or a small distinct-values query) so options remain available even when a filter narrows the current summary rows.
- **F7 Historial initial keyboard target (#7):** When F7 Historial opens, the date `<input type="date">` currently has `autoFocus`; pressing `ArrowDown` from the modal/list (or focusing the sales list when rows load) must work cleanly without blocking normal date editing—exact focus/key routing to be specified in `/plan`.
- **Existing test churn:** Tests from prior `pos-access-navigation` / `pos-input-products` / `pos-reports-study` specs explicitly assert `view-focus-heading`, `offline-capabilities-banner`, `report-offline-capabilities`, and old `Tab` prefix-autocomplete behavior; those tests will be intentionally updated to match the new spec.

---
**AGENTS.md Promotion Check:** None — all constraints are task-local.
