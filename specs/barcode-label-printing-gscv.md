# GSCV: Barcode Generation, Native EPL2 Label Printing & Legacy Archive Reconciliation

- **Stage:** `Mid-Project`
- **Task Slug:** `barcode-label-printing`
- **Escalation Status:** `Proceed to Plan`

## Goal
Replace manual MS Paint `.gif` barcode editing and inconsistent Windows driver scaling with dynamic, live-price native **EPL2** label printing directly from `Productos` to the **ZDesigner GC420t (EPL)** on 50×25 mm rolls, with auto-generated UPC-E barcodes for new products, an interactive on-screen barcode/sticker preview backed by an editable bounded `label_text` field, and a one-time reconciliation tool to match `~/Downloads/codigos.zip` against the cleaned Master DB during production cutover.

## Scope
- **Create / Edit:**
  - `docs/barcode-label-preview.html` — Static HTML preview presenting UI layout options (for `Productos` + live on-screen barcode/sticker preview) and 50×25 mm sticker typography options for user approval before UI implementation.
  - `crates/pos-core/src/epl/` (new module) — Pure Rust EPL2 label builder (50×25 mm / 400×200 dots at 203 dpi, `UE0` UPC-E + `1` Code 128 symbologies, enlarged 4-digit price, bounded `label_text`, configurable calibration offsets/rotation/darkness) plus UPC-E generator/validator/check-digit helpers.
  - `crates/pos-core/migrations/sqlite/` & `crates/pos-core/migrations/postgres/` — New migration adding optional `label_text` (`TEXT`) to `products`.
  - `crates/pos-core/src/sync/` & `apps/master-server/src/` — Propagate `label_text` through product upsert/update payloads and bidirectional sync.
  - `apps/pos-desktop/src-tauri/src/hardware/` & `commands/config.rs` & `db.rs` — Add separate label printer settings (`label_printer_name`, `MOCK` fallback, width/height/gap/offset/rotation/darkness calibration), reuse `WinSpoolSink` (`RAW` datatype) to send raw EPL2 bytes, and expose label print + barcode generation Tauri commands.
  - `apps/pos-desktop/src/components/CatalogView.tsx` & `apps/pos-desktop/src/lib/ipc.ts` (plus Settings view) — Add barcode auto-generation button/flow, editable bounded `label_text` input, live accurate on-screen 50×25 mm barcode + sticker preview, copy count + `Imprimir etiqueta` control, and label printer configuration fields in `Configuración`.
  - `tools/fdb-migrator/` (or dedicated CLI subcommand) — One-time `codigos.zip` reconciliation command run against the cleaned Master DB after all three stores' DBs are merged/cleaned: decodes barcodes + legacy short text from the archive, matches active products (normalizing leading zeroes), reports/eliminates dead codes, and populates `products.label_text` in Master DB.
- **Read-Only (inspect only):**
  - `~/Downloads/codigos.zip` — Reference archive (2,433 legacy `.gif`/`.png` stickers, including `285.gif` / `288.gif` / `1000.gif` / `as 70601.gif`) used to validate reconciliation decoding and layout parity.
  - `apps/pos-desktop/src-tauri/src/hardware/win_spool.rs` — Existing `OpenPrinterW`/`WritePrinter` `RAW` spooler pattern.
  - `crates/pos-core/src/escpos/mod.rs` — Existing printer builder + `PrinterSink` / `CapturingMockSink` test pattern.
  - `docs/ticket-preview.html` — Existing preview style convention for HTML review artifacts.
- **Out of Scope / Non-Goals:**
  - Saving, editing, or serving `.gif`/`.png` sticker files at runtime on store machines (all runtime printing is dynamic native EPL2 from live DB data).
  - Printing through MS Paint or Windows GDI bitmap rasterization.
  - Multi-column (2-up/3-up) roll layouts or multi-size batch product creation wizard (single-column 50×25 mm roll and single-product flow in `Productos` for this task).
  - Receipt printer ESC/POS changes or unrelated catalog cleanup rules.

