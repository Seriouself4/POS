# Guía de Migración y Corte a Producción (3 Sucursales) / 3-Store Cutover Runbook

> **Idioma / Language:** Bilingüe (**Español / English**) — Despliegue de producción en Windows 10/11 (64-bit) sin medios extraíbles: arranque inmediato de **Blanco** a partir de las 3 exportaciones legadas e incorporación escalonada posterior de **Gómez Palacio** y **Carranza** por Tailscale HTTPS privado, mediante **`POS-Production-Kit.zip`** y **`Empezar-POS.bat`**.
>
> **¿Nuevo en la arquitectura del sistema? / New to how the pieces fit together?** Consulte [`docs/architecture-and-components.md`](./architecture-and-components.md) para una explicación visual en lenguaje sencillo.

## 0. Requisitos por PC / Per-PC Requirements

### Comparativa Rápida / Side-by-Side Overview

| Requisito / Requirement | PC Blanco (`master`) | PC Gómez Palacio (`store2`) | PC Carranza (`store3`) |
|---|---|---|---|
| **Sistema Operativo / OS** | Windows 10/11 (64-bit) | Windows 10/11 (64-bit) | Windows 10/11 (64-bit) |
| **Paquete ZIP / ZIP Kit** | `POS-Production-Kit.zip` en `C:\POS-Kit\` | `POS-Production-Kit.zip` en `C:\POS-Kit\` (al hacer su corte) | `POS-Production-Kit.zip` en `C:\POS-Kit\` (al hacer su corte) |
| **Tailscale VPN** | **Sí** (misma tailnet + MagicDNS/HTTPS) | **Sí** (misma tailnet) | **Sí** (misma tailnet) |
| **PostgreSQL 18 o 16 (x64)** | **Sí** (puerto `5432`; detectado incluso fuera de `PATH`) | **No** | **No** |
| **`zstd` + `age` + destino fuera del equipo** | **Sí** (`C:\POS\tools\bin` o `PATH` + Google Drive `POS-Backups`) | **No** | **No** |
| **Exportaciones legadas** | Las 3 exportaciones (`.fdb`/`.fbk`/`.zip`) en Blanco; archivo de etiquetas opcional | Solo su exportación final al momento de su corte escalonado | Solo su exportación final al momento de su corte escalonado |
| **Firebird 2.5.9 Win32 (13 archivos)** | **Sí** (en `fbembed\` y `fdb-migrator-win32\`) | **No** | **No** |
| **Perfil previo de hardware** | **No se requiere** | **No se requiere** (descubrimiento local tras inscripción) | **No se requiere** (descubrimiento local tras inscripción) |
| **Hardware de mostrador** | Impresora ESC/POS, cajón, escáner | Impresora ESC/POS, cajón, escáner | Impresora ESC/POS, cajón, escáner |

### Listas Detalladas por Equipo / Detailed Per-PC Checklists

#### A. PC Blanco (Master / Main Store — arranca primero)
- [ ] **Windows 10 o Windows 11 (64-bit)** con permisos de Administrador (**cero requisito de VC++ Redistributable** gracias a CRT estático `+crt-static` en `pos-desktop.exe`, `master-server.exe`, `store-port-wizard.exe` y `fdb-migrator.exe`).
- [ ] **`POS-Production-Kit.zip`** descargado desde el **release versionado aprobado (`vX.Y.Z`)** de GitHub Releases, verificado contra `build-info.json` y `SHA256SUMS.txt` antes de extraer, y descomprimido en `C:\POS-Kit\`.
- [ ] **Tailscale VPN** instalado e iniciado sesión en la tailnet del negocio (`tailscale status`, `tailscale ip -4`).
- [ ] **PostgreSQL 18 (o 16/17) Windows x64** instalado en puerto `5432` con contraseña de `postgres` anotada. Los scripts detectan automáticamente `C:\Program Files\PostgreSQL\18\bin` (y versiones anteriores) aun cuando no esté en `PATH`.
- [ ] **`zstd.exe`, `age.exe` y `age-keygen.exe`** disponibles en `C:\POS\tools\bin` (carpeta protegida para administradores) o en `PATH`.
- [ ] **Destino de respaldo fuera de la PC** (ej. Google Drive for Desktop montado en `G:\Mi unidad\POS-Backups` o `G:\My Drive\POS-Backups`).
- [ ] **Las 3 exportaciones legadas** (`.fdb`, `.fbk` o `.zip` de Blanco, Gómez Palacio y Carranza) accesibles en Blanco. El archivo/carpeta de etiquetas (`codigos`) es **opcional**. No hace falta preparar antes las PCs satélite ni usar medios extraíbles.
- [ ] **13 archivos Firebird 2.5.9 Win32** en `C:\POS-Kit\fbembed\` y `C:\POS-Kit\fdb-migrator-win32\`.
- [ ] **Plan de custodia independiente y segura** (fuera de la PC y separada de la cuenta de respaldos) para `C:\POS\keys\backup-age-key.txt`.
- [ ] **Hardware de caja:** Impresora térmica ESC/POS (58/80 mm), cajón de dinero y escáner de códigos de barras.

#### B. PCs Gómez Palacio (`store2`) y Carranza (`store3`) — Corte escalonado independiente
- [ ] **Windows 10 o Windows 11 (64-bit)** con permisos de Administrador para el instalador.
- [ ] **Tailscale VPN** instalado e iniciado sesión en la **misma** tailnet del negocio (sin PostgreSQL, `zstd`, `age` ni Google Drive).
- [ ] **`POS-Production-Kit.zip`** (misma versión aprobada `vX.Y.Z` verificada) extraído en `C:\POS-Kit\` cuando llegue el turno de su corte final.
- [ ] **Exportación final legada propia** (`.fdb`, `.fbk` o `.zip`) lista al cerrar la caja legada de esa sucursal para enviarla por red privada Tailscale a la bandeja de entrada de Blanco.
- [ ] **Hardware de caja:** Impresora térmica ESC/POS, cajón y escáner (se detectan y prueban localmente **después** de la inscripción).

### Los 13 Archivos Firebird 2.5.9 Win32 / Exact 13 Firebird 2.5.9 Win32 Files
Normalmente el paquete de GitHub Actions ya los incluye dentro de `fbembed\` y `fdb-migrator-win32\`. Si falta alguno:
1. **11 archivos runtime embebidos** desde **`Firebird-2.5.9.27139-0_Win32_embed.zip`** (`R2_5_9`, **Win32 / 32-bit x86**): `fbembed.dll`, `fbclient.dll` *(copia exacta de `fbembed.dll`)*, `icudt30.dll`, `icuin30.dll`, `icuuc30.dll`, `ib_util.dll`, `firebird.msg`, `msvcr80.dll`, `msvcp80.dll`, `Microsoft.VC80.CRT.manifest`, `intl\fbintl.dll`.
2. **2 utilidades CLI** desde **`Firebird-2.5.9.27139-0_Win32.zip`** (`bin\`): `gbak.exe` e `isql.exe`.
3. Coloque los 13 archivos (manteniendo `intl\fbintl.dll`) en **`C:\POS-Kit\fbembed\`** y **`C:\POS-Kit\fdb-migrator-win32\`**.

---

## 1. Descarga, Verificación, Promoción y Aviso SmartScreen / Download, Verification, Promotion & SmartScreen

> **Política de candidato vs. producción / Candidate vs. Production Policy:** El prerelease **`rolling`** (`isPrerelease: true`, `isDraft: false`, `isLatest: false`) es **solo candidato de prueba**. Para producción se exige una **promoción explícita a un release versionado permanente (`vX.Y.Z`)** tras verificación en VM y autorización separada. Nunca descargue archivos internos (`__pos_stage_*`, `__pos_prev__*`, `__pos_prev_meta.json`).

### Español — Descarga y verificación sin descargar `POS-LocalTest.zip`
En CI de publicación se verifican los 4 archivos (`POS-LocalTest.zip`, `POS-Production-Kit.zip`, `build-info.json`, `SHA256SUMS.txt`). En tienda, para desplegar producción, **solo necesita descargar los 3 archivos del kit de producción** en una carpeta nueva vacía (ej. `C:\POS-Download-fresh\`):
- `POS-Production-Kit.zip`
- `build-info.json`
- `SHA256SUMS.txt`

1. **Descarga con GitHub CLI (`gh`) o GitHub UI:**
   ```powershell
   gh release download vX.Y.Z -R Seriouself4/POS -D C:\POS-Download-fresh -p POS-Production-Kit.zip -p build-info.json -p SHA256SUMS.txt
   ```
2. **Verificación recomendada (`tools/ci/verify_production_kit.py`):** Valida `POS-Production-Kit.zip`, `build-info.json` y `SHA256SUMS.txt` **sin requerir `POS-LocalTest.zip`**:
   ```bash
   python3 tools/ci/verify_production_kit.py <dir> --commit <40-hex> --run-id <digits> --checksums-sha256 <64-hex>
   ```
3. **Verificación nativa en Windows PowerShell (si no hay Python):**
   ```powershell
   Set-Location C:\POS-Download-fresh
   $expected = @{}
   Get-Content .\SHA256SUMS.txt | Where-Object { $_ -match '\S' } | ForEach-Object {
     $hash, $name = $_ -split '\s+', 2
     $expected[$name] = $hash.ToUpper()
   }
   foreach ($f in 'POS-Production-Kit.zip','build-info.json') {
     if (-not $expected.ContainsKey($f)) { throw "Falta $f en SHA256SUMS.txt" }
     $actual = (Get-FileHash -Algorithm SHA256 .\$f).Hash.ToUpper()
     if ($actual -ne $expected[$f]) { throw "SHA-256 no coincide para $f" }
     Write-Host "OK: $f ($actual)"
   }
   $info = Get-Content .\build-info.json -Raw | ConvertFrom-Json
   Write-Host "commit_sha=$($info.commit_sha) run_id=$($info.run_id)"
   ```
   Confirme que `build-info.json` (`commit_sha`, `run_id`) y `kit-metadata.json` tras extraer coinciden exactamente con el release promovido `vX.Y.Z`. Si algo falta o no coincide, descarte la carpeta y reintente en una carpeta nueva.
4. **Descompresión y SmartScreen:** Extraiga `POS-Production-Kit.zip` en `C:\POS-Kit\`. Si aparece Windows Defender SmartScreen (*"Windows protegió su PC"*), haga clic en **"Más información"** -> **"Ejecutar de todas formas"**.
5. **Contenido principal de `POS-Production-Kit\`:**
   - `Empezar-POS.bat` — Lanzador principal (`start-pos-cutover.ps1 %*`; omite la pausa al finalizar con `-StatusJson` o `-NonInteractive`).
   - `Opcional-Actualizar-Sucursal-Rezagada.bat` — Acceso directo para corte escalonado (`start-pos-cutover.ps1 -IncludeBranch %*`).
   - `2-Preparar-Migracion-3-Tiendas.bat` (`prepare-production-migration.ps1 %*`) y `3-Instalar-Servidor-Master.bat` (`setup-master-production.ps1 %*`) — Respaldos de soporte técnico.
   - `agent-aided-cutover.md`, `cutover-runbook.md`, `kit-metadata.json`.
   - `tools/production-setup/` — `start-pos-cutover.ps1`, `cutover-status.ps1`, `prepare-production-migration.ps1`, `setup-master-production.ps1`, `reconcile-staggered-store.ps1`, `secret-store.ps1`.
   - `installer\` (NSIS `.exe` de `POS Boutique`), `master-server.exe`, `store-port-wizard.exe`, `fdb-migrator-win32\`, `fbembed\`, `scripts\` (`backup.ps1`, `restore.ps1`, `verify-backup.ps1`, `install-windows-service.ps1`, `secret-store.ps1`).

### Español — Promoción Versionada y Rollback
1. Antes de probar un candidato `rolling` en VM, conserve intactos los 4 archivos de ese candidato (`POS-LocalTest.zip`, `POS-Production-Kit.zip`, `build-info.json`, `SHA256SUMS.txt`).
2. Solo tras verificación en VM y autorización explícita separada, promueva esos mismos bytes a un release versionado permanente (`vX.Y.Z`) en el `commit_sha` exacto y revalide los hashes descargando en una carpeta nueva.
3. Registre por sucursal (`Blanco`, `Gómez Palacio`, `Carranza`) la etiqueta `vX.Y.Z`, `commit_sha` y SHA-256 de `POS-Production-Kit.zip`, conservando el kit de la versión anterior. **Nunca asuma compatibilidad de downgrade de base de datos entre versiones.**

### English — Download, Verification & Promotion Summary
- `rolling` is **candidate-only** (`isPrerelease: true`). Production requires explicit promotion to a permanent versioned release (`vX.Y.Z`) from the VM-verified retained bytes.
- While release CI verifies all 4 assets (including `POS-LocalTest.zip`), production operators only need `POS-Production-Kit.zip`, `build-info.json`, and `SHA256SUMS.txt`, verified via:
  ```bash
  python3 tools/ci/verify_production_kit.py <dir> --commit <40-hex> --run-id <digits> --checksums-sha256 <64-hex>
  ```
  (or PowerShell `Get-FileHash` on Windows). Extract to `C:\POS-Kit\` and bypass SmartScreen via **More info** -> **Run anyway**. Never assume database downgrade compatibility across versions.

---

## 2. Prerrequisitos Externos / External Prerequisites

### 2.1 Red Privada Tailscale VPN (en las 3 PCs)
- Instale Tailscale (`winget install Tailscale.Tailscale`) e inicie sesión en la **misma tailnet del negocio** en Blanco, Gómez Palacio y Carranza.
- En Blanco verifique `tailscale status` y `tailscale ip -4` (`100.x.x.x`). Para los cortes escalonados, habilite HTTPS/MagicDNS en su tailnet de modo que Blanco exponga su nombre `*.ts.net` mediante `tailscale serve`.

### 2.2 PostgreSQL 18 o 16 x64 (solo PC Blanco)
- Instale **PostgreSQL 18** (recomendado) o **16/17** Windows x64 en puerto **`5432`**, anote la contraseña de `postgres`, elija locale `Spanish, Mexico` / `C.UTF-8` y omita Stack Builder.
- **Detección fuera de `PATH`:** `cutover-status.ps1` y `setup-master-production.ps1` localizan automáticamente `C:\Program Files\PostgreSQL\18\bin` (así como instalaciones anteriores) aunque no se haya agregado a `PATH`.

### 2.3 Utilidades `zstd` y `age` (solo PC Blanco)
- Instale `zstd` y `age` (`winget install facebook.zstd` y `winget install FiloSottile.age`) o coloque `zstd.exe`, `age.exe` y `age-keygen.exe` en la carpeta protegida para administradores **`C:\POS\tools\bin`**.
- Tanto `cutover-status.ps1` como `setup-master-production.ps1` y los scripts de respaldo detectan automáticamente `C:\POS\tools\bin` además de `PATH`.

### 2.4 Destino de Respaldo Fuera de la PC y `-BackupTaskUser` (solo PC Blanco)
- Instale Google Drive for Desktop (`winget install Google.GoogleDrive`), inicie sesión y prepare `G:\Mi unidad\POS-Backups` (o `G:\My Drive\POS-Backups`; ambas rutas se detectan automáticamente).
- Porque `G:\` se monta por sesión de usuario y no para `SYSTEM`, la tarea programada diaria `PosMasterServer-DailyBackup` se registra con `-BackupTaskUser "$env:USERDOMAIN\$env:USERNAME"`.

### 2.5 Firebird 2.5.9 Win32 (13 archivos, solo PC Blanco)
- Confirme que `C:\POS-Kit\fbembed\` y `C:\POS-Kit\fdb-migrator-win32\` contienen los 13 archivos listados en §0 (incluyendo `fbclient.dll` e `intl\fbintl.dll`).

---

## 3. Arranque de Blanco con 3 Exportaciones (Sin Medios Extraíbles) / Blanco 3-Export Happy Path

> **REGLA CRÍTICA:** Nunca modifique ni abra los `PDVDATA.FDB` originales dentro de *Abarrotes PDV*. Todos los procesos copian y marcan solo lectura sus entradas temporales.

### Menú y Parámetros de `Empezar-POS.bat` (`start-pos-cutover.ps1`)
Al ejecutar **`Empezar-POS.bat`** desde `C:\POS-Kit\`, se muestra el menú único:
1. `1) Configurar Blanco`
2. `2) Gómez Palacio`
3. `3) Carranza`
4. `4) Incorporar sucursal desde Blanco` (`-IncludeBranch`)

Parámetros soportados: `-StatusJson`, `-StoreCode`, `-WorkDir` (por defecto `C:\POS`), `-ResetDbUrl`, `-IncludeBranch`, `-NonInteractive`, `-DryRun`, `-DesktopSid`, `-ElevatedSetup`.

### Español — Flujo Completo de Blanco
1. **Diagnóstico solo lectura inicial:**
   ```powershell
   .\Empezar-POS.bat -StatusJson
   ```
   `cutover-status.ps1` es **estrictamente de solo lectura**: reporta etapa actual, rutas detectadas (`PostgreSQL\18\bin`, `C:\POS\tools\bin`, Drive), alertas de respaldo y cualquier bloqueador sin modificar el sistema.
2. **Solo 3 exportaciones requeridas:** Reúna en Blanco las exportaciones `.fdb`, `.fbk` o `.zip` de las tres tiendas (`Blanco`, `Gómez Palacio`, `Carranza`).
   - El archivo o carpeta de etiquetas (`codigos`) es **opcional** (pulse Cancelar para omitir; si lo indica, nunca se modifica el original).
   - **No se requiere** perfil previo de hardware, escribir la URL de PostgreSQL manualmente en cada paso, usar medios extraíbles ni tener preparadas las PCs de Gómez Palacio o Carranza.
3. **Inspección unificada y aprobación única (`1) Configurar Blanco`):**
   - `Empezar-POS.bat` ejecuta `fdb-migrator.exe inspect --catalog-cleanup` sobre copias privadas (`CP1252` -> UTF-8 NFC) y genera en `C:\POS\migration\plan\`: `plan-manifest.json`, `plan-snapshot.json`, `audit-summary.json`, `product-outcomes.csv` y `cleanup-review.csv`.
   - Revise la tabla unificada de 3 tiendas con la/el dueña(o) **sin editar CSVs a mano** (en modo `--catalog-cleanup` se rechazan ediciones a `layaway-review.csv` o `product-merges.csv`, y se rechaza un `cleanup-approved.csv` inesperado fuera de ese modo). Los apartados migrados conservan `stock_already_deducted = true`.
   - Tras confirmar el cierre y aprobar una sola vez, se sella `approval-manifest.json` vinculado por SHA-256 a `plan-manifest.json`, `plan-snapshot.json` y `cleanup-review.csv`.
4. **Reanudación de plan aprobado:** Si el proceso se detuvo después de aprobar (`stage = plan_approved`, `apply_state = idle`) y los archivos de entrada siguen intactos, al relanzar el flujo se ofrece **`Continuar con la migración aprobada (S/N)`** para pasar directo a `Apply` sin volver a inspeccionar.
5. **Credencial DPAPI y `-ResetDbUrl`:** La conexión a PostgreSQL se solicita de forma oculta una sola vez, se **valida mediante `psql` no interactivo antes de guardarse** y se cifra con DPAPI (`LocalMachine` + ACL NTFS estricta) en **`C:\POS\keys\master-db.dpapi`**.
   - Para corregir o rotar la contraseña/URL guardada, ejecute `Empezar-POS.bat -ResetDbUrl` (o `2-Preparar-Migracion-3-Tiendas.bat -ResetDbUrl`).
   - `fdb-migrator` siempre recibe la conexión por **`--postgres-url-stdin`**; los scripts de PostgreSQL usan variables de proceso `PG*` limpiadas en `finally`.
6. **Elevación UAC única y semilla local de Blanco:**
   - Cuando se requieren privilegios de Administrador (aplicar servidor, servicio y firewall), `start-pos-cutover.ps1` solicita **una sola elevación UAC** pasando `-ElevatedSetup -DesktopSid <sid>` (nunca reenvía secretos ni `DATABASE_URL` por línea de comandos).
   - Al terminar la fase elevada, devuelve el **código de salida `42`** para que el lanzador ejecute el instalador NSIS (`installer\*.exe`) en la **sesión de usuario original** sin desalinear el perfil del escritorio.
   - La semilla local de Blanco se copia a **`C:\POS\state\Blanco\seed.sqlite3`** junto con **`C:\POS\state\Blanco\sha256.txt`**.
7. **Blanco entra en operación de inmediato:** Abra `POS Boutique` en Blanco, configure/pruebe la impresora, cajón y escáner locales e inicie ventas. Mientras tanto, Gómez Palacio y Carranza permanecen en estado **`Pendiente de corte final`** hasta sus cortes escalonados individuales.

### English — Blanco 3-Export Happy Path Summary
Run **`Empezar-POS.bat -StatusJson`** (strictly read-only), then launch **`Empezar-POS.bat`** -> **`1) Configurar Blanco`**. Only the 3 store exports (`.fdb`/`.fbk`/`.zip`) are required; the `codigos` label archive is **optional**, and no hardware profile, manual repeated DB URL, removable media, or prepared satellite PC is needed. After unified `inspect --catalog-cleanup` and single owner approval (`approval-manifest.json`), an interrupted pre-apply run resumes via **`Continuar con la migración aprobada (S/N)`**. PostgreSQL credentials are validated with noninteractive `psql` before being saved to DPAPI (`C:\POS\keys\master-db.dpapi`; pass **`-ResetDbUrl`** to re-prompt) and are never forwarded on UAC elevation (`-ElevatedSetup -DesktopSid <sid>` elevates once and exits `42` so `installer\*.exe` runs in the original user context). Blanco's seed is written to `C:\POS\state\Blanco\seed.sqlite3` + `sha256.txt`, letting Blanco start selling immediately while satellites stay **`Pendiente de corte final`**.

---

## 4. Servidor Master, Respaldos Cifrados, Custodia de Llave y Recuperación / Master Server, Backups, Key Escrow & Recovery

### Español — Servicio, Firewall, Respaldos y Custodia Independiente de Llave
1. **Servicio y red (`setup-master-production.ps1` / respaldo `3-Instalar-Servidor-Master.bat`):**
   - Instala `C:\POS\bin\master-server.exe`, ejecuta `--bootstrap-admin` y registra el servicio Windows **`PosMasterServer`** (`install-windows-service.ps1` con `New-Service` entrecomillado y `REG_MULTI_SZ` `Environment`).
   - Abre los puertos **TCP `8080` y `8443`** en el Firewall de Windows.
   - Verifique `Invoke-RestMethod http://127.0.0.1:8080/health`.
