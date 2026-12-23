# Keyboard input, Productos and text size

[Source specification](../../specs/pos-input-products-gscv.md) · Scope 2 of 4 · Planning baseline `d0cb712` (Part 1 access/navigation landed in `98ea93a`)

## Scope

- **Mockups (review gate before UI code)**: standalone, offline-openable (`file://`, zero external assets) interactive Spanish HTML options under `docs/mockups/pos-input-products/`.
- **`web` (`apps/pos-desktop/src/`)**: `App.tsx`, `main.tsx`, `styles.css`, `types/pos.ts`, `lib/{format,ipc,numeric,normalize,descriptionParser,textScale}.ts`, `hooks/{usePosHotkeys,useTabCompletion,useNumericField}.ts`, `components/{SalesView,CatalogView,ClientsView,InventoryView,RestockQueuePanel,ExchangeModal,CorteView,SalesReportPanel,HistoryView,ConfigView,Accounts,CompletionList,NumericInput}.tsx`, and `__tests__/`.
- **`native` (`apps/pos-desktop/src-tauri/`)**: `src/lib.rs`, `src/db.rs`, `src/sync_worker.rs`, `src/commands/{mod,catalog,sales,layaways,inventory,exchanges,corte,config}.rs`, and Rust unit/backend tests.
- **Read-only references**: `tools/fdb-migrator/src/{variant,dedup}.rs`, `crates/pos-core/migrations/sqlite/0001_initial.sql`, `specs/pos-access-navigation-gscv.md`, and `specs/pos-payments-layaways-gscv.md`.
- **Excluded**: automatic catalog cleanup/renaming, inventing colors from unknown words, mutating barcode identities, remote lookup dependencies, payment accounting changes (Stage 3), and unrelated redesigns.

## Key codebase findings (baseline `d0cb712`)

1. **`Catálogo Rápido` (`SalesView.tsx:528-664`, `styles.css:448-454`)**: permanent right column (`grid-template-columns: 2fr 1fr`) preloads 20 products on mount (`SalesView.tsx:131-145`) and drives `highlightedIdx` / `"Agregar prenda"` (`handleInsertAction`) plus `+` row buttons relied on by `pos.test.tsx`.
2. **`CatalogView.tsx`**:
   - Headings currently append `(${actions.F3})` -> `(F3 Productos)` (`L384-390`).
   - `EMPTY_FORM` (`L25-48`) prefills `category: 'Ropa'`, `size: 'M'`, `color: 'Negro'`, `pricePesos: '0.00'`, `costPesos: '0.00'`, which would override/mask inferred values unless provenance is tracked and `size`/`color` start clear.
   - `runSuggestions` fetches only `limit: 8` (`L126-145`) via `search_products` (which matches metadata via `LIKE %q%` with ASCII-only `LOWER()`).
   - `handleBarcodeBlur` (`L147-167`) and `handleNameBlur` (`L169-189`) auto-select products on blur.
3. **Model, color & size sources**: `products` has `name`, `size`, `color`, `sku`, `barcode`, `label_text`, `department_id`, `group_id`; `departments` supplies `category`. `product_groups` (`brand`, `base_description`) exists in SQLite schema but is unused at runtime. `tools/fdb-migrator/src/variant.rs` has no model column and suppresses size tokens preceded by `modelo|mod|model|no|ref|codigo|largo|l`.
4. **Sync refresh**: `sync_worker.rs` polls every 5s and writes `ProductUpserted`/`PriceUpdated` to SQLite, but emits no Tauri event to notify the frontend to refresh parsing vocabularies.
5. **Numeric parsing & validation**:
   - `lib/format.ts` `parsePesosToCents` (`L12-24`) silently returns `0` on invalid text (`"abc"`), truncates `>2` decimals, accepts scientific notation (`"1e3"`), accepts negatives, and can overflow.
   - `SalesView.tsx` checkout modal (`L283-334`) has a window `keydown` digit/dot capture path that bypasses standard input sanitization.
   - Native commands (`sales.rs`, `layaways.rs`, `catalog.rs`, `inventory.rs`, `exchanges.rs`, `corte.rs`, `db.rs`) have unchecked arithmetic (`qty * unit_price_cents`, `+=`, `current_qty + delta_qty`, `difference_cents`), missing upper caps, and silent clamping on label dots.
