# Phase I4 Verification — Windows 10 LTSC 2021 Production Kit Acceptance

Date (UTC): 2026-12-26
Target Environment: Headless QEMU/KVM Windows 10 Enterprise LTSC 2021 Evaluation (Build `19044`, PowerShell `5.1.19041.1237` Desktop, `IsAdmin: true`)
Overlay: Disposable thin qcow2 overlay `/data/VMs/pos-win-test/disks/wpu-i4-overlay.qcow2` backed by `win10-pos.qcow2` (removed after run).

## Release & Integrity Baseline (Step 1 — pre-verified)

- Commit SHA: `35650d60894b8aace120aec2e59a4754fca26e85`
- CI Run: `52020830040` (`https://github.com/Seriouself4/POS/actions/runs/52020830040`, `conclusion: success`, `built_at_utc: 2026-12-26T23:06:32Z`)
- `SHA256SUMS.txt`: `41cd3a3b776520283dfe70cea4936457f4cf9f1cd3f344206e1fe859237a9006` (255 B)
- `build-info.json`: `053297051be984d08002ff55ffb9f5310029f95f445398429e7aa0f9b3553ae7` (639 B)
- `POS-Production-Kit.zip`: `2a3039d0ca9bf92aab6bd24ad2edc9f4a412776447a14136f2b885d72942736b` (33,726,521 B, 56 files extracted)
- `POS-LocalTest.zip` (not downloaded): `907ee21cb6724984610e68153cc4ce8bdcf24de1566991c595effce184925cb7` (35,984,139 B)
- Test script exclusion: `0` `test-*.ps1` files inside extracted kit.
- `scripts/secret-store.ps1` == `tools/production-setup/secret-store.ps1`: `b1ac12c6b429ad1cd1b973bf4cdc123dcf8afa3c3fbbfeba086d73db463e15ff`

## VM Preconditions

- `PsqlOnPath`: `false`, `PgServices`: empty, `PgProgramFiles`: `false`, `RemovableDrives`: `0`, free disk: `37.8 GB`.
- Note: Base disk HEAD (`win10-pos.qcow2`, not `clean-base` snapshot) retained prior test leftovers (`C:\POS`, `C:\POS-test-96a128b`, stopped `PosMasterServer` service, and prior `pos-desktop.exe` in `LocalAppData\POS Boutique`). None were mutated in `win10-pos.qcow2`; all Phase I4 work ran in isolated `C:\Users\posadmin\pos-i4*` paths inside the disposable overlay.
- No offline PostgreSQL or Tailscale installer was cached in the VM (search of `C:\Temp`, `C:\Users\posadmin`, and `C:\POS-test-96a128b` returned zero `*postgres*` files), and the VM has no internet access.

## Acceptance Matrix