## Constraints
1. **Native EPL2 on 50×25 mm Single-Column Roll:** Emit raw EPL2 (`N`, `q400`, `Q200,24`, `B`, `A`, `P<copies>`) at 203 dpi (8 dots/mm) via `WinSpool` `RAW` mode, eliminating Paint DPI/canvas scaling and driver orientation conflicts; expose X/Y dot offsets, label gap, rotation (`0`/`1`/`2`/`3`), and darkness in `Configuración` with a calibration test print.
2. **Enlarged 4-Digit Live Price:** Price on the printed sticker and on-screen preview is always sourced live from `products.price_cents` (updates automatically when price changes), supports up to 4 whole-peso digits (`$9999` / `$9,999`), and renders noticeably larger/bolder than description text for low-vision legibility.
3. **UPC-E Generation & Dual-Symbology Printing:** Auto-generated barcodes for new products follow the existing 8-digit UPC-E scheme (`0` + 4-digit style sequence + 2-digit size in digits 6–7 + valid UPC-E check digit, with sequential fallback when size is non-numeric) and check DB uniqueness before assignment. EPL2 printing encodes valid UPC-E codes with UPC-E (`UE0`) and alphanumeric/non-UPC-E codes (e.g., `AS070601`) with Code 128 (`1`).
4. **Bounded `label_text` & True-to-Scale Live Preview:** `products.label_text` is optional, synced across stores, and strictly length-bounded (character/width budget calibrated to 50×25 mm so text never clips or overlaps the barcode or large price; falls back to auto-truncated `name` + `size` when empty). The `Productos` UI renders the actual barcode bars alongside live `label_text` and live price so users visually see how edits fit within the bound.
5. **HTML Preview Gate Before UI Implementation:** Present interactive static HTML preview options (`docs/barcode-label-preview.html`) covering the `Productos` panel and 50×25 mm sticker layout for explicit user sign-off before implementing the React UI changes.
6. **Separate Printer & Role Gating:** Label printer settings (`label_printer_name`, default `MOCK`) are independent of receipt printer settings. Any signed-in cashier may print stickers from `Productos`; generating/assigning barcodes, editing `label_text`, and changing printer settings remain restricted by existing catalog/admin permissions.
7. **Master-DB-First Reconciliation:** The one-time `codigos.zip` reconciliation command runs against the cleaned Master DB (post 3-store merge/dedup), normalizes leading-zero mismatches between 8-digit UPC-E images and stored `products.barcode`, is idempotent (dry-run report + explicit apply), never mutates the source zip, and produces a matched/unmatched/dead-code audit report.

## Verification
- [ ] User approves chosen UI & sticker layout option from `docs/barcode-label-preview.html` prior to frontend implementation.
- [ ] Unit tests in `pos-core` (`RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core`): UPC-E check-digit calculation, size-in-digits-6-7 generation, collision avoidance, non-numeric size fallback, EPL2 byte output for UPC-E (`UE0`) and Code 128 (`1`), 4-digit price formatting, `label_text` length clamping, and multi-copy `P<n>` command.
- [ ] Desktop & server tests (`cargo test -p pos-desktop`, `cargo test -p master-server`, `pnpm --dir apps/pos-desktop typecheck`, `pnpm --dir apps/pos-desktop test`, `pnpm --dir apps/pos-desktop build`): `label_text` SQLite/Postgres migration + bidirectional sync round-trip, `MOCK` label sink capture, permission checks (cashier can print; non-editor cannot mutate `label_text`/barcode), and live price change reflected immediately in reprinted EPL2 payload.
- [ ] Reconciliation dry-run & apply test (`cargo test -p fdb-migrator` or reconciliation CLI tests + smoke run against `~/Downloads/codigos.zip` with a fixture DB): accurately decodes sample stickers (`285.gif` -> `00285360`, `288.gif` -> `02884200`, `1000.gif` -> `01000328`, `as 70601.gif` -> `AS070601`), matches both zero-padded and leading-zero-stripped DB codes, flags dead files without deleting source archive, and imports short text cleanly.
- [ ] Physical GC420t hardware smoke test (calibration + real prints): print one UPC-E label (3-digit price), one UPC-E label (4-digit price), and one Code 128 label onto 50×25 mm stock; verify uniform physical dimensions, legible enlarged price, zero clipping, and verify the shop's barcode scanner scans each printed sticker directly into Venta/Productos matching `products.barcode`.

## Open Assumptions / Risks
- **Scanner Leading-Zero Handling on UPC-E:** Legacy Firebird `PRODUCTOS.CODIGO` was observed with zero leading zeroes (`specs/firebird-15-schema-spike.md`), while legacy GIFs encode 8-digit UPC-E starting with `0` (e.g., `0 028536 0`). During planning/hardware smoke testing, confirm whether the shop's physical scanner strips leading zeros or sends all 8 digits on `UE0` labels so newly generated codes match DB lookup 1:1.
- **Legacy GIF OCR/Barcode Extraction Accuracy:** `codigos.zip` contains 2,433 manually edited Paint GIFs (with ClearType antialiasing and occasional overlapping text like `22.gif`). The reconciliation tool should separate deterministic barcode decoding from best-effort text extraction and emit a review CSV for any unreadable or ambiguous entries before applying `label_text` updates.

---
**AGENTS.md Promotion Check:** After implementation and GC420t hardware validation, consider adding one concise bullet to `AGENTS.md` documenting native EPL2 `RAW` printing via `WinSpoolSink` (50×25 mm / 203 dpi) and the UPC-E digits-6-7 size convention if future hardware/catalog tasks rely on it.
