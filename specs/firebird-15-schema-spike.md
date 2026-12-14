# Firebird 1.5 (`PDVDATA.FDB`) Schema & Extraction Spike

- **Date:** 2026-12-13
- **Source Sample (Read-Only):** `/home/seriouself4/Downloads/PDVDATA.FDB` (27 MB)
- **Status:** Complete — All extraction, encoding, schema, layaway/credit, timestamp, and hardware-config unknowns resolved.
- **Privacy:** Zero customer, user, credential, or store PII is included in this document; only DDL metadata, encoding byte proofs, and anonymized aggregate counts.

---

## 1. Executive Summary & Critical Findings

1. **Extraction Requires Win32 (`i686`) Firebird 2.5.9 Embedded:** Both Linux x64 Firebird 2.5.9 and Win64 Firebird 2.5.9 reject `PDVDATA.FDB` (`is not a valid database`) because it uses **ODS 10.1** + **Win32 x86 `Implementation ID = 16`** struct alignment. **Win32 Firebird 2.5.9 Embedded (`fbembed.dll` x86, 4.22 MB)** opens and backs it up cleanly.
2. **Read-Only Copy Requirement:** Firebird refuses to open `chmod 444` (read-only) `.FDB` files. `tools/fdb-migrator/` must copy each store's source `.FDB` to a private writable temp file before opening or invoking `gbak -b -g`.
3. **Character Encoding is `Windows-1252` (`CP1252`) Stored Inside `NONE`:** `RDB$CHARACTER_SET_NAME = NONE`, and 100% of sampled non-ASCII strings fail UTF-8 decoding while decoding cleanly as `CP1252` (`0xe9` = `é`, `0xed` = `í`, `0xf1` = `ñ`).
4. **Dual Schema Epoch (Upgrade + Downgrade Trap — CRITICAL):** The sampled store upgraded from *Abarrotes PDV* v2.x to *eleventa* v4/v5 on `2021-05-21`, then **downgraded back to *Abarrotes PDV* v2.x on `2022-09-18`** against the same `.FDB`. Post-`2022-09-18` writes (`2022-09-19 .. 2026-12-13`) reverted to v2.x tables/columns (`CLIENTES`, `PRODUCTOS.PVENTA`, `PRODUCTOS.DINVENTARIO`, `VENTATICKETS.TOTAL`, `VENTATICKETS_ARTICULOS.PRECIO_USADO`, `OPERACIONES`, `MOVIMIENTOS`, `HISTORIAL_INVENTARIO`), leaving v4/v5 tables (`CLIENTESV2_CREDITO`, `INVENTARIO_BALANCES`, `INVENTARIO_HISTORIAL`, `TURNOS`, `CORTE_OPERACIONES`, `CORTE_MOVIMIENTOS`, `DEVOLUCIONES`) **frozen at September 2022**. Because the 3 target stores may be on either version (or mixed), `fdb-migrator` must detect each store's active epoch automatically.
5. **Legacy Credit/Layaways Already Deducted Stock:** `100%` of post-2022 open tracked credit lines (`87/87`) and `97%` overall (`193/199`) already emitted a `HISTORIAL_INVENTARIO.TIPO = 's'` stock deduction at `VENDIDO_EN`. Migrated open layaways **must** be flagged (`stock_already_deducted = true`) so paying them off in the new POS does not double-deduct inventory.
6. **Hardware/Receipt Settings Live Outside `PDVDATA.FDB`:** None of the 78 `CONFIGURACION` keys store printer names, COM/USB ports, barcode scanner settings, cash-drawer kick codes, or ticket headers/footers. `tools/store-port-wizard/` must inspect the Windows Registry and local *Abarrotes PDV* / *eleventa* `.ini`/`.cfg`/`.xml` installation folders in addition to OS device enumeration.
7. **IEEE-754 `FLOAT` Monetary Columns:** Core v2.x monetary fields (`PVENTA`, `PCOSTO`, `TOTAL`, `PRECIO_USADO`, `DMONTO`, `DSALDOACTUAL`) use 32-bit `FLOAT`, exhibiting precision drift (e.g. `45855.77931213379`). All migrated currency values must be rounded to exact integer centavos (`i64`).

