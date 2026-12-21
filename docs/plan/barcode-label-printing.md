# Implementation Plan: Barcode Generation, Native EPL2 Label Printing & Legacy Archive Reconciliation

[Source specification](../../specs/barcode-label-printing-gscv.md) · Task slug `barcode-label-printing` · Stage `Mid-Project`

## Goal Description
Replace manual MS Paint `.gif` barcode editing and inconsistent Windows driver scaling with dynamic, live-price native **EPL2** label printing directly from `Productos` to the **ZDesigner GC420t (EPL)** on 50×25 mm single-column rolls (203 dpi / `400×200` dots). This delivers:
1. An interactive static HTML preview gate (`docs/barcode-label-preview.html`) to approve `Productos` UI and 50×25 mm sticker typography before implementing React UI changes.
2. A pure-Rust EPL2 builder and GS1 UPC-E generator/validator in `crates/pos-core/src/epl/` supporting `UE0` (UPC-E) and `1` (Code 128), enlarged 4-digit live prices, bounded `label_text`, Spanish CP1252 encoding (`I8,A,001`), and calibration parameters.
3. Optional synced `products.label_text` across SQLite, PostgreSQL, `master-server`, and `pos-desktop`.
4. Separate label printer settings (`label_printer_name`, default `MOCK`) with raw `WinSpoolSink` dispatch, cashier-accessible label printing, and permission-gated barcode generation / `label_text` editing / printer configuration.
5. A 100% pure-Rust `reconcile-labels` subcommand in `tools/fdb-migrator` (safe for `i686-pc-windows-msvc` `+crt-static`) to reconcile `~/Downloads/codigos.zip` against the cleaned Master DB with dry-run audit CSVs and idempotent apply.

---

## User Review Required

> [!IMPORTANT]
> **HTML Preview Gate before React UI Implementation:** Per Constraint 5, Task 1 builds `docs/barcode-label-preview.html` with interactive UI layout options and 50×25 mm sticker typography options. Implementation **must pause** after Task 1 (and backend tasks if batched separately) until you explicitly approve the chosen sticker typography and `Productos` panel layout before editing `CatalogView.tsx` and `BarcodeLabelPreview.tsx`.

> [!NOTE]
> **EPL2 Technical Findings Applied in This Plan:**
> - **Spanish Accents (`I8,A,001`):** EPL2 text commands emit `I8,A,001` (8-bit Windows-1252) and encode `label_text` to CP1252 so Spanish characters (`ñ`, `á`, `é`, `í`, `ó`, `ú`) print cleanly without UTF-8 mojibake.
> - **Enlarged 4-Digit Price Font:** EPL2 Font 5 is restricted to an 80-character uppercase subset with inconsistent `$`/`,` support across firmware revisions. We therefore use **Font 4** (`14×24` dots, full CP1252 punctuation) scaled `2×2` (`28×48` dots, `6 mm` tall) or `2×3` (`28×72` dots, `9 mm` tall) so `$9999` / `$9,999` prints bold and crisp on every GC420t.
> - **Pure-Rust Reconciliation Crates (`+crt-static`):** `.github/workflows/build-windows.yml` compiles `fdb-migrator` for `i686-pc-windows-msvc` and `x86_64-pc-windows-msvc` with `+crt-static` and verifies zero `VCRUNTIME140`/`MSVCP140` deps. Reconciliation uses pure-Rust `zip` (`deflate`), `image` (`gif`, `png`), and `rxing` for deterministic barcode decoding, with optional external OCR (`--ocr-cmd` / auto-detected `tesseract`) + editable review CSV (`--from-csv`) for legacy Paint text.
> - **Leading-Zero Scanner Compatibility:** `apps/pos-desktop/src-tauri/src/commands/catalog.rs` (`find_product_by_barcode`) already matches exact `p.barcode` first and falls back to `LTRIM(p.barcode, '0')`. Barcode generation will reject candidates whose exact **or** leading-zero-stripped value already exists in `products.barcode`.

---

## Architecture Overview

