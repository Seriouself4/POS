#!/usr/bin/env python3
"""Static contract checks for Windows POS updater Phase 1 configuration and scripts."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
import re
import sys
import tempfile
import tomllib
import unittest
import zipfile

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "tools" / "ci"))
import publish_rolling_prerelease as pub  # noqa: E402

SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+$")
SHA_A = "a" * 40


class UpdaterContractTests(unittest.TestCase):
    def test_single_semver_source_synced(self) -> None:
        cargo = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        cargo_ver = cargo["workspace"]["package"]["version"]
        pkg = json.loads((REPO_ROOT / "apps" / "pos-desktop" / "package.json").read_text(encoding="utf-8"))
        pkg_ver = pkg["version"]
        tauri_conf = json.loads(
            (REPO_ROOT / "apps" / "pos-desktop" / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8")
        )
        tauri_ver = tauri_conf["version"]

        self.assertRegex(cargo_ver, SEMVER_RE, msg="Cargo.toml version must be strict SemVer X.Y.Z")
        self.assertEqual(cargo_ver, pkg_ver, msg="package.json version must match Cargo.toml")
        self.assertEqual(cargo_ver, tauri_ver, msg="tauri.conf.json version must match Cargo.toml")

    def test_tauri_nsis_and_updater_endpoint_contract(self) -> None:
        tauri_conf = json.loads(
            (REPO_ROOT / "apps" / "pos-desktop" / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8")
        )
        nsis = tauri_conf["bundle"]["windows"]["nsis"]
        self.assertEqual(nsis["installMode"], "currentUser")
        self.assertIs(nsis["displayLanguageSelector"], False)

        self.assertIs(tauri_conf["bundle"]["createUpdaterArtifacts"], False)

        endpoints = tauri_conf["plugins"]["updater"]["endpoints"]
        self.assertIsInstance(endpoints, list)
        self.assertGreaterEqual(len(endpoints), 1)
        self.assertIn("pubkey", tauri_conf["plugins"]["updater"])
        self.assertIsInstance(tauri_conf["plugins"]["updater"]["pubkey"], str)
        for endpoint in endpoints:
            with self.subTest(endpoint=endpoint):
                self.assertTrue(endpoint.startswith("https://"), msg="Updater endpoint must use HTTPS")
                self.assertIn(
                    "/api/v1/updates/{{target}}/{{arch}}/{{current_version}}",
                    endpoint,
                    msg="Updater endpoint must match Master route /api/v1/updates/{target}/{arch}/{current_version}",
                )
                self.assertNotIn("{{target}}-{{arch}}", endpoint)

    def test_capabilities_include_updater_and_process(self) -> None:
        cap = json.loads(
            (REPO_ROOT / "apps" / "pos-desktop" / "src-tauri" / "capabilities" / "default.json").read_text(
                encoding="utf-8"
            )
        )
        perms = set(cap["permissions"])
        self.assertIn("updater:default", perms)
        self.assertIn("process:default", perms)

    def test_phase1_scripts_present(self) -> None:
        self.assertTrue((REPO_ROOT / "apps" / "master-server" / "scripts" / "configure-tailscale-https.ps1").is_file())
        self.assertTrue((REPO_ROOT / "tools" / "production-setup" / "upgrade-pos-desktop.ps1").is_file())
        self.assertTrue((REPO_ROOT / "tools" / "production-setup" / "Actualizar-POS-Existente.bat").is_file())

    def test_prod_sentinels_cover_phase1_and_2a_updater_scripts(self) -> None:
        sentinels = set(pub.PROD_SENTINELS)
        required = (
            "Actualizar-POS-Existente.bat",
            "Publicar-Actualizacion-POS.bat",
            "Pausar-Distribucion-POS.bat",
            "Actualizar-Servidor-Master.bat",
            "tools/production-setup/upgrade-pos-desktop.ps1",
            "tools/production-setup/publish-pos-update.ps1",
            "tools/production-setup/pause-pos-update.ps1",
            "tools/production-setup/upgrade-master-server.ps1",
            "scripts/configure-tailscale-https.ps1",
        )
        for rel in required:
            with self.subTest(sentinel=rel):
                self.assertIn(rel, sentinels)
        self.assertFalse(any(p.endswith("test-updater-scripts.ps1") for p in sentinels))

    def test_workflow_updater_and_asset_invariants(self) -> None:
        caller = (REPO_ROOT / ".github" / "workflows" / "build-windows.yml").read_text(encoding="utf-8")
        reusable = (REPO_ROOT / ".github" / "workflows" / "_build-windows-reusable.yml").read_text(encoding="utf-8")

        self.assertEqual(caller.count("TAURI_UPDATER_PUBKEY: ${{ secrets.TAURI_UPDATER_PUBKEY }}"), 2)
        self.assertIn("TAURI_UPDATER_PUBKEY:", reusable)
        self.assertIn("test_updater_contracts.py", reusable)
        self.assertIn("test-updater-scripts.ps1", reusable)
        self.assertIn("createUpdaterArtifacts = $true", reusable)
        self.assertIn("createUpdaterArtifacts = $false", reusable)
        self.assertIn("--config $overridePath", reusable)
        self.assertIn('Where-Object { $_.Name -notlike "test-*.ps1" }', reusable)
        self.assertIn("updater-manifest.json", reusable)
        self.assertIn("updater_signed", reusable)
        self.assertIn("updater_target", reusable)
        self.assertEqual(
            pub.ALL_STABLE_ASSETS,
            ("POS-LocalTest.zip", "POS-Production-Kit.zip", "build-info.json", "SHA256SUMS.txt"),
        )
        for label, text in (("caller", caller), ("reusable", reusable)):
            with self.subTest(workflow=label):
                self.assertNotIn("actions/upload-artifact", text)
                self.assertNotIn("actions/download-artifact", text)

    def _create_staging(self, base: Path, *, updater_signed: bool = False, version: str = "0.1.0") -> tuple[Path, Path]:
        local_dir = base / "POS-LocalTest"
        prod_dir = base / "POS-Production-Kit"
        for rel in pub.LOCAL_SENTINELS:
            p = local_dir / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(f"local:{rel}".encode("utf-8"))
        (local_dir / "installer").mkdir(parents=True, exist_ok=True)
        (local_dir / "installer" / "POS-Setup.exe").write_bytes(b"local-installer")

        for rel in pub.PROD_SENTINELS:
            p = prod_dir / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(f"prod:{rel}".encode("utf-8"))
        (prod_dir / "installer").mkdir(parents=True, exist_ok=True)
        (prod_dir / "installer" / "POS-Setup.exe").write_bytes(b"prod-installer")

        meta = {
            "schema_version": 1,
            "commit_sha": SHA_A,
            "built_at_utc": "2026-12-26T00:00:00Z",
            "version": version,
            "updater_signed": updater_signed,
            "updater_target": "windows-x86_64",
        }
        (prod_dir / "kit-metadata.json").write_text(json.dumps(meta), encoding="utf-8")

        if updater_signed:
            exe_name = f"POS-Boutique_{version}_x64-setup.exe"
            exe_bytes = b"signed-setup-binary-v1"
            sig_text = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHNpZ25hdHVyZQo="
            updater_dir = prod_dir / "updater"
            updater_dir.mkdir(parents=True, exist_ok=True)
            (updater_dir / exe_name).write_bytes(exe_bytes)
            (updater_dir / f"{exe_name}.sig").write_text(sig_text + "\n", encoding="utf-8", newline="\n")
            master_sha = pub.sha256_file(prod_dir / "master-server.exe")
            manifest = {
                "schema_version": 1,
                "version": version,
                "target": "windows-x86_64",
                "file": exe_name,
                "signature": sig_text,
                "sha256": hashlib.sha256(exe_bytes).hexdigest(),
                "size": len(exe_bytes),
                "commit": SHA_A,
                "pub_date": "2026-12-26T00:00:00Z",
                "notes": "",
                "master_sha256": master_sha,
            }
            (updater_dir / "updater-manifest.json").write_text(json.dumps(manifest), encoding="utf-8")

        return local_dir, prod_dir

    def test_package_unsigned_kit_preserves_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = self._create_staging(base, updater_signed=False, version="0.1.0")
            out_dir = base / "out"
            info = pub.package_assets(
                local_dir=local_dir,
                prod_dir=prod_dir,
                out_dir=out_dir,
                repo=pub.ALLOWED_REPO,
                commit_sha=SHA_A,
                run_id="99",
                run_attempt="1",
            )
            self.assertEqual(info["version"], "0.1.0")
            self.assertIs(info["updater_signed"], False)
            self.assertEqual(info["updater_target"], "windows-x86_64")

    def test_package_signed_kit_validates_and_rejects_tampering(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = self._create_staging(base, updater_signed=True, version="0.1.0")
            out_dir = base / "out"
            info = pub.package_assets(
                local_dir=local_dir,
                prod_dir=prod_dir,
                out_dir=out_dir,
                repo=pub.ALLOWED_REPO,
                commit_sha=SHA_A,
                run_id="100",
                run_attempt="1",
            )
            self.assertEqual(info["version"], "0.1.0")
            self.assertIs(info["updater_signed"], True)
            self.assertEqual(info["updater_target"], "windows-x86_64")

            # Tamper with installer bytes inside ZIP and re-sign SHA256SUMS/build-info.json.
            prod_zip = out_dir / pub.PROD_ZIP
            tampered_zip = out_dir / "tampered.zip"
            with zipfile.ZipFile(prod_zip, "r") as zin, zipfile.ZipFile(tampered_zip, "w") as zout:
                for item in zin.infolist():
                    data = zin.read(item.filename)
                    if item.filename == "updater/POS-Boutique_0.1.0_x64-setup.exe":
                        data = b"tampered-installer-bytes"
                    zout.writestr(item, data)
            tampered_zip.replace(prod_zip)
            loaded = json.loads((out_dir / pub.BUILD_INFO_NAME).read_text(encoding="utf-8"))
            loaded["assets"][pub.PROD_ZIP] = {
                "sha256": pub.sha256_file(prod_zip),
                "size_bytes": prod_zip.stat().st_size,
            }
            (out_dir / pub.BUILD_INFO_NAME).write_text(json.dumps(loaded), encoding="utf-8")
            sums = pub.format_checksums({
                pub.LOCAL_ZIP: pub.sha256_file(out_dir / pub.LOCAL_ZIP),
                pub.PROD_ZIP: pub.sha256_file(prod_zip),
                pub.BUILD_INFO_NAME: pub.sha256_file(out_dir / pub.BUILD_INFO_NAME),
            })
            (out_dir / pub.CHECKSUMS_NAME).write_text(sums, encoding="utf-8", newline="\n")

            with self.assertRaisesRegex(pub.PublishError, "hash/size mismatch"):
                pub.validate_local_assets(
                    out_dir,
                    expected_repo=pub.ALLOWED_REPO,
                    expected_tag=pub.DEFAULT_TAG,
                )

    def test_rejects_unsigned_kit_claiming_signed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = self._create_staging(base, updater_signed=False, version="0.1.0")
            meta_path = prod_dir / "kit-metadata.json"
            meta = json.loads(meta_path.read_text(encoding="utf-8"))
            meta["updater_signed"] = True
            meta_path.write_text(json.dumps(meta), encoding="utf-8")
            with self.assertRaisesRegex(pub.PublishError, "updater_signed=true"):
                pub.package_assets(
                    local_dir=local_dir,
                    prod_dir=prod_dir,
                    out_dir=base / "out",
                    repo=pub.ALLOWED_REPO,
                    commit_sha=SHA_A,
                    run_id="101",
                    run_attempt="1",
                )

    def test_rejects_manifest_when_updater_signed_false(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = self._create_staging(base, updater_signed=True, version="0.1.0")
            meta_path = prod_dir / "kit-metadata.json"
            meta = json.loads(meta_path.read_text(encoding="utf-8"))
            meta["updater_signed"] = False
            meta_path.write_text(json.dumps(meta), encoding="utf-8")
            with self.assertRaisesRegex(pub.PublishError, "updater_signed=false"):
                pub.package_assets(
                    local_dir=local_dir,
                    prod_dir=prod_dir,
                    out_dir=base / "out",
                    repo=pub.ALLOWED_REPO,
                    commit_sha=SHA_A,
                    run_id="102",
                    run_attempt="1",
                )


if __name__ == "__main__":
    unittest.main()
