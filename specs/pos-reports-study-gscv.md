# Individual sales, interactive heatmap, Semana and full-app UX review

**Stage** Existing project intake · 4 of 4 · requests 17–18, the shared checks in 1 and the final UI study

## Goal

Give staff a reliable view of individual sales by store and time in an interactive heatmap in Inventario → Ventas/Reportes, and a comparable way to inspect current inventory filtered and grouped by attributes including `Color tela`. Review the complete application once the requested workflows are reflected in the baseline and present optional changes for a decision.

## Scope

- **Editable during implementation** — `apps/pos-desktop/src/components/{InventoryView,SalesReportPanel}.tsx`, related styles, IPC, types, desktop tests, `apps/pos-desktop/src-tauri/src/commands/{reports,inventory}.rs`, `crates/pos-core/src/reports.rs`, `apps/master-server/src/routes/reports.rs`, any minimal schema/migration/sync support needed for `Color tela` and corresponding integration tests. Include a study report, evidence references and standalone HTML options under `docs/mockups/pos-ui-study/`.
- **Read-only investigation** — other screens, initial setup and hardware flows, data schemas, sync projections, historical import semantics, [access and navigation](pos-access-navigation-gscv.md), [inputs and Productos](pos-input-products-gscv.md) and [payments and layaways](pos-payments-layaways-gscv.md).
- **Excluded** — changing restock or accounting rules, altering historical records, live customer data and implementing further UI suggestions without selection.

## Constraints

### Reporting

- In Inventario → Ventas/Reportes add **Por venta** alongside the existing groupings. Provide all qualifying individual sales across the chosen period and authorized stores, one row per transaction with stable identity, folio when present, source type, store, local date and time, unambiguous timestamp with zone/offset, units and amount. Sort chronologically with a stable tie-breaker. Distinguish simultaneous transactions, repeated folios and multiple lines of one ticket. Include all results in CSV even if the UI pages them. Make local weekday/hour derivable without guessing the time zone. Exclude customer-identifying data.
- Current shared `RawSaleLine` drops the transaction identity and time. Retain them before aggregation in both PostgreSQL and the SQLite fallback. Reconcile with existing eligibility and net quantities, including completed archive tickets, paid layaways on payoff and eligible exchange movements without a duplicate ticket. Distinguish exchange adjustments so a heatmap can count actual transactions. Do not count partial deposits as sales. Document approximate or missing historical timestamps, avoid false precision and retain existing grouping exports.
- Provide reviewable interactive Spanish HTML heatmap options before adopting the in-app design. Build the selected heatmap with local weekdays and hours as axes and switchable metrics for number of sales, revenue and garments sold. Share the report’s period, grouping source and authorized store scope. Cashiers see only their own store, including exports and offline results. Count a multi-line or mixed-payment sale once. Document the treatment of exchanges and approximate dates for each metric.
- Include labeled cells, a metric-specific legend, exact values by hover or keyboard focus, zero versus missing-data states and a way to inspect the contributing transactions. Keep figures understandable without relying on color alone.
- Reproduce the reported **Semana** failure in the Windows VM. The user cannot type into the apparent week-number field. Confirm which control WebView2 presents, whether it receives focus and digits, and whether app-wide handlers intercept typing. Provide direct keyboard entry of week and year plus clear validation and a usable picker or fallback. Trace the Windows WebView2 week control, selected ISO year/week, request refresh and ordering, local-to-UTC conversion, both query paths and CSV. Current tests check that the control appears. Prove the actual rows and totals. For a valid ISO week use local Monday 00:00 inclusive to the next local Monday 00:00 exclusive. Handle unsupported controls, invalid weeks, empty results and stale responses explicitly. Preserve day, month and year filters.
- Reporting investigation can proceed independently. Integrate the access decisions from scope 1 and reconcile sale versus payment dates with scope 3. Respect existing offline restrictions and accurately identify local fallback results.

### Current inventory filtering and `Color tela`