---

## 2. Extraction Pipeline & Binary Strategy

### Database Header Metadata
| Property | Verified Value |
|---|---|
| File size | 27 MB |
| Page size | `16384` bytes |
| ODS version | `10.1` (Firebird 1.5) |
| SQL Dialect | `3` |
| Implementation ID | `16` (Win32 x86) |
| Created | `2005-12-23` |
| Attributes | `force write` |
| `RDB$CHARACTER_SET_NAME` | `NONE` |
| Schema metadata | `SCHEMA_INFO.VERSION_DB = 200`, `SCHEMA_DATA_INFO.VERSION_MIGRACION_DATOS = 18` |

### Compatibility Matrix
| Engine / Build | Result on `PDVDATA.FDB` | Notes |
|---|---|---|
| Linux x64 Firebird 2.5.9 | **FAIL** (`is not a valid database`) | ODS 10.1 + Win32 x86 `Implementation ID 16` struct alignment mismatch |
| Win64 Firebird 2.5.9 (`fbembed.dll` x64) | **FAIL** (`is not a valid database`) | Same x64 vs Win32 alignment mismatch |
| **Win32 Firebird 2.5.9 Embedded** (`Firebird-2.5.9.27139-0_Win32_embed.zip`, 4.22 MB) | **PASS** | Verified with `isql.exe` & `gbak.exe` (`fbembed.dll` renamed/aliased as `fbclient.dll`) under `wine` |

### Recommended Execution Paths
- **Windows Production (`tools/fdb-migrator/`):** Either compile `fdb-migrator` (or a dedicated Firebird reader helper crate) for target `i686-pc-windows-msvc` bundling Win32 `fbembed.dll` 2.5.9, or invoke bundled Win32 `gbak.exe`/`isql.exe` + `fbembed.dll` directly. Runs cleanly on Windows 10/11 64-bit via WOW64 with **zero Firebird server installation**.
- **Linux Dev/CI Pipeline:**
  1. Copy read-only source `.FDB` to a writable temp path.
  2. Run Win32 `gbak.exe -b -g` via `wine` -> produces 9.9 MB transportable `.fbk`.
  3. Restore via Linux x64 Firebird 2.5.9 `gbak -c` (on Arch Linux, symlink `libncurses.so.5 -> /usr/lib/libncursesw.so.6` in Firebird `lib/`) -> native 24 MB ODS 11.2 `.fdb` readable natively on Linux x64.

---

## 3. Character Encoding Proof

`RDB$CHARACTER_SET_NAME` is `NONE`, meaning Firebird stores raw client bytes verbatim without transcoding. Raw byte extraction via `isql` confirmed `Windows-1252` (`CP1252`):

| Table.Column | Total Rows | Non-ASCII Rows | Valid UTF-8 | CP1252-Only | Hex Proof (Generic Terms Only) |
|---|---:|---:|---:|---:|---|
| `DEPARTAMENTOS.NOMBRE` | 39 | 3 | 0 | 3 | `0xf1` -> `'niña'`, `'niño'`; `0xed` -> `'dama rígido'` |
| `PRODUCTOS.DESCRIPCION` | 3,003 | 131 | 0 | 131 | `0xe9` -> `'Cubrebocas Médico'`; `0xf1` -> `'Niña Talla 1'` |
| `CONFIGURACION.PARAMETRO` | 78 | 0 | 0 | 0 | Pure ASCII keys |

**Migrator Rule:** Read raw bytes from Firebird with connection charset `NONE` (do not let Firebird transcode), decode with `encoding_rs::WINDOWS_1252` (UTF-8 fallback only if valid UTF-8 and invalid CP1252), and normalize to UTF-8 NFC before writing to SQLite/PostgreSQL.

---

## 4. Database Inventory & Dual-Epoch Verification

The database contains **73 relations** (72 tables + 1 view `VENTAS_SEMANALES`). All triggers are strictly `BEFORE INSERT` generator auto-increment triggers (zero stock or accounting side effects in DB triggers). Static reference tables: `ALMACENES` = 1 (`Mostrador`), `CAJAS` = 1 (`Caja Principal`), `USUARIOS` = 2 active, `MEDIDAS` = 6 (`PZA`, `KG` active).