2. **Respaldos cifrados fuera de la PC:**
   - Genera `C:\POS\keys\backup-age-key.txt` (si no existe) y programa la tarea diaria **`PosMasterServer-DailyBackup`** a las **`02:30`** con recuperación automática (`-AtLogOn` para `-BackupTaskUser` y `-StartWhenAvailable`).
   - `backup.ps1` comprime y cifra (`pg_dump` -> `zstd` -> `age` + `.sha256` + `.manifest.json`), copia a Google Drive (`POS-Backups`), aplica retención de 30 días y escribe atómicamente **`C:\POS\backups\last-backup-status.json`**.
   - `Empezar-POS.bat -StatusJson` lee `last-backup-status.json` y el historial de la tarea para alertar `failed` o `missed_user_signed_out`.
3. **Custodia independiente y segura de `C:\POS\keys\backup-age-key.txt` (OBLIGATORIA):**
   - Sin este archivo nadie puede descifrar los respaldos fuera del equipo.
   - **No guarde la llave junto a los respaldos ni la pegue en chats.** Guárdela en al menos **dos custodias independientes fuera de la PC**:
     1. **Copia impresa o manuscrita con doble verificación** de `AGE-SECRET-KEY-1...` en sobre sellado dentro de caja fuerte / domicilio del dueño fuera de la tienda.
     2. **Bóveda cifrada de contraseñas independiente** (cuenta distinta de la cuenta de Google Drive usada para respaldos) con acceso controlado por el dueño.