6. **Text scale & totals**:
   - Part 1 already added `lib/textScale.ts` (`pos.textScale`, `[100,110,120,130,140,150]`) and `#cfg-text-scale` in `ConfigView.tsx` (accessible to all cashiers).
   - Gaps found: `applyTextScale()` runs in `App.tsx` `useEffect` (not `main.tsx` before first paint), no explicit `100%` reset button, `Accounts.tsx:219,224` uses unscaled inline `fontSize: 11`, fixed pixel heights/widths clip at 150% (`.sales-toolbar` `height: 30px`, `.subtab-badge` `18px`, inline `width: 80..160`), and `Total a cobrar` (`SalesView.tsx:717-734`, `.kpi-value` `18px` scaled) is much smaller than `TOTAL A PAGAR` (`SalesView.tsx:665-674`, `.sales-total-amount` `32px` scaled).

## Access decisions (Part 1 rules from `98ea93a`)

All Stage 2 surfaces enforce the grant model from `crates/pos-core/src/accounts.rs` and `apps/pos-desktop/src/lib/session.ts`:

| Surface / Command | Required grant(s) | Offline allowed | Behavior when denied / limited |
| --- | --- | --- | --- |
| `complete_products`, `complete_catalog_field`, `get_catalog_parse_vocab` | `products_read` (stock scoped by `stock_local`) | Yes | Rejected if lacking `products_read`; hides stock quantities unless `stock_local`. |
| `complete_clients` | `clients\|layaways` | Yes | Rejected without `clients` or `layaways`. |
| `Productos` — Create & full edit | `catalog` (`canEdit`) | No (online save) | Heading `Nueva Prenda / Modificar producto` (new) or `Actualizar Prenda / Modificar producto` (existing). Full description inference, barcode generator, save enabled. |
| `Productos` — Price-only | `prices` without `catalog` | No (online save) | Cannot create new products. Lookup fields searchable until record loaded, then locked; metadata disabled and never mutated by description parser; only `#prod-price` editable; heading `Actualizar Precio / Modificar producto` (loaded) / `Buscar Prenda / Modificar producto` (empty). |
| `Productos` — Read-only cashier | `products_read` only | Yes (read/print) | Read-only banner; lookup searchable to inspect; all edit fields disabled; save & barcode generator hidden; `Imprimir etiqueta` remains allowed (`products_read`); `Existencias por Sucursal` shows only local store (`stock_local`), no other-store rows (`stock_other`), no delta inputs (`adjustments`). |
| `Venta` search & zero-stock quick-add | `products_read` (search); `adjustments` (zero-stock add) | Search yes; adjustments no | Removing `Catálogo Rápido` preserves `products_read` gate on on-demand search and keeps zero-stock quick-add strictly `adjustments` (no PIN override). |
| `Configuración` text scale (`100%`–`150%`) | Any authenticated cashier | Yes | Always visible in `Configuración`, saved per computer in `localStorage` (`pos.textScale`) across restarts and account switches; `100%` is floor and reset. |
| Top-bar navigation | Existing Part 1 map | Yes | Keep `F1 Venta`..`F7 Historial` contiguous; keep `F9 Cambio`, `F10 Reimprimir`, `F12 Cobrar`; no `F8`, `F11`, `INS`, `Ctrl+P`, or manual drawer controls. |

## Design decisions & contracts