- In **Inventario**, provide a function similar to Ventas/Reportes to view current inventory filtered and grouped by several criteria — including color, estilo, color + talla, and `Color tela` — to make physical counting easier.
- Support a `Color tela` grouping/attribute that maps processed jean colors back to their base fabric color. Initial mapping:
  - **Indigo** — `bleach`, `dirthy`, `suavizado`/`suav`, `stone`
  - **Stretch indigo** — `str bleach`, `str dirthy`, `suav str`, `stone str`, and the `HS` (hand sand) versions of those
  - **Black** — `black` (`negro`)
  - **White** — `white`
  - **All other unique colors** (for example, `khaki`, `green`) — their own tela for now
- Choose the storage and matching design during planning; do not assume it must be implemented strictly as a column on a colors table.

### Full-app UI study and HTML review

- Use the integrated baseline after the scoped changes, including the report corrections. Record the build and distinguish observed behavior from proposed or still-pending layouts. Reuse the earlier HTML choices, document any gaps and repeat affected walkthroughs against the integrated Windows app before final recommendations.
- Map every reachable view, dialog and important state. Cover setup and recovery, sign-in and account switching, navigation, search and scanning, Venta and checkout, history and reprint, exchanges, Clientes/Apartados including disputes, Productos, stock, restock, reports and export, Corte, Configuración, accounts, permissions, sync errors and conflicts. Inspect empty, loading, long-list, invalid, denied, offline, reconnect, destructive confirmation, success and recovery states.
- Walk cashier and admin tasks on an installed Windows build by keyboard/scanner and mouse, at baseline and enlarged text (100% through 150%) and common Windows display scales. Use 1920×1080 as the standard, and cover 1366×768, 1280×800, 1280×720 and 1024×768. Capture steps, focus order, avoidable keystrokes, unclear Spanish copy, contrast, clipping, slow feedback, mistake recovery and risk of accidental actions. Use synthetic fixtures. Label expert walkthroughs accurately and separate observed problems from hypotheses requiring operator feedback.
- Provide a coverage matrix and prioritized findings with scenario, evidence, severity, affected role, suggested change, tradeoffs, dependencies and measurable validation. Include a local HTML index linking the current baseline and both a conservative refinement and a more substantial modern redesign as interactive Spanish HTML options for each proposed design decision. Show the same fixtures across options, include keyboard interaction and enlarged text, and cover manual return of expired garments and later claim lookup. Let the user choose by stable option ID, combine compatible choices or keep the baseline. Stop at review for additional improvements.

## Verification

- [ ] Use fixtures with multiple lines and payments, same-second sales, repeated folios at two stores, archived tickets, open/paid/cancelled apartados, exchanges with and without a linked sale, and a store with no sales. Compare row identities, totals and timestamps in UI, CSV, SQLite and PostgreSQL. Reconcile every heatmap cell for all three metrics against the individual sale export. Test changing metric, date, store, keyboard navigation, drill-down, empty periods and cashier restrictions.
- [ ] Record the original Semana symptom, failing regression and fix. Verify Monday exactly, Sunday evening, next Monday excluded, local dates crossing UTC midnight, valid 2020-W53, invalid 2021-W53 and 2025-W01 starting 2024-12-30. Change periods and stores rapidly. Verify all groupings, on-screen totals, empty/error states and exported content.
- [ ] Verify current inventory filtering and grouping in Inventario by color, estilo, color + talla, and `Color tela`, including the initial Indigo, Stretch indigo (including `HS` variants), Black, White and fallback-to-own-tela mappings.
- [ ] Run the [desktop, Rust, sequential key and end-to-end Windows VM checks](pos-access-navigation-gscv.md#verification) for each behavior change. Type and edit week and year using the installed WebView2 app, verify the resulting date range, rows, heatmap and CSV, and record before/after evidence.
- [ ] Trace each identified screen to a walkthrough and each recommendation to its HTML options. Open the index and all variants locally without network dependencies, test keyboard/mouse navigation and inspect at each target scale. Record untested hardware, data or role combinations. Deliver the study for user selection without adopting extra changes.

## Assumptions and risks

- Confirm source timestamps, zone convention for cross-store display, archival precision and large-export behavior before fixing a data contract. No specific Semana root cause is established at intake.

AGENTS.md promotion candidate — None.
