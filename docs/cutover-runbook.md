# Guía de Migración y Corte a Producción (3 Sucursales) / 3-Store Cutover Runbook

> **Idioma / Language:** Bilingüe (**Español / English**) — Despliegue de producción en Windows 10/11 (64-bit) mediante paquete **1-ZIP (`POS-Production-Kit.zip`)**, scripts numerados `.bat`, instalador NSIS `.exe` de `POS Boutique` e asistente de configuración inicial (sin copiar manualmente a `%APPDATA%` ni ejecutar `mkdir` manual).
>
> **¿Nuevo en la arquitectura del sistema? / New to how the pieces fit together?** Consulte [`docs/architecture-and-components.md`](./architecture-and-components.md) para una explicación visual en lenguaje sencillo.

---

## 0. Requisitos por PC / Per-PC Requirements

Antes de comenzar el corte a producción, revise exactamente qué necesita cada una de las 3 computadoras:

### Comparativa Rápida / Side-by-Side Overview

| Requisito / Requirement | PC Master (Principal) | PC Sucursal 2 (Satélite) | PC Sucursal 3 (Satélite) |
|---|---|---|---|
| **Sistema Operativo / OS** | Windows 10/11 (64-bit) | Windows 10/11 (64-bit) | Windows 10/11 (64-bit) |
| **Paquete ZIP / ZIP Kit** | `POS-Production-Kit.zip` en `C:\POS-Kit\` | Misma carpeta en `C:\POS-Kit\` o USB | Misma carpeta en `C:\POS-Kit\` o USB |
| **Tailscale VPN** | **Sí** (misma cuenta / tailnet) | **Sí** (misma cuenta / tailnet) | **Sí** (misma cuenta / tailnet) |
| **PostgreSQL 16/18 (x64)** | **Sí** (puerto `5432`, usuario `postgres`) | **No** | **No** |
| **`zstd` + `age` + Google Drive** | **Sí** (`G:\Mi unidad\POS-Backups`) | **No** | **No** |
| **Base legada exportada** | `PDVDATA.FDB` / `.fbk` / `.zip` de Tienda 1 | `PDVDATA.FDB` / `.fbk` / `.zip` de Tienda 2 | `PDVDATA.FDB` / `.fbk` / `.zip` de Tienda 3 |
| **Firebird 2.5.9 Win32 (13 archivos)** | **Sí** (en `fbembed\` y `fdb-migrator-win32\`) | **No** (si migra las 3 en Master) | **No** (si migra las 3 en Master) |
| **Hardware de mostrador** | Impresora ESC/POS, cajón, escáner | Impresora ESC/POS, cajón, escáner | Impresora ESC/POS, cajón, escáner |

### Listas Detalladas por Equipo / Detailed Per-PC Checklists

#### A. PC Master (Tienda Principal / Main Store)
- [ ] **Windows 10 o Windows 11 (64-bit)** con permisos de Administrador (**cero requisito de VC++ Redistributable** gracias a CRT estático `+crt-static` en los 4 EXEs: `pos-desktop.exe`, `master-server.exe`, `store-port-wizard.exe`, `fdb-migrator.exe`).
- [ ] **`POS-Production-Kit.zip`** descargado desde el prerelease `rolling` de GitHub Releases (o desde el release versionado permanente aprobado para producción), verificado con `SHA256SUMS.txt` y `build-info.json` antes de extraer, y descomprimido en `C:\POS-Kit\`.
- [ ] **Tailscale VPN** instalado e iniciado sesión en la tailnet del negocio (`tailscale ip -4`).
- [ ] **PostgreSQL 16 o 18 (Windows x64)** instalado en puerto `5432`, con contraseña `postgres` anotada y `...\PostgreSQL\16\bin` en el `PATH` del sistema.
- [ ] **`zstd`** y **`age`** instalados (`winget install facebook.zstd` y `winget install FiloSottile.age`) y verificados en `PATH`.
- [ ] **Google Drive for Desktop** instalado, sesión iniciada y carpeta `G:\Mi unidad\POS-Backups` (o `G:\My Drive\POS-Backups`) lista.
- [ ] **Copias exportadas de las 3 sucursales** (`PDVDATA.FDB`, `.fbk` o `.zip` de Master, Sucursal 2 y Sucursal 3) disponibles en `C:\POS-Kit\` o en USB.
- [ ] **13 archivos Firebird 2.5.9 Win32** verificados en `C:\POS-Kit\fbembed\` y `C:\POS-Kit\fdb-migrator-win32\` (ver detalle abajo si no vienen preempacados).
- [ ] **Hardware de caja:** Impresora térmica ESC/POS (58/80 mm), cajón de dinero y escáner de códigos de barras (HID o serial `COMx`).
- [ ] **USB dedicada + hoja/pluma** para guardar copia offline de `C:\POS\keys\backup-age-key.txt` apenas la genere el Paso 3.

#### B. PC Sucursal 2 (Satélite / Satellite)
- [ ] **Windows 10 o Windows 11 (64-bit)** con permisos de Administrador para el instalador.
- [ ] **Copia de `C:\POS-Kit\`** (por USB o descarga de `POS-Production-Kit.zip` — necesita `1-Capturar-Hardware-Tienda.bat`, `store-port-wizard.exe` e `installer\*.exe`).
- [ ] **Tailscale VPN** instalado e iniciado sesión en la **misma** tailnet del negocio. *(No instalar PostgreSQL, `zstd`, `age` ni Google Drive).*
- [ ] **Base legada exportada de Sucursal 2** (`PDVDATA.FDB`, `.fbk` o `.zip`) para llevarla a Master en el Paso 2 (o tenerla accesible durante el Paso 1).
- [ ] **Hardware de caja:** Impresora térmica ESC/POS (58/80 mm), cajón de dinero y escáner de códigos de barras.

#### C. PC Sucursal 3 (Satélite / Satellite)
- [ ] **Windows 10 o Windows 11 (64-bit)** con permisos de Administrador para el instalador.
- [ ] **Copia de `C:\POS-Kit\`** (por USB o descarga de `POS-Production-Kit.zip`).
- [ ] **Tailscale VPN** instalado e iniciado sesión en la **misma** tailnet del negocio. *(No instalar PostgreSQL, `zstd`, `age` ni Google Drive).*
- [ ] **Base legada exportada de Sucursal 3** (`PDVDATA.FDB`, `.fbk` o `.zip`) para llevarla a Master en el Paso 2.
- [ ] **Hardware de caja:** Impresora térmica ESC/POS (58/80 mm), cajón de dinero y escáner de códigos de barras.

### Los 13 Archivos Firebird 2.5.9 Win32 (si no vienen incluidos en el ZIP) / Exact 13 Firebird 2.5.9 Win32 Files
Normalmente el paquete de GitHub Actions ya los incluye dentro de `fbembed\` y `fdb-migrator-win32\`. Si falta alguno:
1. **11 archivos runtime embebidos (10 del ZIP + `fbclient.dll` copiado de `fbembed.dll`)** — Descargue **`Firebird-2.5.9.27139-0_Win32_embed.zip`** desde `firebirdsql.org` (lanzamiento `R2_5_9`, **Win32 / 32-bit x86**):
   - `fbembed.dll`
   - `fbclient.dll` *(copia exacta de `fbembed.dll`)*
   - `icudt30.dll`
   - `icuin30.dll`
   - `icuuc30.dll`
   - `ib_util.dll`
   - `firebird.msg`
   - `msvcr80.dll`
   - `msvcp80.dll`
   - `Microsoft.VC80.CRT.manifest`
   - `intl\fbintl.dll` *(mantener dentro de la subcarpeta `intl\`)*
2. **2 utilidades CLI (`gbak.exe` e `isql.exe`)** — Si `Firebird-2.5.9.27139-0_Win32_embed.zip` no trae ambos ejecutables, descargue **`Firebird-2.5.9.27139-0_Win32.zip`** desde el mismo lanzamiento `R2_5_9` y extraiga de su carpeta `bin\`:
   - `gbak.exe`
   - `isql.exe`
3. **Ubicación exacta / Exact placement:** Copie los 13 archivos (con `intl\fbintl.dll` dentro de `intl\`) en **ambas** carpetas:
   - `C:\POS-Kit\fbembed\`
   - `C:\POS-Kit\fdb-migrator-win32\` (junto a `fdb-migrator.exe`)

---

## 1. Descarga, Verificación, Promoción y Aviso SmartScreen / Download, Verification, Promotion & SmartScreen

> **Solo candidato / Candidate build only:** El prerelease `rolling` (`isPrerelease: true`, `isDraft: false`, `isLatest: false`) apunta al `commit_sha` exacto verificado de `refs/heads/main`. `SHA256SUMS.txt` se publica **al final** como señal de publicación completa. **Nunca** descargue archivos temporales internos (`__pos_stage_*`, `__pos_prev__*`, `__pos_prev_meta.json`); seleccione **únicamente los 4 archivos estables**: `POS-LocalTest.zip`, `POS-Production-Kit.zip`, `build-info.json` y `SHA256SUMS.txt`.

### Español — Descarga y verificación antes de extraer
1. **Opción A — GitHub UI (autenticado):** Abra el repositorio privado en GitHub -> **Releases** -> prerelease **`rolling`** (o el release versionado permanente `vX.Y.Z` tras promoción) y descargue **solo** los 4 archivos estables en una carpeta nueva vacía (ej. `C:\POS-Download-fresh\`):
   - `POS-LocalTest.zip`
   - `POS-Production-Kit.zip`
   - `build-info.json`
   - `SHA256SUMS.txt`
   *(Ignore cualquier archivo `__pos_stage_*`, `__pos_prev__*` o `__pos_prev_meta.json`.)*
2. **Opción B — GitHub CLI (`gh` autenticado):**
   ```powershell
   gh release download rolling -R Seriouself4/POS -D C:\POS-Download-fresh -p POS-LocalTest.zip -p POS-Production-Kit.zip -p build-info.json -p SHA256SUMS.txt
   ```
3. **Verifique SHA-256 y `commit_sha` ANTES de extraer:**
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
   - **Linux:**
     ```bash
     cd /tmp/pos-rolling-fresh
     sha256sum -c SHA256SUMS.txt
     jq -r '.commit_sha' build-info.json
     gh release view rolling -R Seriouself4/POS --json targetCommitish,isPrerelease
     ```
   - Confirme que `build-info.json` `commit_sha` coincida **exactamente** tanto con el commit esperado de `main` como con `targetCommitish` del release/tag `rolling` (y `isPrerelease: true`). `build-info.json` contiene `schema_version`, `repo`, `tag`, `branch`, `commit_sha`, `run_id`, `run_attempt`, `run_url`, `built_at_utc` y `assets` (`sha256`, `size_bytes`).
   - **En caso de fallo:** Si falta `SHA256SUMS.txt`, falla algún checksum o no coincide el `commit_sha`, **no extraiga ni despliegue**; descarte la carpeta y reintente desde cero en una carpeta nueva.
4. **Descompresión y copia:** Descomprima **`POS-Production-Kit.zip`** en **`C:\POS-Kit\`** en la PC Master y copie el mismo kit verificado (o la carpeta completa en USB) para Sucursal 2 y Sucursal 3.
5. **Windows Defender SmartScreen:** Al ejecutar por primera vez cualquier `.bat`, `.exe` o el instalador NSIS de `POS Boutique`, si aparece **"Windows protegió su PC"**:
   - Haga clic en **"Más información"** (*More info*).
   - Haga clic en **"Ejecutar de todas formas"** (*Run anyway*).
6. **Contenido de `POS-Production-Kit\`:**
   - `Empezar-POS.bat` — Punto de entrada principal para operadores (una sola acción visible, detección de etapa y modo solo lectura `-StatusJson`).
   - `agent-aided-cutover.md` — Guía breve en español para operador y agente local.
   - `kit-metadata.json` — Metadatos verificables de la versión y el `commit_sha` del kit.
   - `tools/production-setup/` — Scripts PowerShell de corte, estado, credenciales DPAPI (`secret-store.ps1`), migración e instalación.
   - `1-Capturar-Hardware-Tienda.bat`, `2-Preparar-Migracion-3-Tiendas.bat`, `3-Instalar-Servidor-Master.bat` — Scripts numerados mantenidos como respaldo de soporte técnico.
   - `Opcional-Actualizar-Sucursal-Rezagada.bat` — Flujo opcional para reconciliar una sucursal rezagada.
   - `installer\` — Instalador NSIS `.exe` de **`POS Boutique`** (`pos-desktop`).
   - `master-server.exe`, `store-port-wizard.exe`, `fdb-migrator-win32\`, `fbembed\` (con `fbembed/MANIFEST.txt` de los 13 archivos Win32 si CI los incluyó), `scripts\` (incluye `scripts/secret-store.ps1`, `backup.ps1`, `restore.ps1`, `verify-backup.ps1` e `install-windows-service.ps1`) y `cutover-runbook.md`.

### Español — Política de Promoción, Versionado y Rollback de Producción
1. **Conservar el juego exacto antes de probar en VM:** Guarde intactos los 4 archivos descargados y verificados (`POS-LocalTest.zip`, `POS-Production-Kit.zip`, `build-info.json`, `SHA256SUMS.txt`) **antes** de iniciar la verificación en la VM Windows.
2. **Promoción a release permanente (solo tras autorización explícita separada):** Después de completar la verificación en VM y recibir autorización explícita independiente, cree un **release versionado permanente** (ej. `vX.Y.Z`) apuntando exactamente a ese `commit_sha` verificado usando **esos mismos bytes conservados** (aunque el prerelease `rolling` ya haya avanzado a un commit posterior).
3. **Verificación posterior a la promoción:** Vuelva a descargar los archivos desde el release permanente `vX.Y.Z` en una carpeta nueva y confirme que todos los resúmenes SHA-256 coinciden exactamente con los archivos conservados y con `SHA256SUMS.txt`.
4. **Registro por sucursal y retención para rollback:** Registre en una bitácora de despliegue la **etiqueta de versión (`vX.Y.Z`)**, el **`commit_sha`** y el **SHA-256 de `POS-Production-Kit.zip`** desplegados en **Master**, **Sucursal 2** y **Sucursal 3**. Conserve el kit verificado de la versión anterior para eventual rollback de binarios.
5. **Compatibilidad de bases de datos:** **Nunca asuma compatibilidad de downgrade de base de datos entre versiones** (SQLite o PostgreSQL). Un rollback entre versiones requiere verificar migraciones de esquema o restaurar un respaldo consistente previo.

### English — Download, Verification, Production Promotion & Rollback Policy
1. **Authenticated download (fresh directory):** Use GitHub UI (**Releases** -> **`rolling`** prerelease, selecting **only** the 4 stable files—never `__pos_stage_*`, `__pos_prev__*`, or `__pos_prev_meta.json`) or:
   ```powershell
   gh release download rolling -R Seriouself4/POS -D <fresh-dir> -p POS-LocalTest.zip -p POS-Production-Kit.zip -p build-info.json -p SHA256SUMS.txt
   ```
2. **Verify before extracting:** Check every entry in `SHA256SUMS.txt` (LF-delimited `<sha256>  <filename>`, covering both ZIPs and `build-info.json`, published last as completion signal) with PowerShell `Get-FileHash` (Windows) or `sha256sum -c SHA256SUMS.txt` (Linux). Compare `build-info.json` `commit_sha` against **both** the intended commit SHA and `gh release view rolling -R Seriouself4/POS --json targetCommitish,isPrerelease`. Treat `rolling` strictly as a candidate build; on any mismatch or missing `SHA256SUMS.txt`, discard the folder and retry from scratch in a fresh directory.
3. **Extract & SmartScreen:** Extract **`POS-Production-Kit.zip`** to **`C:\POS-Kit\`** (no manual `mkdir` or `%APPDATA%` copying required). On **Windows Defender SmartScreen** (*"Windows protected your PC"*), click **"More info"** -> **"Run anyway"** for `.bat` scripts, CLI tools, and the NSIS `.exe` installer.
4. **Production promotion & versioning:**
   - Retain the exact downloaded 4-file set **before** VM testing.
   - After VM verification and **separate explicit authorization**, create a permanent versioned release (e.g., `vX.Y.Z`) at that exact verified `commit_sha` using those same retained bytes (even if `rolling` has advanced).
   - Re-download from the permanent release into a fresh directory and confirm identical SHA-256 digests.
   - Record deployed version tag, `commit_sha`, and kit SHA-256 per store (**Master**, **Sucursal 2**, **Sucursal 3**) and keep the prior version's kit retained for rollback.
   - **Never assume database downgrade compatibility across versions.**

---

## 2. Prerrequisitos Externos Paso a Paso / External Prerequisites Step-by-Step

### 2.1 Red Privada Tailscale VPN (en las 3 PCs: Master, Sucursal 2, Sucursal 3)
- **Español:**
  1. Descargue e instale **Tailscale para Windows** (`https://tailscale.com/download/windows`) o por `winget`:
     ```powershell
     winget install Tailscale.Tailscale
     ```
  2. Abra Tailscale desde la bandeja del sistema e inicie sesión con la **misma cuenta / tailnet del negocio** en **Master**, **Sucursal 2** y **Sucursal 3**.
  3. En la PC Master, obtenga su IP Tailscale (`100.x.x.x`) y nombre MagicDNS:
     ```powershell
     tailscale ip -4
     tailscale status
     ```
  4. Anote esa IP (ej. `100.64.0.1`) o MagicDNS; la URL del servidor será `http://<MASTER_TAILSCALE_IP>:8080` (o HTTPS si configura Tailscale Serve/Caddy).
