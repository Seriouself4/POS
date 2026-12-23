# Windows POS access, navigation and setup

**Stage** Existing project intake · 1 of 4 · requests 1, 14–16 and 21

## Goal

Give cashiers the normal selling tools at every store, enforce the exceptions at the point of action, and keep shortcuts predictable. Preserve a working first installation when imports leave Configuración.

## Scope

- **Editable during implementation** — `apps/pos-desktop/src/{App.tsx,hooks/usePosHotkeys.ts,lib,types,components,styles.css,__tests__}`, especially SessionGate, Accounts, ConfigView, SalesView, HistoryView, ExchangeModal and stock displays. Corresponding `src-tauri/src/{cashier.rs,commands,db.rs,lib.rs}`, `crates/pos-core/src/{accounts.rs,sync}`, `apps/master-server/src/{auth.rs,routes}`, tests and affected setup/operator documentation. Limit shared changes to access enforcement and compatibility.
- **Read-only investigation** — current enrollment, offline sessions, grant versioning and sync projections, Windows kits and setup scripts, `docs/cutover-runbook.md`, `docs/local-test-handbook.md`, VM controls. If a kit change proves essential, identify it in planning with its build and release impact.
- **Excluded** — blanket rewriting of existing custom accounts, changes to automatic drawer operation, payment accounting, unrelated installer redesign and live store rollout.

## Constraints

### Access decisions

- Update the new-account default, Cajero preset and existing standard cashier accounts. Preserve customized grants and administrators. Permit ordinary work including sales and cart edits, client and layaway operations, exchanges, history, read-only Productos, local stock lookup, own-store sales reports and Corte. Enforce the cashier’s store in report queries, heatmaps, exports and fallback results, including when a caller supplies another store or requests all stores. “Add/remove articles” refers to catalog records and manual stock changes. Selling, returning and settling items still apply their normal stock effects.
- Deny manual inventory edits (including zero-stock quick-add), price and product metadata edits (including description, color and size), product creation/removal/deactivation, ticket reprinting and viewing other stores’ stock. A supervisor PIN cannot unlock these. Allow initial receipt printing. Split history from reprinting and separate product/local-stock reads from mutations. Cover store selectors, stock badges, search results, restock, exports, caches and direct calls.
- Only a non-admin exchange **without a receipt** requires supervisor authorization. A receipted exchange needs no PIN. Admins act directly. Align preview, modal and completion with trusted session identity, validate receipt links, clear approvals on switch or cancel and retain actor attribution. Limit cashier Configuración to printer settings, per-computer text scaling and read-only connection status. Keep account and PIN administration, credentials and server edits admin-only. Separate printer access from privileged configuration commands. Review the current-PIN prompt when changing the PIN itself against the admin rule.
- Accounts currently carry grants, with no explicit admin field. Define the trusted admin test and old-account mapping in planning. Preserve existing admin access, avoid promoting partial custom grants and identify standard accounts before migrating them once. Investigate whether legacy grants alone distinguish a preset from a custom account with identical permissions. Flag ambiguous accounts for review without silently expanding their privileges. Check offline rules and compatibility of new grants across clients and server. No sensitive administration through a cashier shortcut.

### Keyboard and first run

- Use one map for labels, navigation, handlers, help and tests. Today F5 duplicates F2 internally and the bar jumps from F4 to F6. The top bar must be contiguous in ascending order from F1 for every permission profile. Use stable positions with unavailable actions disabled and explained where necessary. No hidden active shortcuts for unavailable actions. Respect focused inputs, scanners and modal boundaries.
- Number the bar F1 Venta, F2 Clientes, F3 Productos, F4 Inventario, F5 Corte, F6 Configuración, F7 Historial. End the numbered sequence there. Keep a separate unnumbered Cobrar action for quick access and display F12 Cobrar in Venta. F12 remains the only checkout function key. Do not assign F8. Keep F9 Cambio inside Venta only, including keyboard dispatch, and F10 Reimprimir in Venta subject to permission. Check old headings, shortcuts in Configuración, empty-state guidance and runbooks.
- Replace Limpiar ticket with the single in-view F7 Historial action, reusing the existing modal without losing the cart. Remove both INS and Ctrl+P bindings and all their hints, including titles. INS currently adds an item. Retain deliberate add/increment controls, scanner and Enter input, and F10 for authorized reprints. Prevent Ctrl+P from opening native print UI. Remove all manual Cajón buttons and F11 bindings, including Configuración. Preserve printer configuration and automatic drawer settings.
- Show the pending sync count once. Put PIN de supervisor beside Creación de cuentas. Retain Credenciales and Servidor Sync for authorized recovery. Move profile and initial database import into initial setup only. Replace the current empty-database banner and F8 instructions. Enforce setup eligibility in native commands, including resume after interrupted setup. A profile change can invalidate the existing default-empty-store check before the database step finishes. Prevent accidental replacement of an operational database.

## Verification

- [ ] Run `pnpm --dir apps/pos-desktop typecheck`, `pnpm --dir apps/pos-desktop test`, `pnpm --dir apps/pos-desktop build` and `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core -p pos-desktop -p master-server`. Include PostgreSQL-backed authorization and sync tests with isolated data.
- [ ] Exercise new cashier, admin, legacy and custom accounts on host and satellite. Check every allow/deny above by mouse, keys, native commands and relevant server routes. Check valid, missing and wrong PIN, invalid receipt, offline use, session switch, revocation, queued events and reconnect. No cross-store stock appears even briefly after switching.
- [ ] Inspect the visible key sequence for each profile and exercise each key, contextual F9, disabled actions, removed F11, INS and Ctrl+P, history, printing and checkout. Verify cashier printer access, denied configuration writes, own-store report filtering, read-only product access and idempotent migration with unchanged custom grants. Confirm keyboard focus and cart state through modal open/close.
- [ ] Verify fresh and interrupted setup, later launch, blocked repeat imports and credentials/server recovery. No stale setup directions, duplicate pending count or manual drawer action.

### Windows acceptance shared by all four scopes

- [ ] For **every change affecting Windows behavior**, verify its exact build end to end in a Windows VM. Use a disposable clean baseline, isolated fixtures and test credentials. Run the production-kit installation including prerequisites, NSIS, applicable service/store setup, first run, login, a real transaction in the installed app, affected workflows, restart and persistence. Exercise offline/reconnect and confirm sync on an isolated server where applicable. Exercise the portable LocalTest path separately. Check upgrades with existing data when access, setup or persisted data changes.
- [ ] Record revision, artifact, guest/OS, baseline, setup steps, runtime results, failures and redacted evidence. Recheck the installed build after fixes. A successful build, portable run or browser test alone cannot pass this check. Report an unavailable VM or untested path explicitly. Recheck the ordered key bar on every functional change.

## Assumptions and risks

- This scope supplies access and navigation contracts to [forms and products](pos-input-products-gscv.md), [payments and layaways](pos-payments-layaways-gscv.md) and [reports and the UI study](pos-reports-study-gscv.md). An unnumbered quick-access Cobrar preserves the top action without introducing a gap. Check for stale F6 Corte and F8 Config references.
- A Windows 10 test disk and `scripts/vm.sh` exist under `/data/VMs/pos-win-test`. Guest readiness, safe isolation and artifact access need verification. No guest was started during intake.

AGENTS.md promotion candidate — For every functional change keep visible top-bar F-keys consecutive, and for every Windows behavior change verify installation and runtime end to end in a Windows VM with build-specific evidence.
