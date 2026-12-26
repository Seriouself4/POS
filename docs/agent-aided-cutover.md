# Instalar POS Boutique con un agente de Windows

Para estrenar las tres cajas el mismo día. Empieza en **Blanco**, prepara las otras dos y vuelve a Blanco para reunir los datos. Si ya venden en POS Boutique o van a cambiar una tienda a la vez, detente. Este procedimiento es para una instalación nueva.

## Para quien está en la tienda

**Adjunta esta guía al agente de cada PC y pega el mismo mensaje cada vez que vuelvas.** Si el agente ve el repositorio, basta con darle la ruta `docs/agent-aided-cutover.md`. En un equipo sin acceso al repositorio lleva también la guía y los archivos de la versión aprobada en una USB segura.

> Ayúdame a instalar POS Boutique siguiendo esta guía. Pregúntame en qué tienda estoy y revisa qué sigue en esta PC con `Empezar-POS.bat -StatusJson` (solo lectura). Dime una sola acción a la vez, en español. Solo necesito elegir mi tienda y abrir `Empezar-POS.bat` — no me pidas escribir comandos, rutas, URLs ni editar archivos CSV. Yo inicio sesión, escribo las contraseñas en Windows, pruebo el equipo físico y confirmo las decisiones del dueño. Antes de cambiar el sistema, explícame qué vas a instalar. No apliques la migración ni abras ventas sin autorización del dueño. Si falta algo de otra tienda, dime exactamente qué llevar y a dónde.

| Momento | Lo que te toca |
|---|---|
| Antes de cerrar | Abre `Empezar-POS.bat`, elige tu tienda, inicia sesión cuando Windows lo pida y prueba escáner, ticket y cajón. |
| Al cerrar las tres cajas | Confirma la última venta, cierra el sistema anterior y usa la misma USB de cierre en Gómez Palacio y Carranza. Cuando veas **«Lleva esta USB a Blanco»**, lleva esa sola USB a Blanco y espera. |
| En Blanco | El dueño revisa las 3 tiendas juntas en una sola tabla, confirma que no hubo ventas tras el cierre, aprueba una sola vez y guarda la llave de respaldos fuera de la PC. |
| De vuelta en cada caja | Lleva solo su paquete, abre POS Boutique, acepta el paquete verificado con un clic y espera **«Listo para abrir»**. |

**Nunca pegues contraseñas, llaves, bases ni archivos de clientes en el chat.** Si el agente solo puede conversar, haz tú los clics que indique. Una prueba física pendiente (escáner, cajón o ticket) sigue pendiente hasta observarse en la PC real.

---

## Instrucciones para el agente

Trabaja localmente. **Primero** ejecuta en solo lectura `Empezar-POS.bat -StatusJson` desde la raíz del kit extraído para leer la etapa exacta, requisitos faltantes, alertas de respaldo y siguiente acción. Confirma la tienda física con la persona; no deduzcas el rol del nombre de Windows. **Una sola acción visible para la persona: abrir `Empezar-POS.bat` y elegir su tienda.** No le pidas escribir comandos, rutas, URLs ni editar CSVs manualmente. Los BAT numerados (`1-`, `2-`, `3-`) quedan solo como respaldo si soporte técnico los indica. No apruebes UAC, avisos de seguridad, acceso a cuentas ni decisiones comerciales en su nombre.

| Tienda | Código | Rol | Base inicial |
|---|---|---|---|
| Blanco | `master` | `master` | `pos-master.db` |
| Gómez Palacio | `store2` | `satellite` | `pos-store2.db` |
| Carranza | `store3` | `satellite` | `pos-store3.db` |

### 1. Preparar antes del cierre y paquete único de USB

- En Blanco verifica una sola vez la versión permanente aprobada y probada en VM. Usa los cuatro archivos del mismo release de `Seriouself4/POS` (`POS-LocalTest.zip`, `POS-Production-Kit.zip`, `build-info.json`, `SHA256SUMS.txt`). Valida SHA-256 con `Get-FileHash` y confirma que `commit_sha` de `build-info.json` y `kit-metadata.json` coincidan con la etiqueta aprobada. Si falta algo o difiere, detente antes de extraer. `rolling` es candidato; no publiques versiones. Conserva el juego verificado y la versión anterior.
- En cada PC confirma Windows 10/11 x64, permisos y espacio. Revalida el ZIP tras el traslado y extrae solo `POS-Production-Kit.zip` en una carpeta nueva. Ubica la raíz por `Empezar-POS.bat`, `kit-metadata.json`, `agent-aided-cutover.md` e `installer\`. Nunca reemplaces una caja operativa.
- Prepara Tailscale en la misma red privada (`tailscale status`; en Blanco `tailscale ip -4`). El asistente conserva una sola URL real `http://<IPv4-Tailscale-de-Blanco>:8080` para las tres PCs; no aceptes URLs de ejemplo.
- **Solo Blanco:** verifica PostgreSQL x64 16 o 18 local en 5432 (`psql`, `pg_dump`, `pg_restore`), `zstd`, `age`, `age-keygen`, Drive conectado con `POS-Backups` escribible y los 13 archivos Firebird Win32 (`fbembed/MANIFEST.txt`). Si `pos_master` ya contiene datos, detente. Consulta §§0–2 de [la guía técnica](cutover-runbook.md) solo si falta algún requisito.
- En cada PC la persona abre **`Empezar-POS.bat`** y elige su tienda (`Blanco`, `Gómez Palacio` o `Carranza`). El asistente prepara el perfil de hardware antes del cierre y, tras el cierre, empaqueta en un solo viaje en la USB lo necesario de esa tienda.
- **Estado de espera en sucursales:** al terminar la captura de cierre de Gómez Palacio o Carranza, `Empezar-POS.bat` muestra **«Lleva esta USB a Blanco»**. Espera en esa tienda sin reabrir el sistema anterior hasta recibir su paquete de retorno.
- **Hardware físico pendiente:** escáner de códigos de barras, impresión de ticket ESC/POS (legible y con acentos/`ñ`) y apertura del cajón quedan **pendientes** hasta observarse y confirmarse en el equipo físico real de cada tienda.