4. **Verificación de respaldo y prueba de restauración:**
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File C:\POS\scripts\backup.ps1
   powershell -NoProfile -ExecutionPolicy Bypass -File C:\POS\scripts\verify-backup.ps1 `
     -ArchivePath "C:\POS\backups\pos_master_<TIMESTAMP>.dump.zst.age" `
     -AgeIdentityFile "C:\POS\keys\backup-age-key.txt"
   ```
   Para ensayar restauración completa sin afectar producción, use `C:\POS\scripts\restore.ps1` apuntando a una base temporal (ej. `pos_restore_test`) y confírmela antes de borrar la base de prueba.

### Español — Recuperación ante Interrupción en Blanco (`Continuar configuración de Blanco`)
Si la instalación de Blanco se interrumpió durante o justo después de aplicar (`apply_state` en `started` o `interrupted`, o servicio aún sin verificar):
1. Ejecute **`Empezar-POS.bat -StatusJson`** (`cutover-status.ps1` nunca modifica estado).
2. Internamente `Get-ImportEvidence` cruza el comprobante en PostgreSQL con el plan aprobado:
   - **Evidencia consistente:** `Empezar-POS.bat` muestra la acción **`Continuar configuración de Blanco`**. Al continuar, ejecuta `setup-master-production.ps1 -BackupOnly` y `-RestoreExports` solo si faltan artefactos, completa el servicio y la inscripción de Blanco **sin volver a aplicar la migración ni duplicar datos**.
   - **Evidencia conflictiva o incompleta:** se levanta el bloqueador de solo lectura **`APPLY_INTERRUPTED`**. Deténgase, no fuerce una segunda migración ni borre PostgreSQL; revise registros y estado de `pos_master` con soporte antes de continuar.

### English — Server, Backups, Independent Key Escrow & Interrupted Recovery
- `setup-master-production.ps1` installs `PosMasterServer`, opens Windows Firewall **TCP `8080` and `8443`**, generates `C:\POS\keys\backup-age-key.txt`, and schedules daily `02:30` encrypted off-machine backups (`backup.ps1` -> `zstd` + `age`, updating `C:\POS\backups\last-backup-status.json`).
- **Independent secure key escrow:** Keep `C:\POS\keys\backup-age-key.txt` off-machine in at least two independent custody locations separate from the backup storage account (e.g., sealed paper copy in an off-site safe + owner-controlled encrypted password vault). Verify backups with `verify-backup.ps1` and test `restore.ps1` against a temporary database.
- **Interrupted Blanco recovery:** `cutover-status.ps1` is strictly read-only. When `apply_state` is `started`/`interrupted` (or the service is unverified), `Get-ImportEvidence` cross-checks the PostgreSQL receipt against the approved plan: if proven, **`Continuar configuración de Blanco`** finishes setup (running `setup-master-production.ps1 -BackupOnly` / `-RestoreExports` as needed) without double-applying; conflicting evidence triggers read-only blocker **`APPLY_INTERRUPTED`**.

---

## 5. Dos Cortes Escalonados Independientes (`Gómez Palacio` y `Carranza`) / Two Separate Staggered Final Cutovers

Realice este procedimiento **una sucursal a la vez** (primero **Gómez Palacio (`store2`)** en su fecha de cierre y después **Carranza (`store3`)** en su fecha de cierre). Blanco continúa operando normalmente.

### Español — Paso a Paso por Sucursal
1. **Cerrar caja legada de la sucursal:** Al terminar la jornada en la sucursal elegida (`store2` o `store3`), realice el último corte en *Abarrotes PDV*, ciérrelo y genere su exportación final (`.fdb`, `.fbk` o `.zip`).
2. **Abrir incorporación en Blanco:** En la PC **Blanco**, ejecute **`Empezar-POS.bat`** -> **`4) Incorporar sucursal desde Blanco`** (o doble clic en **`Opcional-Actualizar-Sucursal-Rezagada.bat`**, equivalente a `start-pos-cutover.ps1 -IncludeBranch` -> `reconcile-staggered-store.ps1`).
   - El flujo activa **`tailscale.exe serve --bg --https=443 http://127.0.0.1:8091`** y muestra el nombre privado HTTPS **`*.ts.net`** de Blanco.