| Check | Mode | Result | Duration | Notes |
| --- | --- | --- | --- | --- |
| Kit extraction & hash integrity (56 files, 0 `test-*.ps1`, `secret-store.ps1` parity) | Real kit on Win10 LTSC PS 5.1 | PASS | — | Extracted via `.NET ZipFile::ExtractToDirectory` (`Expand-Archive` hit SSH `Write-Progress` console buffer error `0x5`). |
| `test-secret-store.ps1` (DPAPI replacement/locked/retry, ACL/grant-preservation, PG auth diagnostics) | Real kit `scripts/secret-store.ps1` + `cutover-common.ps1` on PS 5.1 | PASS | 1,468 ms | Exit `0`; all 3 test groups passed. (Requires `cutover-common.ps1` alongside `secret-store.ps1`.) |
| `test-cutover-fixtures.ps1` (16 scenarios: no-winget, missing deps, direct exports, tampered CSV/snapshot, declined approval, `APPLY_INTERRUPTED`, committed import, idempotency, unreachable Master, failed backup, `EXISTING_LIVE_INSTALL`, resume/invalidation, off-PATH tools, UAC/StrictMode, `reconcile-staggered-store.ps1 --postgres-url-stdin`, secret scan) | Real kit `tools/production-setup/*.ps1` with synthetic fixtures on PS 5.1 | PASS | 14,735 ms | Exit `0`; `16/16 aprobados`. |
| Static-CRT binary smoke (no VC++ Redist installed) | Real binaries on Win10 LTSC | PASS | `309` / `158` / `85` ms | `master-server.exe --help` (`rc=0`), `store-port-wizard.exe --help` (`rc=-1`), `fdb-migrator.exe --help` (`rc=-1`). All printed help cleanly with zero missing-DLL errors. |
| `prepare-production-migration.ps1 -Mode Inspect` on 3 real `.fbk` exports (no label ZIP) | Real `gbak.exe`, `fdb-migrator.exe`, PS 5.1 script | PASS | 35,994 ms | Exit `0`; restored private writable copies, inspected all 3 stores in ~0s each, produced `plan-manifest.json` (2,328 B), `plan-snapshot.json` (74,539,974 B), `audit-summary.json` (3,631 B), `cleanup-review.csv` (1,752,286 B), `layaway-review.csv` (22,147 B), `product-outcomes.csv` (1,471,420 B), `product-merges.csv` (0 B). Stopped cleanly before approval (`-ConfirmNoPostFreezeSales` not set). |
| `POS Boutique_0.1.0_x64-setup.exe /S` silent install | Real NSIS installer on Win10 LTSC | PASS | 2,980 ms | Exit `0`; upgraded `pos-desktop.exe` from `18,031,616 B` (`2026-12-21T18:48:00Z`) to `21,802,496 B` (`2026-12-26T23:01:52Z`, `FileVersion=0.1.0`, `ProductVersion=0.1.0`). |
| `cutover-status.ps1 -WorkDir ... -KitRoot ... -AsJson` | Real script on Win10 LTSC PS 5.1 | PASS | — | Returned `schema_version: 2`, `kit_files: ok`, `winget: warn`, `tailscale: missing`, `blocker.code: MISSING_DEPS_NO_WINGET` (Spanish message). Note: CLI has no `-StoreId` flag. |
| Zero original-export mutation | SHA-256 before vs after on VM & host | PASS | — | Archive & all 3 `.fbk` files unchanged (see hashes below). |
| Live PostgreSQL `setup-master-production.ps1` apply, service restart, backup/restore, `apply_state=started` recovery, bad saved PG password, live staggered cutover (`reconcile-staggered-store.ps1` Day 0/2/5) & first sale/sync | Real PostgreSQL | NOT RUN (BLOCKED — offline PG/Tailscale installers absent in VM) | — | No offline PostgreSQL 16/18 or Tailscale installer present in VM or kit. Fixture/contract coverage passed in `test-cutover-fixtures.ps1` (`16/16`). |

### Real Export Integrity & Inspect Summary

| Store | Source `.fbk` | Source SHA-256 (before == after) | Restored private `.FDB` SHA-256 | Prod | Stock | Fusiones | Bajas | Apartados (active) |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| Blanco (`master`) | `Blanco/respaldo-09-12-26.fbk` (10,177,536 B) | `f510076e02c2ff17407fafb037f4d70a4cd511e6e6135ee222eed15c07134060` | `25070e785470ea925d91f3c9ff15cd612d128c09e2e8f7a8ac72000c30266c13` | 2,892 | 7,637 | 371 | 30 | 8 (baja 74, activos 82) |
| Gómez Palacio (`store2`) | `Gómez Palacio/respaldo-17-12-26.fbk` (16,121,344 B) | `364426c851306abf67fb99c40e455f91bf6f371037952a798fef5456b04c4b19` | `9599079663a759a2d034edbf8d3b30da86f85b3d547a071e77037832849955ae` | 3,198 | 16,910 | 371 | 30 | 23 (baja 83, activos 106) |
| Carranza (`store3`) | `Carranza/respaldo-20-12-26.fbk` (4,176,384 B) | `5588d24caeb5d061168c9bc069635520bd324fe57c49a5c46cb31183f8e4c633` | `bd2808e3bd853cfb1d34842037396f541fd630445284c4439e6fb0d60849364a` | 3,090 | 8,204 | 371 | 30 | 5 (baja 19, activos 24) |

Host archive `/data/Downloads/FerSal_Bases_de_Datos_3_Sucursales.zip` SHA-256 (unchanged): `38003f0fa079241dfbbeac48f2527ac8e9e2045650d2df394acc22dee910aba6`.
Inspect totals: `canonical_products: 3905`, `active_layaways: 212`, `pruned_zero: 1035`, `cleanup_mode: catalog_cleanup`, `etiquetas: no especificada (opcional)`.

## Observations & Residual Risks

1. **Offline PostgreSQL + Tailscale acceptance deferred**: Because no offline PostgreSQL 16/18 or Tailscale installer exists inside the kit or VM, live Windows PostgreSQL service setup, `apply_state=started` crash recovery, bad-password retry, backup/restore round-trip, desktop first-sale sync, and live Day 0 -> Day 2 -> Day 5 `reconcile-staggered-store.ps1` execution remain covered only by `test-cutover-fixtures.ps1` (`16/16` PASS).
2. **`--help` exit codes**: `store-port-wizard.exe --help` and `fdb-migrator.exe --help` returned `rc=-1` (while `master-server.exe --help` returned `rc=0`), though both printed complete usage text with no runtime errors.
3. **SSH archive extraction note**: PowerShell `Expand-Archive` fails with `Write-Progress` console buffer error (`0x5`) in non-interactive OpenSSH sessions unless `$ProgressPreference = 'SilentlyContinue'` or `.NET ZipFile` is used.
4. **Base disk state**: `win10-pos.qcow2` HEAD (not `clean-base`) contains leftover files from prior test runs (`C:\POS`, `C:\POS-test-96a128b`, stopped `PosMasterServer`). A future live-PG rehearsal should boot from `clean-base` or verify clean preconditions explicitly.
5. **UTF-8 ZIP entry decoding**: `FerSal_Bases_de_Datos_3_Sucursales.zip` contains `Gómez Palacio/` without legacy mojibake when decoded as UTF-8.

