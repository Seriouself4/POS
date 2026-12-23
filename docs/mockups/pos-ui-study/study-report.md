# Estudio de interfaz y verificación en Windows · POS Boutique

Informe de la revisión completa ejecutada en la máquina virtual Windows desechable para la Etapa 4 (HM-B), la navegación y escalas de toda la aplicación, y los hallazgos priorizados para decisión en [index.html](index.html).

## 1. Procedencia exacta

| Concepto | Valor verificado |
| --- | --- |
| Commit evaluado | `88fb434d8037f8e5bfb4c340d95683891fbfba4f` (`88fb434`, corrección Bug A) |
| Base previa | `9050e6c08abe36754ac9137bd855e8d26e81c9ff` (run `50904263712`) |
| Ejecución de CI | Run `50910180370` · ambos jobs en `success` (`Workspace Tests & Frontend Checks`, `Build Windows Artifacts`) |
| Artefacto `POS-LocalTest` | ID `17485549393` · `sha256:e307d062326f2c333baae00a66f93b82aadccc787f16ae005438fd66e5befab7` |
| Artefacto `POS-Production-Kit` | ID `17485828397` · `sha256:cc04f7ac9aae4cb6446b9aa96cda2ee420253e1f3cf3e2b2ae9b848eddcfcf04` |
| Sistema operativo invitado | Microsoft Windows 10 Enterprise LTSC Evaluation `10.0.19044` (Build `19044`) |
| Motor web integrado | Microsoft Edge WebView2 Runtime `159.0.4402.72` |
| Reloj del invitado | `RealTimeIsUniversal=1` · `VM_UTC=2026-12-21T22:17:15.4910849Z` |
| Servicio maestro | `PosMasterServer` en estado `Running`, escuchando en `127.0.0.1:18541` |

### Hashes SHA-256 de los binarios ejecutados

| Ruta en la VM | SHA-256 | Resultado |
| --- | --- | --- |
| `C:\HMB\prod\installer\POS Boutique_0.1.0_x64-setup.exe` | `CD176D5FDBFD861ED792374EC105228E08518D486299BC2201E953F863D013BC` | NSIS exit `0` |
| `C:\HMB\prod\master-server.exe` | `E4E40AD270058E21A521487CEF59305AC3BECD7BB73E258A00D3B03F5AA36DD7` | `PosMasterServer` activo |
| `C:\HMB\local\pos-desktop.exe` | `DF5E3359B01A6C78980617B1C0EC246D518F2B89524B6E0A08F90402DA55A232` | Paquete portátil verificado |
| `C:\Users\posadmin\AppData\Local\POS Boutique\pos-desktop.exe` | `74D8EB616CAE753B5876A7009610AB05447D5C6AC109021DCA3B3932F4E6473B` | Instalador NSIS verificado |

## 2. Matriz de cobertura

### Roles y vistas verificadas

- **Rol administrador (`estudio`) — 14 vistas**: `venta`, `history`, `exchange`, `clientes`, `productos`, `stock`, `restock`, `inventory`, `report`, `corte`, `settings`, `accounts`, `disputes`, `checkout`.
- **Rol caja (`caja`) — 11 vistas**: `venta`, `history`, `exchange`, `clientes`, `productos`, `stock`, `inventory`, `report`, `corte`, `settings`, `checkout`.

### Flujos funcionales ejercitados

- `setup`: instalación silenciosa NSIS (`exit 0`), configuración inicial y alta de `PosMasterServer`.
- `reports` + 3 CSVs: consulta de día, semana (`2025-W01`, `2020-W53`, entrada inválida), mes (diciembre 2026), año (2026) y filtro por sucursal (`Centro`) en el diseño elegido [HM-B](heatmap-opcion-b-analitica-interactiva.html).
- `inventory` + 2 CSVs: conteo/resumen de inventario y exportación local de CSV incluso sin conexión ([36-offline-inv.png](evidence/36-offline-inv.png)).
- `account`: administración de cuentas desde el overlay `accounts`.
- `claim` (`AP-VENCIDO`): devolución vencida (>60 días), verificación de visibilidad en `Cancelados y devueltos` ([24-return.png](evidence/24-return.png), [25-search.png](evidence/25-search.png)), bloque de auditoría de cierre ([26-audit.png](evidence/26-audit.png)) y restauración de stock `750001` ([26-stock-after.png](evidence/26-stock-after.png)).
- `checkout` (`VTA-20261221-0011`): cobro de venta y sincronización posterior con `master-server`.
- `cashier`: validación de vistas permitidas y restricciones en sesión de `caja`.
- Reinicio: persistencia de sesión/datos tras reiniciar la aplicación ([38-restart-estudio.png](evidence/38-restart-estudio.png)).
- `offline/reconnect`: comportamiento sin conexión al servidor maestro en reportes e inventario ([35-offline.png](evidence/35-offline.png), [36-offline-inv.png](evidence/36-offline-inv.png)) y posterior reconexión.
- Portátil (`POS-LocalTest`): ejecución de `C:\HMB\local\pos-desktop.exe` ([37-portable-local.png](evidence/37-portable-local.png)).

