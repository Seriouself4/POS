# Instalar POS Boutique con un agente de Windows

Guía para desplegar **Blanco** de inmediato con las 3 exportaciones legadas (sin medios extraíbles ni perfiles previos de hardware) e incorporar después a **Gómez Palacio** y **Carranza** en **dos cortes escalonados independientes** por Tailscale HTTPS privado. Si una caja ya vende en producción en POS Boutique, detente y no la sobrescribas.

## Para quien está en la tienda

**Adjunta esta guía al agente de cada PC y pega el mismo mensaje cada vez que vuelvas.** Si el agente ve el repositorio, dale `docs/agent-aided-cutover.md`; en una PC sin repositorio, usa el archivo `agent-aided-cutover.md` incluido dentro de `C:\POS-Kit\`.

> Ayúdame a instalar POS Boutique siguiendo esta guía. Pregúntame en qué tienda estoy y revisa qué sigue en esta PC con `Empezar-POS.bat -StatusJson` (solo lectura). Dime una sola acción a la vez, en español. Solo necesito abrir `Empezar-POS.bat` y elegir mi opción — no me pidas escribir comandos, rutas, URLs repetidas ni editar archivos CSV. Yo inicio sesión, escribo contraseñas en Windows, apruebo UAC, pruebo el equipo físico y confirmo las decisiones del dueño. No apliques la migración, no reconcilies sucursales ni abras ventas sin autorización explícita del dueño.

| Momento | Lo que te toca |
|---|---|
| 1. Arranque en Blanco | Ten listas las 3 exportaciones legadas (el archivo de etiquetas es opcional). Abre `Empezar-POS.bat`, elige `1) Configurar Blanco`, revisa la tabla con el dueño, aprueba una sola vez, resguarda la llave de respaldos en custodia independiente fuera de la PC y prueba impresora, cajón y escáner en Blanco. **Blanco empieza a vender de inmediato**; las otras dos sucursales quedan en `Pendiente de corte final`. |
| 2. Corte de Gómez Palacio (`store2`) | Al cerrar la caja legada de Gómez Palacio, envía su exportación final por Tailscale a Blanco. En Blanco abre `Empezar-POS.bat` -> `4) Incorporar sucursal desde Blanco`, revisa la vista previa con varianza cero y obtén el código temporal de un solo uso. En Gómez Palacio abre `Empezar-POS.bat` -> `2) Gómez Palacio`, ingresa el código, abre POS Boutique y prueba impresora, cajón y escáner locales. |
| 3. Corte de Carranza (`store3`) | En la fecha elegida para Carranza, repite el mismo proceso con su exportación final y la opción `3) Carranza`. |

**Nunca pegues contraseñas, llaves, bases ni datos de clientes en el chat.** Las pruebas físicas (escáner, ticket ESC/POS y cajón) siguen pendientes hasta observarse en la PC real de cada tienda.

---

## Instrucciones para el agente

Trabaja localmente. **Primero** ejecuta en solo lectura `Empezar-POS.bat -StatusJson` (`cutover-status.ps1`, estrictamente de solo lectura) desde la raíz de `C:\POS-Kit\` para conocer la etapa exacta, requisitos detectados, alertas de respaldo o bloqueadores. Confirma la tienda física con la persona; no deduzcas el rol del nombre de Windows.

- **Menú de `Empezar-POS.bat` (`start-pos-cutover.ps1`):** `1) Configurar Blanco`, `2) Gómez Palacio`, `3) Carranza`, `4) Incorporar sucursal desde Blanco` (`-IncludeBranch`, también en `Opcional-Actualizar-Sucursal-Rezagada.bat`).
- **Parámetros útiles:** `-StatusJson`, `-StoreCode`, `-WorkDir` (`C:\POS`), `-ResetDbUrl`, `-IncludeBranch`, `-NonInteractive`, `-DryRun`.
- **Respaldos de soporte técnico:** `2-Preparar-Migracion-3-Tiendas.bat` y `3-Instalar-Servidor-Master.bat` solo si soporte los indica.
- No apruebes UAC, avisos de seguridad, cuentas ni decisiones comerciales en nombre de la persona.

| Tienda | Código | Rol | Bandeja en Blanco (corte escalonado) | Semilla final |
|---|---|---|---|---|
| Blanco | `master` | `master` | *(arranque inicial con 3 exportaciones)* | `C:\POS\state\Blanco\seed.sqlite3` |
| Gómez Palacio | `store2` | `satellite` | `C:\POS\inbox\store2\` | `C:\POS\enrollment\store2\pos-store2.db` |
| Carranza | `store3` | `satellite` | `C:\POS\inbox\store3\` | `C:\POS\enrollment\store3\pos-store3.db` |

### 1. Verificar kit promovido y prerrequisitos (sin `POS-LocalTest.zip`)

- **Solo versión promovida (`vX.Y.Z`):** `rolling` es únicamente candidato de prueba; no despliegues `rolling` en producción sin promoción versionada explícita. No publiques releases.
- Descarga en una carpeta nueva únicamente los **3 archivos de producción** (`POS-Production-Kit.zip`, `build-info.json`, `SHA256SUMS.txt` — no hace falta descargar `POS-LocalTest.zip`) y valídalos antes de extraer con `python3 tools/ci/verify_production_kit.py <dir> --commit <40-hex> --run-id <digits> --checksums-sha256 <64-hex>` o `Get-FileHash` en PowerShell (ver §1 de [la guía técnica](cutover-runbook.md)). Confirma que `commit_sha` de `build-info.json` y `kit-metadata.json` coincidan con `vX.Y.Z`.
- Extrae `POS-Production-Kit.zip` en `C:\POS-Kit\` (verifica `Empezar-POS.bat`, `kit-metadata.json`, `agent-aided-cutover.md` e `installer\`). Conserva el kit de la versión anterior.
- **Prerrequisitos en Blanco:** Tailscale activo en la tailnet del negocio (`tailscale status`), PostgreSQL 18 (o 16/17) x64 en puerto `5432` (detectado automáticamente fuera de `PATH` en `C:\Program Files\PostgreSQL\18\bin`), `zstd.exe`/`age.exe`/`age-keygen.exe` en `C:\POS\tools\bin` o `PATH`, destino fuera de la PC (`G:\Mi unidad\POS-Backups` o `G:\My Drive\POS-Backups`) y los 13 archivos Firebird 2.5.9 Win32 (`fbembed\` y `fdb-migrator-win32\`). Si falta algo, consulta §§0–2 de [la guía técnica](cutover-runbook.md).

### 2. Arranque de Blanco con 3 exportaciones y recuperación segura

1. **Solo 3 exportaciones requeridas:** Blanco, Gómez Palacio y Carranza (`.fdb`, `.fbk` o `.zip`). El archivo/carpeta de etiquetas (`codigos`) es **opcional** y nunca se modifica el original. No se requieren perfiles previos de hardware, medios extraíbles ni preparar antes las PCs de las otras dos sucursales.
2. Ejecuta **`Empezar-POS.bat`** -> **`1) Configurar Blanco`**. El asistente corre `fdb-migrator.exe inspect --catalog-cleanup` y muestra la tabla unificada de 3 tiendas (`audit-summary.json`, `product-outcomes.csv`, `cleanup-review.csv`).
3. **Pausa ante el dueño:** revisa la tabla sin editar CSVs a mano (cambios heredados en `layaway-review.csv`/`product-merges.csv` o `cleanup-approved.csv` inesperado son rechazados). El dueño aprueba una sola vez (`approval-manifest.json` vinculado por SHA-256 a `plan-manifest.json`; los apartados migrados conservan `stock_already_deducted = true`).
4. **Reanudación de plan aprobado:** si el proceso se pausó tras aprobar y las entradas siguen intactas, al relanzar aparecerá **`Continuar con la migración aprobada (S/N)`** para aplicar sin repetir la inspección.
5. **Credencial DPAPI y UAC:** la contraseña/URL de PostgreSQL se valida con `psql` no interactivo antes de cifrarse en `C:\POS\keys\master-db.dpapi` (usa `-ResetDbUrl` solo si necesitas reemplazarla; nunca la pegues en el chat ni en argumentos CLI). El flujo solicita **una sola elevación UAC** (`-ElevatedSetup -DesktopSid <sid>`, sin reenviar secretos) y devuelve código `42` para correr `installer\*.exe` en la sesión de usuario original.
6. **Recuperación ante interrupción en Blanco:** si `Empezar-POS.bat -StatusJson` detecta `apply_state` en `started`/`interrupted` o servicio sin verificar, `Get-ImportEvidence` valida el comprobante de PostgreSQL contra el plan aprobado:
   - Si coincide, elige **`Continuar configuración de Blanco`** (completa servicio, `-BackupOnly`/`-RestoreExports` si faltan e inscripción sin doble aplicación).
   - Si aparece el bloqueador de solo lectura **`APPLY_INTERRUPTED`**, detente y escala; nunca re-apliques ni borres PostgreSQL por tu cuenta.
7. Confirma `C:\POS\state\Blanco\seed.sqlite3` + `sha256.txt`, abre **POS Boutique** en Blanco, verifica inicio de sesión y prueba localmente impresora, cajón y escáner. Blanco ya puede vender; Gómez Palacio y Carranza quedan en **`Pendiente de corte final`**.

### 3. Servidor, respaldos cifrados y custodia independiente de la llave

- Comprueba `Get-Service PosMasterServer`, puertos de Firewall TCP `8080`/`8443` y `http://127.0.0.1:8080/health`.
- **Custodia independiente y segura de `C:\POS\keys\backup-age-key.txt`:** **nunca leas, imprimas en pantalla ni pegues esta llave en el chat.** Confirma con el dueño que quedó resguardada fuera de la PC y separada de la cuenta de respaldos (por ejemplo, copia impresa en sobre sellado en caja fuerte fuera de la tienda y/o bóveda cifrada independiente).
- Verifica respaldo fuera del equipo (`C:\POS\backups\last-backup-status.json` en `ok`, sin alertas `failed` ni `missed_user_signed_out` en `-StatusJson`) y ejecuta la comprobación local (más ensayo opcional con `restore.ps1` en base temporal):