### A. Layout review gate (`docs/mockups/pos-input-products/`)
Two independently openable, offline Spanish HTML files (plus optional `index.html` launcher):
- **`opcion-a-apilada-anclada.html`**: Single stacked vertical `Productos` form (`Código o nombre de producto`, `Descripción de la prenda`, `Categoría`, `Talla`, `Color`, `Precio`, `Costo`, `Activo`, actions, followed vertically by `Etiqueta térmica` and `Existencias por Sucursal`) with an **anchored dropdown popover** below the active completion input, plus a `Venta` tab showing the full-width ticket after removing `Catálogo Rápido` with on-demand completion popover.
- **`opcion-b-secciones-en-linea.html`**: Stacked grouped vertical sections (`1. Identificación y búsqueda`, `2. Descripción y atributos`, `3. Precios y estado`, `4. Etiqueta térmica`, `5. Existencias por Sucursal`) with **inline embedded results** directly beneath the active lookup/completion field (zero overlapping popovers), plus the matching `Venta` view without `Catálogo Rápido`.
- **Shared interactive fixtures & controls in both files**:
  - Realistic long Spanish names (`Pantalón Mezclilla Stretch Bleach Vaquero 36`, `Pantalón Levis 501 Azul 36`, `Camisa Manga Larga Bleach Azul`, `Camisa Manga Larga Bleach Negro`, 9+ `Bl*` entries including a differing 9th item `Blusa Satinada Roja`, duplicate names across sizes/colors, leading-zero barcodes `0007501001234`, multiword color `Azul marino`).
  - Interactive state switcher: `Nueva Prenda / Modificar producto` (create), `Actualizar Prenda / Modificar producto` (edit), `Actualizar Precio / Modificar producto` (price-only), `Solo lectura (Cajero)`, and `Error de validación`.
  - Interactive Tab-completion engine, description parser demo (`Bleach Vaquero 36`, `Levis 501 Azul 36`, manual override & retraction), live text scale selector (`100%`–`150%`) with matched `Total a pagar` / `Total a cobrar` sizes, and viewport test presets (`1920×1080`, `1366×768`, `1280×800`, `1280×720`, `1024×768`).
- **Hard stop before UI coding**: Record the user's chosen option (A, B, or requested adjustments) before editing `CatalogView.tsx` or `SalesView.tsx`.

### B. Shared Tab-completion contract (un-truncated, accent/case consistent)
- **Normalization (`lib/normalize.ts` & Rust `pos-core`/desktop helper)**: NFD strip combining diacritics + ASCII/Unicode lowercase + collapse runs of whitespace; display values and barcodes ALWAYS retain canonical casing, accents, and leading zeros.
- **Un-truncated native completion commands**:
  - `complete_products(query, mode, limit)` (`products_read`; `mode`: `sale_search` | `barcode_or_name` | `description`): evaluates **all** active local products (no pre-truncation before LCP/uniqueness!), returning:
    - `items: Vec<ProductStockDto>` (ranked: exact barcode > exact SKU > barcode prefix > name prefix > word-boundary > contains; paged to `limit`, e.g. 25),
    - `total_matches: usize`, `truncated: bool`,
    - `exact_barcode_match: Option<ProductStockDto>` (exact string first, else unique leading-zero numeric canonical match),
    - `common_prefix: Option<String>` computed over **every** prefix-matching canonical candidate in the full un-truncated match set (so 8 `Bleach ...` + 9th `Blusa Roja` yields `common_prefix = "Bl"`, NEVER `"Bleach "`).
    - `unique_product: bool` (`total_matches == 1` — duplicate names across distinct variants have `total_matches > 1`, so they never falsely collapse into a single auto-selected product).
  - `complete_catalog_field(field: "color" | "size" | "category", query, limit)` (`products_read`): un-truncated distinct local DB values with `common_prefix`, `total_matches`, `truncated`.
  - `complete_clients(query, limit)` (`clients|layaways`): un-truncated local store clients (`full_name`, `phone`) with `common_prefix`, `total_matches`, `truncated`.