3. **Transferencia privada por Tailscale a la bandeja de entrada:** Transfiera la exportación final de la sucursal por la red privada Tailscale hacia Blanco en la carpeta correspondiente:
   - Gómez Palacio (`store2`): **`C:\POS\inbox\store2\`**
   - Carranza (`store3`): **`C:\POS\inbox\store3\`**
4. **Vista previa por día sin cambios (`--dry-run`) y puerta de varianza cero:**
   - Blanco ejecuta **`fdb-migrator.exe reconcile-store --dry-run --postgres-url-stdin`** (transacción de solo rollback) generando una vista previa día por día de ventas, existencias, pagos y apartados ocurridos desde la instantánea inicial.
   - **Puerta obligatoria de cero varianza inexplicada (*zero unexplained variance gate*):** si existe cualquier diferencia no explicada, el flujo bloquea la aplicación hasta aclararla.
   - Con varianza cero confirmada por el dueño, confirme escribiendo exactamente **`<store_code> <last_corte>`** (ej. `store2 <ultimo_corte>`).
5. **Aplicación y código de emparejamiento de un solo uso:**
   - Al confirmar, se aplica la reconciliación en PostgreSQL y se genera la semilla final en **`C:\POS\enrollment\<code>\pos-<code>.db`**.
   - Se ejecuta **`master-server.exe --issue-pairing <code> <64-hex-sessionId> <seed> <credentials>`**, que emite un **código de emparejamiento temporal de un solo uso** servido exclusivamente por **Tailscale HTTPS privado** (`https://<dns>`).
