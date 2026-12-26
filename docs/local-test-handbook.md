# Guía Práctica de Prueba Local Aislada / Local Isolated Test Handbook

> **Idioma / Language:** Bilingüe (**Español / English**) — Paquete **1-ZIP listo para descomprimir (`POS-LocalTest.zip`)** con scripts numerados `.bat` para probar `POS Boutique` en la PC real de la tienda con datos reales migrados de *Abarrotes PDV* y hardware real (escáner, impresora térmica, cajón de dinero), **sin instalar servicios, sin crear carpetas manualmente y sin alterar el sistema actual**.
>
> **¿Nuevo en la arquitectura del sistema? / New to how the pieces fit together?** Consulte [`docs/architecture-and-components.md`](./architecture-and-components.md) para una explicación visual en lenguaje sencillo.

---

## Requisitos de la PC de Prueba / Test PC Requirements

### Español — Solo necesita 1 PC con Windows (sin servidor ni nube)
Para esta prueba local **NO necesita** instalar PostgreSQL, **NO necesita** Tailscale VPN, **NO necesita** `zstd` ni `age`, y **NO necesita** Google Drive. Solo necesita **1 computadora** con lo siguiente:
- [ ] **1 PC con Windows 10 o Windows 11 (64-bit)** (puede ser la misma PC actual de la tienda o una laptop de prueba; **cero requisito de VC++ Redistributable** gracias a CRT estático `+crt-static` en los 4 ejecutables: `pos-desktop.exe`, `master-server.exe`, `store-port-wizard.exe`, `fdb-migrator.exe`).
- [ ] **`POS-LocalTest.zip`** descargado desde el prerelease `rolling` de GitHub Releases (junto con `POS-Production-Kit.zip`, `build-info.json` y `SHA256SUMS.txt`), verificado antes de extraer y descomprimido en `C:\POS-LocalTest\`.
- [ ] **1 copia exportada de su base legada** (`PDVDATA.FDB`, `.fbk` o `.zip`) de *Abarrotes PDV* / *eleventa*.
- [ ] **Hardware opcional (recomendado si prueba en tienda):** Impresora térmica ESC/POS (58/80 mm), cajón de dinero y escáner de códigos de barras (si no los conecta, puede probar en modo `MOCK`).
- [ ] **13 archivos Firebird 2.5.9 Win32** (normalmente ya incluidos en `POS-LocalTest.zip` dentro de `fbembed\` y `fdb-migrator-win32\`):
  - `fbembed.dll`, `fbclient.dll` *(copia de `fbembed.dll`)*, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `msvcr80.dll`, `msvcp80.dll`, `Microsoft.VC80.CRT.manifest`, `intl\fbintl.dll` *(de `Firebird-2.5.9.27139-0_Win32_embed.zip`)*
  - `gbak.exe`, `isql.exe` *(de `Firebird-2.5.9.27139-0_Win32.zip`, carpeta `bin\`)*
  - **Ubicación si faltaran:** Coloque los 13 archivos (respetando la subcarpeta `intl\fbintl.dll`) en `C:\POS-LocalTest\fbembed\` y en `C:\POS-LocalTest\fdb-migrator-win32\`.

### English — Only 1 Windows PC Required (No Server, No Cloud)
For this isolated local test you do **NOT** need PostgreSQL, **NO** Tailscale VPN, **NO** `zstd`/`age`, **NO** Google Drive, and **NO VC++ Redistributable** (all 4 Windows EXEs—`pos-desktop.exe`, `master-server.exe`, `store-port-wizard.exe`, `fdb-migrator.exe`—link static CRT via `+crt-static`). You only need **1 Windows 10/11 (64-bit) PC** with:
- [ ] **`POS-LocalTest.zip`** extracted to `C:\POS-LocalTest\`.
- [ ] **1 exported legacy database copy** (`PDVDATA.FDB`, `.fbk`, or `.zip`).
- [ ] **Optional store hardware:** ESC/POS thermal printer, cash drawer, and barcode scanner (`MOCK` printer mode works if disconnected).
- [ ] **Exact 13 Firebird 2.5.9 Win32 files** (pre-bundled in `fbembed\` and `fdb-migrator-win32\` when built by CI; if missing, obtain the 10 embedded runtime files plus `fbclient.dll`—copied from `fbembed.dll`—from `Firebird-2.5.9.27139-0_Win32_embed.zip` (`fbembed.dll`, `fbclient.dll`, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `msvcr80.dll`, `msvcp80.dll`, `Microsoft.VC80.CRT.manifest`, `intl\fbintl.dll`) and `gbak.exe` + `isql.exe` from `Firebird-2.5.9.27139-0_Win32.zip` `bin\`, placing all 13—keeping `intl\fbintl.dll` under `intl\`—into both `C:\POS-LocalTest\fbembed\` and `C:\POS-LocalTest\fdb-migrator-win32\`).

---

## 1. Garantías de Aislamiento / Isolation & Safety Guarantees

### Español
Esta prueba local funciona como una **caja de arena 100% portable** dentro de `C:\POS-LocalTest\` (al descomprimir `POS-LocalTest.zip`):
- **Cero cambios a *Abarrotes PDV* / *eleventa*:** Nunca se abre ni se modifica el archivo `PDVDATA.FDB` original. Solo se toma una copia verificada con SHA-256 y marcada como solo lectura (`+R`).
- **Cero cambios en `%APPDATA%` ni creación manual de carpetas (`mkdir`):** Los scripts `.bat` crean automáticamente las subcarpetas de trabajo y configuran `POS_DESKTOP_DB_PATH=C:\POS-LocalTest\data\pos-master.db`, dejando intacto `%APPDATA%\com.pos.boutique.desktop`.
- **Sin PostgreSQL, Tailscale ni Servicios de Windows:** Todo corre localmente en modo **offline** (`Servidor Sync: No configurado`).
- **Sin impacto en producción:** [`docs/cutover-runbook.md`](./cutover-runbook.md) y `apps/master-server/` no se ejecutan ni modifican aquí.

### English
This local test runs as a **100% portable sandbox** inside `C:\POS-LocalTest\` (after extracting `POS-LocalTest.zip`):
- **Zero changes to *Abarrotes PDV* / *eleventa*:** The original `PDVDATA.FDB` is never opened or modified—only copied, SHA-256 verified, and set read-only (`+R`).
- **Zero `%APPDATA%` changes and no manual `mkdir`:** Numbered `.bat` launchers manage subdirectories automatically and set `POS_DESKTOP_DB_PATH=C:\POS-LocalTest\data\pos-master.db`.
- **No PostgreSQL, Tailscale, or Windows Services:** Runs completely offline (`No configurado`).
- **No impact on 3-store cutover files:** [`docs/cutover-runbook.md`](./cutover-runbook.md) and `apps/master-server/` remain untouched.

---

## 2. Descarga, Verificación y Descompresión 1-ZIP / Download, Verification & 1-ZIP Layout

> **Solo candidato / Candidate build only:** El prerelease `rolling` (`isPrerelease: true`, `isDraft: false`, `isLatest: false`) apunta al `commit_sha` exacto verificado de `refs/heads/main`. Trátelo siempre como un candidato de prueba. `SHA256SUMS.txt` se publica **al final** como señal de publicación completa. **Nunca** descargue archivos temporales internos (`__pos_stage_*`, `__pos_prev__*`, `__pos_prev_meta.json`); seleccione **únicamente los 4 archivos estables**: `POS-LocalTest.zip`, `POS-Production-Kit.zip`, `build-info.json` y `SHA256SUMS.txt`.

### Español — Descarga autenticada en una carpeta nueva
1. **Opción A — GitHub UI (autenticado):** Abra el repositorio privado en GitHub -> **Releases** -> prerelease **`rolling`** y descargue **solo** los 4 archivos estables en una carpeta vacía nueva (por ejemplo `C:\POS-Download-<fecha>\`):
   - `POS-LocalTest.zip`
   - `POS-Production-Kit.zip`
   - `build-info.json`
   - `SHA256SUMS.txt`
   *(Ignore cualquier archivo que empiece con `__pos_stage_` o `__pos_prev`.)*
2. **Opción B — GitHub CLI (`gh` autenticado):**
   ```powershell
   gh release download rolling -R Seriouself4/POS -D C:\POS-Download-fresh -p POS-LocalTest.zip -p POS-Production-Kit.zip -p build-info.json -p SHA256SUMS.txt
   ```
   *(En Linux use un directorio nuevo, por ejemplo `-D /tmp/pos-rolling-fresh`.)*
3. **Verificar integridad y commit ANTES de extraer:**
   - **Windows (PowerShell):**
     ```powershell
     Set-Location C:\POS-Download-fresh
     $expected = @{}
     Get-Content .\SHA256SUMS.txt | Where-Object { $_ -match '\S' } | ForEach-Object {
       $hash, $name = $_ -split '\s+', 2
       $expected[$name] = $hash.ToUpper()
     }
     foreach ($f in 'POS-LocalTest.zip','POS-Production-Kit.zip','build-info.json') {
       if (-not $expected.ContainsKey($f)) { throw "Falta $f en SHA256SUMS.txt" }
       $actual = (Get-FileHash -Algorithm SHA256 .\$f).Hash.ToUpper()
       if ($actual -ne $expected[$f]) { throw "SHA-256 no coincide para $f" }
       Write-Host "OK: $f ($actual)"
     }
     $info = Get-Content .\build-info.json -Raw | ConvertFrom-Json
     $rel = gh release view rolling -R Seriouself4/POS --json targetCommitish,isPrerelease | ConvertFrom-Json
     Write-Host "build-info commit_sha: $($info.commit_sha)"
     Write-Host "rolling targetCommitish: $($rel.targetCommitish) (isPrerelease=$($rel.isPrerelease))"
     ```
     Confirme que `build-info.json` `commit_sha` coincida **exactamente** tanto con el commit esperado de `main` como con `targetCommitish` del release/tag `rolling` (y que `isPrerelease` sea `true`). `build-info.json` incluye `schema_version`, `repo`, `tag`, `branch`, `commit_sha`, `run_id`, `run_attempt`, `run_url`, `built_at_utc` y `assets` (`sha256` y `size_bytes`).
   - **Linux:**
     ```bash
     cd /tmp/pos-rolling-fresh
     sha256sum -c SHA256SUMS.txt
     jq -r '.commit_sha' build-info.json
     gh release view rolling -R Seriouself4/POS --json targetCommitish,isPrerelease
     ```
   - **Ante cualquier error:** Si falta `SHA256SUMS.txt`, falla algún SHA-256 o no coincide el `commit_sha` con el commit esperado o `targetCommitish`, **no extraiga nada**; borre esa carpeta temporal y reintente desde cero en una carpeta nueva una vez que termine la publicación en curso.
4. **Extraer:** Descomprima **`POS-LocalTest.zip`** en **`C:\POS-LocalTest\`** (clic derecho -> *Extraer todo...* -> `C:\POS-LocalTest`).

### English — Authenticated Download & Verification
1. **GitHub UI (authenticated):** Open **Releases** -> **`rolling`** prerelease and download **only** the 4 stable files (`POS-LocalTest.zip`, `POS-Production-Kit.zip`, `build-info.json`, `SHA256SUMS.txt`) into a fresh directory. **Never** download internal publisher temp assets (`__pos_stage_*`, `__pos_prev__*`, `__pos_prev_meta.json`).
2. **GitHub CLI (`gh` authenticated):**
   ```powershell
   gh release download rolling -R Seriouself4/POS -D <fresh-dir> -p POS-LocalTest.zip -p POS-Production-Kit.zip -p build-info.json -p SHA256SUMS.txt
   ```
3. **Verify before extracting:** Confirm every checksum in `SHA256SUMS.txt` (LF-delimited `<sha256>  <filename>`, covering both ZIPs and `build-info.json`, published last as the completion signal) using PowerShell `Get-FileHash` on Windows or `sha256sum -c SHA256SUMS.txt` on Linux. Compare `build-info.json` `commit_sha` against **both** the intended commit SHA and `gh release view rolling -R Seriouself4/POS --json targetCommitish,isPrerelease`. On any mismatch or missing `SHA256SUMS.txt`, discard the directory and retry from scratch in a fresh directory.
4. **Extract:** Unzip **`POS-LocalTest.zip`** into **`C:\POS-LocalTest\`**.

### Contenido incluido en `C:\POS-LocalTest\` / Layout inside `C:\POS-LocalTest\`
```text
C:\POS-LocalTest\
├── 1-Preparar-Prueba-Local.bat      # Paso 1: copia solo lectura + inspect -> CSVs
├── 2-Configurar-Hardware-Local.bat  # Paso 2: store-port-wizard --local-only
├── 3-Iniciar-Prueba-Local.bat       # Paso 3 (arranque): abre pos-desktop aislado (-ResetDb opcional)
├── 4-Probar-Migracion-FDB.bat       # Paso 1b (apply): aplica plan tras revisar CSVs -> SQLite
├── 5-Limpiar-Prueba-Local.bat       # Paso final: limpia la caja de arena (pide YES)
├── run-local-test.bat               # Alias de 3-Iniciar-Prueba-Local.bat (-ResetDb opcional)
├── pos-desktop.exe                  # Binario portable x64 de POS Boutique
├── installer\                       # Instalador NSIS .exe (solo referencia; no requerido aquí)
├── store-port-wizard.exe            # Asistente portable de hardware/perfil
├── fdb-migrator-win32\              # Migrador Win32 x86 + 13 archivos Firebird 2.5.9 Win32
│   ├── fdb-migrator.exe
│   ├── fbembed.dll                  # Requerido (precargado en fbembed/ si CI lo descargó)
│   ├── fbclient.dll                 # Copia de fbembed.dll requerida por fbclient
│   ├── gbak.exe / isql.exe
│   └── ... (icudt30.dll, icuin30.dll, icuuc30.dll, ib_util.dll, firebird.msg, msvcr80.dll, msvcp80.dll, Microsoft.VC80.CRT.manifest, intl\fbintl.dll)
├── fbembed\                         # Respaldo de los 13 archivos Firebird 2.5.9 Win32
├── tools\local-test\                # Scripts PowerShell subyacentes
└── local-test-handbook.md           # Esta guía / This handbook
```

---

## 3. Aviso de Windows SmartScreen / Windows SmartScreen Prompt

### Español
Como los binarios internos no están firmados con certificado comercial de Microsoft, Windows Defender SmartScreen puede mostrar **"Windows protegió su PC"** al abrir un `.bat` o `.exe` por primera vez:
1. Haga clic en **"Más información"** (*More info*).
2. Haga clic en **"Ejecutar de todas formas"** (*Run anyway*).
*(Si extrajo el ZIP sin desbloquearlo, también puede abrir Propiedades del `.zip` antes de extraer y marcar **Desbloquear**.)*

### English
Because internal binaries are not EV-signed, Windows SmartScreen may show **"Windows protected your PC"** on first run: click **"More info"** -> **"Run anyway"**.

---

## 4. Flujo Paso a Paso (Scripts Numerados `.bat`) / Step-by-Step Numbered `.bat` Flow

### Paso 1 — `1-Preparar-Prueba-Local.bat` (Toma segura e inspección)

#### ¿Dónde coloco la base de datos exportada? / Where do I place the exported database?
- **Español:**
  - **Opción A (Más fácil — autodetección):** Coloque su archivo exportado (`.fdb`, `.fbk` o `.zip`) **directamente dentro de la carpeta descomprimida `POS-LocalTest\`** (junto a `1-Preparar-Prueba-Local.bat`, sin crear subcarpetas y con cualquier nombre). El script lo detectará automáticamente y solo pedirá confirmar con `Enter`.
  - **Opción B (Dejarlo donde se exportó):** Déjelo en Escritorio, Descargas o en una USB y selecciónelo cuando `1-Preparar-Prueba-Local.bat` pregunte o abra el selector de archivos de Windows.
  - **Nota importante:** Si ya exportó una copia (`.fdb`, `.fbk` o `.zip`), **no necesita cerrar *Abarrotes PDV***; los archivos originales nunca se modifican.
- **English:**
  - **Option A (Easiest — auto-detect):** Drop your exported `.fdb`, `.fbk`, or `.zip` directly into the unzipped `POS-LocalTest\` folder (right next to `1-Preparar-Prueba-Local.bat`, no subfolder needed, any filename works).
  - **Option B (Leave it where exported):** Leave it on Desktop, Downloads, or USB and pick it when `1-Preparar-Prueba-Local.bat` asks or opens the Windows file picker.
  - **Note:** If you already exported a copy, you do not need to close *Abarrotes PDV*; originals are never modified.

- **Español:**
  1. Si va a leer directamente el `PDVDATA.FDB` en uso, cierre *Abarrotes PDV* por ~5 segundos mientras el script toma la copia (si usa una copia ya exportada `.fdb` / `.fbk` / `.zip`, puede dejarlo abierto). En cuanto muestre `SHA-256 verificado` y `attrib +R`, puede **reabrir *Abarrotes PDV*** de inmediato.
  2. Haga doble clic en **`1-Preparar-Prueba-Local.bat`** (o pase `-SourceFdb "D:\Ruta\PDVDATA.FDB"` por línea de comandos si lo prefiere).
  3. El script decodifica Firebird 1.5 ODS 10.1 (`NONE` -> **`CP1252`** -> **UTF-8 NFC**), poda clientes en saldo cero y genera los CSVs en `C:\POS-LocalTest\plan\`.
- **English:** If reading the live `PDVDATA.FDB`, close *Abarrotes PDV* briefly (~5s) while copying (no need to close if using an already-exported `.fdb`/`.fbk`/`.zip`). Double-click **`1-Preparar-Prueba-Local.bat`**, confirm your exported file (or pick it via Windows file dialog), wait for SHA-256 + `+R` confirmation, and inspect outputs in `C:\POS-LocalTest\plan\`.

### Revisión de CSVs antes de aplicar / CSV Review (`product-outcomes.csv`, `product-merges.csv` & `layaway-review.csv`)
- **`C:\POS-LocalTest\plan\product-outcomes.csv`:** Trazabilidad fila por fila de cada producto origen hacia el catálogo final (`source_stock` vs `target_shop_stock`, `action`, `review_required`, `review_reason`, `conflict`). Revise filas con stock negativo, `NULL` o no resuelto antes de aplicar.
- **`C:\POS-LocalTest\plan\product-merges.csv`:** Revise los productos normalizados y duplicados detectados; confirme nombres, tallas/colores, precios y códigos de barras (variantes distintas como *caballero bombacho* o `"black"` vs `"negro"` se conservan separadas).
- **`C:\POS-LocalTest\plan\layaway-review.csv`:** Apartados con saldo positivo agrupados por antigüedad (**`<=60d`**, **`61-365d`**, **`>365d`**). La columna `action` viene en **`IMPORT`**; cámbiela a **`WRITE_OFF`** en apartados incobrables antiguos si desea excluirlos. Todos los apartados importados llevan **`stock_already_deducted = true`** (no vuelven a descontar inventario al liquidarse).

### Paso 2 — `2-Configurar-Hardware-Local.bat` (Hardware y coexistencia)
- **Español:** Haga doble clic en **`2-Configurar-Hardware-Local.bat`**. Ejecuta `store-port-wizard.exe --local-only` para probar impresora térmica ESC/POS, cajón de dinero y escáner, y genera `C:\POS-LocalTest\store-profile.json`.
  - **Escáner HID (teclado):** Funciona en la ventana activa.
  - **Impresora USB / Spooler Windows:** Se comparte de forma segura con *Abarrotes PDV*.
  - **Puerto `COMx` (Serial):** Exclusivo de una app a la vez; cierre temporalmente *Abarrotes PDV* durante la prueba serial si recibe error de puerto ocupado.
- **English:** Double-click **`2-Configurar-Hardware-Local.bat`** to generate `C:\POS-LocalTest\store-profile.json` and test ESC/POS printer, cash drawer, and barcode scanner. Close *Abarrotes PDV* temporarily only if your scanner/printer uses an exclusive `COMx` serial port.

### Paso 3 — `4-Probar-Migracion-FDB.bat` (Aplicar datos revisados a SQLite aislada)
- **Español:** Haga doble clic en **`4-Probar-Migracion-FDB.bat`** (ejecuta `prepare-local-test.ps1 -Apply`). Invoca `fdb-migrator.exe apply --plan C:\POS-LocalTest\plan --sqlite-only --export-sqlite-dir C:\POS-LocalTest\data` y crea `pos-master.db` + el punto limpio `pos-master.clean.db`.
- **English:** Double-click **`4-Probar-Migracion-FDB.bat`** (`prepare-local-test.ps1 -Apply`) to apply the reviewed CSVs into `C:\POS-LocalTest\data\pos-master.db` and `pos-master.clean.db`.

### Paso 4 — `3-Iniciar-Prueba-Local.bat` y Configuración Inicial
- **Español:**
  1. Haga doble clic en **`3-Iniciar-Prueba-Local.bat`** (ejecuta `run-local-test.ps1` contra `pos-master.db`).
  2. En el primer arranque, la impresora inicia en modo seguro **`MOCK`** (no imprime accidentalmente).
  3. Cree el administrador inicial y siga el asistente de hardware. Si el perfil no se cargó automáticamente, seleccione `C:\POS-LocalTest\store-profile.json` o continúe con impresora MOCK. La identidad y las cantidades de la base presembrada se conservan.
  4. Confirme el rol y estado de conexión en **F6 Configuración**. Si se interrumpe, reabra la aplicación para terminar el asistente.
  5. **Bootstrap local y permisos de cajero (LocalTest):** Cree o inicie sesión con su cuenta de administrador/cajero local. En prueba local aislada (`LocalTest`), las concesiones (*grants*) compartidas de cajero usan **autoridad local persistente sin expiración** (no requieren renovación de arrendamiento de 24 h contra `master-server`).
- **English:** Double-click **`3-Iniciar-Prueba-Local.bat`** and create the local initial administrator. During first setup use the auto-loaded hardware profile, select the profile manually or continue with MOCK. Reopen the app to resume interrupted setup. The preseeded identity and stock are preserved. Check status in F6 Configuración. LocalTest grants use persistent local authority without expiry.


---

## 5. Lista de Pruebas Hardware + Funcional / Hardware + Functional Checklist

Atajos exactos en `POS Boutique` (`App.tsx` / `usePosHotkeys.ts`):
- **`F1 Venta`** | **`F2 Clientes`** | **`F3 Productos`** | **`F4 Inventario`** | **`F5 Corte`** | **`F6 Configuración`** | **`F7 Historial`** | **Cobrar**. En Venta / in Sale: **`F9 Cambio`**, **`F10 Reimprimir`** (con permiso / with permission), **`F12 Cobrar`**, **`DEL`** Quitar línea / remove line, **`ESC`** Cerrar modal / close dialog.


- [ ] **Escaneo, Venta e Impresión ESC/POS (`F1 Venta` -> `F12 Cobrar`):** Escanear prenda, validar precio/existencia, cobrar con **`F12 Cobrar`**, comprobar acentos/`ñ` en ticket, apertura automática de cajón, reimpresión con **`F10`** en Venta con permiso.
- [ ] **Historial (`F7`):** Presionar **`F7`** y verificar el historial de tickets recientes.
- [ ] **Cambios de Prenda (`F9 Cambio`):** Probar cambio por mayor precio, menor precio y cambio sin ticket con **PIN de supervisor** para cajeros y sin PIN para administradores; cambio con ticket válido sin PIN.
- [ ] **Apartados (`F2 Clientes`):**
  - Nuevo apartado (`Abrir Apartado` -> abono -> liquidación total): **descuenta stock** y **elimina el cliente** si no quedan otros apartados abiertos.
  - Apartado migrado (`stock_already_deducted = true`): al liquidarlo **NO vuelve a descontar inventario** y **elimina el cliente** si ya no tiene otros apartados abiertos.
  - Confirmar banner superior **`Apartados vencidos (>60 días): N`** -> **Ver en F2 Clientes**.
- [ ] **Catálogo (`F3 Productos`), Inventario (`F4 Inventario`) y Corte (`F5 Corte`):** Confirmar edición de precio en `F3`, ajuste manual habilitado en `F4` según los **permisos compartidos del cajero** (no exclusivo de `Master`) con insignia `Apartados: N`, y totales en `F5`.
- [ ] **Interfaz en español a `1280×800`:** Validar legibilidad sin recortes horizontales ni botones ocultos en `F1 Venta`, `F2 Clientes`, `F3 Productos`, `F4 Inventario`, `F5 Corte`, `F7` Historial, `F6 Configuración` y `F9 Cambio`, verificando sesión activa de cajero, mensajes de permiso y flujo completo de venta/apartado/ajuste/corte.
- [ ] **Verificación en *Abarrotes PDV*:** Confirmar que el sistema original sigue exactamente igual que antes de la prueba.

---

## 6. Paso 5 — Reinicio de DB, Limpieza y Siguiente Paso / Reset, Cleanup & Next Step

- **Reiniciar la base limpia entre pruebas / Reset DB between test runs:**
  ```powershell
  .\3-Iniciar-Prueba-Local.bat -ResetDb
  ```
  *(O usando el alias `.\tools\local-test\run-local-test.bat -ResetDb`.)*
- **Limpiar caja de arena al terminar / Clean up sandbox when finished:**
  Haga doble clic en **`5-Limpiar-Prueba-Local.bat`** (pedirá escribir `YES` en mayúsculas y confirmará que `%APPDATA%` y *Abarrotes PDV* nunca fueron modificados).
- **Siguiente paso hacia producción (3 sucursales) / Production cutover:**
  Cuando apruebe la prueba local, continúe con [`docs/cutover-runbook.md`](./cutover-runbook.md).

---

## 7. Estado de Compatibilidad VM Windows 10 Enterprise LTSC 2021 / Windows 10 Enterprise LTSC 2021 VM Compatibility Status

- **Flujos sin hardware verificados (`PASS` en snapshot virgen `clean-base`, CI Run `49653406385` / `58ef488`) / Verified non-hardware flows (`PASS` on virgin `clean-base`):**
  - **Pass 1 (`POS-LocalTest`):** `1-Preparar-Prueba-Local.bat -Apply` (migración real de `PDVDATA.FDB` ODS 10.1 con desbloqueo de `FILE_ATTRIBUTE_READONLY` en copias temporales, `3003` productos / `16475` tickets / `0` errores `SQLSTATE = 28000`), `3-Iniciar-Prueba-Local.bat` (`pos-desktop.exe` ejecutándose contra `pos-master.db`), `store-port-wizard.exe --help`, `5-Limpiar-Prueba-Local.bat`, CRT estático `+crt-static` sin VC++ Redistributable, paquete Firebird Win32 de 13 archivos (`fbclient.dll` + VC80 CRT), UTF-8 BOM + CRLF en `.ps1` y `chcp 65001` en `.bat`.
  - **Pass 2 (`POS-Production-Kit`):** `master-server.exe --help`, `install-windows-service.ps1` (rutas con espacios en `New-Service` + `REG_MULTI_SZ` `Environment` inmediato sin reinicio), `setup-master-production.ps1` (detección de `G:\Mi unidad\POS-Backups`, copia a `C:\POS\bin\master-server.exe`, tarea programada con `WindowsIdentity::GetCurrent().Name`) y `2-Preparar-Migracion-3-Tiendas.bat` (inspección de 3 tiendas).
- **Hardware físico / Physical hardware:** Impresora térmica ESC/POS, cajón de dinero y escáner de códigos de barras quedan marcados como **UNKNOWN hasta probar en las PCs reales de las tiendas (UNKNOWN until real store PCs)**.