- **Keyboard state machine (`hooks/useTabCompletion.ts`)**:
  - Monotonic `requestSeq` discards late/stale responses; pressing `Tab` or `Enter` flushes/awaits the latest query before deciding.
  - Empty query or `total_matches === 0` -> `Tab` advances focus normally.
  - `total_matches === 1` -> `Tab` completes canonical text into the field (no DB write, no forced entity load/cart add); a second `Tab` when already equal advances focus.
  - `total_matches > 1`:
    - If `common_prefix` strictly extends current normalized text -> `Tab` fills `common_prefix`, shows remaining choices (with `"Mostrando N de M"` when truncated), keeps focus for refinement.
    - If `common_prefix` adds nothing -> first `Tab` opens/keeps the list without altering text; a second consecutive `Tab` with no progress dismisses the list and leaves the field (no trapped focus).
  - `ArrowDown` / `ArrowUp` navigates visible rows (initial `highlightedIdx = -1`; never auto-selects row 0).
  - `Enter` selects the highlighted row; on barcode/scanner fields with no highlighted row, selects `exact_barcode_match` once (guarding against scanner `\r\n` double-fire), never an arbitrary first row when ambiguous.
  - `Escape` dismisses the list without changing text and stops propagation so surrounding modals stay open.
  - `Shift+Tab` dismisses the list and moves focus backward.
  - `onBlur` dismisses the list ONLY — **never selects** (explicitly removing `CatalogView`'s blur auto-selection).
- **Completion-enabled fields**: `Venta` `#sales-barcode-input`; `Productos` `#prod-barcode`, `#prod-name`, `#prod-category`, `#prod-size`, `#prod-color`; `Clientes/Apartados` client search & `#layaway-product-search`; `Cambios` `#exchange-product-search`; `Inventario` `#inv-scan-barcode`; `Por surtir` `#restock-scan-barcode`. All ordinary text, numeric, credential, and free-form fields keep standard `Tab`.

### C. Description parsing (`color` / `model` / `size`)
- **Authoritative local vocabulary (`get_catalog_parse_vocab`, `products_read`)**:
  - `colors`: all distinct non-empty `products.color` values (including multiword colors like `Azul marino`, `Bleach azul`), canonical casing from active rows preferred. Unknown words are never invented as colors.
  - `sizes`: all distinct non-empty `products.size` values.
  - `models`: derived strictly from local DB evidence without treating arbitrary numbers as models:
    1. Structured tokens from `product_groups.base_description` / `product_groups.name` if populated.
    2. Explicit marker-preceded tokens (`modelo|mod|model|no|ref`) in existing local `products.name`.
    3. Proven non-size model tokens from existing local `products.name`: tokens that appear in a stored product's `name` where that product has a distinct stored `size` (e.g., `"Levis 501 Negro 32"` with `size="32"` proves `501` is a model token, not the product's size), excluding known colors, length tokens (`L32`/`Largo 32`), and common garment nouns.
  - **Refresh triggers**: on `Productos` mount/focus, immediately after local `upsertProduct`, after manual `trigger_sync`, and on a new lightweight Tauri event `catalog:updated` emitted by `sync_worker.rs` whenever `ProductUpserted`/`PriceUpdated` lands in SQLite.
- **Pure deterministic parser (`lib/descriptionParser.ts`)**:
  - Whole-token matching using NFD normalization (never substring hits inside words).
  - **Color**: scan contiguous token n-grams from longest known DB color down to 1-word; prefer longest complete match (`Bleach Azul` beats `Bleach` + `Azul`). If multiple non-overlapping distinct DB colors match ambiguously, return `color: null`.
  - **Model & length protection**: protect tokens preceded by `modelo|mod|model|no|ref|codigo|largo|l`, `L\d{1,2}` length tokens, and tokens in `vocab.models`.
  - **Size**: among remaining unconsumed tokens, collect clean `vocab.sizes` candidates (not in `vocab.models`) and collision candidates (in both `vocab.models` and `vocab.sizes`). If clean candidates exist, pick the **last** valid DB size (`Bleach Vaquero 36` -> Color `Bleach` if known, Size `36`, nothing from `Vaquero`; `Levis 501 Azul 36` -> `501` protected, Color `Azul`, Size `36`; multiple sizes -> last). If ONLY a colliding model/size token exists, leave `size: null` for the user.
  - Never modifies `#prod-name`.
- **Field provenance (`CatalogView.tsx`)**:
  - Track `colorSource` and `sizeSource` as `'default' | 'inferred' | 'manual' | 'loaded'`.
  - New-product baseline starts `size: ''`, `color: ''` (with Spanish placeholder examples instead of prefilled `'M'`/`'Negro'`).
  - Parser writes only when source is `'default'` or `'inferred'`; retracts stale inferences back to `''` when the triggering token is edited out; never overwrites `'manual'` or `'loaded'` fields; never writes when metadata inputs are disabled (`prices`-only / read-only); explicit product selection sets `'loaded'` and wins; form reset clears provenance.