```mermaid
flowchart LR
    subgraph DesktopUI["apps/pos-desktop (React/TS)"]
        CV["CatalogView.tsx\n+ BarcodeLabelPreview.tsx"]
        CFG["ConfigView.tsx\n(Label Printer EPL2)"]
        SVG["lib/barcodeSvg.ts\n(UPC-E & Code 128 SVG)"]
        CV --> SVG
    end

    subgraph DesktopRust["apps/pos-desktop/src-tauri"]
        CMD_CAT["commands/catalog.rs\nprint_product_label\ngenerate_product_barcode"]
        CMD_CFG["commands/config.rs\nupdate_label_printer_config\nprint_label_calibration_test"]
        HW["hardware/mod.rs\ndispatch_label_bytes"]
        SPOOL["WinSpoolSink (RAW)\nor CapturingMockSink"]
        SQLITE[("SQLite\nproducts.label_text\napp_settings")]
        CMD_CAT --> SQLITE
        CMD_CAT --> HW
        CMD_CFG --> SQLITE
        CMD_CFG --> HW
        HW --> SPOOL
    end

    subgraph Core["crates/pos-core"]
        EPL["epl/\nEPL2 Builder + UPC-E"]
        PROTO["sync/protocol.rs\nProductUpsertPayload.label_text"]
    end

    subgraph Server["apps/master-server"]
        SYNC["routes/sync.rs\nproject_product_upserted"]
        PG[("PostgreSQL Master DB\nproducts.label_text")]
        SYNC --> PG
    end

    subgraph Migrator["tools/fdb-migrator"]
        REC["reconcile-labels\n(codigos.zip -> CSV + apply)"]
        REC --> PG
    end

    CV --> CMD_CAT
    CFG --> CMD_CFG
    CMD_CAT --> EPL
    CMD_CFG --> EPL
    SQLITE <-->|"ProductUpsertPayload"| PROTO
    PROTO <--> SYNC
```

---

## Proposed Changes

### 1. HTML Preview Gate (Pause for User Sign-Off Before React UI Implementation)

#### [NEW] `docs/barcode-label-preview.html`
- Standalone HTML5 review page following `docs/ticket-preview.html` conventions (`lang="es-MX"`, zero external dependencies, inline CSS/JS/SVG).
- Interactive controls to toggle:
  - **Sticker Typography Options (50×25 mm / 400×200 dots @ 203 dpi, 1:1 visual scale + 2× zoomed inspector):**
    - **Option A (Top Description + Split Barcode/Price):** Full-width bounded `label_text` across top (`Font 2`/`3`, up to 28 chars), UPC-E barcode bottom-left, bold enlarged `$9,999` (`Font 4` 2×2 / 2×3) bottom-right; automatically switches to stacked compact header when barcode is wide Code 128 (`AS070601`).
    - **Option B (Header Price + Description / Full-Width Centered Barcode):** Top-left 2-line bounded `label_text` (or 1-line compact), top-right giant `$9,999` price box, full-width centered UPC-E or Code 128 barcode along the bottom (uniform layout across both symbologies).
    - **Option C (Full-Width Top Description / Large Centered Barcode / Prominent Right-Aligned Price Banner):** Mirrors legacy sticker visual rhythm with modernized enlarged price legibility.
  - **`Productos` Panel Layout Options:**
    - **Layout 1 (Right-Rail Sticker Card):** Dedicated live preview + `Texto de etiqueta` + copy count + `Imprimir etiqueta` card pinned beside the product form in `CatalogView`.
    - **Layout 2 (Inline Compact Bar + Preview Strip):** Compact label strip directly below barcode/price fields with inline preview and print controls (preserves narrow-screen fit).
  - **Live Fixtures:** Switchable samples (`285.gif` UPC-E `$320`, `1000.gif` UPC-E `$1,250`, `as 70601.gif` Code 128 `$2,490`, empty `label_text` fallback from `name` + `size`, and live editable `label_text` + price inputs).

---

### 2. Pure-Rust EPL2 Builder & UPC-E Engine (`crates/pos-core`)

#### [MODIFY] `crates/pos-core/Cargo.toml`
- Add `epl = []` feature (mirroring `escpos = []`; uses existing `serde`, `thiserror`, `unicode-normalization`, zero new crates).

#### [MODIFY] `crates/pos-core/src/lib.rs`
- Export `#[cfg(feature = "epl")] pub mod epl;` (or unconditional `pub mod epl;` alongside `escpos`; match how `escpos` is declared in `lib.rs` so `pos-core` default tests always exercise `epl`).

