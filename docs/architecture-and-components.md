# Arquitectura y Componentes del Sistema POS / System Architecture & Components Guide

> **Idioma / Language:** Bilingüe (**Español / English**) — Guía en lenguaje sencillo para operadores y dueños de tienda (no requiere experiencia previa con programación ni con CI/CD).  
> *Plain-language bilingual guide for store owners and operators (no prior programming or CI/CD experience required).*

---

## 1. Mapa Visual del Sistema / Visual System Map

```mermaid
flowchart TB
    subgraph CI["☁️ GitHub Actions (build-windows.yml)"]
        GH["Compila ejecutables Windows y arma<br/>POS-LocalTest.zip y POS-Production-Kit.zip"]
    end

    subgraph MASTER["🖥️ PC Master (Tienda Principal / Main Store)"]
        POSM["POS Boutique (Tauri v2 + React/TS)"]
        SQLM[("SQLite Local<br/>pos-master.db")]
        SRV["master-server.exe<br/>(Rust + Axum, puerto 8080)"]
        PG[("PostgreSQL 16/18<br/>Base Central pos_master")]
        MIG["store-port-wizard + fdb-migrator<br/>+ Firebird Win32 Embedded (13 archivos)"]
        FDBM[("PDVDATA.FDB Legado<br/>(Solo lectura / Read-only)")]
        BK["Respaldo Diario 02:30<br/>pg_dump → zstd → age<br/>(C:\\POS\\keys\\backup-age-key.txt)"]
    end

    subgraph SAT2["🖥️ PC Sucursal 2 (Satélite)"]
        POS2["POS Boutique (Tauri v2 + React/TS)"]
        SQL2[("SQLite Local<br/>pos-store2.db")]
    end

    subgraph SAT3["🖥️ PC Sucursal 3 (Satélite)"]
        POS3["POS Boutique (Tauri v2 + React/TS)"]
        SQL3[("SQLite Local<br/>pos-store3.db")]
    end

    subgraph VPN["🔒 Tailscale VPN (Red Privada Cifrada)"]
        TS["Túnel privado 100.x.x.x entre las 3 PCs"]
    end

    subgraph CLOUD["☁️ Google Drive (Respaldo Externo)"]
        GD["G:\\Mi unidad\\POS-Backups<br/>(.dump.zst.age + .sha256 + .manifest.json)"]
    end

    GH -. "Descarga 1-ZIP / 1-ZIP download" .-> MASTER
    FDBM -- "Copia +R / Read-only copy" --> MIG
    MIG -- "Puebla / Seeds" --> PG
    MIG -- "Semillas / Seeds" --> SQLM
    POSM <--> SQLM
    POS2 <--> SQL2
    POS3 <--> SQL3

    POSM <-- "Sync local" --> SRV
    POS2 <-- "Sync offline-first" --> TS
    POS3 <-- "Sync offline-first" --> TS
    TS <-- "http://<MASTER_TAILSCALE_IP>:8080" --> SRV
    SRV <--> PG

    PG --> BK
    BK -- "Copia automática / Auto-copy" --> GD
```

---

## 2. Tabla Resumen Rápida / Quick Reference Table