6. **Inscripción en la PC de la sucursal (sin perfil previo de hardware):**
   - En la PC de **Gómez Palacio** (opción `2) Gómez Palacio`) o **Carranza** (opción `3) Carranza`), ejecute **`Empezar-POS.bat`** desde `C:\POS-Kit\`.
   - Ingrese el origen privado de Blanco (`https://<dns>`) y el código de emparejamiento de un solo uso. El asistente guarda **`C:\POS\state\enrollment-origin.txt`** (`https://<dns>`), descarga y verifica la semilla y credenciales de esa sucursal **sin requerir ningún perfil de hardware**, e instala `POS Boutique` (en el contexto del usuario original vía código de salida `42` si hubo elevación).
7. **Descubrimiento local de hardware después de inscribir:**
   - Abra `POS Boutique` en la sucursal, inicie sesión en línea y, dentro de **F6 Configuración**, descubra y pruebe localmente la impresora térmica ESC/POS, la apertura de cajón y el escáner de códigos de barras.
8. **Repetir para la tercera sucursal:** En su fecha de corte, repita los pasos 1–7 para la sucursal restante (`store3` Carranza en `C:\POS\inbox\store3\`).

### English — Staggered Branch Cutover Summary (Run Separately for `store2` & `store3`)
1. Close legacy *Abarrotes PDV* on the target branch and export its final `.fdb`/`.fbk`/`.zip`.
2. On Blanco, launch **`Empezar-POS.bat`** -> **`4) Incorporar sucursal desde Blanco`** (or **`Opcional-Actualizar-Sucursal-Rezagada.bat`**, invoking `-IncludeBranch` / `reconcile-staggered-store.ps1`). This runs **`tailscale.exe serve --bg --https=443 http://127.0.0.1:8091`** and displays Blanco's `*.ts.net` hostname.
3. Transfer the branch's final export privately over Tailscale into **`C:\POS\inbox\store2\`** (Gómez Palacio) or **`C:\POS\inbox\store3\`** (Carranza).
4. Review the rollback-only per-day preview from **`fdb-migrator.exe reconcile-store --dry-run --postgres-url-stdin`**. The **zero unexplained variance gate** must pass; confirm by entering **`<store_code> <last_corte>`**.
5. Apply generates **`C:\POS\enrollment\<code>\pos-<code>.db`**, and **`master-server.exe --issue-pairing <code> <64-hex-sessionId> <seed> <credentials>`** issues a **short-lived single-use pairing code** over private Tailscale HTTPS.
6. On the branch PC, run **`Empezar-POS.bat`** (`2` or `3`), write **`C:\POS\state\enrollment-origin.txt`** (`https://<dns>`), enroll without any hardware profile, install `POS Boutique`, and discover/test local printer, cash drawer, and barcode scanner **locally after enrollment**.