- **English:** Install Tailscale on all 3 PCs (`winget install Tailscale.Tailscale`), sign in to the same tailnet, and run `tailscale ip -4` + `tailscale status` on Master to record `<MASTER_TAILSCALE_IP>`.

### 2.2 PostgreSQL 16 (solo PC Master)
- **Español:**
  1. Descargue el instalador de **PostgreSQL 16 para Windows x64** (EDB: `https://www.enterprisedb.com/downloads/postgres-postgresql-downloads`) y ejecútelo como Administrador.
  2. En el asistente de instalación:
     - **Directorio de instalación y datos:** Deje las rutas por defecto (`C:\Program Files\PostgreSQL\16`).
     - **Contraseña de superusuario (`postgres`):** Defina una contraseña segura y guárdela (la usará en `2-Preparar-Migracion-3-Tiendas.bat` y `3-Instalar-Servidor-Master.bat`).
     - **Puerto:** Mantenga **`5432`**.
     - **Configuración regional (Locale):** Seleccione **`Spanish, Mexico`** o **`C.UTF-8` / `[Default locale]`**.
     - **Stack Builder:** Desmarque (no es necesario).
  3. Agregue `C:\Program Files\PostgreSQL\16\bin` a la variable de entorno **`PATH`** del sistema (*Configuración avanzada del sistema -> Variables de entorno -> Path del sistema*), abra una **nueva** ventana de PowerShell y confirme:
     ```powershell
     psql --version
     pg_dump --version
     pg_restore --version
     ```