### Resoluciones, escalas de texto y DPI de Windows

- **Matriz de ventana × escala de texto**: 5 resoluciones (`1920×1080`, `1366×768`, `1280×800`, `1280×720`, `1024×768`) × 6 escalas (`100%`, `110%`, `120%`, `130%`, `140%`, `150%`) = 30 combinaciones por vista.
- **DPI de Windows en el mapa de calor (`report`)**: probado con factor `1` (`1920×1080`), `1.25` (`1536×864`) y `1.5` (`1280×720`) a `100%` y `150%` de texto, con **0 desborde** y **0 scroll** horizontal en el mapa de calor ([dpi-1.5-150.png](evidence/dpi-1.5-150.png)).
- **Barra superior F consecutiva**: verificada de forma idéntica en ambos roles (`estudio` y `caja`) en todas las vistas con barra: `F1 Venta`, `F2 Clientes`, `F3 Productos`, `F4 Inventario`, `F5 Corte`, `F6 Configuración`, `F7 Historial`, `Cobrar`. Las vistas `accounts` y `disputes` son modales/overlays y no muestran barra superior.

## 3. Hallazgos resueltos y alcance intacto

### Bug A — Corregido y verificado en `88fb434`

- **Causa raíz**: `ClientsView.tsx` (L47 y L61) enviaba el filtro `'cancelled'` en lugar de `'cancelled_all'`, ocultando los registros con estado `expired_return`.
- **Corrección y prueba**: se actualizó el filtro a `'cancelled_all'` y se agregó prueba unitaria (suite completa: `99/99` vitest en verde).
- **Verificación en VM**: `AP-VENCIDO` visible en búsqueda/filtro ([24-return.png](evidence/24-return.png), [25-search.png](evidence/25-search.png)), bloque `[data-testid=layaway-closure-audit]` renderizado ([26-audit.png](evidence/26-audit.png)) y stock de la prenda `750001` restaurado a `32` física / `0` apartados / `32` disponible ([26-stock-after.png](evidence/26-stock-after.png)).

### Bug B — Desfase RTC de la VM (sin defecto de código)

- **Causa raíz**: el registro de eventos de Windows mostró que, al reiniciar sin `RealTimeIsUniversal=1`, la VM interpretó el reloj RTC en UTC como CST (`-06:00`), adelantando `occurred_at` `+6 h` hasta que `w32time` corrigió la hora.
- **Auditoría de código**: todo el flujo usa `Utc::now()` / `DateTime<Utc>` / `TIMESTAMPTZ` de extremo a extremo. La validación en `sync.rs:124-134` (`occurred_at <= now() + 30s`) es intencional para proteger la integridad temporal frente a relojes adelantados.
- **Verificación tras fijar `RealTimeIsUniversal=1`**: PostgreSQL registró `disputed_events = 0`, `sync_events = 2` (`layaway_cancelled = 1`, `sale_completed = 1`) y `AP-VENCIDO` quedó en `cancelled | expired_return | restored_deducted_stock`.

### Alcance de la Etapa 3 (intacto por decisión del usuario)

- La eliminación del registro del cliente al liquidar un apartado cuando no quedan otros apartados abiertos permanece sin cambios (`commands/layaways.rs:844-865`, `sync_rehearsal.rs:183`).
- Los registros de clientes **se conservan** en cancelaciones normales y en devoluciones vencidas (`expired_return`).

## 4. Hallazgos priorizados para decisión (`D1`–`D4` y reconciliación `D5`)

