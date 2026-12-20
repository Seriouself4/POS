# Catalog migration, cashier access and desktop usability

**Stage** — Existing project intake. No implementation or database changes.

## Goal

Carry each shop’s actual existencias and clothing variants into a usable, current catalog. Give the same person the same permissions at every shop while the busiest shop continues hosting the central database. Make everyday work clear and quick in Spanish.

## Scope

**Editable during implementation**

- `tools/fdb-migrator/` and its tests, including extraction, duplicate decisions, review output and loading. Include `tools/local-test/` and `tools/production-setup/` where needed for correct imports and initial account setup.
- `crates/pos-core/`, `apps/master-server/` and `apps/pos-desktop/` for persistence, synchronization, authorization, desktop workflows and tests. Include relevant operator documentation.
- Review all desktop screens, dialogs and common error states. Simplify labels, remove repetition, clarify actions and keep frequent tasks accessible by keyboard and scanner. Include login, account switching and administration, sales, apartados, exchanges, catalog, inventory, restock, reports, clients, history, corte and configuration.

**Read-only** — Original sample at `/home/seriouself4/Downloads/PDVDATA.FDB`, other source exports and historical transaction snapshots. Use isolated copies and disposable destinations for verification.

**Excluded** — Live rollout, destructive cleanup of deployed stores, moving the central database, replacing device authentication or changing sale and apartado accounting.

## Constraints

### Inventory and variants

- Reproduce the LocalTest discrepancy. Trace known nonzero quantities from the authoritative legacy source through extraction, merging, store mapping, SQLite and the selected shop’s display. Check production independently through PostgreSQL and each SQLite export. Distinguish absent or unreadable values from genuine zeros. Preserve store totals through confirmed merges without counting any source quantity twice. Keep apartados separate.
- Infer talla and color independently from clothing descriptions. Populate missing fields only when clear, retain the original description for lookup and audit, and leave ambiguous fields unset. Respect explicit values. Avoid interpreting model numbers as sizes. Persist both fields across migration, sync, search and editing. Keep distinct variants separate.

### Cleanup

- Use general evidence of product identity, variant, activity, stock and current pricing. A higher price or an older sale alone cannot establish obsolescence. Show proposed merges, reasons, conflicting evidence and outcomes for review before applying. Preserve review overrides, historical prices and open apartado references.
- Remove the obsolete Bleach 36 listing at MXN 239 from active sales. Keep the current MXN 439 listing. Verify the actual records and evidence for this distinction before generalizing the rule. Do not hard-code names, prices, barcodes or special exceptions.
- The following 27 strings are regression test data only. Cleanup must run independently of this list, with no allowlist, code-specific rules or manual exceptions. Preserve leading zeros, case and punctuation.

```text
00350325
00859387
01000407
01040388
01820362
01822405
01823422
01828409
01858365
01859386
01911367
01970463
02481214
02697131
02760332
02853006
02862004
02887216
03015384
03060009
03790300
04130369
05530214
08660381
10000405
AM40338
R074-25
```

### Accounts and shop equality

- Share individual accounts across shops with editable permissions per person. Start with cashier and admin presets. Cashiers handle routine sales and apartados. By default, only admins manage accounts, adjust inventory, change prices and access reports.
- Replace shop-based business privileges with signed-in account permissions. Keep shop identity for inventory, transaction attribution, device sync and hosting. Hosting grants no cashier privileges. Cover existing Master checks in desktop views, native commands, server routes and sync.
- Provide initial administrator setup, account creation, permission editing, disabling, sign-in, switching and logout. Attribute operations to both person and shop. Prevent accidental lockout of the last administrator.
- Preserve offline checkout for previously authorized users and standalone LocalTest. Specify offline access, revocation timing and handling of queued operations before implementation. Enforce permissions beyond the UI and prevent a switch from inheriting the previous account’s privileges.

## Verification

- [ ] Programmatically compare all 27 strings with pre-cleaning product records, including status and shop. Record absent, inactive and ambiguous matches separately. Compare with inspection decisions and actual post-apply active rows and scanner results. Report each code’s outcome, reason, product, variant, price and stock. Investigate conflicts without silently excluding codes or creating missing products.
- [ ] Run default cleanup on the sample. Require 27/27 exact codes in the cleaned catalog, each scannable as the correct active product. Historical references alone do not count. A missing source code blocks verification and must be reported, never fabricated or dropped from the test. Verify the Bleach 36 price case in the same run.
- [ ] Repeat with unrelated barcodes, a genuine price decrease and similar garments of different sizes and colors to demonstrate generalization.
- [ ] Reconcile source and destination quantities per shop and variant, including positive, zero, negative and merged examples. Verify displayed existencias after restart, first sync and a sale. Check both LocalTest and a disposable three-shop production import with distinct quantities.
- [ ] Verify numeric and letter sizes, multiword colors, incomplete names, ambiguous numbers and explicit attributes through import and sync. Check archived transactions and migrated apartado payoff for regressions.
- [ ] Exercise the same accounts at host and non-host shops. Verify allowed and denied actions through UI, direct commands and server requests, including adjustments, price edits, reports, restock and user management. Test offline login, switching, disablement, reconnect, queued writes and audit attribution.
- [ ] Walk every desktop workflow in Spanish at the smallest supported window size. Check focus, scanner input, shortcuts, readable totals, clear permission and offline states, and absence of clipping or redundant steps. Compare checkout responsiveness and action count with the current app.
- [ ] Run `RUSTUP_HOME=/data/Apps/rustup cargo test --workspace` and desktop `pnpm typecheck`, `pnpm test` and `pnpm build` from `apps/pos-desktop`.

## Assumptions and risks

- The sample exists, but source membership, Bleach records and the stock failure remain unverified. Before choosing cleanup rules, inspect the sample via the Win32 extraction path and compare with current default decisions. The extractor reads DINVENTARIO and both loaders write inventory. A missing store join can also display zero. Production impact is unknown.
- Existing Master-only adjustment policy is intentionally superseded for authorized cashiers. Old clients and cached grants could bypass restrictions during transition.

AGENTS.md promotion candidate — Authorize business actions by signed-in cashier at every shop, retaining Master only for database hosting and synchronization.