---

## 6. Operación de `POS Boutique`, Protocolo v2 y Sesión Offline / Runtime, Protocol v2 & Offline Policy

### Español
1. **Instalación y apertura:** El instalador NSIS (`installer\*.exe`) se ejecuta en el perfil de usuario estándar (sin copiar manualmente a `%APPDATA%` ni crear directorios a mano). Una base operativa queda cerrada a reemplazos.
2. **Orden de actualización a protocolo v2 (`HTTP 426 Upgrade Required`):**
   - Actualice **primero** `master-server.exe` en Blanco (incluyendo migraciones PostgreSQL de `sync_events`, `disputed_events` y cuentas de cajero).
   - Actualice **después** `POS Boutique` en las 3 PCs. Cualquier cliente con `protocol_version < 2` recibe **HTTP `426 Upgrade Required`**.
3. **Revisión de cuentas antes de cambiar política de permisos:** Drene o inventaríe eventos pendientes; el administrador confirma por cuenta cuáles adoptan el perfil estándar de cajero y cuáles conservan permisos personalizados, y resuelve con el dueño las cuentas administrativas parciales.
4. **Concesión (*lease*) offline de 24 h, reloj y cuarentena:**
   - Cada sucursal opera sin conexión con una concesión de **24 h** a prueba de fallos (*fail-closed*) ante vencimiento, revocación o retroceso del reloj (`cashier_clock` monótono).
   - Sin conexión se permiten ventas, consultas locales necesarias, clientes y apartados según permisos. Cambios, historial, corte, reportes, reimpresión, configuración de impresora y administración requieren autorización en línea.
   - Eventos con permiso revocado, versión obsoleta o firma inválida entran en cuarentena en **`disputed_events`** para conciliación administrativa sin pérdida de datos.

