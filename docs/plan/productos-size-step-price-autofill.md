## Plan Index & Gates

**Productos — Size stepping, label printing and price autofill**

**Spec anchor** [productos-size-step-price-autofill-gscv.md](../../specs/productos-size-step-price-autofill-gscv.md)  
**Plan path** `docs/plan/productos-size-step-price-autofill.md`  
**Baseline** `68f3dda`

**Shared approval gates**

- Stop after planning. Implementation begins with an explicit Orchestrate request.
- Preserve existing working-tree changes, original databases and Linux test sessions.
- Keep schema, sync protocol v2, EPL rendering and top-bar F-keys unchanged.
- Use disposable test environments. Obtain explicit confirmation before headed GUI interaction.
- Require passing automated checks and exact-build Windows VM verification before declaring completion.

| Phase | Paths | Exit check |
|---|---|---|
| 1. Sibling matching | `crates/pos-core/src/{catalog_normalize,db}.rs` | Realistic family, color and size fixtures pass |
| 2. Persistence and IPC | `apps/pos-desktop/src-tauri/src/{commands/catalog,lib}.rs`, shared DB helpers | Atomic writes, authorization and sync tests pass |
| 3. Productos workflow | `apps/pos-desktop/src/{components,types,lib}/` | Keyboard, printing and modal component tests pass |
| 4. Integration | Rust workspace, desktop UI, disposable Linux and Windows environments | Full checks and recorded runtime evidence |

## 1. Sibling matching

Derive sibling families dynamically from active catalog products without populating `product_groups`.

- Normalize accents, capitalization, whitespace and recognized aliases. Reuse existing catalog normalization and read-only fabric/color classification.
- Construct the family key from top-level department, remaining style tokens and distinguishing fabric/weight qualifiers. Remove identified size and color tokens regardless of their position.
- Preserve meaningful fractions, model identifiers, `12 Oz`, Stretch and other fabric distinctions. Recognize `1/2 Camp` as `1/2 Campana` in that specific context.
- Maintain distinct wash variants, including Bleach, Stone and Dark Stone. Use both product names and structured color fields.
- Sort numeric sizes numerically and letter sizes in `CH, S, M, L, G, XL` order. Keep incompatible size systems separate.
- Exclude ambiguous matches and unparseable sizes. Never infer sibling relationships from barcode proximity.

The read-only Blanco catalog confirms these acceptance fixtures.

| Product | Expected behavior |
|---|---|
| Bombacho Bleach 46 | Previous smaller size is 44 |
| Bleach 31 Bombacho | Matches regular Bombacho Bleach |
| Bleach Bombacho 12 Oz 32 | Separate from regular Bombacho Bleach 32 |
| Bombacho Stone / Black Bombacho | Optional other-color groups |
| Black Vaquero 28 / Black 40 Vaquero | Match across Caballero subcategories |
| 1/2 Camp Dark Stone 15 | Matches equivalent Campana Dark Stone sizes |

## 2. Persistence, authorization and IPC

Add two registered Tauri commands with typed TypeScript wrappers.

| Command | Input | Result |
|---|---|---|
| `get_product_siblings` | Product ID and optional edited product details | Ordered same-color sizes and grouped other-color products |
| `apply_product_price_autofill` | Primary upsert input, expected original price and selected sibling IDs with expected and proposed prices | Saved primary product and updated sibling count |

Return sufficient product details for stepping without relying on limited autocomplete results.

- Add SQLite sibling lookup and transaction-compatible price persistence helpers in `pos-core`.
- Refactor the existing desktop upsert path so primary and sibling changes share one SQLite transaction. Keep authenticated outbox creation in the desktop layer, where cashier context currently lives.
- Reuse cashier nonce authorization and existing grant classification. Price-only edits require `prices`. Combined metadata and price edits require both `catalog` and `prices`.
- Revalidate sibling membership against the edited primary details, active status, expected prices, unique IDs and monetary bounds before committing. Reject stale previews atomically and request a refresh.
- Emit one standard authenticated `price_update` outbox operation per changed price, preserving metadata sync for combined edits. Skip unchanged prices.
- Roll back all primary, sibling and outbox writes on any failure.

No new migration, protocol version, master-server endpoint or permission is required.

## 3. Productos workflow

### Size stepping and label printing

Add Spanish **Talla anterior** and **Talla siguiente** controls beside the label workflow.

