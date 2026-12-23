# F4 sales preview and archived hours

On 2026-12-22 the local working tree based on d8fd19e was built with Vite, cargo-xwin and Tauri NSIS in debug mode with the embedded frontend. The build included pre-existing local edits. No artifact was published.

- Installer SHA-256 `dd35d579dd59c951405f159bfa3b2b3e26e790385b25c41eb739ab689a5caf67`
- Installed pos-desktop.exe SHA-256 `a567eab1d8f278ec43d69b4bbf7f202b33d7bdff8706843963399d7112585edd`

The installer ran silently in a disposable overlay on the Windows 10 LTSC 2021 test VM with Central Standard Time (Mexico). WebView2 checks used an initial local administrator and synthetic data from the desktop report test with TK-1 archived at 07:00.

1. F1 through F7 were consecutive. F4 Inventario → Ventas / Reportes → Día 2026-06-10 showed the category preview and a collapsed map.
2. Selecting Por producto, color y talla showed sizes 34 and 32 with three pieces and one piece respectively. Exported ventas-2026-06-10-product_color_size.csv matched the preview and totaled four pieces and MXN 2,000.00.
3. Opening the map showed active hours 07, 09, 10 and 18. Selecting Wednesday at 07 showed TK-1 at 07:00:00-06:00 marked approximate. Closing the map removed the grid and kept the preview available.

The Windows check exercised local SQLite. The Master PostgreSQL path was compile-checked only.