### D. Numeric input classification & validation (`lib/numeric.ts` + Rust commands)
- Replace `parsePesosToCents` invalid-to-zero behavior with typed parser returning `{ ok: true, value } | { ok: false, reason }` distinguishing `empty`, `invalid`, `negative`, `too_many_decimals`, `out_of_range`, and explicit `0`.
- Shared `<NumericInput>` / `useNumericField` (`type="text"` + `inputMode`, never `type="number"`) guarding `beforeinput`, `onChange`, `onPaste`, `onDrop`, `onCompositionEnd`, selection replacement, backspace, and numpad entry; rejects `abc`, `2x5`, `1e3`, extra decimals, and disallowed signs without silently stripping text to produce a different number.
- Refactor `SalesView.tsx` checkout modal window `keydown` capture (`L283-334`) to use the same `money` validation rules.
- Bounds (shared TS & Rust): `MAX_MONEY_CENTS = 999_999_999` (`$9,999,999.99`), `MAX_QTY = 100_000`, `MAX_DELTA = 100_000`.

| Area | Control / ID | Kind | Required / Zero / Range | Native command hardening |
| --- | --- | --- | --- | --- |
| Venta | `#checkout-amount` (+ modal keydown) | `money` | Required (`> 0` per leg; sum `>= total`) | `sales.rs` `create_sale`: `checked_mul`/`checked_add`, bounds on `qty`, `unit_price_cents`, `amount_cents`. |
| Venta | `#zero-stock-qty` | `uint` | Required (`1..=100_000`) | `inventory.rs` `quick_add_zero_stock`: `1..=MAX_QTY`. |
| Clientes / Apartados | `#layaway-deposit` | `money` | Optional empty (`0`) or explicit `0..=total` | `layaways.rs` `open_layaway`: `checked_mul`/`checked_add`, bounds on `qty`, `unit_price_cents`, `deposit_cents <= total_cents`. |
| Clientes / Apartados | `#layaway-pay-amount` | `money` | Required (`> 0` and `<= remaining`) | `layaways.rs` `record_layaway_payment`: `0 < amount_cents <= remaining_cents`. |
| Productos | `#prod-price` | `money` | Required (`>= 0`, `<= MAX_MONEY_CENTS`) | `catalog.rs` `upsert_product`: `0..=MAX_MONEY_CENTS` on price & cost. |
| Productos | `#prod-cost` | `money` | Optional empty (`0`) or explicit `>= 0` | Same as above. |
| Productos | `#prod-label-copies` | `uint` | Required (`1..=100`, no silent clamp) | `catalog.rs` `print_product_label`: enforce `1..=100`. |
| Productos | Store stock delta | `sint` | Required (`!= 0`, `-MAX_DELTA..=MAX_DELTA`) | `inventory.rs` `adjust_inventory`: `checked_add`, non-zero, `new_qty >= 0`, `abs <= MAX_DELTA`. |
| Inventario / Por surtir | `#inv-scan-qty`, `#inv-delta` | `sint` | Required (`!= 0`, `-MAX_DELTA..=MAX_DELTA`) | `inventory.rs` `adjust_inventory`. |
| Inventario / Por surtir | `#restock-scan-qty` | `uint` | Required (`1..=100_000`) | Reject invalid before IPC. |
| Cambios | Line qtys / extra payment | buttons / derived | Read-only derived `netDueCents` | `exchanges.rs`: `checked_add` on `extra_payments`, bounds check per leg. |
| Corte | `#corte-counted` | `money` | Required (`>= 0`, explicit `0` allowed) | `corte.rs` `close_corte`: `0..=MAX_MONEY_CENTS`, `checked_sub` for difference. |
| Reportes | `#report-month-year-input`, `#report-year-input` | `uint` | Required (`2000..=2100`, no silent fallback) | `reports.rs`: date range validation preserved. |
| Configuración | `#cfg-label-width-dots` (`200..=832`), `height` (`100..=800`), `gap` (`0..=100`), `darkness` (`0..=15`) | `uint` | Required in exact range | `config.rs`/`db.rs`: validate ranges explicitly on save instead of silent clamping. |
| Configuración | `#cfg-label-x-offset`, `#cfg-label-y-offset` | `sint` | Required (`-100..=100`) | Same as above. |
| Textual (kept non-numeric) | Barcodes/searches, `#exchange-ticket-id`, payment references, `#prod-size`, phones, credentials, URLs | `text` | Unchanged text entry | Preserve leading zeros & alphanumeric formats. |

