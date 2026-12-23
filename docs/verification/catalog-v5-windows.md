# Catalog v5 verification · 2026-12-22

Verified commit `cbfd0050248613c910b71de9c6e636f9faf6503d` from [Windows build 51132192030](https://github.com/Seriouself4/POS/actions/runs/51132192030) on Windows 10 LTSC 2021 using a disposable overlay of the read-only `clean-base` snapshot. Both downloaded ZIPs matched their GitHub SHA-256 digests.

| Artifact | SHA-256 |
|---|---|
| POS-LocalTest | `85978c1cea78b3c689936f5472625236a41c2f3b6e8aa91b1e00eb8da9c52965` |
| POS-Production-Kit | `74feb1c83563802b04be2f534c51595222d527fc3a658fc0cfa608842ac9ee1a` |
| Production NSIS installer | `e77416048f8e268ef02ebfec28bd289a14112b1d0953f61f4393280deb5ac46a` |
| Installed pos-desktop.exe | `22ee16249c41d34668a1c5f8ce46d22ba8d85a0e77cbf746cd352b08ffebdc6c` |
| Win32 fdb-migrator.exe | `96c77a902a69db8ed9ad86b7bf83bb9660a90ada08fe19bef5f47ddbe7c81290` |

- LocalTest restored a private Blanco backup with the packaged Win32 tools. SQLite passed quick_check, 32 v5 rows were inactive and the app opened at local administrator creation.
- Production setup restored three private backups using master = Blanco, store2 = Gómez Palacio and store3 = Carranza. It populated disposable PostgreSQL over an SSH tunnel and created three USB bundles. The installer from the master bundle ran silently. The installed app opened that bundle's SQLite database via POS_DESKTOP_DB_PATH and reached sign-in. No live store, hardware profile or online cashier login was used.
- Compared 9,540 review rows against Linux by store and source code. Decisions, target activity, target names, prices, category, size, color, stock and layaway protection matched. All 105 v5 rows mapped to 101 inactive targets. No other row changed target activity compared with the previous Linux preview.
- All three SQLite exports passed quick_check and foreign_key_check. Each had 2,166 active products, zero active exact Bleach 36 names and all 101 archived targets. Stock totals, layaway amounts and item quantities, ticket counts and sales totals matched the corresponding Linux exports. PostgreSQL contained 8,074 products, 2,166 active, 60,664 tickets and 36 layaways with 2,423,800 centavos outstanding. Three layaway item references to inactive products remained intact.
- Shut down the guest, stopped PostgreSQL and removed the overlay and private verification copies.
