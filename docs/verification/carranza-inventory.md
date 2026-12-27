# Carranza inventory and initial setup · 2026-12-27

Verified the working tree based on `f5d4e59b1f8bba595f83705d59dc0b33ec80e552`. The SHA-256 of `git diff f5d4e59 -- apps crates tools` was `cf47cee1fbd050c23b1bd5e1facabfbd8149eb69c9967d69d83f28090edb2207`.

## Windows release builds

Built locally using cargo-xwin 0.25.0, the Rust MSVC targets with static CRT, Tauri CLI 2.13.1 and NSIS 3.11. A temporary host linker wrapper filtered conflicting dynamic UCRT options. These are unsigned local release builds. Publication and verification of GitHub's rolling release require a separate authorized push.

| Artifact | SHA-256 |
|---|---|
| x64 NSIS installer | `9002a888c166a5c8e65e7c166643ce5987abf945e5690cf845afea651c3ea3a8` |
| x64 installed desktop and extracted NSIS payload | `f0c5110ee1dbe00d38747b8419ad753a128c14866807c703e2aa605ac8e3db8c` |
| i686 fdb-migrator | `0de4f331f17323c3207707d60451f1bd52f97943861bef78ee0e8a83660e60a3` |
| x64 master-server | `e2f3b7625cd4a30ebc70955d190ac8d54368c591f0a31123063e249dfc584654` |

The guest ran Windows 10 Enterprise LTSC 2021 Evaluation build 19044 headlessly from a disposable thin overlay of the read-only `clean-base` snapshot. NSIS `/S` exited 0. The installed desktop responded in session 1. The master binary passed a startup check with `--help`. No live stores, pairing server or printers were connected.

## Results

- A missing database explicitly selected by the local-test path triggered the expected missing-file guard. With normal production paths, first launch and restart opened pairing directly with no password field. The backend rejected local admin creation. Separate fresh and staged fixtures with one existing administrator required login and resumed pairing after successful authentication.
- The Win32 migrator ran `inspect` and `apply --sqlite-only` with a private read-only copy of the December 24 Carranza FBK as store3 and empty master and store2 fixtures. The backup hash stayed unchanged. Each of the three SQLite exports passed `integrity_check` and showed Blanco, Gómez Palacio and Carranza. Each contained 3,185 Carranza stock rows, 2,036 positive balances, zero negative balances and 8,189 units.
- Opening a separate copy of the Carranza export retained the local-test administrator and MOCK printer setup. The installed app showed F1 through F7 in order. F4 showed both satellite names and the Carranza summary showed 3,185 SKUs and 8,189 physical units.
- The guest shut down and the overlay, private firmware and read-only snapshot server were removed.

## Focused checks and cutover limits

The following filtered Rust run passed 39 tests with disposable PostgreSQL. TypeScript and the targeted setup, inventory summary and restock UI checks passed.

```sh
RUSTUP_HOME=/data/Apps/rustup tools/test-workspace.sh -- inventory missing_stock restock staggered_catchup resolve_store_name inspect_and_apply_sqlite commands::setup:: fresh_and_staged_status recover_in_installed
```

The December 24 backup is usable for initial import. **Do not use it as the staggered reconciliation baseline.** Its last corte is open. Closing that archived corte later changes the baseline fingerprint. Start with a reviewed closed-shift baseline. The PostgreSQL test also confirmed that a new barcode conflicting with a reviewed scan alias requires review.