Las cuatro decisiones (`D1`–`D4`) son independientes entre sí: pueden combinarse sin restricciones cruzadas en [index.html](index.html).

### D1 · Clientes y apartados (`F2`) — Severidad: Alta

- **Roles afectados**: `estudio` (admin) y `caja`.
- **Evidencia**: [caja-clientes-1024-150.png](evidence/caja-clientes-1024-150.png), [24-return.png](evidence/24-return.png), [25-search.png](evidence/25-search.png), [26-audit.png](evidence/26-audit.png), [26-stock-after.png](evidence/26-stock-after.png).
- **Observación**: en `1024×768` con escala de texto `130–150%`, aunque `overflow = 0`, varios controles sufren recorte horizontal (`offRight`):
  - `130%`: `Todos`, `layaway-date-to`, `Eliminar / Cancelar`.
  - `140–150%`: `Cancelados y devueltos`, `Todos`, `layaway-date-to`, `Ver prendas`.
  - Además, el flujo de devolución vencida (`>60` días, sin reembolso automático) y la consulta de un reclamo cerrado (`Ver prendas` / auditoría de cierre) comparten la misma fila densa de acciones y estado.
- **Opciones y demostraciones**:
  - `D1-BASE` — [d1-apartados-baseline.html](d1-apartados-baseline.html): mantiene la disposición actual. Sin cambios de entrenamiento, pero conserva el recorte horizontal en `1024×768 @ 130–150%`.
  - `D1-A` — [d1-apartados-opcion-a.html](d1-apartados-opcion-a.html): redistribuye filtros y acciones con ajuste de línea y botones compactos sin cambiar el modelo de pantalla. Menor cambio de código y elimina `offRight`, pero mantiene mayor densidad visual en la lectura del cierre.
  - `D1-B` — [d1-apartados-opcion-b.html](d1-apartados-opcion-b.html): separa la barra de filtros del panel estructurado de prendas y auditoría de cierre para apartados vencidos/devueltos. Mejor legibilidad para devolución vencida sin reembolso automático, a cambio de un desplazamiento vertical ligeramente mayor.
- **Dependencias**: ninguna con `D2`–`D4`. Respeta la regla de Etapa 3 de conservar clientes en cancelación y devolución vencida.
- **Criterios de validación**: `offRight = []` en `1024×768` de `100%` a `150%` para `estudio` y `caja`; flujo completo de devolución vencida (`AP-VENCIDO`) y consulta de `[data-testid=layaway-closure-audit]` accesibles sin scroll horizontal oculto.

### D2 · Configuración por rol (`F6`) — Severidad: Alta

- **Roles afectados**: `estudio` (admin) y `caja`.
- **Evidencia**: [admin-settings-1024-150.png](evidence/admin-settings-1024-150.png), [caja-settings-1024-150.png](evidence/caja-settings-1024-150.png).
- **Observación**: en `1024×768` con escala alta, ambos roles presentan recorte horizontal (`offRight`) pese a `overflow = 0`:
  - `estudio` (`140–150%`): `cfg-credentials-file`, `cfg-server-url`, `cfg-sync-token`, `Guardar Sync`.
  - `caja` (`150%`): `cfg-printer-name`, `cfg-serial-port`, `cfg-label-printer-name`, `cfg-label-gap-dots`.
- **Opciones y demostraciones**:
  - `D2-BASE` — [d2-config-baseline.html](d2-config-baseline.html): mantiene la cuadrícula actual. Sin esfuerzo de cambio, pero recorta campos críticos de sincronización e impresoras en `1024×768 @ 140–150%`.
  - `D2-A` — [d2-config-opcion-a.html](d2-config-opcion-a.html): convierte las secciones anchas a rejilla adaptable / una columna por debajo de ancho útil. Corrección mínima y predecible; aumenta ligeramente la altura total del formulario.
  - `D2-B` — [d2-config-opcion-b.html](d2-config-opcion-b.html): agrupa las tarjetas de configuración en secciones plegables o pestañas por tarea (Sync, Impresoras, Etiquetas, Supervisor). Reduce drásticamente el scroll vertical en pantallas pequeñas, pero añade un clic para cambiar entre grupos.
