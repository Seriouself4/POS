# Catalog migration, shared cashier access and Spanish desktop workflows

[Source specification](../../specs/catalog-cashiers-gscv.md)

## Scope and boundaries

Repair inventory and variant imports, review duplicate decisions, authorize people consistently across shops and simplify daily desktop work. Keep the busiest shop as database host, device authentication intact and each store operational offline. The spec supersedes Master-only business privileges for this feature, including adjustments. Preserve sale, exchange and apartado accounting. No live rollout, deployed cleanup, relocation or edits to source exports or historical snapshots. Use disposable destinations only.

## Proposed access policy for implementation

- Give each person one stable ID and editable grants shared across shops. Cashiers start with checkout and routine apartados. Admins start with all grants. Explicitly map exchanges, client/history access, corte, configuration, catalog edits, adjustments, price changes, reports/export, restock viewing/reset and account administration. Default additional sensitive actions to admin. Separate the acting shop from any authorized target shop.
- Require online enrollment on each production device. Cache a protected local password verifier and server-issued, device-bound permissions for up to 24 hours from the last successful online refresh. Allow routine checkout and apartados within that window. Require fresh online authorization for privileged changes. Refresh on reconnect, sign-in and each sync. Disablement or reduced grants invalidate affected sessions immediately on receipt, at latest at expiry offline. Fail closed on expiry or clock rollback. Standalone LocalTest uses its own persistent local account authority and enforces the same grants without a server or lease expiry.
- Bind queued events to the original actor, shop, device, event ID and grant version at commit. Revalidate on upload. Apply valid events once. Quarantine disputed, revoked or unverifiable events for audited admin reconciliation without discarding local sales, replaying stock deductions or assigning them to the next cashier. Show pending conflicts. Reject legacy unauthenticated business writes after transition. Inventory old queues and reconcile them before enforcement in upgrade rehearsals.
- The 24-hour limit and additional role defaults are planning assumptions. Document the offline interruption and revocation tradeoff and confirm the policy in task 1 before coding.

## Ordered work

### 1. Establish evidence and baselines

- Trace `tools/fdb-migrator/src/{main,firebird,lib,dedup,loader}.rs`, `tools/local-test/prepare-local-test.ps1` and `tools/production-setup/prepare-production-migration.ps1`. Run current inspect and default apply on isolated copies of `/home/seriouself4/Downloads/PDVDATA.FDB`. Use private writable copies with the read-only flag cleared, Win32 x86 embedded Firebird and compatible gbak, CP1252 and rounded integer centavos. Verify original hashes before and after. Record missing prerequisites as blockers to sample conclusions.
- Before selecting any rule, capture both Bleach 36 records, identifiers, variants, price history, activity, stock, references and current decisions. Programmatically inventory all 27 exact spec strings in a test-only fixture against raw products by shop, distinguishing absent, inactive, ambiguous and active matches. Keep raw evidence private.
- Reproduce LocalTest with known nonzero DINVENTARIO rows. Trace source keys, extraction, canonical mapping, shop IDs, loader rows, SQLite joins, native response and selected shop display. Independently trace a disposable three-shop production run through PostgreSQL and each export with distinct quantities. Record the first divergence in each path.
- Inventory Master checks and every command, route and event in tasks 5–6 against the access policy. Record current checkout steps and timings on fixed hardware and baskets. Establish the supported minimum from project guidance or document a tested lower bound. The resizable window in `apps/pos-desktop/src-tauri/tauri.conf.json` starts at 1280×800 with no explicit minimum.

### 2. Preserve stock and variants end to end

- Fix verified failures in extraction, mapping, loaders and setup scripts from task 1. Distinguish unreadable or missing values and unmatched shops from true zero. Surface unresolved rows for review. Count each source inventory row once per shop and confirmed variant group. Keep reservations separate.
- Infer talla and color independently before deduplication. Fill only clear missing attributes, preserve explicit values and original searchable descriptions, and leave uncertain model numbers unset. Carry both attributes through `crates/pos-core/migrations/{sqlite,postgres}/`, `src/db.rs` and `src/sync/protocol.rs` under that crate, both loaders, server sync, desktop `commands/{catalog,inventory}.rs`, `CatalogView.tsx` and `StockReadout.tsx`. Reuse existing fields where available.
- Test numeric and letter sizes, multiword colors, incomplete names, conflicting explicit values, model numbers, search, edits and sync round trips. Reconcile positive, negative, zero and merged quantities per shop and variant through restart, first sync and a sale on both import paths.