| # | Componente / Component | Qué es / What it is | Dónde vive / Where it runs |
|---|---|---|---|
| 1 | **Tauri v2** | Empaque de app de escritorio para Windows (`POS Boutique`) / Desktop app shell for Windows | Las 3 PCs (Master, Sucursal 2, Sucursal 3) |
| 2 | **React + TypeScript** | Las pantallas, botones y atajos (`F1`–`F12`) que ve el cajero / Cashier UI screens & shortcuts | Dentro de `POS Boutique` en las 3 PCs |
| 3 | **Rust + Axum (`master-server`)** | Servicio central que recibe ventas, precios y actualizaciones / Central sync server | Solo PC Master (`PosMasterServer`) |
| 4 | **SQLite** | Base de datos local en un solo archivo por tienda / Single-file local database per store | Las 3 PCs (`pos-master.db`, `pos-store2.db`, `pos-store3.db`) |
| 5 | **PostgreSQL 16/18** | Base de datos central de las 3 tiendas juntas / Central database uniting all 3 stores | Solo PC Master (`pos_master`, puerto `5432`) |
| 6 | **Tailscale VPN** | Red privada cifrada entre las 3 sucursales por internet / Private encrypted mesh VPN | Las 3 PCs (misma cuenta / tailnet) |
| 7 | **Firebird 1.5 Legado + Win32 Embedded** | Formato antiguo de *Abarrotes PDV* y lector portátil de 13 archivos / Legacy DB & 13-file reader | Solo durante migración (`fbembed\` / `fdb-migrator-win32\`) |
| 8 | **`store-port-wizard` & `fdb-migrator`** | Asistentes que prueban impresora/escáner y migran datos / Hardware & data migration tools | Incluido en `POS-LocalTest.zip` y `POS-Production-Kit.zip` |
| 9 | **`zstd` + `age` + Google Drive** | Compresor, cifrado con llave privada y copia en la nube / Backup compression, encryption & cloud sync | Solo PC Master (tarea diaria `02:30`) |
| 10 | **GitHub Actions (`build-windows.yml`)** | Fábrica automática en la nube que compila los `.zip` de Windows / Automated cloud builder | En GitHub (solo descarga el `.zip` resultante) |

---

## 3. Explicación Detallada de Cada Componente / Plain-Language Component Cards

### 1. Tauri v2 (`apps/pos-desktop`)
- **Qué es / What it is:**
  - **ES:** El "cascarón" nativo de Windows que convierte la aplicación en un programa real de escritorio (`POS Boutique.exe`) usando el visor WebView2 integrado de Windows y un núcleo en Rust.
  - **EN:** The native Windows desktop wrapper that turns the app into a real Windows program (`POS Boutique.exe`) using Windows WebView2 and a Rust backend.
- **Qué hace / What it does:**
  - **ES:** Abre la ventana del punto de venta, guarda datos en SQLite local, aplica **permisos compartidos por cajero** con paridad entre host (`Master`) y satélites, imprime tickets directo a impresoras térmicas ESC/POS, abre automáticamente el cajón de dinero e importa perfiles durante la configuración inicial.
  - **EN:** Runs the POS window, reads/writes local SQLite, enforces **shared human cashier grants** with host/satellite parity, prints directly to ESC/POS thermal printers, opens the cash drawer automatically, and imports store profiles during first setup.
- **Por qué se usa / Why we use it:**
  - **ES:** Ocupa mucha menos memoria RAM y disco que otras tecnologías (como Electron), arranca rápido en PCs de mostrador y tiene acceso directo y seguro al hardware USB/Serial de la tienda.
  - **EN:** Uses far less RAM and disk space than alternatives like Electron, starts quickly on counter PCs, and talks directly and safely to store hardware.

### 2. React + TypeScript (`apps/pos-desktop`)
- **Qué es / What it is:**
  - **ES:** Las herramientas con las que está dibujada la pantalla de caja: botones, tablas de productos, buscador, modales de cobro y atajos de teclado (`F1` Venta, `F2` Clientes, `F12` Cobrar, etc.).
  - **ES:** El Cajero estándar consulta existencias y reportes de su sucursal, imprime el ticket inicial y requiere PIN para cambios sin ticket. La reimpresión, ajustes, precios, reportes de todas las sucursales y administración requieren sus permisos respectivos.
  - **EN:** Standard cashiers can read their store stock and reports, print the initial receipt, and use a supervisor PIN for receiptless exchanges. Reprinting, adjustments, prices, all-store reports and administration require their respective grants.
  - **EN:** The user-interface layer that renders every button, product table, checkout dialog, and keyboard shortcut (`F1` Sale, `F2` Customers, `F12` Pay, etc.).
- **Qué hace / What it does:**
  - **ES:** Muestra el carrito de venta, valida precios, muestra alertas (como apartados vencidos `>60 días`), refleja las acciones habilitadas según la **concesión compartida del cajero** (mismas reglas en host y satélites) y evita errores de captura antes de guardar una operación.
  - **EN:** Displays the active cart, validates totals, surfaces alerts (such as overdue layaways `>60 days`), reflects actions authorized by the **signed-in cashier's shared grant** (host/satellite parity), and catches input errors before saving.
- **Por qué se usa / Why we use it:**
  - **ES:** Permite una interfaz rápida pensada para teclado y escáner (sin depender del ratón) y TypeScript detecta errores de programación antes de que lleguen a la tienda.
  - **EN:** Enables a fast keyboard-and-scanner-first cashier interface while TypeScript catches bugs at build time before they reach the counter.

### 3. Rust + Axum (`apps/master-server` / `master-server.exe`)
- **Qué es / What it is:**
  - **ES:** El programa servidor que corre en segundo plano como servicio de Windows (`PosMasterServer`) en la **PC Master**, instalado de forma persistente en `C:\POS\bin\master-server.exe` con variables de entorno registradas en `REG_MULTI_SZ` (`Environment`) sin requerir reinicio y soporte para rutas con espacios vía `New-Service`.
  - **EN:** The background server program running as a Windows Service (`PosMasterServer`) on the **Master PC**, persistently installed at `C:\POS\bin\master-server.exe` with zero-reboot `REG_MULTI_SZ` `Environment` registry variables and `New-Service` support for paths with spaces.
- **Qué hace / What it does:**
  - **ES:** Recibe por red (protocolo de sincronización **v2**: `protocol_version: 2`, `actorId`, `grantVersion`, `auth`) las ventas, pagos de apartados y cambios de precio de las 3 sucursales, valida `EventAuth` contra las concesiones vigentes, pone en **cuarentena** (`disputed_events`) los eventos no autorizados o revocados, actualiza PostgreSQL y reparte los cambios a las demás PCs. Los clientes con versión `< 2` reciben **HTTP `426 Upgrade Required`**.
  - **EN:** Receives sales, layaway payments, and price updates over **sync protocol v2** (`protocol_version: 2`, `actorId`, `grantVersion`, `auth`), verifies `EventAuth` against active grants, quarantines unauthorized/revoked events in `disputed_events`, writes accepted events to PostgreSQL, and distributes updates to every store. Clients with `protocol_version < 2` receive **HTTP `426 Upgrade Required`**.
  - **Nota de seguimiento previo al corte / Pre-cutover follow-up note:** `master-server` ya valida el camino tipado `SyncEnvelope` con UUID + `EventAuth::verify` (probado por sus **8/8 pruebas de integración**). Queda documentado como seguimiento previo al corte el puente de formato en red (*wire bridge*) entre `PushItem` con IDs `String` en `apps/pos-desktop` y el `SyncEnvelope` con UUID tipados en `apps/master-server`.
- **Por qué se usa / Why we use it:**
  - **ES:** Rust es extremadamente estable, rápido y seguro con la memoria: puede estar encendido meses seguidos sin fugas de memoria ni caídas inesperadas.
  - **EN:** Rust is fast, memory-safe, and reliable enough to run continuously for months without memory leaks or unexpected crashes.

### 4. SQLite (`pos-master.db`, `pos-store2.db`, `pos-store3.db`)
- **Qué es / What it is:**
  - **ES:** Una base de datos completa guardada dentro de un solo archivo `.db` en el disco duro de cada PC.
  - **EN:** A complete database stored inside a single `.db` file on each store PC's hard drive.
- **Qué hace / What it does:**
  - **ES:** Guarda el catálogo, inventario, ventas, apartados y la cola `sync_outbox` (con `actor_id`, `grant_version` y `auth_json` para protocolo v2) localmente para que cada sucursal pueda cobrar al instante **incluso si se va el internet**. Cuando vuelve la conexión, envía lo pendiente al Master; en producción el arrendamiento offline de 24 h falla cerrado (*fail-closed*) si expira o retrocede `cashier_clock`.
  - **EN:** Stores catalog, stock, sales, layaways, and `sync_outbox` (with `actor_id`, `grant_version`, and `auth_json` for protocol v2) locally so each store can keep selling **even when the internet goes down**, then syncs queued changes once reconnected; production enforces a 24 h fail-closed offline lease with monotonic `cashier_clock` rollback protection.
- **Por qué se usa / Why we use it:**
  - **ES:** Garantiza operación **offline-first** real: una caída de Wi-Fi o internet jamás detiene la fila de cobro.
  - **EN:** Guarantees true **offline-first** operation—an internet outage never stops the checkout line.

### 5. PostgreSQL 16/18 (`pos_master`)
- **Qué es / What it is:**
  - **ES:** Un motor de base de datos profesional para servidor que se instala **únicamente en la PC Master** (puerto `5432`). *(En desarrollo/CI corre sobre PostgreSQL 18; en Windows producción se instala PostgreSQL 16 o 18).*
  - **EN:** An enterprise-grade server database installed **only on the Master PC** (port `5432`). *(CI tests run on PostgreSQL 18; production Windows supports PostgreSQL 16 or 18).*
- **Qué hace / What it does:**
  - **ES:** Es la "fuente única de verdad" que consolida las ventas, precios, existencias y apartados de las 3 tiendas, además de generar los respaldos diarios con `pg_dump`.
  - **EN:** Acts as the single source of truth consolidating sales, prices, inventory, and layaways across all 3 stores, and feeds daily `pg_dump` backups.
- **Por qué se usa / Why we use it:**
  - **ES:** Soporta múltiples sucursales escribiendo al mismo tiempo sin corromper datos y centraliza el hospedaje, la sincronización y la auditoría de **permisos compartidos por cajero** (las acciones de negocio se autorizan por la persona con sesión iniciada en cualquier tienda, manteniendo a Master solo para hospedar la BD y sincronizar).
  - **EN:** Safely handles concurrent multi-store writes without corruption and centralizes DB hosting, sync, and audit for **shared human cashier grants** (business actions are authorized by the signed-in cashier at every shop, retaining Master for database hosting and synchronization).

### 6. Tailscale VPN
- **Qué es / What it is:**
  - **ES:** Una red privada virtual (VPN) ligera que conecta la PC Master, Sucursal 2 y Sucursal 3 como si estuvieran conectadas con el mismo cable de red, aunque estén en locales distintos.
  - **EN:** A lightweight mesh VPN that links the Master PC, Store 2, and Store 3 as if they sat on the same local cable, even across separate buildings.
- **Qué hace / What it does:**
  - **ES:** Asigna a cada PC una dirección privada fija (ej. `100.64.0.1`) y cifra todo el tráfico entre sucursales sin abrir puertos peligrosos en el módem de internet.
  - **EN:** Gives each PC a stable private address (`100.x.x.x`) and encrypts all inter-store traffic without exposing router ports to the public internet.
- **Por qué se usa / Why we use it:**
  - **ES:** Evita configuraciones complicadas de IP fija pública, DDNS o reglas de router, y mantiene el servidor Master oculto del resto de internet.
  - **EN:** Avoids static public IPs, DDNS, and risky router port-forwarding while keeping the Master server invisible to the public internet.

### 7. Firebird 1.5 Legado y Win32 Embedded (13 archivos)
- **Qué es / What it is:**
  - **ES:** La base de datos antigua de *Abarrotes PDV* / *eleventa* (`PDVDATA.FDB`, Firebird 1.5 ODS 10.1 en 32 bits, texto `CP1252`), junto con el motor portátil Firebird 2.5.9 Win32 Embedded de **13 archivos** (`fbembed.dll`, `fbclient.dll`, `gbak.exe`, `isql.exe`, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `msvcr80.dll`, `msvcp80.dll`, `Microsoft.VC80.CRT.manifest`, `intl\fbintl.dll`).
  - **EN:** The legacy *Abarrotes PDV* / *eleventa* database format (`PDVDATA.FDB`, 32-bit Firebird 1.5 ODS 10.1, `CP1252` text) paired with the 13-file portable Firebird 2.5.9 Win32 Embedded engine.
- **Qué hace / What it does:**
  - **ES:** Permite leer una copia temporal y de solo lectura de `PDVDATA.FDB` (o restaurar `.fbk`/`.zip`) **sin instalar un servidor Firebird** y sin tocar jamás la base original del sistema anterior.
  - **EN:** Reads a private read-only copy of `PDVDATA.FDB` (or restores `.fbk`/`.zip`) **without installing a Firebird service** and without ever touching the live legacy file.
- **Por qué se usa / Why we use it:**
  - **ES:** El formato Firebird 1.5 de 32 bits no puede leerse con librerías modernas de 64 bits; usar el paquete Win32 Embedded de 13 archivos (incluidos `fbclient.dll` y el runtime VC80 `msvcr80.dll`/`msvcp80.dll`/`Microsoft.VC80.CRT.manifest`) garantiza lectura fiel de acentos, `ñ`, precios y apartados antiguos sin dependencias externas.
  - **EN:** 32-bit Firebird 1.5 cannot be opened by modern 64-bit drivers; bundling all 13 Win32 Embedded files (including `fbclient.dll` and VC80 CRT `msvcr80.dll`/`msvcp80.dll`/`Microsoft.VC80.CRT.manifest`) guarantees exact recovery of Spanish accents, prices, and old layaways.

### 8. `store-port-wizard` y `fdb-migrator` (`tools/`)
- **Qué es / What it is:**
  - **ES:** Dos herramientas portátiles en consola incluidas en ambos paquetes `.zip`:
    - `store-port-wizard.exe`: asistente de hardware y configuración de sucursal.
    - `fdb-migrator.exe` (versión Win32 x86): migrador de bases legadas.
  - **EN:** Two portable command-line utilities included in both `.zip` kits: `store-port-wizard.exe` (hardware/profile assistant) and 32-bit `fdb-migrator.exe` (legacy DB migrator).
- **Qué hace / What it does:**
  - **ES:** `store-port-wizard` detecta impresora térmica, cajón y escáner, los prueba en vivo y genera `store-profile.json` firmado con Ed25519 para importarlo durante la configuración inicial. `fdb-migrator` inspecciona `PDVDATA.FDB`, analiza variantes sin colapsar prendas distintas (por ejemplo, `caballero bombacho` se conserva aparte y `"black"` vs `"negro"` no se fusionan), genera los CSV de deduplicación revisable (`product-outcomes.csv`, `product-merges.csv` y `layaway-review.csv`) y carga los datos validados a PostgreSQL/SQLite.
  - **EN:** `store-port-wizard` tests printer, drawer, and scanner live and writes an Ed25519-signed `store-profile.json` for first setup. `fdb-migrator` inspects `PDVDATA.FDB`, parses variants without collapsing distinct items (`caballero bombacho` kept distinct, `"black"` vs `"negro"` kept distinct), produces reviewable dedup CSVs (`product-outcomes.csv`, `product-merges.csv`, `layaway-review.csv`), and writes approved records to PostgreSQL/SQLite.
- **Por qué se usa / Why we use it:**
  - **ES:** Separa la detección de hardware y la revisión humana de datos antiguos del funcionamiento diario de la caja, reduciendo errores en el día de arranque.
  - **EN:** Keeps hardware testing and human CSV review separate from daily cashier operations, preventing cutover-day surprises.

### 9. `zstd` + `age` + Respaldos en Google Drive
- **Qué es / What it is:**
  - **ES:** El sistema automático de respaldos nocturnos (`02:30` AM) en la **PC Master** mediante `backup.ps1`, `verify-backup.ps1` y `restore.ps1`: `zstd` comprime el respaldo, `age` lo cifra con la llave en `C:\POS\keys\backup-age-key.txt`, y Google Drive for Desktop (`G:\Mi unidad\POS-Backups`) lo guarda en la nube.
  - **EN:** The automated `02:30` AM backup pipeline on the **Master PC** (`backup.ps1`, `verify-backup.ps1`, `restore.ps1`): `zstd` compresses, `age` encrypts using `C:\POS\keys\backup-age-key.txt`, and Google Drive for Desktop (`G:\Mi unidad\POS-Backups`) syncs off-site.
- **Qué hace / What it does:**
  - **ES:** Exporta toda la base PostgreSQL, la comprime, la cifra para que nadie más pueda leerla aunque entre a Google Drive, genera huella `.sha256` + `.manifest.json` y conserva copias por 30 días.
  - **EN:** Dumps PostgreSQL, compresses and encrypts it so nobody can read store data even if Google Drive is accessed, adds `.sha256` + `.manifest.json` integrity files, and rotates after 30 days.
- **Por qué se usa / Why we use it:**
  - **ES:** Si falla el disco duro de la PC Master o hay un robo, toda la información del negocio puede recuperarse desde Google Drive usando `backup-age-key.txt` (por eso se guarda una copia offline en USB y papel).
  - **EN:** If the Master PC hard drive fails or is stolen, all store data can be restored from Google Drive using `backup-age-key.txt` (which is why an offline USB + paper copy is mandatory).

### 10. GitHub Actions (`.github/workflows/build-windows.yml`)
- **Qué es / What it is:**
  - **ES:** Un servicio gratuito en la nube de GitHub que compila automáticamente todo el código y arma los paquetes listos para usar en Windows.
  - **EN:** GitHub's automated cloud build pipeline that compiles the whole codebase and packages ready-to-run Windows kits.
- **Qué hace / What it does:**
  - **ES:** Ejecuta pruebas automáticas en Linux (incluyendo PostgreSQL 18), compila `pos-desktop.exe`, el instalador NSIS, `master-server.exe`, `store-port-wizard.exe` y `fdb-migrator.exe` en Windows con CRT estático (`+crt-static`, cero requisito de VC++ Redistributable), descarga los 13 archivos Firebird Win32 y entrega dos archivos ZIP fáciles de usar: **`POS-LocalTest.zip`** y **`POS-Production-Kit.zip`**.
  - **EN:** Runs automated Linux tests (with PostgreSQL 18), compiles all 4 Windows executables (`pos-desktop.exe`, `master-server.exe`, `store-port-wizard.exe`, `fdb-migrator.exe`) with static CRT (`+crt-static`, zero VC++ Redistributable required) plus the NSIS installer, bundles the 13 Firebird Win32 files, and outputs two ready-to-extract ZIPs: **`POS-LocalTest.zip`** and **`POS-Production-Kit.zip`**.
- **Por qué se usa / Why we use it:**
  - **ES:** El dueño o operador **no necesita instalar compiladores ni herramientas de programación en las PCs de la tienda**: solo descarga el `.zip`, lo descomprime y hace doble clic en los archivos `.bat` numerados.
  - **EN:** Store owners and operators **never need compilers or developer tools on store PCs**—just download the `.zip`, extract it, and double-click the numbered `.bat` scripts.

---

## 4. Estado de Compatibilidad VM Windows 10 Enterprise LTSC 2021 / Windows 10 Enterprise LTSC 2021 VM Compatibility Status

- **Flujos sin hardware verificados (`PASS` en snapshot virgen `clean-base`, CI Run `49653406385` / `58ef488`) / Verified non-hardware flows (`PASS` on virgin `clean-base`):**
  - **Pass 1 (`POS-LocalTest`):** `1-Preparar-Prueba-Local.bat -Apply` (migración real de `PDVDATA.FDB` ODS 10.1 sin errores `SQLSTATE = 28000`), `3-Iniciar-Prueba-Local.bat` (`pos-desktop.exe` contra `pos-master.db`), `store-port-wizard.exe --help`, `5-Limpiar-Prueba-Local.bat`, CRT estático `+crt-static` en los 4 `.exe` y paquete Firebird Win32 de 13 archivos (`fbclient.dll` + VC80 CRT).
  - **Pass 2 (`POS-Production-Kit`):** `master-server.exe --help`, `install-windows-service.ps1` (`New-Service` con rutas con espacios + `REG_MULTI_SZ` `Environment` sin reinicio), `setup-master-production.ps1` (detección de `G:\Mi unidad\POS-Backups`, copia a `C:\POS\bin\master-server.exe`, tarea programada con `WindowsIdentity::GetCurrent().Name`), `2-Preparar-Migracion-3-Tiendas.bat` (inspección de 3 tiendas), UTF-8 BOM + CRLF en `.ps1` y `chcp 65001` en `.bat`.
- **Hardware físico de tienda / Physical store hardware:** Impresora térmica ESC/POS, cajón de dinero y escáner de códigos de barras permanecen como **UNKNOWN hasta probar en las PCs reales de las tiendas (UNKNOWN until real store PCs)**.