### English
- Run the NSIS `.exe` installer in the normal user session (operational databases are closed to replacement).
- **Protocol v2 upgrade order:** Upgrade `master-server.exe` on Blanco **first**, then `POS Boutique` on all stores; older clients sending `protocol_version < 2` receive **HTTP `426 Upgrade Required`**. Drain queued events and review legacy cashier/partial-admin grants with the owner before policy upgrades.
- **Offline lease & quarantine:** 24 h fail-closed offline lease with revocation and monotonic `cashier_clock` checks. Offline sessions allow sales, local lookups, clients, and layaways per grants; exchanges, history, closeout, reports, reprints, printer settings, and admin actions require online authorization. Unauthorized/revoked sync events are quarantined in `disputed_events`.

---

## 7. Verificación Día 1 y Reversión / Day-1 Verification Checklist & Rollback

### Español — Verificación Día 1 (Blanco primero, luego cada sucursal al incorporarse)
Barra principal: `F1 Venta` · `F2 Clientes` · `F3 Productos` · `F4 Inventario` · `F5 Corte` · `F6 Configuración` · `F7 Historial` · `Cobrar`. En Venta: `F9 Cambio`, `F10 Reimprimir` (con permiso), `F12 Cobrar`. `Delete` quita la línea seleccionada y `Escape` cierra el modal.

- [ ] **Venta con código de barras (`F1 Venta` -> `F12 Cobrar`):** Escanear prenda, validar datos y cobrar.
- [ ] **Impresión ESC/POS y cajón (descubiertos localmente en `F6 Configuración`):** Ticket legible con acentos/`ñ`, apertura automática de cajón y reimpresión con `F10` (con permiso).
- [ ] **Modo offline y reconexión (al incorporar sucursal):** Desconectar Tailscale, registrar 1 venta, reconectar, confirmar drenaje a Blanco (automático o **Sincronizar Ahora** en `F6 Configuración`).
- [ ] **Precios bidireccionales (`F3 Productos`):** Ajustar precio de prueba, sincronizar y validar reflejo entre tiendas (restaurar precio real después).
- [ ] **Permisos compartidos e inventario (`F4 Inventario`):** Validar ajuste con cajero autorizado y bloqueo/cuarentena (`disputed_events`) cuando falta o se revoca el permiso.
- [ ] **Apartado migrado (`F2 Clientes`):** Liquidar un apartado con `stock_already_deducted = true` no vuelve a descontar inventario y elimina el registro del cliente si no quedan apartados abiertos.
- [ ] **Respaldo cifrado y custodia de llave:** Confirmar `C:\POS\backups\last-backup-status.json` en `ok`, ejecutar `verify-backup.ps1` con `C:\POS\keys\backup-age-key.txt`, comprobar sincronización fuera de la PC (`POS-Backups`) y verificar que la llave está en custodia independiente segura.

### Español — Reversión de Emergencia (Rollback a *Abarrotes PDV*)
1. Cerrar `POS Boutique` en las PCs activas.
2. En Blanco (PowerShell como Administrador):
   ```powershell
   Stop-Service PosMasterServer
   ```
