# AGENTS.md

## Repo Invariants
- Tauri v2 (`apps/pos-desktop`, Rust + React/TS for Windows 10/11) uses offline-first per-store SQLite synced to `apps/master-server` (Axum + PostgreSQL over Tailscale VPN); price updates sync bidirectionally from any store, manual inventory adjustments are Master-only, and layaway (`Apartado`) payoff atomically deducts stock (unless migrated `stock_already_deducted = true`) and deletes the client record when no other open layaways remain.
- Legacy `PDVDATA.FDB` is Firebird 1.5 ODS 10.1 Win32 x86 (`Implementation ID = 16`, `NONE` charset = `CP1252`, `FLOAT` money rounded to `i64` centavos), requiring Win32 `fbembed.dll`/`gbak.exe` extraction on private writable temp copies (never mutate originals); run `cargo` with `RUSTUP_HOME=/data/Apps/rustup`.
- Always commit and push any changes affecting Windows installation, packaging, or setup launchers (`.github/workflows/build-windows.yml`, `tools/local-test/`, `tools/production-setup/`, `apps/master-server/scripts/`, `apps/pos-desktop/` installers) to `origin/main` so GitHub Actions builds fresh `POS-LocalTest` and `POS-Production-Kit` artifacts.
