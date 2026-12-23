# Keyboard input, Productos and text size

**Stage** Existing project intake · 2 of 4 · requests 2, 3, 6–9 and 20, plus the shared checks in 1

## Goal

Make product entry predictable for keyboard and scanner users. Keep typing, choosing a match and saving an item distinct. Improve legibility across the desktop app and prevent invalid amounts from becoming valid transactions.

## Scope

- **Editable during implementation** — standalone HTML options under `docs/mockups/pos-input-products/`, `apps/pos-desktop/src/{components,hooks,lib,types,styles.css,App.tsx,__tests__}` and the required desktop Rust catalog queries, validation, command registration, DTOs and tests under `apps/pos-desktop/src-tauri/`.
- **Read-only investigation** — local product schema, model sources, color and size data quality, existing parsing in `tools/fdb-migrator/src/variant.rs`, scanner normalization, setup fields, existing visual previews and [access and navigation](pos-access-navigation-gscv.md). Mockups can proceed before access work lands. Apply its access rules to all final controls.
- **Excluded** — automatic catalog cleanup or renaming, creating colors from unknown words, changing barcode identities, remote lookup dependencies, changing payment accounting and adopting unrelated redesigns.

## Constraints

### Review before adopting a layout

- Supply at least two locally openable, interactive Spanish HTML alternatives showing both **vertical Productos** and **Tab completion**. For example, compare a single stacked form with an anchored suggestion list against stacked grouped sections with inline results. Show the resulting Venta without Catálogo Rápido, including space recovered for the ticket. Use the same fictional fixtures, realistic long names, keyboard controls, focus indication, errors, read-only states and enlarged text. Make each option separately selectable for review. Get the user's layout choice before building the chosen UI.
- Replace the heading suffix `(F3 Productos)` with `/ Modificar producto` (for example, `Nueva Prenda / Modificar producto`). Keep create, edit and price-only states accurate. Use exactly `Código o nombre de producto` in the Productos barcode field. Review all editable fields for concise Spanish examples or format hints where useful. Keep visible labels and avoid sensitive examples or default PIN disclosures.

### Completion and description parsing

- Remove the permanent Catálogo Rápido panel from Venta. Keep on-demand search, scanner/Enter, deliberate selection and adding to a ticket. Enable completion for all fields with meaningful database suggestions, including product search, description, color, size, category and client lookup. Ordinary text, numeric, credential and free-form fields keep normal Tab navigation unless they have meaningful suggestions.
- For a single match Tab completes the field. For several, complete only the longest unambiguous prefix, show remaining choices and keep focus for refinement. If nothing more is shared, show the list without changing the text. Arrow keys navigate, Enter selects, Escape dismisses, Shift+Tab goes back and a further Tab with no progress can leave. Empty/no-match fields advance normally. No selection on blur, unintended writes, arbitrary first-row selection or trapped focus.
- Compare consistently for case and accents, retain canonical display and leading zeros. Handle repeated names, different variants, mixed code/name searches, late responses and truncated result sets. Current suggestions in CatalogView fetch eight records and native searches also match metadata. Never infer uniqueness from a page or extend a prefix based on partial results.
- While typing Descripción de la prenda, consult all known colors, models and sizes in the local database, including multiword colors and numeric models. Refresh after catalog changes or sync. Match whole tokens, prefer the longest complete color and protect recognized model tokens from size inference. Choose the last valid database size among remaining candidates. `Bleach Vaquero 36` retains the full description, supplies Color `Bleach` when known and Talla `36`, and assigns nothing from `Vaquero`. In `Levis 501 Azul 36`, preserve model 501 and infer Azul and 36. With multiple valid sizes use the last. Leave unresolved model/size collisions for the user. Track inferred values separately from defaults and manual edits, retract stale inferences, protect loaded records and clear state on reset. Explicit product selection wins.

### Numeric fields and text size

- Classify numeric controls across Venta, Clientes/Apartados, Productos, Inventario, Cambios, Corte, reports and settings. Use digit-only quantities, signed adjustments where supported, and money with at most two fractional places. Support temporary empty/edit states, selection replacement, backspace and the numeric keypad. Reject invalid typing, paste, drop and composition, including mixed strings, exponents and extra decimal places. Never silently strip text to produce a different amount. Keep barcode/name search, alphanumeric identifiers, references, sizes and credentials textual where their formats allow.
- Replace invalid-to-zero fallbacks, including `parsePesosToCents` and alternate keyboard entry paths. Distinguish required empty, intentionally optional and explicit zero. Check field-specific sign, range and precision again at submission and validate native payloads. Invalid input cannot issue a write.
- Offer a text setting in Configuración available to all cashiers, saved per computer across restarts and account switches. Provide exactly 100%, 110%, 120%, 130%, 140% and 150%, with today’s sizes as the 100% floor and reset. Cover inline styles, dialogs, tables, tooltips, errors and sign-in. Match the computed size of Total a cobrar to Total a pagar at every scale. Provide the same sizing rule to [payments](pos-payments-layaways-gscv.md).

## Verification

- [ ] Open both HTML variants offline and compare by keyboard at the standard 1920×1080, plus 1366×768, 1280×800, 1280×720 and 1024×768. Show unique, ambiguous, no-match, read-only, new and existing product states at baseline and enlarged scale. Record the user's choice.
- [ ] Test `Bl` with `Bleach Azul` and `Bleach Negro` yielding `Bleach ` and both choices. Include a differing ninth result, duplicate names, exact scans with leading zeroes, rapid typing, focus exit, click, Enter and scanner suffixes. A scan adds once.
- [ ] Test both example descriptions, models beyond the suggestion limit, numeric model/size collisions, refreshed colors, unknown and overlapping colors, last-valid-size selection, corrections, existing products and manual overrides offline. Recheck restrictions on prices and stock.
- [ ] Test typing/pasting `abc`, `2x5`, `1e3`, negative and excessive amounts, empty required amounts, valid centavos and signed stock adjustments. Verify text remains searchable in Código de Barras. Confirm no invalid payment becomes zero or creates a record.
- [ ] Check scale persistence, equal total sizes and keyboard reachability without clipping or hidden actions at each offered scale, including Windows display scaling. Run the [desktop, Rust, sequential key and end-to-end Windows VM checks](pos-access-navigation-gscv.md#verification).

## Assumptions and risks

- The inspected products schema has color, size and name but no explicit model column. Trace all authoritative model data, including imported names and any structured catalog sources, before choosing matching rules. Do not treat arbitrary numbers as models. Investigate decimal keypad behavior in the target Windows locale and whether any existing product defaults would override parsed values.

AGENTS.md promotion candidate — None.
