# Semana en la aplicación instalada · antes del cambio

Prueba del 21 de diciembre de 2026 en la máquina desechable Windows 10 Enterprise LTSC Evaluation 10.0.19044, WebView2 159.0.4402.72. Instalador NSIS de POS-Production-Kit 96a128bb66a1525900c85417b5f89e9eb530dce5, SHA-256 e9c0664bc9b557a0f2289849b3a611f8fbc6c69f2234605ae4a8a8f8a6c2df73, instalación silenciosa con salida 0. Se usó una copia de una base de prueba vacía con administrador ficticio, sin conexión al servidor. El control de semana y usePosHotkeys coinciden con el árbol local de las etapas 1–3 sobre d0cb712. El instalador anterior no incluye todos los cambios de esas etapas.

1. Entrar con el administrador de prueba y pulsar F4 → Ventas / Reportes → Semana. Se enviaron clics y teclas mediante el protocolo de depuración de WebView2 y se observaron focus, keydown, input y change en la ventana. El control nativo type=week mostraba [Week 52, 2026](week-before.png) con segmentos y calendario. Un clic en 52 enfocó el control.
2. Al pulsar 1 y 2, el valor del DOM y el atributo controlado cambiaron a 2026-W01 y 2026-W12. Flecha izquierda y flecha arriba dieron 2026-W13. Ninguna de estas pulsaciones tenía defaultPrevented. No se reprodujo un bloqueo general de los dígitos con esta versión y configuración regional.
3. [Retroceso](week-Backspace.png) emitió input y change con valor vacío. Quedaron visibles los indicadores del reporte vacío anterior y Exportar CSV habilitado, aunque el periodo mostraba guiones. El primer 0 mantuvo el valor vacío. [Al escribir 5](week-5.png), el valor pasó a 2026-W05 y la selección al año.
4. Al escribir 2025 el rótulo del informe pasó por 0002-W05, 0020-W05, 0202-W05 y [2025-W05](week-year.png). No se debe consultar un año parcial.

Pendiente repetir con el instalador integrado, datos con ventas y teclado físico o simulado de Windows. Esta observación no identifica la causa exacta del bloqueo comunicado por el operador.

## Regresión local y cambios de la primera fase

Antes de sustituir el control, la prueba `rejects ISO week 53 in a 52-week year` falló. Para 2021-W53, la función original devolvió 2022-01-03T06:00:00.000Z como inicio en vez de rechazar el periodo. En el árbol de trabajo modificado, la prueba pasa. Los campos de año y semana permiten edición independiente, muestran el intervalo local y no solicitan datos para entradas incompletas. La prueba de interfaz deja una respuesta pendiente, cambia a una semana inválida y comprueba que la respuesta anterior no restaura las cifras ni habilita la exportación.

El periodo empieza el lunes a medianoche local y termina al inicio del lunes siguiente, sin incluirlo. Para 2025-W01 se comprueban el 30 de diciembre de 2024 y el 6 de enero de 2025. La consulta y el CSV usan la zona de la caja que consulta, también al combinar sucursales. Si no se reconoce el nombre IANA se usa el desfase indicado por la caja. Las horas importadas de Firebird se conservan tal como fueron etiquetadas en UTC y se marcan como aproximadas al convertirlas. Pueden corresponder a otra hora o día local. Para apartados históricos liquidados, la fecha puede ser la de migración. No se modifican registros de origen.

## Verificación local del 21 de diciembre de 2026

Base d0cb712 con cambios locales de las cuatro etapas, antes de seleccionar el mapa. Se ejecutaron las pruebas con datos ficticios.

- `pnpm --dir apps/pos-desktop typecheck` y `pnpm --dir apps/pos-desktop build` finalizaron sin errores.
- `pnpm --dir apps/pos-desktop test` pasó 91 pruebas en ocho archivos. Incluyen la barra F1–F7, paginación de 101 movimientos y conteo con 501 productos.
- `RUSTUP_HOME=/data/Apps/rustup cargo test -p pos-core -p pos-desktop -p master-server` pasó 127 pruebas con PostgreSQL local aislado. Se omitió la prueba opcional `desktop_push_pull_ack_round_trip`, que requiere un servidor HTTP de ensayo preparado. Se verificaron por separado los límites temporales de SQLite y PostgreSQL, la identidad de las operaciones, un cambio recibido una semana después y el rechazo de exportaciones cuyo alcance cambió.
- Se abrieron localmente el índice y las dos opciones. Pruebas DOM de controles en cinco resoluciones y seis escalas de texto, navegación por flechas, detalle, métricas y bloqueo por sucursal. Se revisaron capturas de Firefox al 100% y 150% en las cinco resoluciones antes de ajustar la etiqueta de hora aproximada, la indicación de cero y la ayuda flotante. Se repitieron las comprobaciones DOM tras los ajustes.

Falta validar la versión integrada en Windows después de elegir el diseño. No se ha certificado el instalador nuevo, la ruta portátil, la sincronización entre equipos, las escalas de pantalla de Windows ni la revisión completa de la aplicación.