### Active vs. Frozen/Stale Table Breakdown
| Table | Rows | Observed Date Range | Status | Migration Disposition |
|---|---:|---|---|---|
| `PRODUCTOS` | 3,003 | Current (`3,001` active, `2` deleted) | **LIVE** | Migrate active catalog (`PVENTA`, `DINVENTARIO`) |
| `DEPARTAMENTOS` | 39 | Current (`36` active) | **LIVE** | Migrate categories (`DEPTS` 41 rows is legacy superseded) |
| `VENTATICKETS` | 16,475 | `2017-04-26` .. `2026-12-13` | **LIVE** | Migrate as read-only archive + open credit/layaways |
| `VENTATICKETS_ARTICULOS` | 25,131 | `2017-04-26` .. `2026-12-13` | **LIVE** | Migrate line items (`PRECIO_USADO`) + last-sold lookup |
| `HISTORIAL_INVENTARIO` | 37,444 | `2017-04-26` .. `2026-12-13` | **LIVE** | Audit source (`s`=20,704, `a`=13,140, `e`=3,463, `d`=137) |
| `OPERACIONES` | 2,998 | `2017-04-26` .. `2026-12-13` | **LIVE** | Primary daily `Corte` archive (`1` currently open) |
| `MOVIMIENTOS` | 965 | `2017-04-26` .. `2026-12-08` | **LIVE** | Cash-drawer entries/exits/payments (`e`=8, `s`=56, `p`=901) |
| `CLIENTES` | 393 | Current (`82` w/ `DSALDOACTUAL > 0`) | **LIVE (v2.x)** | Active legacy customer/layaway table post-2022-09 |
| `ABONOS` | 866 | `2017-06-02` .. `2026-12-08` | **LIVE** | Layaway/credit payments (`0` reversed; dual FK columns) |
| `CLIENTESV2` / `CLIENTESV2_CREDITO` | 215 / 213 | Frozen `<= 2022-09-18` (`39` w/ `SALDO_ACTUAL > 0`) | **STALE (v4/v5)** | Reconcile via `OLD_CLIENTE_ID`; primary only if store stayed on v4/v5 |
| `INVENTARIO_BALANCES` | 1,791 | Frozen `<= 2022-09-17` | **STALE** | **DO NOT USE** — diverges from `PRODUCTOS.DINVENTARIO` on 695/1,789 items |
| `INVENTARIO_HISTORIAL` | 6,033 | `2021-05-21` .. `2022-09-17` | **STALE** | Frozen v4/v5 ledger; ignore in favor of `HISTORIAL_INVENTARIO` |
| `TURNOS` / `CORTE_OPERACIONES` / `CORTE_MOVIMIENTOS` | 483 / 485 / 76 | `2021-05-21` .. `2022-09-18` | **STALE** | Optional secondary archive metadata for v4/v5 epoch only |
| `DEVOLUCIONES` / `DEVOLUCIONES_ARTICULOS` | 28 / 1 | `2021-05-22` .. `2022-09-08` | **STALE** | Archive return metadata for v4/v5 epoch (`C`=27, `P`=1) |
| `PAGOS_MIXTOS` | 28 | v4/v5 epoch (`14` cash + `14` card) | **STALE** | Split payment breakdown for `FORMA_PAGO = 'm'` tickets (14 rows) |
| `ABONOS_VENTAS` / `ABONO_TICKETS` / `ABONOS_ARTICULOS` | 89 / 100 / 100 | `2021-05-24` .. `2022-09-17` | **STALE** | v4/v5 per-ticket abono allocation join tables |
| `INVENTARIO_RECIBOS` / `_DETALLE` | 1,317 / 3,088 | Stock receipts | **OPTIONAL** | Out of scope for active stock (already reflected in `DINVENTARIO`) |
| `CORTE_VENTAS_POR_DEPTO` / `_OPERACIONES` | 1,579 / 1,602 | Department corte rollups | **OPTIONAL** | Recomputable from `VENTATICKETS_ARTICULOS` + `DEPARTAMENTOS` |
| `PRODUCTOS_BASE` / `PROVEEDORES_BASE` | 9,469 / 327 | Preloaded grocery catalog | **OUT OF SCOPE** | Only 4/9,469 overlap `PRODUCTOS`; explicitly excluded |
| `CLIENTESV2_FACTURACION` | 42 | CFDI billing records | **OUT OF SCOPE** | CFDI explicitly excluded |
| `INVENTARIO_APARTADO`, `PROMOCIONES_POR_CANTIDAD`, `PRODUCTO_COMPONENTES`, `VENTAS`, `PROVEEDORES`, `PROV` | 0 | Empty | **EMPTY** | Ignore |

