# Venta, Apartados and Corte

**Stage** Existing project intake · 3 of 4 · requests 4, 5, 9–13, 19 and 22, plus shared checks in 1 and 3

## Goal

Show exactly what the customer owes, tenders and receives in change. Let a cashier inspect, settle or cancel an apartado without losing evidence. Reconcile money received in Corte.

## Scope

- **Editable during implementation** — `apps/pos-desktop/src/components/{SalesView,ClientsView,CorteView}.tsx`, shared payment controls, styles, IPC, types and tests. Desktop `src-tauri/src/commands/{sales,layaways,corte}.rs`, DTOs, command registration and backend tests. Include affected inventory availability queries, shared contracts, SQLite/PostgreSQL migrations if required, sync projections and tests for mixed payments and manual stock returns.
- **Read-only investigation** — payment and item storage, migrated data, receipts, event projections and reporting semantics. Use [access and navigation](pos-access-navigation-gscv.md) and [input and typography](pos-input-products-gscv.md) as prerequisites for integration.
- **Excluded** — permanent deletion, automatic refunds or forfeiture, automatic release of overdue stock, changing client retention, and treating each abono as a merchandise sale.

## Constraints

### Shared payment experience

- Use an accessible segmented Método de pago control with distinct icons and visible names for Efectivo, Tarjeta, Transferencia and VALETODO. Reuse one icon mapping in Venta, layaway payments including anticipo, and Corte. Show a Spanish arrow-key hint and a clear selected state. Keep caret editing and modal focus intact. Preserve reference/confirmation rules, exact noncash defaults, mixed sales and initial receipt printing.
- In Venta remove the separate Saldo restante panel. Total a cobrar shows the full amount before partials. After Agregar pago parcial show the arithmetic in place, for example `$700 − $200 − $50 = $450`, with the current due figure as prominent as Total a pagar. Preserve item count and removable payment details. Recalculate after edits, removal and method changes. Tendered cash and change never inflate applied payment totals.
- Use the Venta payment modal experience for the initial anticipo, each abono and Liquidar. Support mixed methods in all three flows, with add/remove, per-method reference, running unpaid amount, cash tender and change. Preserve opening without payment where allowed. Post the applied amounts as one atomic operation with method-level records and one balance update. A failed leg must leave no partial payment, orphaned opening, stock movement or sync event.
- Abonar opens a Venta-style modal with the ticket, customer snapshot, outstanding balance, intended abono, method, received amount, change and resulting balance. Liquidar opens the same modal with the exact balance due. For cash received of $500 on a $250 abono show $250 change and post exactly $250. Reject insufficient total tender, zero-value payment legs, invalid input and abonos above the remaining balance. Keep noncash methods free of cash-change logic. Escape and cancel write nothing. Prevent duplicate submission and recheck state at commit.

### Items, cancellation and expired records

- Provide Ver prendas from any accessible apartado, including active, overdue, paid and cancelled records. Existing DTOs include item snapshots but the list query filters to open records. Add store-scoped, searchable history by folio and retained client name, status and date. Show saved product, code, quantity, unit price, subtotal, available variant details, payment timeline, totals and status. Indicate missing historical data honestly. Preserve access after a product changes or the last open client record is removed.
- Put Abonar, Liquidar and a distinct Eliminar / Cancelar action on eligible open records. Confirmation must identify the folio, paid amount, outstanding balance, stock effect and absence of automatic refund. On acceptance mark cancelled, remove from active work and keep items and payments searchable for claims. Both cashiers and administrators can cancel without a PIN. Record the acting cashier, time, folio and stock effect in the audit trail. Paid and cancelled records are read-only. Protect against stale selection, double activation and concurrent payoff/cancellation.
- Reuse existing atomic settlement and cancellation behavior. Verify one stock deduction for normal payoff, none for previously deducted migrated stock, restoration only when previously deducted on cancellation, and correct client cleanup when other open layaways exist. Check actor attribution, payment, cash movement, stock and queued event consistency after retry or failure.

### Manual return of expired garments

- Keep the current open-over-60-days threshold. Staff physically return garments to the sales floor and explicitly confirm the return on the expired apartado. Show folio, garments, quantities, prior payments and stock consequences. Age alone never moves stock. Preserve an identifiable returned/closed record searchable for claims, including actor, time and reason. No automatic refund. Prevent further payments, liquidation or a second return against the closed hold.
- Increase sellable inventory by exactly the returned quantity at the original store. For a normal open hold, release its reservation without inflating on-hand stock. For migrated stock previously deducted, restore the deducted quantity once without also counting a reservation release. Trace how stock on hand, open quantities and available units are calculated throughout catalog, checkout, inventory and sync. Ensure reserved quantities are reflected consistently before and after release.
- Make the state change, inventory effect, audit and queued event atomic and idempotent. Reuse cancellation behavior where suitable while retaining the distinct expiry reason. Guard against races with payoff, cancellation, retries and replay. Treat this as an authorized business action with fixed quantities, never an arbitrary manual adjustment. Include the returning-customer claims workflow in the final study.

### Corte

- Add a clearly labeled combined total of completed sales plus actual layaway receipts for the same store and business day, across methods. Include each anticipo, abono and final payment once on its payment date. Exclude exchange differences from this combined total. Preserve separate sales, abonos, exchange and expected-cash figures. Identify whether each method figure covers sales or all receipts. Do not add the entire layaway value on payoff or reverse a receipt just because the account was cancelled.
- The current summary already sums `layaway_payments` separately and includes cash abonos in expected drawer cash. Reuse those values. Investigate UTC date-prefix matching versus the local day and ensure summary and final close agree. Keep reporting by sale separate from collection by payment date.

## Verification

- [ ] Exercise every method by click and arrows, with reference fields, partials, removal, exact totals, overpayment, short cash, invalid paste and repeat Enter. Check visible icons, focus, equal total size and scaled layouts.
- [ ] From a $600 balance pay $250 with $500 cash. Verify $250 change, $350 remaining and exactly one $250 receipt and cash movement. Liquidate with $350 and verify zero outstanding. Test rollback, stale state and retry.
- [ ] Test mixed initial deposits, abonos and liquidation. For $500 due with $200 card and $500 cash tender, credit $200 card and $300 cash, return $200 change, and verify receipts, references, drawer, Corte and sync. Fail the second leg and confirm full rollback.
- [ ] For two held units out of ten, verify eight sellable before manual return and ten after, for both ordinary and previously deducted stock. Verify day 61 alone does nothing, both roles can confirm, replay cannot produce twelve, and the closed record remains available for disputes.
- [ ] Exercise current, migrated, overdue, paid and cancelled records, including multiple open layaways for a client. Check day 60 versus 61, item snapshots after edits, cancellation confirmation and dismissal, search after restart, stock, client lifecycle, offline sync and absence of automatic refunds.
- [ ] For $1,000 sales ($400 cash), $250 cash abono and $100 card payoff, verify $1,350 combined, $350 in layaway receipts and $650 expected cash absent other movements. Include different stores, local midnight, split dates, cancelled records with prior payments and final close.
- [ ] Run the [desktop, Rust, sequential key and end-to-end Windows VM checks](pos-access-navigation-gscv.md#verification). Verify manual return, subsequent stock lookup and claim retrieval in the installed app.

## Assumptions and risks

- Current native opening and payment calls take one method. Investigate backward-compatible multi-leg storage, event and server handling before planning. Historical single-method records must remain readable. Inspect missing legacy lines, payment timestamps, cancelled records and any server projection differences before promising historical coverage. Avoid reconstructing lost snapshot data from current catalog values.

AGENTS.md promotion candidate — None.