- **Dependencias**: ninguna con `D1`, `D3` o `D4`. Mantiene intacto el enmascarado de `cfg-sync-token` (`type="password"`).
- **Criterios de validación**: `offRight = []` en ambos roles en las 30 combinaciones (`1920×1080` a `1024×768`, `100–150%`), con `Guardar Sync` y todos los campos de impresora/etiquetas alcanzables y legibles.

### D3 · Foco inicial por teclado en vistas `F2`–`F6` — Severidad: Media

- **Roles afectados**: `estudio` (admin) y `caja`.
- **Evidencia**: matriz DOM (`matrix-admin.json`, `matrix-caja.json`).
- **Observación**: al entrar en `F2 Clientes`, `F3 Productos`, `F4 Inventario`, `F5 Corte` y `F6 Configuración`, el foco permanece en el encabezado/navegación (`Boutique PDV | MASTER | Centro | Caj...`), a diferencia de las vistas que sí posicionan el foco en su control principal:
  - `F1 Venta` → `sales-barcode-input`
  - `F7 Historial` → `Fecha del historial`
  - `F9 Cambio` → `exchange-ticket-id`
  - `F12 Cobrar` → `checkout-amount`
  - `inventory` → `Conteo / Resumen`
  - `restock` → `Por surtir` (admin)
  - `report` → celda activa del mapa de calor (`Lun 10 horas...`)
  - `accounts` → `Crear cuenta` (admin)
  - `disputes` → `En revisión` (admin)
- **Opciones y demostraciones**:
  - `D3-BASE` — [d3-foco-teclado-baseline.html](d3-foco-teclado-baseline.html): conserva el foco en el encabezado en `F2`–`F6`. Sin riesgo de interrumpir lectores/flujos actuales, pero obliga a tabular repetidamente para operar sin ratón.
  - `D3-A` — [d3-foco-teclado-opcion-a.html](d3-foco-teclado-opcion-a.html): enfoca automáticamente el campo de entrada o acción primaria de cada vista (`F2`–`F6`) respetando los atajos `F1`–`F7`. Acelera operación con teclado y escáner, requiriendo evitar robo de foco durante cambios automáticos de estado.
  - `D3-B` — [d3-foco-teclado-opcion-b.html](d3-foco-teclado-opcion-b.html): enfoca el título/región principal (`<main>` o encabezado de sección) con enlace rápido al control primario y resalte visible de foco. Equilibra accesibilidad y previsibilidad, aunque añade una pulsación frente a `D3-A`.
- **Dependencias**: ninguna con `D1`, `D2` o `D4`. Debe preservar `F1`–`F7` y el comportamiento probado de `F1`, `F7`, `F9` y `F12`.
- **Criterios de validación**: al navegar con tecla `F2`–`F6` desde `F1 Venta`, `document.activeElement` coincide con el destino elegido en la opción, sin bloquear `F1`–`F7`, `Esc` ni la entrada en `F1` con escáner.

### D4 · Reportes HM-B y visibilidad del estado sin conexión — Severidad: Media

- **Roles afectados**: `estudio` (admin) y `caja`.
- **Evidencia**: [admin-report-1024-150.png](evidence/admin-report-1024-150.png), [35-offline.png](evidence/35-offline.png), [36-offline-inv.png](evidence/36-offline-inv.png), [dpi-1.5-150.png](evidence/dpi-1.5-150.png), [38-restart-estudio.png](evidence/38-restart-estudio.png).
- **Observación**:
  1. En `1024×768 @ 150%`, la tabla/mapa de `report` se muestra dentro de un contenedor con scroll (`tables = 1`, `overflow = 0`), lo que evita desbordar la página pero requiere desplazamiento interno para leer todas las columnas.
  2. Sin conexión al servidor maestro, **Reportes** muestra `Esta acción requiere conexión con el servidor.`, mientras el CSV de **Inventario** sí exporta localmente; sin embargo, el banner superior solo muestra la fecha de la última sincronización sin distinguir qué módulos siguen disponibles sin red.
- **Opciones y demostraciones**:
  - `D4-BASE` — [d4-reportes-offline-baseline.html](d4-reportes-offline-baseline.html): mantiene el contenedor con scroll y los mensajes actuales. Cero cambios, pero exige prueba y error para saber qué funciona sin conexión.
  - `D4-A` — [d4-reportes-offline-opcion-a.html](d4-reportes-offline-opcion-a.html): añade banner explícito de modo sin conexión diferenciando acciones locales (venta, inventario CSV) vs. acciones que requieren servidor (reportes agregados), manteniendo el scroll contenido del mapa. Cambio acotado y claro.
  - `D4-B` — [d4-reportes-offline-opcion-b.html](d4-reportes-offline-opcion-b.html): combina el aviso detallado sin conexión con una vista compacta alternativa de `report` para `1024×768 @ 150%` (resumen + detalle sin tabla ancha forzada). Mejora la lectura en pantallas pequeñas y sin red, a costa de mantener un diseño compacto adicional.