### Dual-Epoch Smoking Gun Evidence
| Signal | `2017-04-26 .. 2021-05-09` (v2.x pre-upgrade) | `2021-05-21 .. 2022-09-18` (eleventa v4/v5) | `2022-09-19 .. 2026-12-13` (v2.x post-downgrade) |
|---|---|---|---|
| `VENTATICKETS` credit FK | `CLIENTE_ID` + backfilled `CLIENTESV2_CREDITO_ID` (185) | `CLIENTESV2_CREDITO_ID` only, `CLIENTE_ID IS NULL` (40) | `CLIENTE_ID` only, `CLIENTESV2_CREDITO_ID IS NULL` (256) |
| `VENTATICKETS_ARTICULOS` `AGREGADO_EN` & `PRECIO_FINAL` | `NULL` / `0` | Populated (`2,910` lines, `0` zeroes) | `NULL` / `0` (`22,220` total v2.x lines; `PRECIO_USADO` has `0` zeroes) |
| `ABONOS` FK | Both `CLIENTE_ID` & `CLIENTESV2_CREDITO_ID` (295) | `CLIENTESV2_CREDITO_ID` only (89) | `CLIENTE_ID` only (482, up to `2026-12-08`) |
| `PRODUCTOS` live price (`PVENTA != PFINAL`, sold post-`2022-09-19`, n=476) | — | Updated `PFINAL` | **425/476 matched `PVENTA`** vs only **8/476 matched `PFINAL`** |

**Epoch Detection Rule for `fdb-migrator`:** Compare `MAX(VENDIDO_EN)` of tickets where `CLIENTESV2_CREDITO_ID IS NOT NULL` (or `AGREGADO_EN IS NOT NULL`) vs overall `MAX(VENDIDO_EN)`. If the v4/v5 max timestamp trails the overall max timestamp (like this store), treat the database as **v2.x-active** (`PVENTA`, `DINVENTARIO`, `CLIENTES`, `OPERACIONES`); otherwise treat as **v4/v5-active** (prefer `PFINAL` where `> 0`, `CLIENTESV2_CREDITO`, `INVENTARIO_BALANCES`/`DINVENTARIO` cross-checked against latest `HISTORIAL_INVENTARIO`).

---

## 5. Exact Schema & Column Mapping