#### [NEW] `crates/pos-core/src/epl/barcode.rs`
- Pure-Rust GS1 UPC-E & symbology logic:
  - `pub enum LabelSymbology { UpcE, Code128 }`
  - `pub fn expand_upce_to_upca(seven_digits: &str) -> Result<String, EplError>`: validates length 7, leading `'0'`, all ASCII digits, applies standard GS1 UPC-E expansion rules based on digit 6 (`0..=2`, `3`, `4`, `5..=9`).
  - `pub fn compute_upce_check_digit(seven_digits: &str) -> Result<char, EplError>`: computes Mod-10 check digit over expanded 11-digit UPC-A (verified against legacy samples: `0028536`→`0`, `0288420`→`0`, `0100032`→`8`).
  - `pub fn is_valid_upce(code: &str) -> bool`: returns `true` iff `code.len() == 8`, starts with `'0'`, all ASCII digits, and `code[7]` matches `compute_upce_check_digit(&code[..7])`.
  - `pub fn classify_symbology(barcode: &str) -> Result<LabelSymbology, EplError>`: rejects empty/control-char/quote-breaking payloads, returns `UpcE` if `is_valid_upce(trimmed)` else `Code128` (validating ASCII printable subset for Code 128).
  - `pub fn normalize_barcode_key(barcode: &str) -> String`: trims whitespace; if all ASCII digits, strips leading `'0'` (preserving `"0"` if all zeros) to match `apps/pos-desktop/src-tauri/src/commands/catalog.rs::numeric_canonical_barcode`.
  - `pub fn extract_two_digit_size(size: Option<&str>) -> Option<u8>`: parses 1–2 digit numeric garment size (`0..=99`, e.g. `"36"` -> `Some(36)`, `"8"` -> `Some(8)`, `"CH"` / `"UNITALLA"` -> `None`).
  - `pub fn generate_next_upce<F>(size: Option<&str>, mut is_taken: F) -> Result<String, EplError>` where `F: FnMut(&str, &str) -> Result<bool, EplError>`:
    - When `extract_two_digit_size(size)` yields `Some(sz)`: iterates 4-digit style sequence `seq` in `1..=9999` (optionally seeded from max existing style seq + 1 for O(1) fast path), builds `format!("0{:04}{:02}", seq, sz)`, appends check digit, checks `!is_taken(&candidate, &normalize_barcode_key(&candidate))?`.
    - When `size` is absent/non-numeric: falls back sequentially across `000001..=999999` (e.g., starting at style sequence with suffix `00`..`99`), checking both exact and normalized uniqueness.

#### [NEW] `crates/pos-core/src/epl/mod.rs`
- Public types & constants:
  - `pub const DEFAULT_LABEL_WIDTH_DOTS: u16 = 400;` (50 mm @ 203 dpi)
  - `pub const DEFAULT_LABEL_HEIGHT_DOTS: u16 = 200;` (25 mm @ 203 dpi)
  - `pub const DEFAULT_LABEL_GAP_DOTS: u16 = 24;` (~3 mm gap)
  - `pub const MAX_LABEL_TEXT_CHARS: usize = 28;` (finalized to match approved HTML preview option; strictly enforced in Rust and TS)
  - `pub struct LabelPrinterConfig`: `width_dots: u16`, `height_dots: u16`, `gap_dots: u16`, `x_offset_dots: i16`, `y_offset_dots: i16`, `rotation: u8` (`0..=3`), `darkness: u8` (`0..=15`, default `10`).
  - `pub struct LabelData`: `pub barcode: String`, `pub label_text: Option<String>`, `pub product_name: String`, `pub size: Option<String>`, `pub price_cents: i64`.
