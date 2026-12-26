## Plan Index & Gates

**Spec anchor** — [Agent-aided first installation](../agent-aided-cutover.md) and the request to minimize operator work. No dedicated GSCV exists. Scope covers a fresh simultaneous three-store Windows cutover. Keep upgrades, staggered reconciliation, live rollout and release promotion separate.

**Shared gates** — Planning only until implementation is requested. During installation the operator confirms the physical store, Windows elevation, account sign-ins and device results. The owner approves the frozen inputs and cleanup before database writes, confirms offline key custody and authorizes opening sales. Promotion requires separate approval after exact-build verification.

| Phase | Deliverable and paths | Exit check |
|---|---|---|
| 1 | Spanish start screen, preflight and status in `tools/production-setup/` | One visible start action works on each role and reruns safely |
| 2 | Store transfer and migration review in `tools/production-setup/`, `tools/fdb-migrator/src/`, `tools/store-port-wizard/src/` | Swapped or stale inputs block writes. Approval covers the actual proposed import |
| 3 | Server, backup and enrollment in `apps/master-server/scripts/`, `tools/production-setup/`, `apps/pos-desktop/src/components/InitialSetup.tsx`, `apps/pos-desktop/src-tauri/src/commands/setup.rs` | Three matching online stores, verified backup and safe interrupted setup |
| 4 | Kit and evidence in `.github/workflows/_build-windows-reusable.yml`, `tools/ci/`, `docs/cutover-runbook.md`, `docs/agent-aided-cutover.md`, `docs/verification/agent-aided-cutover.md` | Exact published kit passes a clean VM rehearsal and operator walkthrough |

# One Windows starting point for all three stores

## Operator experience

Target **one launcher, one store selection per PC, zero typed commands, paths, server URLs or manual CSV edits**. Count actual prompts, repeat requests, file picks and trips between shops during rehearsal. Report Windows and third-party prompts separately. Keep the same flow usable when the agent cannot control the desktop.

1. Open **Empezar POS**. Choose Blanco, Gómez Palacio or Carranza once. Show the store name and next action throughout. On resume show the last verified result.
2. Before closing, the assistant prepares prerequisites and asks for physical checks. On a branch show “Lleva esta USB a Blanco” with the store name and an explicit waiting state. Combine the profile and final export into one trip at closing.
3. At Blanco show three named rows with capture time, missing items, totals and exclusions. The owner reviews exceptions locally and approves once. Generate each return package automatically.
4. Reopen the same launcher with the matching package. Show “Listo para abrir” only after verified enrollment and shared readiness. The owner decides when sales start.

## 1. Detect and resume

Start with a thin launcher over the existing PowerShell scripts. Keep numbered BATs available for support. Separate read-only detection from changes. Offer one summarized installation consent for missing dependencies, then request elevation only where needed. Support LTSC without winget, with approved offline installers or a specific missing-item message. Never install server dependencies on branches.

Give the agent a read-only status command returning store, build, stage, check outcomes, blocker and next action in JSON. Render the same state in Spanish. Persist nonsecret checkpoints atomically under the existing POS work directory. Recheck actual outputs on restart. Detect existing installations before replacing files or services. If Apply started and completion is uncertain, stop for reconciliation. Never infer success from a folder or a prior click.

## 2. Eliminate file matching and blind approvals

Derive role and codes from the store choice. Transfer Blanco’s verified Tailscale URL and build identity with the kit. Match exports and signed profiles by confirmed store, record hashes and timestamps, and reject duplicates, missing stores, stale sessions and ambiguous media. Work only on private copies. Detect sales after the freeze through operator confirmation before approval.

Split inspection from application without regenerating the reviewed snapshot. Use the same cleanup logic and cutoff for preview and apply. Inspection totals currently use a different catalog path. Show the actual proposed stock, merges, exclusions, layaway balances and optional label reconciliation. Bind approval to build, inputs, policy and review hashes. Invalidate it on any change. Reject unexpected cleanup overrides. Correct the older CSV instructions in the packaged guide. Treat missing credentials, profile, seed or approved installer as blocking even when today's script prints a success message.

## 3. Finish without handling secrets twice

Verify local PostgreSQL availability and provision a fresh target only when safe. Replace the repeated database URL prompts with one protected local credential flow. Trace through migrator arguments, bootstrap, service and scheduled task. Remove plaintext from command lines, transcripts, status and handoffs. Verify the task can read its configuration under the Drive user after reboot and surface missed backups when that user is signed out.

Check local and remote health, create and verify a fresh encrypted backup, confirm Drive delivery and record offline key custody without collecting the key. Pass the matching package through the existing signed-profile and seed validation. Preserve administrator authentication, operational database locks and shared cashier grants. Reject mismatched store data before import. Keep visible top-bar F-keys consecutive.

## 4. Ship and prove the reduction

- Include the launcher and agent guide in the production ZIP. Keep relative references usable inside it. Update kit validation and fixtures in `tools/ci/publish_rolling_prerelease.py` and `tools/ci/test_publish_rolling_prerelease.py`. Preserve the four release assets and zero Actions artifacts.
- Add fixture tests for no winget, missing dependencies, wrong USB, changed snapshot, declined approval, interrupted Apply, repeated launch, unreachable Master, failed backup and an existing live database. Assert no extra writes and scan outputs for synthetic secret values. Run publishing tests, `RUSTUP_HOME=/data/Apps/rustup tools/test-workspace.sh` and desktop `pnpm typecheck && pnpm test && pnpm build`.
- Commit and push installation changes to `origin/main`. Retain and verify the exact rolling bytes. Rehearse install, reboot, resume, sync, offline sale, backup and isolated restore on disposable thin overlays under `/data/VMs/` from the existing LTSC 2021 `clean-base` using `/data/VMs/pos-win-test/scripts/vm.sh`. Remove overlays afterward. Record commit, run, SHA-256, role results, prompt counts and failures. Keep physical scanner, drawer and receipt checks pending until observed on real hardware.
- Have a Spanish-speaking operator complete the rehearsal using only the start screen and agent. Any required terminal command, technical file choice or trip to the long manual fails the usability target. Record the first point of confusion and retest after fixes.