### 5.1 Catalog & Inventory (`PRODUCTOS`, `DEPARTAMENTOS`, `HISTORIAL_INVENTARIO`)
- **`PRODUCTOS` (3,003 rows: 3,001 active, 2 soft-deleted via `ELIMINADO_EN IS NOT NULL`; 0 orphans vs `DEPARTAMENTOS`):**
  - `CODIGO` (`VARCHAR(50)`): Observed trimmed length `1..20`, `0` rows `> 20`, `0` leading zeroes. Note `VENTATICKETS_ARTICULOS.PRODUCTO_CODIGO` and `HISTORIAL_INVENTARIO.CODIGO_PRODUCTO` are `VARCHAR(20)` — trim whitespace on join.
  - `DESCRIPCION` (`VARCHAR(255)`): CP1252 product name (primary fuzzy-dedup input).
  - `DEPT` (`INTEGER` -> `DEPARTAMENTOS.ID`): `DEPARTAMENTOS.ACTIVO` is `CHAR(1)` (`'1'`/`'t'`), `36/39` active.
  - `PVENTA` (`FLOAT`) vs `PFINAL` (`FLOAT`): `1,212` rows have `PFINAL = 0/NULL`, `512` have `PVENTA != PFINAL AND PFINAL > 0`, `1,279` equal. **Use `PVENTA` for v2.x-active stores** (`0` rows have `PVENTA <= 0`). `PCOSTO` (`FLOAT`): `157` rows have `PCOSTO <= 0` (allow `0` cost on import, flag in audit report). `MAYOREO` (`FLOAT`): only `4` rows `> 0`.
  - `USA_INVENTARIO` (`CHAR(1)`): `1,789` tracked (`'t'`), `1,212` untracked (`'f'`).
  - `DINVENTARIO` (`DOUBLE`), `DINVMINIMO` (`DOUBLE`), `DINVMAXIMO` (`DOUBLE`): Authoritative stock count. Verified against latest `HISTORIAL_INVENTARIO` (`TIPO`: `'s'` sale = `HABIA - CANTIDAD`, `'e'` entry = `HABIA + CANTIDAD`, `'a'` adjustment = `CANTIDAD`, `'d'` return = `HABIA + CANTIDAD`).
  - Unused/constant fields: `TVENTA = 'U'` for all rows (no bulk/weight), `ES_KIT` = 0 kits, `IMPUESTOS` = 0 rows populated.
- **Last-Sold Timestamp Query (for 3-store product deduplication):**
  - `2,229 / 3,001` active products (`74.3%`) have at least one non-cancelled, closed sale in `VENTATICKETS_ARTICULOS` joined to `VENTATICKETS`.
  - Authoritative last-sold timestamp per `CODIGO`:
    ```sql
    SELECT TRIM(a.PRODUCTO_CODIGO) AS codigo, MAX(t.VENDIDO_EN) AS last_sold_at
    FROM VENTATICKETS_ARTICULOS a
    JOIN VENTATICKETS t ON t.ID = a.TICKET_ID
    WHERE t.ESTA_CANCELADO = 'f' AND t.ESTA_ABIERTO = 'f'
    GROUP BY TRIM(a.PRODUCTO_CODIGO)
    ```
  - Tie-breaker for the `772` active products with `last_sold_at IS NULL` (never sold): fall back to `MAX(HISTORIAL_INVENTARIO.CUANDO_FUE)`, then `PRODUCTOS.CHECADO_EN`, then Master-store precedence, and highlight in the human-reviewable merge manifest.

### 5.2 Sales, Returns & Line Items (`VENTATICKETS`, `VENTATICKETS_ARTICULOS`, `PAGOS_MIXTOS`)
- **`VENTATICKETS` (16,475 rows, `2017-04-26 .. 2026-12-13`):**
  - Status flags: `ESTA_ABIERTO` (`'t'` = 1 in-progress cart — skip on archive import), `ESTA_CANCELADO` (`'t'` = 123 cancelled tickets), `PAGADO_EN IS NULL` (`317` closed non-cancelled unpaid tickets across all epochs). Note `ACTIVO` is `<null>` on `6,435` historical rows — do **not** filter by `ACTIVO = 't'`.
  - `FORMA_PAGO` (`CHAR(10)`, domain `TFORMAPAGO` trimmed): `'e'` Efectivo (`11,399`), `'t'` Tarjeta (`4,578`), `'c'` Crédito/Apartado (`481`), `'m'` Mixto (`14`, split rows in `PAGOS_MIXTOS`), `'v'` Vales (`2`), `<null>` (`1` open cart).
  - Amounts (`FLOAT`): `SUBTOTAL`, `IMPUESTOS`, `TOTAL`, `GANANCIA`, `PAGO_CON`, `TOTAL_DEVUELTO`, `TOTAL_AHORRADO`, `TOTAL_CREDITO` (populated on `234/481` credit tickets — always fall back to `TOTAL` when `TOTAL_CREDITO` is `0`/NULL on `FORMA_PAGO = 'c'`).
  - Customer linkage: `CLIENTE_ID` (`441` rows -> `CLIENTES.NUMERO`), `CLIENTESV2_ID` (`16,250` = system walk-in `1`, `225` > `1`), `CLIENTESV2_CREDITO_ID` (`225` rows -> `CLIENTESV2_CREDITO.CLIENTESV2_ID`).
  - Notes: `NOTAS`, `NOTAS_AL_PIE` are `BLOB` (decode CP1252).