### 2. Revisión unificada y migración en Blanco

1. Espera la confirmación de cierre simultáneo de las tres cajas y la llegada de la USB con los paquetes de **Gómez Palacio** y **Carranza**. Nunca modifiques los originales. Ante dudas, duplicados o ventas posteriores al cierre, detente y reconcilia antes de seguir.
2. En Blanco, **`Empezar-POS.bat`** ejecuta la inspección unificada (`fdb-migrator inspect --catalog-cleanup`) y muestra **una tabla de 3 filas (`Blanco`, `Gómez Palacio`, `Carranza`)** con conteos de `audit-summary.json`, diferencias de existencias de `product-outcomes.csv` y bajas/conflictos de `cleanup-review.csv`.
3. **Pausa ante el dueño.** Revisa esa tabla con el dueño localmente (sin editar `layaway-review.csv`, `product-merges.csv` ni ningún CSV a mano; los cambios heredados y `cleanup-approved.csv` inesperado son rechazados). El dueño confirma explícitamente que **no hubo ventas después del cierre** y da **una sola aprobación**, que queda sellada en `approval-manifest.json` ligada a `plan-manifest.json`. Si hay dudas o excepciones, cancela y escala; cambiar entradas obliga a inspeccionar de nuevo.
4. **Credenciales protegidas con DPAPI:** la conexión de PostgreSQL se introduce una sola vez de forma privada y se guarda cifrada con DPAPI en `C:\POS\keys\master-db.dpapi` (ACL NTFS estricta). No vuelvas a pedir la URL en pasos siguientes ni la pegues en chat, consola o argumentos de línea de comandos (`fdb-migrator` la recibe por `--postgres-url-stdin`).
5. Confirma que se generaron las tres salidas por tienda en `C:\POS\usb-bundles\<código>\` (perfil firmado, base inicial de la tabla, credenciales de tienda e instalador aprobado). Entrega a cada sucursal **solo** su propia carpeta.

### 3. Activar servidor, respaldo en Drive y custodia de la llave en Blanco

`Empezar-POS.bat` (como administrador) reutiliza `C:\POS\keys\master-db.dpapi`, crea el administrador del servidor, registra `PosMasterServer` y programa `PosMasterServer-DailyBackup` a las `02:30` con recuperación automática (`-AtLogOn` + `StartWhenAvailable`) por si la PC estaba apagada o con la sesión de Drive cerrada.

- **Custodia offline sin leer la llave:** al generarse `C:\POS\keys\backup-age-key.txt`, el dueño confirma haberla copiado a una **USB dedicada desconectada** y **en papel fuera de la tienda**. **Nunca leas, imprimas en pantalla ni pegues esa llave en el chat.**
- Comprueba `Get-Service PosMasterServer` en ejecución, `http://127.0.0.1:8080/health` local y `<URL>/health` desde ambas sucursales.
- Verifica la tarea de respaldo en Drive con la sesión de Google Drive activa y revisa `C:\POS\backups\last-backup-status.json` (también reportado por `Empezar-POS.bat -StatusJson`, que alerta `missed_user_signed_out` o `failed`). Comprueba el archivo nuevo localmente:

```powershell
& C:\POS\scripts\verify-backup.ps1 -ArchivePath "<ruta del nuevo .dump.zst.age>" -AgeIdentityFile C:\POS\keys\backup-age-key.txt
```

### 4. Terminar en cada PC y puerta «Listo para abrir»

1. En cada caja, lleva solo su paquete verificado y ejecuta el instalador NSIS aprobado si aún no está instalado.
2. Abre **POS Boutique**. La persona crea el administrador inicial local (si es instalación nueva) y usa el **alta en 1 clic con el paquete verificado** de esa tienda (perfil firmado + base inicial + credenciales). Nunca elijas tienda vacía ni `MOCK`. Si el proceso se interrumpió, reabre con el mismo administrador y continúa desde la etapa visible.
3. Confirma con la persona inicio de sesión en línea, tienda correcta, permisos, sincronización en **F6 Configuración** y una muestra conocida de precios, existencias y apartados. Verifica en físico **escáner, cajón y ticket** si aún aparecen como pendientes.
4. **Puerta «Listo para abrir»:** no autorices ventas hasta que `Empezar-POS.bat -StatusJson` y la revisión del dueño confirmen las tres cajas inscritas y sincronizadas, respaldo comprobado en Drive (`last-backup-status.json` en `ok` sin alertas de respaldo omitido), custodia offline de la llave confirmada y el estado **«Listo para abrir»**.

**Entrega al dueño** un renglón por PC con tienda, versión, commit, SHA-256 del kit, hora, última etapa verificada, pruebas físicas pendientes (escáner, cajón, ticket) y siguiente acción. Sin secretos ni datos personales. Acompaña la primera venta real y confirma ticket y llegada a Master.

**Si falla el corte**, pausa las tres cajas. Conserva bases, colas, respaldos y tickets. Informa la última etapa y si hubo ventas nuevas. Con autorización del dueño, sigue la reversión de §7 de [la guía técnica](cutover-runbook.md) y concilia los movimientos antes de reabrir el sistema anterior. Nunca repitas la migración, borres datos o bajes de versión automáticamente.