- **Dependencias**: ninguna con `D1`–`D3`. Conserva la elección aceptada de Etapa 4 ([HM-B](heatmap-opcion-b-analitica-interactiva.html)) y los resultados validados en DPI `1 / 1.25 / 1.5`.
- **Criterios de validación**: en `1024×768 @ 150%` la tabla/mapa permanece legible y accesible; al desconectar `PosMasterServer`, el usuario distingue de inmediato que reportes requiere red mientras inventario CSV y operación local siguen activos; al reconectar, el indicador vuelve a estado normal.

### D5 · Reconciliación Etapa 2 (`F3 Productos`) — Sin cambios adicionales

- **Diseño aceptado**: [Opción A · Apilada con lista anclada](../pos-input-products/opcion-a-apilada-anclada.html).
- **Estado**: reconciliado y sin incidencias de `offRight` ni `overflow` en las 30 combinaciones de la matriz para `estudio` ni para `caja` (la única mejora transversal que le aplica es el foco inicial de `D3`). No se requieren decisiones ni cambios de diseño adicionales para `F3`.

## 5. Brechas no probadas

- Impresoras físicas térmica de tickets y de etiquetas `50×25 mm` (solo se verificó la UI de configuración y generación lógica).
- Lector físico de códigos de barras USB/HID (solo se simularon entradas de teclado/DOM mediante depuración de WebView2).
- Red LAN / Tailscale multi-equipo real (el ensayo usó `PosMasterServer` local en `127.0.0.1:18541`).
- Overlays `accounts` y `disputes` en anchos extremos más allá de los casos capturados de la matriz de administración.
- Flujos de excepción de red durante escritura concurrente desde múltiples cajas simultáneas.

## 6. Referencias locales

- Hub de decisiones: [index.html](index.html)
- Mapa de calor aceptado (Etapa 4): [heatmap-opcion-b-analitica-interactiva.html](heatmap-opcion-b-analitica-interactiva.html)
- Entrada de productos aceptada (Etapa 2): [../pos-input-products/opcion-a-apilada-anclada.html](../pos-input-products/opcion-a-apilada-anclada.html)
- Evidencia previa de semana: [evidence/semana.md](evidence/semana.md)
- Demostraciones `D1`: [baseline](d1-apartados-baseline.html) · [Opción A](d1-apartados-opcion-a.html) · [Opción B](d1-apartados-opcion-b.html)
- Demostraciones `D2`: [baseline](d2-config-baseline.html) · [Opción A](d2-config-opcion-a.html) · [Opción B](d2-config-opcion-b.html)
- Demostraciones `D3`: [baseline](d3-foco-teclado-baseline.html) · [Opción A](d3-foco-teclado-opcion-a.html) · [Opción B](d3-foco-teclado-opcion-b.html)
- Demostraciones `D4`: [baseline](d4-reportes-offline-baseline.html) · [Opción A](d4-reportes-offline-opcion-a.html) · [Opción B](d4-reportes-offline-opcion-b.html)
- Capturas incorporadas: [caja-clientes-1024-150.png](evidence/caja-clientes-1024-150.png), [admin-settings-1024-150.png](evidence/admin-settings-1024-150.png), [caja-settings-1024-150.png](evidence/caja-settings-1024-150.png), [admin-report-1024-150.png](evidence/admin-report-1024-150.png), [dpi-1.5-150.png](evidence/dpi-1.5-150.png), [24-return.png](evidence/24-return.png), [25-search.png](evidence/25-search.png), [26-audit.png](evidence/26-audit.png), [26-stock-after.png](evidence/26-stock-after.png), [35-offline.png](evidence/35-offline.png), [36-offline-inv.png](evidence/36-offline-inv.png), [37-portable-local.png](evidence/37-portable-local.png), [38-restart-estudio.png](evidence/38-restart-estudio.png).