| Action | Result |
|---|---|
| Talla anterior / `ArrowDown` | Load the next smaller available size |
| Talla siguiente / `ArrowUp` | Load the next larger available size |
| `Enter` in Copias | Print the current quantity and reselect Copias |
| `Enter` elsewhere in the product form | Preserve existing form navigation and save behavior |

- Disable unavailable directions at boundaries without wrapping.
- Reuse existing product selection and inventory loading. Ignore stale asynchronous responses after rapid selection changes.
- Focus and select `#prod-label-copies` after stepping. Retain the entered quantity and current size after printing.
- Preserve the existing 1–100 copies validation and prevent duplicate print submissions.
- Give open autocomplete lists, native selects and active dialogs keyboard precedence. Handle closed autocomplete fields before their cached suggestions can consume navigation arrows.
- Compare editable product fields against their loaded baseline. When dirty, require explicit **Descartar cambios y cambiar talla** or **Cancelar**. Copies alone do not make the product dirty.

### Autofill price confirmation

Intercept a validated existing-product price change before persistence when siblings exist.

**Confirmed behavior** — When staff change product details and price together, use the edited details to determine siblings and show the resulting family before saving. Calculate the price difference from the original saved price. Exclude the primary product by ID.

Show a Spanish confirmation dialog with the primary product, original price, new price, signed difference and grouped sibling rows.

| Talla | Color | Actual | Propuesto | Aplicar |
|---|---|---:|---:|---|
| 44 | Bleach | $569.00 | $589.00 | ✓ |
| 42 | Bleach | $549.00 | $569.00 | ✓ |
| 40 | Bleach | $529.00 | $549.00 | ✓ |
| 30 | Stone | $499.00 | $519.00 | ☐ |

Example based on changing Bombacho Bleach 46 from $609.00 to $629.00.

- Calculate proposals in integer centavos using `siblingCurrent + newPrimary − oldPrimary`.
- Preselect same-color siblings. Group other colors separately with unchecked group and individual toggles.
- Allow independent proposed-price edits using existing monetary input conventions. Clamp initial nonpositive proposals to one centavo and visibly flag them for review. Block invalid selected values.
- Provide **Aplicar seleccionados**, **Guardar solo esta prenda** and **Cancelar**. Cancellation preserves the draft without writing anything.
- Refresh the loaded product and sibling prices after success. Preserve edits and show actionable errors on failure.

## 4. Verification

**Automated checks**

```bash
RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core
RUSTUP_HOME=/data/Apps/rustup tools/test-workspace.sh
cd apps/pos-desktop
pnpm typecheck && pnpm test && pnpm build
```

Cover the following cases.

- Normalization, aliases, department boundaries, numeric and letter ordering, ambiguous names and fabric separation.
- Positive and negative price differences, overrides, unchecked rows, stale prices, invalid IDs, transaction rollback and authenticated per-product sync events.
- Prices-only, catalog-only, combined-grant and unauthorized cashiers.
- Both stepping directions, boundaries, focus selection, dirty cancellation, autocomplete precedence, native selects, repeated printing and ordinary form submission.
- Modal defaults, group toggles, individual edits, validation, cancellation, single-only save and successful batch application.
- Change family and price together. Verify that the preview shows the edited family before any write, that cancellation leaves the database untouched and that confirmation updates only the primary and selected members of the resulting family.

**Runtime acceptance**

- Create a new isolated Blanco Linux session with mock printers using `tools/linux-pos`. Verify `46 → 44 → 42`, printing different quantities without automatic advancement.
- Verify a $20 increase preserves existing price tiers, excludes 12 Oz variants, supports optional colors and persists only confirmed rows. Repeat with a decrease and restart to confirm persistence.
- Verify installation and runtime on the existing Windows 10 LTSC 2021 clean-base VM using a disposable thin overlay under `/data/VMs/`. Record exact build identity, results and cleanup in `docs/verification/productos-size-step-price-autofill.md`.
- Follow repository commit and push requirements for any installation, packaging or launcher changes.

## 5. Assumptions and handoff

- Products without reliable sibling matches retain their existing single-product workflow.
- Size navigation skips missing sizes, never wraps and never advances automatically after printing.
- No unrelated catalog cleanup, printing redesign or deployment is included.

**Implementation command**

`Orchestrate docs/plan/productos-size-step-price-autofill.md`