3. Los archivos originales `PDVDATA.FDB` **nunca fueron modificados**. Reinicie el servicio Firebird legado si se detuvo y reabra *Abarrotes PDV*.
4. Conserve los tickets emitidos en `POS Boutique` para conciliarlos y mantenga `C:\POS\backups\` y `C:\POS\migration\` para diagnóstico.

### English — Day-1 Checklist & Rollback Summary
- [ ] Verify barcode sale (`F1` -> `F12`), locally discovered ESC/POS printer + drawer + `F10` reprint, `F7` history, offline sale + Tailscale reconnect sync, bidirectional price sync (`F3`), shared cashier grants (`F4` / `disputed_events`), and migrated layaway payoff (`F2`, `stock_already_deducted = true`).
- [ ] Verify `last-backup-status.json` is `ok`, run `verify-backup.ps1` (and optional `restore.ps1` drill), confirm off-machine sync, and confirm independent secure escrow of `C:\POS\keys\backup-age-key.txt`.
- **Rollback:** Close `POS Boutique`, run `Stop-Service PosMasterServer` on Blanco, restart legacy Firebird if stopped, reopen *Abarrotes PDV* against untouched original `PDVDATA.FDB` files, and reconcile any new receipts.

---

## 8. Compatibilidad VM Windows 10 Enterprise LTSC 2021 / VM Compatibility & Hardware Status

- **Flujos sin hardware verificados en VM Windows 10 Enterprise LTSC 2021 (`clean-base`):** CRT estático `+crt-static` sin VC++ Redistributable, paquete Firebird 2.5.9 Win32 de 13 archivos (`fbclient.dll` + VC80 CRT), detección fuera de `PATH` de PostgreSQL 18 y `C:\POS\tools\bin`, credenciales DPAPI (`master-db.dpapi`), elevación UAC única (`-ElevatedSetup -DesktopSid` / salida `42`), servicio `PosMasterServer` (`New-Service` entrecomillado + `REG_MULTI_SZ` `Environment`), respaldos cifrados con `backup.ps1`/`verify-backup.ps1` y corte escalonado por Tailscale HTTPS.
- **Hardware físico / Physical hardware:** Impresora térmica ESC/POS, cajón de dinero y escáner de códigos de barras permanecen **pendientes (UNKNOWN)** hasta probarse directamente en las PCs reales de cada sucursal después de la inscripción.

---

## 9. Guía de Actualizaciones en Producción (Bilingüe) / Production Update Operator Guide

> **Aviso de candidato vs. producción / Candidate vs. Production Notice:** El prerelease **`rolling`** es **solo candidato de prueba** (`updater_signed: false` hasta aprovisionar llaves de firma en GitHub Secrets). La promoción permanente a un release versionado (`vX.Y.Z`) y el despliegue en **Blanco** en vivo requieren **autorización separada**.

### 1. Primera instalación o actualización única de PCs existentes / First-install or One-Time Upgrade (`Actualizar-POS-Existente.bat`)
- **Español:** En una PC que ya tiene `POS Boutique` instalado, cierre la ventana del POS, inicie sesión con la **misma cuenta de Windows** que usa el POS (estándar o administrador) y ejecute **`Actualizar-POS-Existente.bat`**. El script valida usuario, cierre del proceso y versión esperada, conserva base de datos SQLite, configuración, credenciales y accesos directos, y no ejecuta migración ni alta de tienda. Para instalaciones nuevas use **`Empezar-POS.bat`** (§3 / §5).
- **English:** On a PC with `POS Boutique` already installed, close the POS window, sign in as the **same Windows account** running POS, and launch **`Actualizar-POS-Existente.bat`**. It enforces user, closed-process, and expected-version guards while preserving SQLite data, settings, credentials, and shortcuts (no migration/enrollment). For fresh installs use **`Empezar-POS.bat`** (§3 / §5).

### 2. Publicación rutinaria de actualizaciones / Routine Update Publication (`Publicar-Actualizacion-POS.bat`)
- **Español:** En **Blanco**, con un `POS-Production-Kit.zip` **firmado** (`updater_signed: true`) y verificado, ejecute **`Publicar-Actualizacion-POS.bat`**. El script valida firma Ed25519/minisign, rechaza downgrades y conflictos de versión, copia el instalador a `C:\POS\updater\`, actualiza `releases.json` y realiza una sonda TLS 1.2+ de disponibilidad (`probe_ok: true` confirma disponibilidad en el servidor, no instalación ya completada en cada caja). Si `master_upgrade_needed` es `true`, actualice primero el servidor Master (punto 4).
- **English:** On **Blanco**, using a **signed** and verified `POS-Production-Kit.zip` (`updater_signed: true`), run **`Publicar-Actualizacion-POS.bat`**. It checks Ed25519/minisign signatures, blocks downgrades and version conflicts, stages installers in `C:\POS\updater\`, updates `releases.json`, and probes TLS 1.2+ availability (`probe_ok: true` confirms server availability, not installation on each till). If `master_upgrade_needed` is `true`, upgrade Master first (item 4).

### 3. Pausar o reanudar la distribución / Pause or Resume Distribution (`Pausar-Distribucion-POS.bat`)
- **Español:** Ejecute **`Pausar-Distribucion-POS.bat`** para detener temporalmente la entrega a las cajas (el endpoint de chequeo responde `204` y las descargas responden `503`) sin borrar instaladores ni afectar ventas locales; vuelva a ejecutarlo para reanudar cuando esté listo.
- **English:** Run **`Pausar-Distribucion-POS.bat`** to temporarily halt rollout (update checks return `204` and downloads return `503`) without deleting staged installers or interrupting local sales; re-run it to resume when ready.

### 4. Mantenimiento del servidor Master / Master Server Maintenance (`Actualizar-Servidor-Master.bat`)
- **Español:** Cuando una actualización requiera nuevo `master-server.exe` o cambios de esquema, ejecute **`Actualizar-Servidor-Master.bat`** en **Blanco**. El script exige respaldo verificado reciente (`last-backup-status.json`), valida compatibilidad de esquema (bloquea esquemas incompatibles con salida `6`), preserva el servicio `PosMasterServer`, variables `REG_MULTI_SZ`, llaves DPAPI/`age` y la tarea programada diaria.
- **English:** When a release requires a newer `master-server.exe` or schema change, run **`Actualizar-Servidor-Master.bat`** on **Blanco**. It enforces a recent verified backup (`last-backup-status.json`), validates schema compatibility (blocking breaking schemas with exit `6`), and preserves the `PosMasterServer` service, `REG_MULTI_SZ` environment, DPAPI/`age` keys, and daily backup task.

### 5. Reparación ante instalación interrumpida / Interrupted-Install Repair (`Configuración -> Reparar instalación`)
- **Español:** Si una actualización en caja se interrumpió o el archivo descargado quedó dañado, abra **`POS Boutique` -> `F6 Configuración` -> `Reparar instalación`** (o vuelva a ejecutar **`Actualizar-POS-Existente.bat`** / el instalador NSIS del kit verificado como respaldo offline) sin tocar la base de datos ni las credenciales existentes.
- **English:** If a till update was interrupted or left a damaged download, open **`POS Boutique` -> `F6 Configuración` -> `Reparar instalación`** (or re-run **`Actualizar-POS-Existente.bat`** / the verified kit's NSIS installer as an offline fallback) without touching existing data or credentials.