### E. Text size (`100%`–`150%`) & equal total sizing (Stage 3 handoff)
- Call `applyTextScale()` synchronously in `main.tsx` before React renders so sign-in (`SessionGate`) and initial frames start at the saved scale (`localStorage` key `pos.textScale`).
- Keep `#cfg-text-scale` (`100%`, `110%`, `120%`, `130%`, `140%`, `150%`) available to all cashiers in `ConfigView.tsx` and add an explicit `"Restablecer (100%)"` control.
- Define a shared CSS token & class in `styles.css`:
  - `--pos-total-amount-size: calc(32px * var(--pos-text-scale, 1));`
  - `.pos-total-due-amount { font-size: var(--pos-total-amount-size); font-weight: 800; line-height: 1.15; }`
  - Apply `.pos-total-due-amount` to both `TOTAL A PAGAR` (`SalesView.tsx`) and `Total a cobrar` (checkout modal in `SalesView.tsx`) so their computed `font-size` matches at every scale (`100%`–`150%`). Reuse the same class/token in Stage 3 (`specs/pos-payments-layaways-gscv.md`).
- Replace unscaled inline `fontSize: 11` in `Accounts.tsx:219,224` with scaled CSS classes; replace fixed pixel heights (`.sales-toolbar-left input`, `.sales-toolbar .btn`, `.subtab-badge`) and fixed inline input widths (`80..160px`) with scale-aware `min-height` / `ch` / flexible widths; add `line-height: 1.35` and overflow-safe layouts across dialogs, tables, tooltips/hints, errors, and sign-in cards for `1024×768` through `1920×1080` at `100%`–`150%` (+ Windows DPI scaling).

## Ordered tasks

### 1. Build interactive Spanish HTML layout mockups (review gate)
- Create `docs/mockups/pos-input-products/opcion-a-apilada-anclada.html`, `docs/mockups/pos-input-products/opcion-b-secciones-en-linea.html`, and an offline `docs/mockups/pos-input-products/index.html` launcher.
- Implement full offline interactivity (Tab completion, 9th differing match, duplicate names, leading zeros, description parsing, create/edit/price-only/read-only/error states, `Venta` without `Catálogo Rápido`, `100%`–`150%` text scaling with matched totals, viewport presets).
- **STOP and review with the user** across `1920×1080`, `1366×768`, `1280×800`, `1280×720`, and `1024×768`; record the chosen layout before starting Task 4.

### 2. Native Rust completion, parsing vocabulary, sync signal & payload validation
- Add shared NFD normalization and un-truncated completion queries (`complete_products`, `complete_catalog_field`, `get_catalog_parse_vocab` in `commands/catalog.rs`; `complete_clients` in `commands/layaways.rs`), registered in `src/lib.rs` and guarded by Part 1 grants (`products_read`, `stock_local`, `clients|layaways`).
- Emit `catalog:updated` from `sync_worker.rs` when `ProductUpserted`/`PriceUpdated` rows are applied.
- Harden numeric/bounds/overflow validation across `sales.rs`, `layaways.rs`, `catalog.rs`, `inventory.rs`, `exchanges.rs`, `corte.rs`, `config.rs`/`db.rs` with unit tests covering invalid/negative/overflow/boundary payloads and exact leading-zero barcode matching.

### 3. Shared frontend engines (`normalize`, `numeric`, `descriptionParser`, `useTabCompletion`)
- Add `lib/normalize.ts`, `lib/numeric.ts` (replacing invalid-to-zero `parsePesosToCents` callers), `lib/descriptionParser.ts`, `hooks/useTabCompletion.ts`, `components/CompletionList.tsx`, `components/NumericInput.tsx`, and IPC wrappers in `lib/ipc.ts` + DTOs in `types/pos.ts`.
- Write unit tests for Tab completion (single, shared prefix `Bl` -> `Bleach `, differing 9th item, duplicate names, leading zeros, late/stale response cancellation, no blur selection, Escape/Shift+Tab/second-Tab exit), description parsing (`Bleach Vaquero 36`, `Levis 501 Azul 36`, model/size collisions, multiword/overlapping colors, last valid size, retraction & manual override), and numeric parsing/rejection (`abc`, `2x5`, `1e3`, `12.345`, `-5`, empty vs `0`, overflow).