- Helper functions:
  - `pub fn format_label_price(price_cents: i64) -> String`: rounds/formats whole pesos (`$320`, `$1,250`, `$9,999`) when cents == 0, or `$125.50` if fractional centavos exist; cleanly handles up to 4 whole-peso digits (`$9,999`).
  - `pub fn normalize_and_clamp_label_text(raw: &str) -> String`: collapses whitespace, strips control/quote characters (`"`, `\`, CR/LF), trims, clamps to `MAX_LABEL_TEXT_CHARS` Unicode scalar chars.
  - `pub fn effective_label_text(label_text: Option<&str>, name: &str, size: Option<&str>) -> String`: returns normalized `label_text` if non-empty, otherwise auto-builds bounded `"{name} {size}"` (keeping size suffix visible when truncating long names).
  - `pub fn encode_epl_cp1252(text: &str) -> Vec<u8>`: maps Unicode text to single-byte Windows-1252 (reusing/mirroring `escpos::encode_spanish_text` logic, escaping `"` and `\`).
- Command emitters:
  - `pub fn render_label_epl(data: &LabelData, cfg: &LabelPrinterConfig, copies: u16) -> Result<Vec<u8>, EplError>`:
    - Validates `copies` (`1..=100`), `rotation` (`0..=3`), `darkness` (`0..=15`), barcode payload.
    - Emits standard EPL2 frame (`\n` terminated):
      ```text
      N
      I8,A,001
      D<darkness>
      q<width_dots>
      Q<height_dots>,<gap_dots>
      A<x>,<y>,<rot>,<font>,<h_mul>,<v_mul>,N,"<cp1252_label_text>"
      A<px>,<py>,<rot>,4,2,2,N,"<price>"
      B<bx>,<by>,<rot>,<UE0|1>,<narrow>,<wide>,<height>,B,"<barcode_data>"
      P<copies>
      ```
    - For `UpcE`, passes 7 digits (`&barcode[..7]`) to `UE0` (EPL2 firmware calculates and prints the 8th check digit and human-readable digits).
    - For `Code128`, passes full code to symbology `1` (auto Code 128) with narrow bar width tuned (`2` dots) so codes up to ~16 chars fit inside `368` usable dots without clipping.
    - Applies `x_offset_dots` / `y_offset_dots` (clamped to `>= 0`) and maps `rotation` (`0`/`1`/`2`/`3`) cleanly across coordinates.
  - `pub fn render_calibration_label(cfg: &LabelPrinterConfig) -> Vec<u8>`: draws a 1-dot perimeter border (`X` box command), crosshair ticks, current `q`/`Q`/`offset`/`rot`/`D` values, sample `$1,250` price, and sample `UE0` barcode so staff can visually dial X/Y offsets and darkness on the GC420t.

---

### 3. Schema Migration & Bidirectional Sync for `products.label_text`

#### [NEW] `crates/pos-core/migrations/sqlite/0003_product_label_text.sql`
```sql
ALTER TABLE products ADD COLUMN label_text TEXT;
```

#### [NEW] `crates/pos-core/migrations/postgres/0003_product_label_text.sql`
```sql
ALTER TABLE products ADD COLUMN IF NOT EXISTS label_text TEXT;
```

#### [MODIFY] `crates/pos-core/src/db.rs`
- In `sqlite::apply_migrations`: check `PRAGMA table_info(products)` for `label_text`; execute `0003_product_label_text.sql` only if missing (keeping re-runs idempotent on existing store DBs).
- In `postgres::apply_migrations`: execute `0003_product_label_text.sql` via `sqlx::raw_sql`.

#### [MODIFY] `crates/pos-core/src/sync/protocol.rs`
- Add `#[serde(default)] pub label_text: Option<String>` to `ProductUpsertPayload` so legacy `sync_events.payload_json` rows without `label_text` still deserialize seamlessly.

#### [MODIFY] `apps/master-server/src/routes/sync.rs`
- Update `project_product_upserted` (`L722-795`) to bind `payload.label_text` into `INSERT INTO products (..., label_text, ...)` and `ON CONFLICT (id) DO UPDATE SET ..., label_text = EXCLUDED.label_text`.

#### [MODIFY] `apps/pos-desktop/src-tauri/src/sync_worker.rs`
- Update `apply_typed_pull` for `SyncEvent::ProductUpserted` to persist `payload.label_text` in `INSERT INTO products (...) ON CONFLICT(id) DO UPDATE SET ..., label_text = excluded.label_text`.

#### [MODIFY] `apps/master-server/tests/integration_tests.rs`
- Update `ProductUpsertPayload` test fixtures and `apply_envelope_to_sqlite` helper to include `label_text`.
- Add integration test proving `label_text` syncs bidirectionally from Store A -> Master -> Store B and survives price-only updates without being wiped.

---

### 4. Desktop Backend: Hardware, Config, Catalog & Label Commands (`apps/pos-desktop/src-tauri`)

#### [MODIFY] `apps/pos-desktop/src-tauri/Cargo.toml`
- Enable `epl` feature on `pos-core` (if feature-gated).

#### [MODIFY] `apps/pos-desktop/src-tauri/src/hardware/win_spool.rs`
- Add `WinSpoolSink::with_doc_name(printer_name: impl Into<String>, doc_name: impl Into<String>)` (keeping `WinSpoolSink::new` defaulting to `"POS Receipt"`), reusing the exact `OpenPrinterW` / `StartDocPrinterW` (`pDatatype = "RAW"`) / `WritePrinter` pipeline for `"POS Barcode Label"`.

#### [MODIFY] `apps/pos-desktop/src-tauri/src/hardware/mod.rs`
- Add `LabelPrinterSettings` (`label_printer_name: String` default `"MOCK"`, `use_mock: bool`, `config: pos_core::epl::LabelPrinterConfig`).
- Add `dispatch_label_bytes(cfg: &LabelPrinterSettings, mock: &CapturingMockSink, bytes: &[u8]) -> Result<(), String>`: routes to `mock` when `cfg.use_mock`, blank, `"MOCK"` (case-insensitive), or non-Windows; otherwise sends via `WinSpoolSink::with_doc_name(&cfg.label_printer_name, "POS Barcode Label")` on Windows.

#### [MODIFY] `apps/pos-desktop/src-tauri/src/db.rs`
- Add `pub mock_label_printer: CapturingMockSink` to `AppState` (independent of `mock_printer` for receipts).
- Add `LabelPrinterConfigDto` (`camelCase`: `labelPrinterName`, `widthDots`, `heightDots`, `gapDots`, `xOffsetDots`, `yOffsetDots`, `rotation`, `darkness`).
- Add `load_label_printer_config` / `save_label_printer_config` backed by `app_settings` keys:
  - `label_printer_name` (default `"MOCK"`)
  - `label_width_dots` (default `400`, clamped `200..=832`)
  - `label_height_dots` (default `200`, clamped `100..=800`)
  - `label_gap_dots` (default `24`, clamped `0..=100`)
  - `label_x_offset_dots` (default `0`, clamped `-100..=100`)
  - `label_y_offset_dots` (default `0`, clamped `-100..=100`)
  - `label_rotation` (default `0`, clamped `0..=3`)
  - `label_darkness` (default `10`, clamped `0..=15`)
- Extend `StoreStatusDto` with `pub label_printer: LabelPrinterConfigDto`.
- Extend `ProductStockDto` and `ProductUpsertInput` with `pub label_text: Option<String>`.

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/config.rs`
- Populate `label_printer` in `get_store_status_headless`.
- Add `update_label_printer_config` (authorizes `"printer"`, validates & saves settings, returns updated `StoreStatusDto`).
- Add `print_label_calibration_test` (authorizes `"printer"`, builds `render_calibration_label`, dispatches via `dispatch_label_bytes`, returns `Ok(())`).

#### [MODIFY] `apps/pos-desktop/src-tauri/src/commands/catalog.rs`
- Select & map `p.label_text` in `find_product_by_barcode`, `find_existing_product`, and `query_product_stock`.
- In `upsert_product_with_account` & `classify_upsert`:
  - Normalize/clamp incoming `label_text` via `pos_core::epl::normalize_and_clamp_label_text` (empty -> `None`).
  - Include `label_text` in `CatalogOnly` diff check (requires `"catalog"` grant; `PriceOnly` edits leave existing `label_text` intact!).
  - Persist `label_text` in SQLite `INSERT`/`UPDATE` and include it in emitted `SyncEvent::ProductUpserted`.
- Add `generate_product_barcode(size: Option<String>, cashier_nonce: Option<String>, ...)`:
  - Authorizes `"catalog"`.
  - Queries existing `products.barcode` set (both exact and `normalize_barcode_key` forms) and calls `pos_core::epl::barcode::generate_next_upce`.
  - Returns `{ barcode, symbology: "UPCE" }`.
- Add `print_product_label(product_id: String, copies: u16, cashier_nonce: Option<String>, ...)`:
  - Authorizes `"products_read"` (any signed-in cashier, works offline; does **not** require `"catalog"`, `"prices"`, or `"printer"`).
  - Loads authoritative live `barcode`, `name`, `size`, `label_text`, `price_cents` from SQLite `products WHERE id = ?1`.
  - Clamps/validates `copies` (`1..=100`), renders raw EPL2 bytes with `load_label_printer_config`, dispatches via `dispatch_label_bytes`.
  - Returns `{ copies, symbology, printerName, effectiveLabelText, formattedPrice }`.

#### [MODIFY] `apps/pos-desktop/src-tauri/src/lib.rs`
- Register `update_label_printer_config`, `print_label_calibration_test`, `generate_product_barcode`, and `print_product_label` in `tauri::generate_handler![]`.

---

### 5. Frontend UI (`apps/pos-desktop` — Implement ONLY After HTML Preview Approval)

#### [MODIFY] `apps/pos-desktop/src/types/pos.ts`
- Add `labelText?: string | null` to `ProductStockDto` and `ProductUpsertInput`.
- Add `LabelPrinterConfigDto` and `labelPrinter: LabelPrinterConfigDto` on `StoreStatusDto`.
- Add `GeneratedBarcodeDto` and `PrintLabelResultDto`.

#### [MODIFY] `apps/pos-desktop/src/lib/ipc.ts`
- Add IPC wrappers using `protectedInvoke`:
  - `generateProductBarcode({ size?: string | null })`
  - `printProductLabel({ productId, copies })`
  - `updateLabelPrinterConfig({ config })`
  - `printLabelCalibrationTest()`

#### [NEW] `apps/pos-desktop/src/lib/barcodeSvg.ts`
- Zero-dependency pure TypeScript barcode bar encoder for live preview:
  - GS1 UPC-E check digit & L/G parity pattern table (identical 51-module bar sequence to Zebra `UE0` + quiet zones + human-readable digits `0 XXXXXX C`).
  - Code 128 (subset B/C) bar pattern encoder (matching Zebra `1` auto Code 128).
  - `effectiveLabelText` & `formatLabelPrice` mirroring `pos-core/src/epl`.

#### [NEW] `apps/pos-desktop/src/components/BarcodeLabelPreview.tsx`
- Renders the user-approved 50×25 mm sticker preview layout at exact `2:1` aspect ratio with real SVG barcode bars, live `label_text` (or auto-truncated `name` + `size` fallback indicator), and enlarged 4-digit live price.

#### [MODIFY] `apps/pos-desktop/src/components/CatalogView.tsx`
- Integrate the user-approved layout option:
  - `Generar UPC-E` button beside `Código de barras` (visible/enabled when `!form.id && canEdit`).
  - Bounded `Texto en etiqueta` input (`maxLength={MAX_LABEL_TEXT_CHARS}`, live counter `len / MAX`, placeholder showing auto-fallback text, disabled when `!canEdit`).
  - Live `<BarcodeLabelPreview />` driven by current form/loaded product values.
  - Print bar: `Copias` numeric input (`1..100`, default `1`) + `Imprimir etiqueta` button enabled for **any signed-in cashier** whenever a saved product is loaded (if dirty unsaved changes exist and user has edit permission, prompt/indicate to save first so the printed label always reflects live DB price & text).
- **Invariant Check:** Do not alter `apps/pos-desktop/src/lib/actions.ts` or top-bar F-key numbering (`F1`–`F7` remain strictly consecutive).

#### [MODIFY] `apps/pos-desktop/src/components/ConfigView.tsx`
- Under `canPrinter` (`can('printer')`), add an independent **Impresora de etiquetas (ZDesigner GC420t · EPL2)** section:
  - `Nombre de impresora Windows` (default `MOCK`), `Ancho (dots)` (`400`), `Alto (dots)` (`200`), `Espacio/Gap (dots)` (`24`), `Desfase X` (`0`), `Desfase Y` (`0`), `Rotación` (`0° / 90° / 180° / 270°`), `Oscuridad (0–15)` (`10`).
  - `Guardar configuración de etiquetas` (`updateLabelPrinterConfig`) and `Imprimir etiqueta de calibración` (`printLabelCalibrationTest`).

---

### 6. One-Time `codigos.zip` Reconciliation Tool (`tools/fdb-migrator`)

#### [MODIFY] `tools/fdb-migrator/Cargo.toml`
- Add **pure-Rust** dependencies only (zero C/C++ FFI, preserving `i686-pc-windows-msvc` + `x86_64-pc-windows-msvc` `+crt-static`):
  - `zip = { version = "2", default-features = false, features = ["deflate"] }`
  - `image = { version = "0.25", default-features = false, features = ["gif", "png"] }`
  - `rxing = { version = "0.7", default-features = false }` (verify exact latest pure-Rust feature flags when editing `Cargo.toml`)

#### [NEW] `tools/fdb-migrator/src/reconcile_labels.rs`
- Subcommand `fdb-migrator reconcile-labels`:
  - Arguments:
    - `--zip <PATH>` (read-only archive, e.g., `~/Downloads/codigos.zip`)
    - `--postgres-url <URL>` or `--sqlite <PATH>` (mutually exclusive; supports Master Postgres cutover and SQLite test fixtures)
    - `--out-dir <DIR>` (audit reports directory)
    - `--apply` (boolean flag, default `false` = dry-run only)
    - `--from-csv <PATH>` (optional operator-reviewed CSV to override/supply `label_text` during `--apply`)
    - `--ocr-cmd <PATH>` / `--no-ocr` (optional external OCR helper like `tesseract` for best-effort short text extraction from non-barcode bands; cleanly skipped if unavailable)
    - `--overwrite-existing` (default `false` — idempotent; only updates `label_text IS NULL OR TRIM(label_text) = ''` unless set)
  - Decoding & Matching Pipeline:
    1. Open zip read-only; iterate `.gif`/`.png` entries deterministically sorted by path.
    2. Decode raster with `image`; run pure-Rust `rxing` multi-pass barcode decode (original -> 2× nearest-neighbor upscale -> binarized high-contrast -> 90°/270° rotation) targeting `UPC_E`, `CODE_128`, `CODE_39`, `UPC_A`.
    3. Load active products (`is_active = TRUE`) from Postgres/SQLite; index by exact trimmed `barcode` AND by `pos_core::epl::barcode::normalize_barcode_key(&barcode)`.
    4. Match rules:
       - Exact barcode match -> `MATCHED_EXACT`
       - Single normalized leading-zero-stripped match -> `MATCHED_NORMALIZED`
       - Multiple normalized matches -> `AMBIGUOUS` (never auto-applied; routed to `reconcile-review.csv`)
       - No active product match -> `DEAD_CODE` (routed to `reconcile-dead.csv`; source zip untouched)
       - Unreadable image / undecodable barcode -> `UNREADABLE` (routed to `reconcile-dead.csv` + `reconcile-review.csv`)
    5. Best-effort short text extraction: crops bands outside barcode bounding box, runs optional OCR, strips price tokens (`$...`) and barcode digit strings, sanitizes & clamps via `normalize_and_clamp_label_text`.
    6. Writes `reconcile-matched.csv`, `reconcile-dead.csv`, `reconcile-review.csv`, and `reconcile-summary.json`.
    7. When `--apply` is set: runs a single DB transaction updating `products.label_text` (and `updated_at`) for unambiguous matched rows with non-empty `proposed_label_text` (or reviewed `--from-csv` rows).

#### [MODIFY] `tools/fdb-migrator/src/main.rs`
- Wire `Command::ReconcileLabels(ReconcileLabelsArgs)` to `reconcile_labels::run`.

---

## Ordered Execution Plan

| Step | Workstream | Gate / Dependency |
|---|---|---|
| **1** | Create `docs/barcode-label-preview.html` | **Hard Gate:** User reviews and picks UI layout + 50×25 mm sticker typography before Step 5 |
| **2** | Implement `crates/pos-core/src/epl/` (UPC-E + EPL2 builder) + unit tests | Coordinates finalized after Step 1 approval (skeleton/math can be written immediately) |
| **3** | Add SQLite & Postgres `0003_product_label_text.sql` migrations + `ProductUpsertPayload.label_text` + `master-server` & `sync_worker` propagation | Independent of Step 1 |
| **4** | Implement `apps/pos-desktop/src-tauri` label printer config, `WinSpoolSink` doc name, `generate_product_barcode`, `print_product_label`, `print_label_calibration_test`, and backend tests | Depends on Steps 2–3 |
| **5** | Implement frontend (`barcodeSvg.ts`, `BarcodeLabelPreview.tsx`, `CatalogView.tsx`, `ConfigView.tsx`, `ipc.ts`, `types/pos.ts`) + Vitest tests | **Blocked until Step 1 approval** + Step 4 |
| **6** | Implement `tools/fdb-migrator` `reconcile-labels` subcommand + unit tests + smoke run on `~/Downloads/codigos.zip` | Depends on Steps 2–3 |
| **7** | Full automated test suite, commit & push to `origin/main` for Windows CI artifacts (`+crt-static` check), disposable Windows VM verification, and physical GC420t hardware smoke test | Depends on Steps 1–6 |

---

## Verification Plan

### Automated Tests
Run all Rust commands with `RUSTUP_HOME=/data/Apps/rustup`:
```bash
# 1. Core EPL2 & UPC-E unit tests
RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core

# 2. Desktop backend tests (migration, label_text sync, MOCK sink capture, cashier vs catalog/printer grant checks, live price reprint)
RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-desktop

# 3. Master server tests (Postgres migration + bidirectional label_text sync round-trip)
RUSTUP_HOME=/data/Apps/rustup cargo test -p master-server

# 4. Reconciliation CLI unit tests + dry-run/apply smoke test against ~/Downloads/codigos.zip with a fixture SQLite DB
RUSTUP_HOME=/data/Apps/rustup cargo test -p fdb-migrator

# 5. Frontend typecheck, unit tests, and production bundle
pnpm --dir apps/pos-desktop typecheck && pnpm --dir apps/pos-desktop test && pnpm --dir apps/pos-desktop build
```

### Specific Test Cases Required
- **`pos-core`:**
  - GS1 UPC-E check digit verification (`0028536`→`0`, `0288420`→`0`, `0100032`→`8`).
  - Size-in-digits-6–7 UPC-E generation (`size = "36"` -> `0xxxx36c`), collision avoidance (both exact and leading-zero-stripped), and non-numeric size fallback (`"CH"`, `None`).
  - EPL2 byte output for `UE0` (7-digit payload), Code 128 (`1`, e.g., `AS070601`), `I8,A,001` CP1252 Spanish encoding (`Niño`, `Pantalón`), enlarged 4-digit price (`$1,250`, `$9,999`), `label_text` clamping + auto-fallback (`name` + `size`), calibration offsets/rotation/darkness, and multi-copy `P<n>`.
- **`pos-desktop` & `master-server`:**
  - SQLite & Postgres `0003_product_label_text.sql` idempotent upgrade on existing DBs.
  - Bidirectional sync round-trip of `label_text` across stores (and preservation across `ProductPriceUpdated` events).
  - `MOCK` label sink capture separate from receipt `mock_printer`.
  - Permission checks: signed-in cashier (`products_read`) **can** call `print_product_label`; cashier without `catalog` **cannot** call `generate_product_barcode` or mutate `label_text`; cashier without `printer` **cannot** change label printer config or print calibration test.
  - Price update immediately changes reprinted EPL2 payload without restarting or editing `label_text`.
- **`fdb-migrator`:**
  - Synthetic fixture tests + smoke run against `~/Downloads/codigos.zip` verifying deterministic decoding of `285.gif` → `00285360`, `288.gif` → `02884200`, `1000.gif` → `01000328`, `as 70601.gif` → `AS070601`.
  - Matches both zero-padded (`00285360`) and leading-zero-stripped (`285360`) DB barcodes; flags dead files in `reconcile-dead.csv` without mutating source zip; idempotent dry-run vs `--apply` and `--from-csv` import.

### Manual & Hardware Verification
1. **HTML Preview Approval:** Open `docs/barcode-label-preview.html` in a browser and confirm the chosen UI layout and 50×25 mm sticker typography.
2. **Windows CI & Disposable Windows VM Verification:** Commit and push changes to `origin/main` so `.github/workflows/build-windows.yml` builds fresh `POS-LocalTest` and `POS-Production-Kit` artifacts and passes `dumpbin /dependents` (`+crt-static`, zero VC++ Redist deps on all 4 `.exe`s including `fdb-migrator`). Verify installer and runtime UI (consecutive F1–F7 top bar, `Configuración` label printer card, `Productos` preview + `MOCK` print) in a disposable Windows VM.
3. **Physical ZDesigner GC420t (EPL) Smoke Test:**
   - Configure `ZDesigner GC420t (EPL)` in `Configuración` and run `Imprimir etiqueta de calibración`; dial X/Y offsets and darkness until border is centered on 50×25 mm stock.
   - Print 3 real stickers: (a) UPC-E with 3-digit price (`$320`), (b) UPC-E with 4-digit price (`$1,250`), (c) Code 128 (`AS070601`).
   - Confirm uniform physical dimensions, legible enlarged price, zero clipping, and scan each printed sticker with the shop's barcode scanner directly into `Venta` and `Productos`, verifying exact 1:1 product match (confirming whether the scanner sends 8 digits or strips leading zeros).

---

## Ready Execution Prompt (Thin Coordinator + Delegated Reads/Edits)

> Use this prompt once you approve the plan (or to run execution in a fresh session):

```text
Execute docs/plan/barcode-label-printing.md anchored to specs/barcode-label-printing-gscv.md in /home/seriouself4/Data/Projects/POS.

Orchestration rules:
- Act as a thin coordinator: delegate all multi-file code reads to `research` (flash) and file edits/builds/tests to `self` subagents with concise <=200w briefs.
- Run all Cargo commands with `RUSTUP_HOME=/data/Apps/rustup`.

Execution sequence:
1. Phase A (Preview Gate): Delegate creating `docs/barcode-label-preview.html` (following `docs/ticket-preview.html` style) with 3 dot-accurate 50x25 mm sticker typography options and 2 `CatalogView` panel layout options. STOP and ask the user to inspect `docs/barcode-label-preview.html` and choose their preferred sticker + UI options before touching any React UI files or finalizing EPL dot coordinates.
2. Phase B (Backend + Core + Sync, can start core/migrations/sync in parallel once ready):
   - Delegate `crates/pos-core/src/epl/` (`mod.rs`, `barcode.rs`), `crates/pos-core/migrations/{sqlite,postgres}/0003_product_label_text.sql`, `crates/pos-core/src/db.rs`, `crates/pos-core/src/sync/protocol.rs`, `apps/master-server/src/routes/sync.rs`, and `apps/master-server/tests/integration_tests.rs`.
   - Delegate `apps/pos-desktop/src-tauri/src/{hardware/win_spool.rs,hardware/mod.rs,db.rs,sync_worker.rs,commands/config.rs,commands/catalog.rs,lib.rs}` and desktop backend tests.
3. Phase C (Frontend UI — ONLY after Phase A approval):
   - Delegate `apps/pos-desktop/src/{types/pos.ts,lib/ipc.ts,lib/barcodeSvg.ts,components/BarcodeLabelPreview.tsx,components/CatalogView.tsx,components/ConfigView.tsx}` and Vitest tests. Keep top-bar F-keys (F1-F7) consecutive.
4. Phase D (Legacy Archive Reconciliation):
   - Delegate `tools/fdb-migrator/Cargo.toml` (pure-Rust `zip`, `image`, `rxing` only for `i686-pc-windows-msvc` `+crt-static`), `tools/fdb-migrator/src/reconcile_labels.rs`, `tools/fdb-migrator/src/main.rs`, tests, and a dry-run/apply smoke run against `~/Downloads/codigos.zip` on a temporary SQLite fixture verifying `285.gif`->`00285360`, `288.gif`->`02884200`, `1000.gif`->`01000328`, `as 70601.gif`->`AS070601`.
5. Phase E (Verification & Closeout):
   - Run full verification suite (`pos-core`, `pos-desktop`, `master-server`, `fdb-migrator`, `pnpm typecheck/test/build`).
   - Remind user / execute commit & push to `origin/main` for Windows CI artifacts (`POS-LocalTest` / `POS-Production-Kit`), disposable Windows VM check, physical GC420t hardware smoke test, and `promote-agents-md` check.
```
