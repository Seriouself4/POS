# Offline Linux POS

From the repository root run `tools/linux-pos` to rebuild and open Blanco in the prepared `upce` session when available, falling back to `reconciled` (Windows cleanup rules with the confirmed v5 removals). Use `--session local` to reopen the earlier preview and its test sales, or `--session ordinary` for the ordinary import. Create a local administrator on first use. Each session and store keeps its own SQLite data. Use `--store gomez` or `--store carranza` to open a satellite. Close the window before changing stores or running another command in that session.

The launcher embeds the UI, clears the automatic profile and uses SQLite-only exports with blank sync settings and mock printers. Keep the session offline. Do not import production profiles or configure hardware. No PostgreSQL, Windows installer or live shop connection is involved.

## Repeat an import

```sh
tools/linux-pos inspect --session trial
# Review .linux-pos-test/trial/plan/ before choosing an import mode.
tools/linux-pos apply --session trial --catalog-cleanup
tools/linux-pos run --session trial
```

Inspection restores private copies in Blanco, Gómez Palacio, Carranza order. Blanco is master. The launcher checks the review against the snapshot and creates SQLite exports. The v5 decisions are part of the rules. They can be found under `v5 deactivation` in `plan/cleanup-review.csv`. For ordinary merge and layaway decisions omit `--catalog-cleanup`. For a reviewed cleanup follow [catalog review](../tools/fdb-migrator/CATALOG-REVIEW.md) and place the matching `cleanup-approved.csv` in the plan before ordinary apply. Never reuse a rejected approval. Use a new session name for each comparison. Existing plans and exports are protected from replacement.

## Labels

During `apply`, each store restores unique, checksum-valid UPC-E matches from `~/Downloads/codigos.zip` (fallback `etiquetas.zip`) without OCR. Reports are under the session’s `data/upce-<store>/`. Existing sessions are preserved. Use `--session reconciled` for the earlier catalog.

Run `tools/linux-pos labels` for OCR or add `--no-ocr` for barcode checks only. Reports are in `.linux-pos-test/<session>/labels-blanco/` or `barcodes-blanco/`. Review the proposed text in `labels-blanco/reconcile-matched.csv` before running `tools/linux-pos apply-labels`. This applies reviewed text and verified UPC-E matches only to that test database. Use the same session and store options throughout.

## Laptop files

Keep `~/Downloads/FerSal_Bases_de_Datos_3_Sucursales.zip`, standalone `PDVDATA.FDB`, review folders and label archives intact. Labels prefer `~/Downloads/etiquetas.zip` and fall back to `~/Downloads/codigos.zip`. Override with `inspect --backups PATH` or `labels --zip PATH`.

Preserve private, Git-ignored `.linux-pos-test/`, including `.runtime/` (Firebird 2.5.9) and `ocr/` (Tesseract spa+eng). A fresh checkout needs Python 3, Wine with Win32 support, Rust, pnpm dependencies, Linux Tauri libraries, Firebird directories (`POS_FB_WIN32_DIR` and `POS_FB_LINUX_DIR`) and optional Tesseract. Plans and reports contain private store data.