- **`VENTATICKETS_ARTICULOS` (25,131 rows):**
  - `23,284 / 25,131` (`92.7%`) match an active `PRODUCTOS.CODIGO`; `1,847` lines reference deleted/renamed/ad-hoc codes (preserve `PRODUCTO_CODIGO` + `PRODUCTO_NOMBRE` verbatim in the read-only sales archive).
  - Price & discounts: **`PRECIO_USADO`** (`FLOAT`) is populated on **100% of closed lines** (`0` zeroes); ignore `PRECIO_FINAL` (zero on all `22,220` v2.x lines). `PORCENTAJE_DESCUENTO > 0` on `775` lines; `USA_MAYOREO = 't'` on `0` lines.

### 5.3 Customers, Credit & Layaways (`CLIENTES`, `CLIENTESV2`, `CLIENTESV2_CREDITO`, `ABONOS`)
- **How *Abarrotes PDV* / *eleventa* models Layaways:** `INVENTARIO_APARTADO` has **0 rows**. The store implements layaways using the **Clientes / Crédito** module (`FORMA_PAGO = 'c'`, partial payments in `ABONOS`, running balance in `CLIENTES.DSALDOACTUAL` or `CLIENTESV2_CREDITO.SALDO_ACTUAL`).
- **Stored Procedures (`OBTEDOCUENTA`, `OBTEDOCUENTA2`, `OBTEDOCUENTA3`):** Compute account statement as open credit `VENTATICKETS` (`PAGADO_EN IS NULL AND ESTA_CANCELADO = 'f'`) minus `ABONOS.DMONTO` (plus reversed `ABONOS` where `DEVUELTO_EN IS NOT NULL`; `0` reversals exist in sample).
- **Reconciliation & Age Distribution in Sample (as of `2026-12-13`):**
  - Legacy `CLIENTES` (`NUMERO` PK, `393` rows): **`82` customers with `DSALDOACTUAL > 0`** (sum `47,876.78`).
    - `00–30d`: **2** customers (`548.00`)
    - `31–60d`: **1** customer (`479.00`)
    - `181–365d`: **1** customer (`149.00`)
    - `>365d`: **76** customers (`45,855.78`) — long-abandoned/unclosed historical credit accounts!
    - `NO_TKT` (positive balance, no open ticket): **2** customers (`845.00`)
  - Frozen `CLIENTESV2_CREDITO` (`213` rows, linked to `CLIENTESV2` via `CLIENTESV2_ID`; `CLIENTESV2.OLD_CLIENTE_ID -> CLIENTES.NUMERO` for `173` rows): **`39` customers with `SALDO_ACTUAL > 0`** (sum `18,050.24`), **all 39 `>365d` old**.
  - **Why `45/82` exact ticket-minus-abono reconciliation + `198` zero-balance customers with `PAGADO_EN IS NULL` tickets:** In v2.x, settling a customer's total balance updates `CLIENTES.DSALDOACTUAL = 0` without always stamping `PAGADO_EN` on every historical ticket, and abonos made during the 2021–2022 v4/v5 window (`89` rows) only populated `CLIENTESV2_CREDITO_ID` (leaving `CLIENTE_ID IS NULL`).