```powershell
& C:\POS\scripts\verify-backup.ps1 -ArchivePath "<ruta del .dump.zst.age>" -AgeIdentityFile C:\POS\keys\backup-age-key.txt
```

### 4. Incorporar Gómez Palacio y Carranza (dos cortes escalonados independientes)

Repite este ciclo **por separado** para **Gómez Palacio (`store2`)** y luego para **Carranza (`store3`)** el día de su corte final:

1. Cierra *Abarrotes PDV* en la sucursal elegida tras su último corte y genera su exportación final (`.fdb`, `.fbk` o `.zip`).
2. En **Blanco**, abre **`Empezar-POS.bat`** -> **`4) Incorporar sucursal desde Blanco`** (o **`Opcional-Actualizar-Sucursal-Rezagada.bat`**). El script habilita `tailscale.exe serve --bg --https=443 http://127.0.0.1:8091` y muestra el nombre `*.ts.net` de Blanco.
3. Transfiere la exportación final por red privada Tailscale a **`C:\POS\inbox\store2\`** (Gómez Palacio) o **`C:\POS\inbox\store3\`** (Carranza) en Blanco.
4. Revisa con el dueño la vista previa día por día sin cambios (`fdb-migrator.exe reconcile-store --dry-run --postgres-url-stdin`). Debe cumplirse la **puerta de cero varianza inexplicada**; solo tras aprobarla, confirma escribiendo **`<store_code> <last_corte>`**.
5. Al aplicar se genera `C:\POS\enrollment\<code>\pos-<code>.db` y `master-server.exe --issue-pairing` emite un **código de emparejamiento temporal de un solo uso** servido por Tailscale HTTPS privado.
6. En la **PC de la sucursal** (con Tailscale conectado y `POS-Production-Kit.zip` verificado en `C:\POS-Kit\`), ejecuta **`Empezar-POS.bat`** -> **`2) Gómez Palacio`** o **`3) Carranza`**. El asistente guarda `C:\POS\state\enrollment-origin.txt` (`https://<dns>`), inscribe la sucursal con el código temporal **sin perfil de hardware** e instala `POS Boutique`.
7. Abre **POS Boutique** en la sucursal, confirma inicio de sesión y sincronización en **F6 Configuración**, y descubre/prueba **localmente después de la inscripción** la impresora ESC/POS, el cajón de dinero y el escáner de códigos de barras.

---

### Entrega y contingencia

- **Entrega al dueño** un renglón por PC con: tienda, versión `vX.Y.Z`, `commit_sha`, SHA-256 de `POS-Production-Kit.zip`, hora, estado (`Listo` o `Pendiente de corte final`), pruebas físicas pendientes (escáner, cajón, ticket) y respaldo comprobado (`last-backup-status.json` en `ok` + custodia independiente de llave). Sin secretos ni datos personales.
- **Si ocurre un incidente bloqueante:** pausa las cajas afectadas, conserva bases, colas, respaldos y tickets, y sigue el plan de reversión de §7 de [la guía técnica](cutover-runbook.md) solo con autorización del dueño. Nunca repitas la migración, borres bases ni bajes de versión automáticamente.