### 4. Apply chosen vertical `Productos` layout, remove `Catálogo Rápido` from `Venta`, wire completion everywhere
- Refactor `SalesView.tsx` & `styles.css`: remove `Catálogo Rápido` and mount preload; expand ticket table across full `.sales-grid` width; wire `#sales-barcode-input` to `useTabCompletion` + scanner/Enter exact-add-once guard; update `"Agregar prenda"` so it never adds an arbitrary unchosen row.
- Refactor `CatalogView.tsx` & `styles.css` to the user-approved vertical layout:
  - Replace `(F3 Productos)` heading suffix with `/ Modificar producto` across create/edit/price-only/read-only states.
  - Set `#prod-barcode` label to exactly `Código o nombre de producto` and add concise Spanish placeholders/hints without sensitive examples.
  - Remove blur auto-selection (`handleBarcodeBlur`/`handleNameBlur`); wire `useTabCompletion` on barcode/name, description, category, size, color.
  - Wire `descriptionParser` with `default | inferred | manual | loaded` provenance, clear initial `size`/`color`, automatic refresh on mount, save, manual sync, and `catalog:updated` event.
  - Preserve Part 1 access rules (`catalog`, `prices`, `products_read`, `stock_local`, `stock_other`, `adjustments`).
- Wire `useTabCompletion` into `ClientsView.tsx` (client search, `#layaway-product-search`), `ExchangeModal.tsx` (`#exchange-product-search`), `InventoryView.tsx` (`#inv-scan-barcode`), and `RestockQueuePanel.tsx` (`#restock-scan-barcode`).

### 5. Migrate all numeric controls & polish `100%`–`150%` text scaling
- Replace all classified numeric inputs across `SalesView` (including checkout modal `keydown` capture), `ClientsView`, `CatalogView`, `InventoryView`, `RestockQueuePanel`, `CorteView`, `SalesReportPanel`, and `ConfigView` with `NumericInput` + strict submit-time validation preventing any invalid write.
- Apply `applyTextScale()` in `main.tsx`, add explicit `100%` reset in `ConfigView.tsx`, unify `TOTAL A PAGAR` and `Total a cobrar` on `.pos-total-due-amount` (`32px * --pos-text-scale`), remove unscaled inline `fontSize` in `Accounts.tsx`, and replace clipping fixed pixel widths/heights in `styles.css` and components.

### 6. Automated tests, build, push & disposable Windows VM verification
- Update affected tests in `apps/pos-desktop/src/__tests__/pos.test.tsx` (remove `Catálogo Rápido` mount/`+` assumptions) and add comprehensive component tests for Venta completion/scan-once, Productos vertical layout/parsing/provenance/permissions, numeric rejection across views, and `100%`–`150%` text scale + equal `Total a cobrar`/`Total a pagar` computed font sizes.
- Run automated checks:
  - `npm --prefix apps/pos-desktop test`
  - `npm --prefix apps/pos-desktop run build`
  - `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core --features sqlite,epl`
  - `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-desktop`
- Verify contiguous F-keys (`F1`–`F7`, `F9`, `F10`, `F12`) and run end-to-end verification in a disposable Windows VM (including Windows display scaling + target Spanish locale numpad decimal key behavior) recording evidence for the exact commit/build; push to `origin/main` if packaging/installer artifacts are affected.

## Open checks to confirm before/during Task 1
- **Layout choice (mandatory)**: User selects `opcion-a-apilada-anclada.html`, `opcion-b-secciones-en-linea.html`, or hybrid adjustments after offline keyboard review.
- **Windows locale numpad Decimal**: Confirm in the disposable Windows VM whether the target store keyboard/locale emits `.` (`es-MX`) or `,` on numpad Decimal; keep strict `.` decimal money syntax without silent separator stripping.