---

# Phase 1 & Phase 3 Exact-Build Acceptance — Windows POS Updater

Date (UTC): 2026-12-27
Target Environment: Headless QEMU/KVM `Microsoft Windows 10 Enterprise LTSC Evaluation` (`10.0.19044`, Build `19044`, PowerShell `5.1.19041.1237`)
Overlay: Disposable thin qcow2 overlay `/data/VMs/pos-win-test/disks/wpu-accept-overlay.qcow2` backed by `win10-pos.qcow2` (removed after run; boot ready in `15.6` s).
Override Flag: `override_upgrade_ps1: null` (zero overrides — exact published `POS-Production-Kit.zip`).

## Commits, CI & Rolling Release Assets

- Commits: `fc1645e`, `8cb1cda`, `c75a375` (`c75a375ae6f9f0e723f7fab6d8897fa77a948628`)
- CI Run: `52037557202` (`https://github.com/Seriouself4/POS/actions/runs/52037557202`, GREEN, `0` Actions artifacts)
- `kit-metadata.json` (inside kit): `schema_version=1`, `commit_sha=c75a375ae6f9f0e723f7fab6d8897fa77a948628`, `built_at_utc=2026-12-27T01:33:48Z`, `version=0.1.0`, `updater_signed=false`, `updater_target=windows-x86_64`

| Asset | Size (B) | SHA-256 | `createdAt` (UTC) | `updatedAt` (UTC) | Notes |
| --- | ---: | --- | --- | --- | --- |
| `POS-LocalTest.zip` | `38,000,486` | `f4b3d3a93f80fa5ddc478ee47bb5dba4509a7c2ab5c16a83c8bc4e75f3eaac17` | `2026-12-27T01:34:41Z` | `2026-12-27T01:34:53Z` | Local test bundle |
| `POS-Production-Kit.zip` | `35,020,835` | `426218314cfd567e9a1b31a7abae8e94ef43de651f6f4391cc304a191db27396` | `2026-12-27T01:34:55Z` | `2026-12-27T01:35:10Z` | 65 files, `0` `test-*.ps1` |
| `build-info.json` | `726` | `9baeb273fef14f69553a5091c4e4c8979bb5d758066df7e53946fec538435854` | `2026-12-27T01:35:11Z` | `2026-12-27T01:35:12Z` | `built_at_utc=2026-12-27T01:33:58Z`, `updater_signed=false` |
| `SHA256SUMS.txt` | `255` | `ae8a61b72aed8060869f05e7e3f850c588aaa8c8742c1288b3752cabaeac01a1` | `2026-12-27T01:35:15Z` | `2026-12-27T01:35:15Z` | Uploaded last, LF-only |

## Pre-Push Test Suite Results

| Suite | Result | Breakdown |
| --- | --- | --- |
| Host Python | **53/53 PASS** | `tools/ci` 38/38, `tools/production-setup` 15/15 |
| LTSC VM PS 5.1 | **32/32 PASS** | `test-updater-scripts.ps1` 13/13, `test-secret-store.ps1` 3/3, `test-cutover-fixtures.ps1` 16/16 |
| Rust desktop (`pos-desktop`) | **36 passed / 0 failed** | Unit/updater checks |
| Workspace (`tools/test-workspace.sh`) | **267 passed / 0 failed** | Full Rust workspace with disposable PostgreSQL |
| UI (`apps/pos-desktop`) | **16/16 suites, 147/147 tests PASS** | Typecheck + Vitest |

## Standard-User NSIS & 3-Run Upgrade Timings (`poscashier`)

Account: `POS-WIN10-TEST\poscashier` (`in_administrators=false`, `in_users=true`, `is_admin=false`).
Fresh NSIS `/S` install: `install_ms=5149` (task `7259` ms), exit `0`, Desktop shortcuts `1`, Start Menu shortcuts `1`.
Sentinel hashes before & after all 3 runs (preserved identically):
- `db_sha256`: `416e17317eabbc82479c3d3d4d421d8e6393b803fd821284bb97ac0cf88cb7d1`
- `settings_sha256`: `3177617c7874950a9df770fce67ad40e285b462358e970215032c557428ac077`