- **English:** Run the PostgreSQL 16 Windows x64 installer (port **`5432`**, record `postgres` superuser password, choose Spanish/UTF-8 or Default locale, skip Stack Builder). Add `C:\Program Files\PostgreSQL\16\bin` to System `PATH` and verify `psql`, `pg_dump`, `pg_restore` in a fresh PowerShell.

### 2.3 Herramientas `zstd` y `age` (solo PC Master)
- **Español:** En PowerShell, instale ambas utilidades de respaldo cifrado con `winget`:
  ```powershell
  winget install facebook.zstd
  winget install FiloSottile.age
  ```
  Cierre y abra una **nueva** ventana de PowerShell y verifique que están en `PATH`:
  ```powershell
  zstd --version
  age --version
  age-keygen --version
  ```
- **English:** Install `zstd` and `age` via `winget install facebook.zstd` and `winget install FiloSottile.age`, open a new PowerShell, and confirm `zstd --version`, `age --version`, and `age-keygen --version`.

### 2.4 Google Drive for Desktop y `-BackupTaskUser` (solo PC Master)
- **Español:**
  1. Instale **Google Drive for Desktop** (`winget install Google.GoogleDrive`) e inicie sesión con la cuenta Google de respaldos de la boutique.
  2. Verifique que la unidad virtual aparece montada (habitualmente **`G:\Mi unidad\`** o `G:\My Drive\`; el instalador detecta automáticamente ambas variantes) y cree la carpeta **`G:\Mi unidad\POS-Backups`** (o déjela lista para el script).
  3. **Muy importante sobre `-BackupTaskUser`:** En Windows, Google Drive (`G:\Mi unidad\...`) se monta **por sesión de usuario**, no para `SYSTEM`. Por ello, al instalar el servicio/tarea programada con `3-Instalar-Servidor-Master.bat` (o `install-windows-service.ps1`), indique **`-BackupTaskUser "$env:USERDOMAIN\$env:USERNAME"`** (el usuario de Windows que inició sesión en Google Drive) para que la tarea diaria `PosMasterServer-DailyBackup` a las `02:30` pueda copiar los respaldos a `G:\Mi unidad\POS-Backups`.
- **English:** Install Google Drive for Desktop, sign in, and confirm `G:\Mi unidad\POS-Backups` or `G:\My Drive\POS-Backups` (both `G:\Mi unidad` and `G:\My Drive` are auto-detected). Because `G:\` is mounted per user rather than for `SYSTEM`, pass `-BackupTaskUser "$env:USERDOMAIN\$env:USERNAME"` so the `02:30` scheduled backup task can write to Google Drive.

### 2.5 Firebird 2.5.9 Win32 Embedded (13 archivos / 13 files)
- **Español / English:** `POS-Production-Kit\fdb-migrator-win32\` y `POS-Production-Kit\fbembed\` ya incluyen los 13 archivos si CI pudo descargarlos. Si falta alguno, descargue `Firebird-2.5.9.27139-0_Win32_embed.zip` (para `fbembed.dll`, copiar a `fbclient.dll`, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `msvcr80.dll`, `msvcp80.dll`, `Microsoft.VC80.CRT.manifest` e `intl\fbintl.dll`) y `Firebird-2.5.9.27139-0_Win32.zip` (para `bin\gbak.exe` y `bin\isql.exe`) desde `firebirdsql.org` (`R2_5_9`), y coloque los 13 archivos tanto en `C:\POS-Kit\fbembed\` como en `C:\POS-Kit\fdb-migrator-win32\`.

---

## 3. Paso 1 — Hardware y Perfil de las 3 PCs (`1-Capturar-Hardware-Tienda.bat`)

### Español
Ejecute **`1-Capturar-Hardware-Tienda.bat`** en **Master**, **Sucursal 2** y **Sucursal 3** (desde la carpeta `C:\POS-Kit\` o USB):
1. El script lanza `store-port-wizard.exe` para descubrir `PDVDATA.FDB` legado, configurar `store_code` (`master`, `store2`, `store3`), `store_role` (`master` o `satellite`), la URL Tailscale (`http://<MASTER_TAILSCALE_IP>:8080`) y el token Bearer, y probar en vivo:
   - Impresora térmica ESC/POS (`58` / `80` mm, `cp850` / `cp1252`).
   - Cajón de dinero conectado a la impresora.
   - Escáner de códigos de barras (`hid` o `serial` `COMx`).
2. Genera el archivo firmado con Ed25519 (`store-profile-master.json`, `store-profile-store2.json`, `store-profile-store3.json`). Conserve los tres en el USB/kit de migración.

### English
Run **`1-Capturar-Hardware-Tienda.bat`** on **Master**, **Store 2**, and **Store 3** to discover legacy *Abarrotes PDV* config, test printer/drawer/scanner, and save each store's Ed25519-signed `store-profile-<store>.json`.

---

## 4. Paso 2 — Migración de las 3 Tiendas y Revisión Unificada (`Empezar-POS.bat` / `2-Preparar-Migracion-3-Tiendas.bat`)

### ¿Dónde coloco las 3 bases de datos exportadas? / Where do I place the 3 exported databases?
- **Español:**
  - **Flujo recomendado:** Use **`Empezar-POS.bat`** (o el paquete USB de cierre) para reunir las 3 exportaciones sin editar rutas manualmente. El script numerado `2-Preparar-Migracion-3-Tiendas.bat` permanece solo como respaldo de soporte.
  - **Opción A (Más fácil — autodetección):** Coloque los 3 archivos exportados **directamente dentro de la carpeta descomprimida `POS-Production-Kit\`** (junto a `2-Preparar-Migracion-3-Tiendas.bat`, sin subcarpetas) con estos nombres:
    - Tienda 1: `master.fdb` (o `tienda1.fdb` / `.fbk` / `.zip`, o `principal.fdb` / `.fbk`)
    - Tienda 2: `tienda2.fdb` (o `store2...` / `sucursal2...` en `.fdb`, `.fbk` o `.zip`)
    - Tienda 3: `tienda3.fdb` (o `store3...` / `sucursal3...` en `.fdb`, `.fbk` o `.zip`)
  - **Opción B (Desde USB o cualquier carpeta):** Déjelos en su USB, Escritorio o Descargas con nombres distinguibles y seleccione cada uno en el selector de archivos de Windows cuando el flujo los solicite.
  - **Nota:** Los archivos exportados `.fdb`, `.fbk` y `.zip` se procesan automáticamente y los originales nunca se modifican.
- **English:**
  - **Recommended flow:** Use **`Empezar-POS.bat`** (or the closing USB transfer bundle) so operators avoid manual paths; `2-Preparar-Migracion-3-Tiendas.bat` remains available as a support fallback.
  - **Option A (Easiest — auto-detect):** Put the 3 exported files directly inside the unzipped `POS-Production-Kit\` folder (next to `2-Preparar-Migracion-3-Tiendas.bat`, no subfolder needed) named `master.fdb` (or `tienda1.fdb`/`.fbk`/`.zip`), `tienda2.fdb` (`store2...`), and `tienda3.fdb` (`store3...`).
  - **Option B (From USB or any folder):** Leave them on USB, Desktop, or Downloads with distinguishable names and pick each one in the Windows file picker when prompted.
  - **Note:** `.fdb`, `.fbk`, and `.zip` exports are all handled automatically and originals are never modified.

### Español
> **REGLA CRÍTICA:** Nunca modifique ni abra los `PDVDATA.FDB` originales dentro de *Abarrotes PDV*.

1. Exporte o copie las 3 bases de datos (`.fdb`, `.fbk` o `.zip`) hacia la PC Master o USB (si lee directamente el `PDVDATA.FDB` activo, cierre *Abarrotes PDV* brevemente durante la copia; si ya exportó copias, no necesita cerrarlo). El script verifica SHA-256 bit a bit y marca cada copia `raw` como solo lectura (`+R`).
2. En la **PC Master**, ejecute **`Empezar-POS.bat`** (o, como respaldo de soporte, `2-Preparar-Migracion-3-Tiendas.bat`) en fase de **inspección**:
   - Ejecuta **`fdb-migrator.exe inspect --catalog-cleanup`** sobre copias temporales privadas (decodificando `CP1252` -> **UTF-8 NFC**).
   - Genera **`plan-manifest.json`** (con `build_commit`, `cleanup_mode`, `input_hashes`, `plan_snapshot_sha256` y `cleanup_review_sha256`) junto con `audit-summary.json`, `product-outcomes.csv`, `cleanup-review.csv` y `plan-snapshot.json` en `C:\POS\migration\plan\`.
3. **Revisión unificada obligatoria con la/el dueña(o)** en `C:\POS\migration\plan\` (sin editar CSVs a mano):
   - **`audit-summary.json`:** Resumen de conteos por tienda (`Blanco`, `Gómez Palacio`, `Carranza`) y métricas de migración/limpieza.
   - **`product-outcomes.csv`:** Trazabilidad fila por fila (`source_stock` vs `target_shop_stock`, `review_required`, `review_reason`, `conflict`) para auditar existencias negativas, `NULL` o no resueltas.
   - **`cleanup-review.csv`:** Propuesta unificada de bajas de catálogo, conflictos y exclusiones de cuentas/apartados para revisión con el dueño. Todos los apartados migrados conservan **`stock_already_deducted = true`** para evitar doble descuento de inventario al liquidarse.
   - **Aprobación única vinculada (`approval-manifest.json`):** Tras confirmar explícitamente que **no ocurrieron ventas después del cierre** (`no_post_freeze_sales_confirmed: true`) y aprobar el resumen en una sola respuesta del dueño, el flujo escribe **`approval-manifest.json`** ligado por SHA-256 a `plan-manifest.json`, `plan-snapshot.json` y `cleanup-review.csv` (además del `cleanup_approved_sha256` opcional solo si corresponde).
   - **Protección contra cambios heredados:** En modo `--catalog-cleanup`, **`fdb-migrator apply` rechaza cualquier edición manual de los CSV heredados `layaway-review.csv` o `product-merges.csv`**, y **rechaza la presencia inesperada de `cleanup-approved.csv`** cuando no se ejecuta con `--catalog-cleanup`. Si se requiere cambiar algo, corrija la entrada o las reglas y repita `inspect` en un plan nuevo.
4. **Aplicar migración y manejo protegido de credenciales (DPAPI + stdin):** Al confirmar, el flujo ejecuta `fdb-migrator.exe apply --catalog-cleanup --plan <planDir> --approval-manifest <approval-manifest.json> --postgres-url-stdin` para poblar PostgreSQL (`pos_master`) y generar las semillas SQLite por sucursal:
   - `pos-master.db`
   - `pos-store2.db`
   - `pos-store3.db`
   - **Credencial protegida con DPAPI (`C:\POS\keys\master-db.dpapi`):** `secret-store.ps1` cifra `DATABASE_URL` con `DPAPI LocalMachine` y ACL NTFS estricta (`SYSTEM`, Administradores y, solo lectura, el usuario de respaldo cuando aplica) para evitar volver a pedir la URL de la base de datos en cada paso.
   - **Sin URL en línea de comandos:** `fdb-migrator apply` y `reconcile-labels` reciben la conexión por **`--postgres-url-stdin`**; los scripts de PostgreSQL usan variables de entorno de proceso (`PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`, `PGDATABASE`, `PGSSLMODE`) y las limpian en `finally`. Los registros locales redactan secretos automáticamente; aun así, proteja la carpeta de trabajo y las transcripciones locales.

### English
Close *Abarrotes PDV* on all 3 PCs (or use verified post-freeze exports), then run **`Empezar-POS.bat`** (or support fallback `2-Preparar-Migracion-3-Tiendas.bat`) to verify SHA-256 read-only copies and run **`fdb-migrator inspect --catalog-cleanup`**, which writes **`plan-manifest.json`**, `plan-snapshot.json`, **`audit-summary.json`**, **`product-outcomes.csv`**, and **`cleanup-review.csv`**. Review the unified summary with the owner—do **not** manually edit legacy CSVs. Confirm no post-freeze sales occurred and record a single owner approval in **`approval-manifest.json`**, SHA-256-bound to `plan-manifest.json` / `plan-snapshot.json` / `cleanup-review.csv` (`stock_already_deducted = true` on migrated layaways). Legacy edits to `layaway-review.csv` or `product-merges.csv` are rejected in `--catalog-cleanup` mode, and an unexpected `cleanup-approved.csv` is rejected without `--catalog-cleanup`. During **Apply**, **`DATABASE_URL`** is loaded from DPAPI-protected **`C:\POS\keys\master-db.dpapi`** (`secret-store.ps1`, `LocalMachine` + strict NTFS ACL) and piped to `fdb-migrator apply` / `reconcile-labels` via **`--postgres-url-stdin`** (no CLI URL argument), while `psql`/`pg_dump`/`pg_restore` helpers pass temporary process-scoped **`PG*`** env vars (`PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`, `PGDATABASE`, `PGSSLMODE`) cleared in `finally`, producing `pos-master.db`, `pos-store2.db`, and `pos-store3.db`.

---

## 5. Paso 3 — Servidor Master, Respaldos y Copia Offline de `backup-age-key.txt` (`3-Instalar-Servidor-Master.bat`)

### Español
1. En la **PC Master**, haga clic derecho en **`3-Instalar-Servidor-Master.bat`** -> **Ejecutar como administrador**.
2. El script (`setup-master-production.ps1`):
   - Genera la llave de cifrado **`C:\POS\keys\backup-age-key.txt`** (si no existe todavía; esta es la ruta exacta generada por `setup-master-production.ps1`) y extrae la llave pública `age1...`.
   - **RESPALDO OFFLINE OBLIGATORIO DE `backup-age-key.txt`:** Sin este archivo **nadie puede descifrar los respaldos de Google Drive**. Apenas termine de generarse:
     - Copie `C:\POS\keys\backup-age-key.txt` a una **memoria USB dedicada** guardada en lugar seguro / caja fuerte.
     - **Imprima en papel** (o anote a mano con doble verificación) la clave secreta `AGE-SECRET-KEY-1...` y guárdela fuera de la tienda.
   - **Credencial protegida DPAPI (`C:\POS\keys\master-db.dpapi`):** `setup-master-production.ps1` reutiliza la URL almacenada con `secret-store.ps1` (`DPAPI LocalMachine` + ACL NTFS estricta) o la solicita de forma oculta una sola vez para guardarla protegida. En la elevación UAC, `-DatabaseUrl` y `-AdminToken` nunca se reenvían por línea de comandos; `backup.ps1` y `restore.ps1` descifran `master-db.dpapi` en memoria y usan variables temporales `PG*` (`PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`, `PGDATABASE`, `PGSSLMODE`) limpiadas en `finally`.
   - Copia **`master-server.exe`** de forma persistente a **`C:\POS\bin\master-server.exe`**, ejecuta el **bootstrap inicial de administrador** (`master-server.exe --bootstrap-admin`, con `$env:DATABASE_URL` asignado temporalmente y restaurado en `finally`), y lo instala como el servicio Windows **`PosMasterServer`** (arranque automático y reinicio ante fallos) llamando a `C:\POS\scripts\install-windows-service.ps1` (usando `New-Service` con soporte para rutas con espacios, registro inmediato sin reinicio de variables en `REG_MULTI_SZ` `Environment`, `-BackupGDriveDir "G:\Mi unidad\POS-Backups"` auto-detectado y `-BackupTaskUser` del usuario de Google Drive).
   - Programa la tarea diaria **`PosMasterServer-DailyBackup`** a las **`02:30`** (`pg_dump` -> `zstd` -> `age` + `.sha256` + `.manifest.json`, copia a Google Drive y rotación a 30 días), con recuperación automática ante equipos apagados o sesiones cerradas: disparador **`-AtLogOn`** para `-BackupTaskUser` y **`-StartWhenAvailable`** en `Task Scheduler`.
   - **Estado y alertas de respaldo omitido (`last-backup-status.json`):** Cada ejecución de `backup.ps1` actualiza atómicamente `C:\POS\backups\last-backup-status.json` (`status`, `archive_name`, `archive_sha256`, `gdrive_required`, `gdrive_delivered`, `gdrive_dir`, `error` redactado). `Empezar-POS.bat -StatusJson` (`cutover-status.ps1`) lee ese archivo y el último resultado de la tarea para alertar respaldos fallidos (`failed`) u omitidos por sesión cerrada de Google Drive (`missed_user_signed_out`).
3. **Verificar servicio y respaldo inicial:**
   ```powershell
   Invoke-RestMethod http://127.0.0.1:8080/health
   powershell -NoProfile -ExecutionPolicy Bypass -File C:\POS\scripts\backup.ps1
   ```
   Confirme desde Sucursal 2 y Sucursal 3 que responde `Invoke-RestMethod http://<MASTER_TAILSCALE_IP>:8080/health`.

### English
Run **`Empezar-POS.bat`** (or support fallback **`3-Instalar-Servidor-Master.bat`** / `setup-master-production.ps1`) as Administrator on Master. It reads **`DATABASE_URL`** from DPAPI-protected **`C:\POS\keys\master-db.dpapi`** (`secret-store.ps1`, `LocalMachine` scope + strict NTFS ACL) or prompts once securely; secrets are never forwarded on UAC elevation, and `backup.ps1`/`restore.ps1` use temporary process-scoped **`PG*`** env vars cleared in `finally`. It generates **`C:\POS\keys\backup-age-key.txt`**, runs `--bootstrap-admin` (with `$env:DATABASE_URL` restored in `finally`), installs the `PosMasterServer` Windows Service (`install-windows-service.ps1` with `-BackupGDriveDir` and `-BackupTaskUser`), and schedules daily encrypted backups at `02:30` with catch-up via **`-AtLogOn`** (for `-BackupTaskUser`) and **`-StartWhenAvailable`**. Each run atomically updates **`C:\POS\backups\last-backup-status.json`**, which `Empezar-POS.bat -StatusJson` checks to surface `failed` or `missed_user_signed_out` alerts. **Immediately copy `C:\POS\keys\backup-age-key.txt` to an offline USB AND print/write down `AGE-SECRET-KEY-1...` in a safe place**—backups cannot be decrypted without it. Verify `/health` over Tailscale from Store 2 and Store 3 and run an initial `backup.ps1`.

---

## 6. Paso 4 — Instalador NSIS `.exe` y Configuración inicial (3 PCs)

### Español
En **Master**, **Sucursal 2** y **Sucursal 3** (sin tocar `%APPDATA%` ni usar `mkdir` manual):
1. Ejecute el **instalador NSIS `.exe`** de `POS Boutique` ubicado en `POS-Production-Kit\installer\` (acepte SmartScreen si aparece).
2. Abra **`POS Boutique`**.
3. En una instalación nueva, cree el administrador inicial y siga el asistente de configuración.
   - Seleccione el perfil firmado correspondiente a esa PC y la semilla de la misma sucursal. Para una instalación legítimamente vacía, confirme la opción de finalizar sin semilla e importe las credenciales de la sucursal.
   - Si se interrumpe el asistente, abra la aplicación y continúe con la misma autoridad inicial. Una base operativa queda cerrada a reemplazos.
   - Inicie sesión en línea y confirme el rol y el estado de conexión en **F6 Configuración**. Los administradores pueden importar credenciales, corregir el servidor Sync y solicitar la sincronización manual.
4. **Secuencia de actualización a protocolo v2 (HTTP `426 Upgrade Required`):**
   - Actualice **primero** `master-server.exe` en la PC Master (con la migración PostgreSQL de `sync_events`/`disputed_events` y cuentas de cajero).
   - Actualice **después** `POS Boutique` en las 3 PCs (Master, Sucursal 2 y Sucursal 3). Cualquier cliente antiguo que envíe `protocol_version < 2` recibe **HTTP `426 Upgrade Required`** hasta actualizarse.
5. **Política de sesión offline (24 h), revocación y reloj:**
   - En producción, cada sucursal opera offline con una **concesión (*lease*) de 24 h**; al expirar o si el reloj retrocede (`cashier_clock` monótono), falla de forma cerrada (*fail-closed*) exigiendo reconexión/revalidación.
   - Sin conexión se permiten ventas, consultas locales necesarias, clientes y apartados conforme a sus permisos. Cambios, historial, corte, reportes, reimpresión, configuración de impresora y administración requieren autorización en línea.
   - Si un evento llega con permiso revocado, versión obsoleta o firma/actor inválido, `master-server` lo pone en **cuarentena** (`disputed_events`) para revisión y conciliación administrativa (sin perder el evento).

### English
On Master, Store 2, and Store 3, run NSIS and launch POS Boutique. Create the initial administrator on a fresh installation and stage the signed store profile, matching seed and credentials in first setup. An intentionally empty installation can explicitly finish without a seed. If interrupted, reopen setup using the same initial authority. Operational databases are closed to replacement. Sign in online and verify connectivity in F6 Configuración. Administrators can recover credentials and the server URL there.
- **Account review:** Before the grant policy upgrade, drain or inventory queued events. An administrator must review each account whose grants match the old cashier preset, then explicitly convert it to the standard cashier preset or retain it as custom. Resolve partial administrator access with the owner before upgrade.
- **Revisión de cuentas:** Antes de actualizar los permisos, envíe o inventaríe los eventos pendientes. El administrador confirma individualmente qué cuentas con los permisos del antiguo Cajero se convierten al perfil estándar y cuáles conservan sus permisos personalizados. Resuelva con el propietario las cuentas administrativas parciales antes de actualizar.
- **Protocol v2 upgrade order:** Upgrade `master-server.exe` **first**, then upgrade all 3 `POS Boutique` clients; older clients sending `protocol_version < 2` receive **HTTP `426 Upgrade Required`**.
- **Offline lease & quarantine:** Production grants carry a **24 h offline lease** with fail-closed expiry, revocation, and monotonic clock rollback protection (`cashier_clock`). Offline sessions permit selling, necessary local lookups, clients and layaways according to grants. Exchanges, history, closeout, reports, reprints, printer changes and administration require online authorization. Unauthorized/revoked sync events are quarantined in `disputed_events` for admin reconciliation.

---

## 7. Lista de Verificación Día 1 y Reversión / Day-1 Verification Checklist & Rollback

### Español — Verificación Día 1
Barra principal: `F1 Venta` · `F2 Clientes` · `F3 Productos` · `F4 Inventario` · `F5 Corte` · `F6 Configuración` · `F7 Historial` · `Cobrar`. En Venta use `F9 Cambio`, `F10 Reimprimir` (con permiso) y `F12 Cobrar`. Delete quita la línea seleccionada y Escape cierra el modal.

- [ ] **Venta con código de barras (`F1 Venta` -> `F12 Cobrar`):** Escanear prenda, validar datos y cobrar con **`F12 Cobrar`**.
- [ ] **Impresión ESC/POS y cajón:** Ticket completo con acentos/`ñ`, apertura automática de cajón, reimpresión con **`F10`** en Venta (con permiso).
- [ ] **Modo offline y reconexión:** Desconectar red/Tailscale en Sucursal 2, realizar 1 venta (sube *Pendientes sync*), reconectar, esperar sincronización automática o pulsar **Sincronizar Ahora** como administrador en **`F6 Configuración`** y confirmar que llega a Master.
- [ ] **Precios bidireccionales (`F3 Productos`):** Cambiar un precio de prueba en Sucursal 2, sincronizar y verificar que se refleja en Master y Sucursal 3 (luego restaurar precio real).
- [ ] **Permisos compartidos y ajuste de inventario (`F4 Inventario`):** Confirmar que un cajero autorizado con permiso compartido puede ajustar inventario en **Master**, Sucursal 2 o Sucursal 3, y que una cuenta sin ese permiso queda bloqueada (además de validar que un evento revocado/no autorizado entra a `disputed_events` para conciliación).
- [ ] **Liquidación de apartado migrado (`F2 Clientes`):** Confirmar que liquidar un apartado con `stock_already_deducted = true` **no vuelve a descontar stock**, y que el cliente se **elimina** al no quedar otros apartados abiertos.
- [ ] **Prueba de respaldo cifrado y restauración:**
  ```powershell
  powershell -NoProfile -ExecutionPolicy Bypass -File C:\POS\scripts\verify-backup.ps1 `
    -ArchivePath "C:\POS\backups\pos_master_<TIMESTAMP>.dump.zst.age" `
    -AgeIdentityFile "C:\POS\keys\backup-age-key.txt"
  ```
  Confirmar que `C:\POS\backups\last-backup-status.json` marca `ok` (sin alerta `missed_user_signed_out` ni `failed`) y que el `.dump.zst.age`, `.sha256` y `.manifest.json` también se sincronizaron en `G:\Mi unidad\POS-Backups` (y opcionalmente probar `restore.ps1` en una base temporal `pos_restore_test`).

### Español — Plan de Reversión de Emergencia (Rollback a *Abarrotes PDV*)
Si ocurre un incidente bloqueante el Día 1:
1. Cerrar `POS Boutique` en las 3 PCs.
2. En la PC Master (PowerShell como Administrador), detener el servicio:
   ```powershell
   Stop-Service PosMasterServer
   ```
3. Los archivos originales `PDVDATA.FDB` **nunca fueron alterados**. Reinicie el servicio Firebird legado si se detuvo y abra *Abarrotes PDV* en las 3 PCs.
4. Conserve los tickets emitidos en `POS Boutique` durante la prueba para conciliarlos y mantenga `C:\POS\backups\` para diagnóstico.

### English — Day-1 Verification & Rollback Summary
- [ ] Barcode sale (`F1 Venta` -> `F12 Cobrar`), ESC/POS receipt + drawer (automatic drawer, `F10` reprint with permission in Sale), and `F7` history.
- [ ] Offline sale on Store 2 -> reconnect Tailscale -> wait for background sync or use admin **Sincronizar Ahora** in `F6 Configuración` drains to Master.
- [ ] Bidirectional price sync (`F3 Productos`) and shared cashier grants across all 3 stores (authorized adjustments in `F4 Inventario`, unauthorized/revoked events quarantined in `disputed_events`).
- [ ] Migrated layaway payoff (`F2 Clientes`): `stock_already_deducted = true` prevents double stock deduction and deletes client when no open layaways remain.
- [ ] Run `C:\POS\scripts\verify-backup.ps1` with `-AgeIdentityFile C:\POS\keys\backup-age-key.txt` and confirm Google Drive sync (`G:\Mi unidad\POS-Backups`).
- **Rollback:** Close `POS Boutique` on all 3 PCs, run `Stop-Service PosMasterServer` on Master, restart legacy Firebird if stopped, and launch *Abarrotes PDV* against the untouched original `PDVDATA.FDB` files.

---

## 8. Estado de Compatibilidad VM Windows 10 Enterprise LTSC 2021 / Windows 10 Enterprise LTSC 2021 VM Compatibility Status

- **Flujos sin hardware verificados (`PASS` en snapshot virgen `clean-base`, CI Run `49653406385` / `58ef488`) / Verified non-hardware flows (`PASS` on virgin `clean-base`):**
  - **Pass 1 (`POS-LocalTest`):** `1-Preparar-Prueba-Local.bat -Apply` (migración real de `PDVDATA.FDB` ODS 10.1 sin errores `SQLSTATE = 28000`, `3003` productos), `3-Iniciar-Prueba-Local.bat` (`pos-desktop.exe` con `pos-master.db`), `store-port-wizard.exe --help`, `5-Limpiar-Prueba-Local.bat`, CRT estático `+crt-static` sin VC++ Redistributable y paquete Firebird Win32 de 13 archivos (`fbclient.dll` + VC80 CRT).
  - **Pass 2 (`POS-Production-Kit`):** `master-server.exe --help`, `install-windows-service.ps1` (`New-Service` con rutas con espacios + `REG_MULTI_SZ` `Environment` sin reinicio), `setup-master-production.ps1` (detección de `G:\Mi unidad\POS-Backups`, copia persistente a `C:\POS\bin\master-server.exe`, tarea programada con `WindowsIdentity::GetCurrent().Name`), `2-Preparar-Migracion-3-Tiendas.bat` (inspección de 3 tiendas), UTF-8 BOM + CRLF en `.ps1` y `chcp 65001` en `.bat`.
- **Hardware físico / Physical hardware:** Impresora térmica ESC/POS, cajón de dinero y escáner de códigos de barras quedan marcados como **UNKNOWN hasta probar en las PCs reales de las tiendas (UNKNOWN until real store PCs)**.