### 3. Make cleanup reviewable and prove the default result

- Update migrator `dedup.rs`, `lib.rs`, `loader.rs`, `layaway_reconcile.rs` and tests. Use verified identity, variant compatibility, activity, inventory and current pricing together. Neither price rank nor sale age suffices. Keep distinct garments separate. Show proposed survivors, retirements, reasons, conflicts and quantity effects before apply. Preserve overrides, trace source IDs to actual outcomes and hold uncertain merges for review.
- Run default cleanup without overrides. Join the baseline to inspect decisions, applied active rows and actual scanner lookup. Report each exact code, shop, status, reason, product, variant, price and stock. Require 27/27 correct active scans preserving zeros, case and punctuation. Missing source records block acceptance. Investigate all discrepancies. Never fabricate rows, count history as active or feed test identifiers into production logic.
- In that run verify Bleach 36 at MXN 239 leaves active sales and MXN 439 remains. If evidence cannot support this generally, report the conflict. Repeat with unrelated codes, a real price decrease and near-identical garments of different sizes/colors. Test overrides separately. Compare archived prices and open references, atomic payoff with both stock flags and client deletion only after the last open apartado closes.

### 4. Add shared identity and safe bootstrap

- Add forward migrations in both core migration trees, account and permission types in `crates/pos-core/src/`, and account services in `apps/master-server/src/{auth.rs,routes/admin.rs,routes/mod.rs}`. Keep device and human identities separate. Use established password hashing, versioned grants and durable audit records. Preserve historical actors as unknown where unavailable.
- Wire one-time initial admin creation into `tools/production-setup/setup-master-production.ps1` and standalone `tools/local-test/` startup without shared defaults or logged secrets. Test clean setup, reruns, upgrades, concurrent bootstrap and transactional protection against disabling or demoting the last enabled administrator.

### 5. Enforce grants at each boundary

- Update `apps/pos-desktop/src-tauri/src/{lib.rs,db.rs,commands/,sync_worker.rs}`, core domain and sync, and server `routes/{admin,reports,sync}.rs`. Resolve the actor from trusted sessions. Validate grants and target scope in native commands, server requests and replicated mutations. Keep shop checks for data ownership, routing and hosting. Preserve bidirectional authorized price edits. Implement offline policy, queue reconciliation and protocol compatibility checks.
- Test identical people at host and satellites through UI, direct commands, server and sync. Cover grants and denials for each mapped action including reports, restock and administration. Exercise forged actor fields, stale clients, offline login, expiry, disablement, reconnect, retry, switch during requests and logout. Verify person/shop audit and exactly-once effects.

### 6. Walk and refine the Spanish desktop

- In `apps/pos-desktop/src/{App.tsx,components/,hooks/,lib/,types/,styles.css,__tests__/}` add login, switch, logout, creation, grant editing and disablement. Clear privileged data, dialogs and pending responses on session change. Protect unfinished sales from accidental reassignment. Explain denied actions, offline limits and recovery in Spanish.
- Review sales, apartados, exchanges, catalog, inventory, restock, reports, clients, history, corte and configuration including all dialogs, empty states and common errors. Simplify repeated labels and steps. Walk each at the established minimum with keyboard and scanner. Check focus restoration, shortcuts, visible totals and clipping. Compare action count and checkout latency with task 1 and investigate regressions.

### 7. Verify and document

- Update `docs/local-test-handbook.md`, `docs/cutover-runbook.md` and `docs/architecture-and-components.md` with review, reconciliation, setup, permissions, offline recovery and upgrade sequencing. Record the proposed AGENTS.md policy change separately for promotion.
- Run `RUSTUP_HOME=/data/Apps/rustup cargo test --workspace` at repo root and `pnpm typecheck`, `pnpm test`, `pnpm build` in `apps/pos-desktop`. Retain the sample outcome table, stock comparisons, access matrix and UI walkthrough results. Identify blocked checks explicitly.
- For Windows setup, packaging or installer changes, commit and push the scoped changes to `origin/main` per repository instructions. Verify fresh POS-LocalTest and POS-Production-Kit artifacts on disposable Windows 10 LTSC 2021 without VC++ Redist and Windows 11. Preserve static CRT, the 13-file Win32 bundle and service/task conventions. Repeat import and bootstrap checks using the built kits. Stop before deployment.