| Run | Method | Exit Code | Wall Time (ms) | Clicks | DB & Settings Preserved |
| --- | --- | ---: | ---: | ---: | --- |
| Run 1 | `upgrade-pos-desktop.ps1` | `0` | `4042` | `0` | YES |
| Run 2 | `upgrade-pos-desktop.ps1` | `0` | `3942` | `0` | YES |
| Run 3 | `Actualizar-POS-Existente.bat` | `0` | `4096` | `1` | YES |

## S1–S4 Guard & Fault-Injection Matrix

| Check | Result | Details |
| --- | --- | --- |
| S1 static CRT `--help` (`vcredist_found=[]`) | PASS | `fdb-migrator.exe` exit `0` (`58142e5b...`), `store-port-wizard.exe` exit `0` (`5bd27ff3...`), `master-server.exe` exit `0` (`83783ac7...`) |
| S2 unsigned fail-closed | PASS | `status=unsigned_kit`, exit `3`, `C:\POS\updater` remained empty (`[]`) |
| S3 `guard_pos_running` | PASS | Blocked exit `4` -> stopped -> exit `0` (`dummy_sleeper_named_pos_desktop_fallback`) |
| S3 `guard_version_mismatch` | PASS | Exit `6` (`status=version_mismatch`), `89716` ms |
| S3 `guard_wrong_user` | PASS | Exit `3` (`status=wrong_user`), `cleaned_admin_install=true` (quoted HKCU `InstallLocation` fix verified) |
| S3 `guard_not_installed` | PASS | Exit `2` (`status=not_installed`), `uninstall_rc=0` |
| S4 TLS 1.2+ route server | PASS | `/health` HTTP `200`; untrusted direct TLS rejected |
| S4 `initial_status` / `initial_check` | PASS | HTTP `200` (`configured:false`) / HTTP `204` |
| S4 `tampered_020` | PASS | Exit `1` (`status=error`, `probe_ok=false`) |
| S4 `publish_020` | PASS | Exit `0` (`probe_ok=true`, availability note), `status_020` HTTP `200`, `check_010_gets_020` HTTP `200`, `check_020_uptodate` HTTP `204`, `download_020` HTTP `200` (`5,745,740` B, SHA-256 `01eb0c0a352ee019d17c3f4da58d9d4144e0dcdc78300df8b8337ba3ede0e172`) |
| S4 `idempotent_020` | PASS | Exit `0` (`idempotent=true`, `probe_ok=true`) |
| S4 `downgrade_015` | PASS | Exit `1` (`status=downgrade_rejected`) |
| S4 `conflict_020` | PASS | Exit `1` (`status=version_conflict`) |
| S4 `pause_cmd` / `resume_cmd` | PASS | Pause exit `0` (`paused=true`, check `204`, download `503`); resume exit `0` (`paused=false`, check `200`, download `200`) |
| S4 `publish_030` | PASS | Exit `0` (`master_upgrade_needed=true`, `probe_ok=true`, `check_010_gets_030` HTTP `200`; both `0.2.0` & `0.3.0` retained in `C:\POS\updater\`) |
| S4 `fault_untrusted_tls` | PASS | Exit `0` (`probe_ok=false`, releases intact) |
| S4 `fault_offline_vpn` | PASS | Exit `0` (`probe_ok=false`, releases intact) |
| S4 `minisign_host_verify` | PASS (3/3) | `valid_key_and_bytes`: `ok`; `wrong_key`: `key_id_mismatch`; `tampered_1byte`: `bad_signature` |
| S4 `upgrade-master-server.ps1 -TestMode` | PASS (4/4) | `compatible_dryrun` exit `0` (`dry_run`), `incompatible_schema` exit `6` (`blocked_breaking_schema`), `missing_backup` exit `3`, `stale_backup` exit `3` |

## Honest Caveats

1. **Windows 11 not locally available**: Acceptance ran on headless Windows 10 Enterprise LTSC 2021 Evaluation (`10.0.19044`), not Windows 11.
2. **Offline PostgreSQL / Tailscale installers absent in LTSC VM**: Master updater routes were verified via a trusted TLS 1.2+ route server (`csharp_tls_master_route_server_no_pg_in_vm`) and `upgrade-master-server.ps1 -TestMode` (`4/4` PASS), while live PostgreSQL service upgrade remains unexecuted in the VM.
3. **Production GitHub signing secrets not yet provisioned**: `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_UPDATER_PUBKEY` are not yet configured in repository secrets, so `rolling` ships `updater_signed: false` (fail-closed, verified above). Real Ed25519/minisign verification was proven using ephemeral `/tmp` keys deleted after the run.
