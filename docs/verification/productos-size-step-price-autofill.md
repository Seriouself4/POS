# Productos verification · 2026-12-26

The [plan](../plan/productos-size-step-price-autofill.md) passed the automated, Linux and Windows checks below. Both apps ran offline with mock printers. No live store was connected.

## Build identity

Local working tree based on `68f3ddaf515049df1d7c90fc49396e7555c72d13`. The SHA-256 of the sorted checksum list for the 19 changed and new desktop and core files was `0a610ba0cbd2cd0302428c31dce35af6dcccac6b5aa11c7db47fb86b015707bc`. Reproduce from the repository root with the implementation in the working tree.

```bash
{
  git diff --name-only 68f3dda -- apps/pos-desktop crates/pos-core
  git ls-files --others --exclude-standard -- apps/pos-desktop crates/pos-core
} | LC_ALL=C sort | xargs sha256sum | sha256sum
```

| Artifact | SHA-256 |
|---|---|
| Linux debug executable with embedded frontend | `3eefbf68dbc362982c0f9d945e2714939480e9608abe7e3e58b41087c4046260` |
| Windows x64 NSIS installer, host and guest | `efa71d0621502548b2baa3740890c0b2892368144fd61eb1b31a49ed0754a172` |
| Installed Windows pos-desktop.exe | `af3810263d282fc65608b355c43689b6b528c83ceeda3213ee769ec54ac7258d` |

Windows used a local, unsigned Tauri debug build with embedded Vite assets, cargo-xwin 0.25.0 and NSIS 3.11. The cross-build retained `+crt-static`. A temporary host linker wrapper removed conflicting `/NODEFAULTLIB:libucrt.lib` and `/DEFAULTLIB:ucrt.lib` flags so the static UCRT could link. No packaging, CI or launcher files changed. No release was published.

## Automated checks

| Check | Result |
|---|---|
| `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core` | 57 passed |
| `RUSTUP_HOME=/data/Apps/rustup tools/test-workspace.sh` | 280 passed with disposable PostgreSQL. Two existing tests were ignored, the sample barcode audit and the explicitly seeded HTTP round trip. |
| `pnpm typecheck && pnpm test && pnpm build` in `apps/pos-desktop` | 157 tests passed in 17 suites. Typecheck and build passed. Vite warned about the main chunk exceeding 500 kB. |

Coverage included ambiguous models and duplicates, stale prices and reclassified rows, grants, rollback on outbox failure, signed price events, mixed edits, keyboard precedence, label focus and dialog validation. A legacy blank SKU previously triggered an unnecessary catalog edit. A regression test and the final Linux run verified that a price-only edit keeps it blank.

## Linux · Blanco

Ran `tools/linux-pos --session size-final-1226` on an isolated copy of the Blanco SQLite export using Xvfb and WebKitGTK. The original sessions and source data stayed intact.

- Loaded barcode `03280461` and stepped 46 → 44 → 42 → 44 → 46. Enter in Copias printed 2, 3 and 1 labels to MOCK. Focus and selection returned to Copias, the quantity carried across steps and printing never advanced the size.
- The preview preselected nine Bleach siblings and no other colors. Selected only Bleach 44 and 42 plus Stone 30 alongside the primary. All four 12 Oz prices stayed unchanged.
- Increased prices by $20, decreased them by $10 and restarted the same executable. The UI and SQLite agreed on the four rows below. All other prices matched the original. The outbox contained eight authenticated, unsent price updates and zero product upserts.

| Product | Before | Increase | After decrease and restart |
|---|---:|---:|---:|
| Bleach 46 | $609 | $629 | $619 |
| Bleach 44 | $569 | $589 | $579 |
| Bleach 42 | $549 | $569 | $559 |
| Stone 30 | $499 | $519 | $509 |

## Windows · LTSC 2021

Booted Windows 10 Enterprise LTSC Evaluation build 19044 using the existing VM configuration with a private thin overlay backed by the read-only `clean-base` snapshot via qemu-nbd. The guest used restricted networking and WebView2 automation over a loopback SSH tunnel. A preliminary build created five synthetic products in a disposable test database. The final NSIS installer ran silently over that build, exited 0 and launched under the interactive test account. All checks below used the installed executable identified above.

- F1–F7 were consecutive. Both arrows and buttons stepped 46 → 44 → 42 → 44 → 46, with no wrapping. The mock printer accepted 2, 3 and 1 copies on Enter. Focus, selection and quantity were retained. Canceling a dirty size change preserved the draft.
- Changing $609 to $629 proposed $589 for 44 and $569 for 42. Stone was unchecked and 12 Oz was absent. Cancel preserved the original price. On confirmation 42 was unchecked and Stone 30 was overridden to $519.95. A $10 decrease affected only 46 and 44. A primary-only save then moved 46 to $620.
- Removing 12 Oz from size 32 and changing its price together showed the new family before saving. Cancel and reload preserved the original name and $519. Confirming with only 42 selected saved 32 at $529 and 42 at $559.
- A stopped-app SQLite copy with its WAL passed `quick_check` and returned no foreign key violations. Final prices for Stone 30 and Bleach 32, 42, 44 and 46 were $519.95, $529, $559, $579 and $620. All eight price events and six product upserts (five creations and one combined edit) had actor and authorization data and were unsent. Relaunching the installed app and reloading 46 showed $620.

The Windows guest was shut down, the tunnel and snapshot server were stopped and the private overlay and firmware copy were removed. The Linux app and virtual display were closed. Physical printers and live sync were outside these offline checks.