- **Migrator Rules for Layaways & Customer Pruning:**
  1. **Active layaway definition:** A customer is active iff their authoritative epoch balance is `> 0.005` (`CLIENTES.DSALDOACTUAL` on v2.x-active DBs; `CLIENTESV2_CREDITO.SALDO_ACTUAL` on v4/v5-active DBs). Drop all zero-balance customers (pruning `311/393` = `79%` immediately in this store).
  2. **Stale (>365d) balance review gate:** Because `76/82` positive-balance legacy customers are `>365d` old (likely uncollected/abandoned historical debt), `fdb-migrator` **must** list all active-balance customers grouped by age (`<=60d`, `61–365d`, `>365d`, `no-open-ticket`) in the pre-commit human-review report so the store owner can confirm which stale balances to import vs. write off/prune before cutover.
  3. **Prevent double stock deduction:** Every migrated open layaway must set `stock_already_deducted = true` (verified: `87/87` post-2022 tracked open credit lines already logged `HISTORIAL_INVENTARIO.TIPO = 's'`). When a migrated layaway reaches `0` balance in `apps/pos-desktop/`, delete the client record as required **without** decrementing stock a second time; newly created layaways set `stock_already_deducted = false` and atomically decrement stock + delete client on final payment.
  4. **Unified Abono History:** Union `ABONOS` matching either `CLIENTE_ID = c.NUMERO` or `CLIENTESV2_CREDITO_ID = v2.ID` (via `v2.OLD_CLIENTE_ID = c.NUMERO`) so 2021–2022 payments aren't lost.

### 5.4 Cortes & Cash Movements (`OPERACIONES`, `MOVIMIENTOS`)
- **`OPERACIONES` (2,998 rows, `2017-04-26 .. 2026-12-13`, `1` open):** Primary per-day/shift corte ledger containing `INICIO_EN`, `CERRO_EN`, `DINERO_EN_CAJA`, `VENTAS`, `ENTRADAS`, `SALIDAS`, `PAGOS`, `IMPUESTOS`, `GANANCIAS`, `INGRESOS_EFECTIVO`, `INGRESOS_TARJETA`, `INGRESOS_VALES`.
- **`MOVIMIENTOS` (965 rows, `2017-04-26 .. 2026-12-08`):** Cash drawer movements linked via `OPERACION_ID`, with `TIPO`: `'e'` entrada (`8`), `'s'` salida (`56`), `'p'` pago/abono (`901`).
- Import both as per-store read-only historical archive tables (with optional enrichment from `TURNOS`/`CORTE_OPERACIONES`/`CORTE_MOVIMIENTOS` for the 2021–2022 window).

---

## 6. `CONFIGURACION` & Hardware Porting Implications (`tools/store-port-wizard/`)

All 78 `CONFIGURACION` rows were audited (with PII/credential keys redacted). Relevant non-PII settings found inside `PDVDATA.FDB`:
- `inventarios.usa = 1`, `inventarios.inventarios_negativos = 0`, `inventarios.metodo_costo = Costo Promedio`
- `cobros.mixtos = 1`, `corte.solicitarefectivo = 1`
- `impuestos.usa = 0`, `impuestos.usa_precios_brutos = 1`, `impuestos.desglosar = 1`
- `tarjeta.cobrar_comision = 0`, `porcentajeganancia.usa = 0`, `caja.efectivo_maximo = 0.0000`
- Unused/out-of-scope modules confirmed disabled (`compras.usa = 0`, `notificaciones.configuradas = 0`, `nube.confirmado = 0`, `recargas.*`, `pagodeservicios.*`, `facturacion.*`).

**Critical Finding for `tools/store-port-wizard/`:**
- **Zero** printer, receipt template (header/footer/width/font), ESC/POS cash-drawer kick code, or barcode scanner port keys exist in `CONFIGURACION`.
- *Abarrotes PDV* / *eleventa* stores hardware and receipt settings **locally per workstation** (Windows Registry keys under `HKCU\Software\Bambú Code` / `AbarrotesPDV` / `eleventa` and local `.ini`/`.cfg`/`.xml` files in `%PROGRAMFILES(X86)%\AbarrotesPDV`, `%APPDATA%`, or `%PROGRAMDATA%`).
- Therefore, `store-port-wizard` must:
  1. Probe both Windows Registry and known *Abarrotes PDV* / *eleventa* local config paths to discover `PDVDATA.FDB` location, printer name, ticket header/footer, and drawer kick sequence (with manual fallback if absent).
  2. Enumerate Windows Print Spooler printers, USB/COM/LPT ports, and HID/serial barcode scanners directly via Win32 APIs.
  3. Run interactive test-print, cash-drawer pulse, and barcode-scan verification before emitting the signed `store-profile.json`.
