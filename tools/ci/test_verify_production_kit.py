import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import publish_rolling_prerelease as pub
from verify_production_kit import verify


class ProductionDownload(unittest.TestCase):
    def test_requires_trusted_metadata_and_exact_bytes_without_local_test(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            commit = "a" * 40
            kit = root / pub.PROD_ZIP
            kit.write_bytes(b"kit")
            digest = pub.sha256_file(kit)
            info = root / pub.BUILD_INFO_NAME
            info.write_text(json.dumps(dict(
                repo="Seriouself4/POS", tag="rolling", schema_version=1,
                commit_sha=commit, run_id=42,
                assets={pub.PROD_ZIP: dict(sha256=digest, size_bytes=3)})))
            sums = pub.format_checksums({
                pub.LOCAL_ZIP: "b" * 64, pub.PROD_ZIP: digest,
                pub.BUILD_INFO_NAME: pub.sha256_file(info)}, pub.PAYLOAD_ASSETS).encode()
            (root / pub.CHECKSUMS_NAME).write_bytes(sums)
            pin = hashlib.sha256(sums).hexdigest()
            self.assertEqual(verify(root, commit, "42", pin), digest)
            for args in [(commit, "42", "0"*64), (commit, "43", pin), ("c"*40, "42", pin)]:
                with self.assertRaises(pub.PublishError):
                    verify(root, *args)
            for path in (kit, info):
                original = path.read_bytes()
                path.write_bytes(b"x" * len(original))
                with self.assertRaises(pub.PublishError):
                    verify(root, commit, "42", pin)
                path.write_bytes(original)

    def test_updater_signed_flag_checked_against_zip(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            commit = "a" * 40
            kit = root / pub.PROD_ZIP
            exe_bytes = b"setup-exe-bytes"
            sig = "minisign-sig-line"
            with zipfile.ZipFile(kit, "w") as zf:
                zf.writestr("updater/POS-Boutique_0.1.0_x64-setup.exe", exe_bytes)
                zf.writestr("updater/POS-Boutique_0.1.0_x64-setup.exe.sig", sig)
                zf.writestr(
                    "updater/updater-manifest.json",
                    json.dumps(dict(
                        schema_version=1,
                        version="0.1.0",
                        target="windows-x86_64",
                        file="POS-Boutique_0.1.0_x64-setup.exe",
                        signature=sig,
                        sha256=hashlib.sha256(exe_bytes).hexdigest(),
                        size=len(exe_bytes),
                    )),
                )
            digest = pub.sha256_file(kit)
            info = root / pub.BUILD_INFO_NAME
            for signed, should_pass in ((True, True), (False, False)):
                info.write_text(json.dumps(dict(
                    repo="Seriouself4/POS", tag="rolling", schema_version=1,
                    commit_sha=commit, run_id=42, version="0.1.0",
                    updater_signed=signed, updater_target="windows-x86_64",
                    assets={pub.PROD_ZIP: dict(sha256=digest, size_bytes=kit.stat().st_size)})))
                sums = pub.format_checksums({
                    pub.LOCAL_ZIP: "b" * 64, pub.PROD_ZIP: digest,
                    pub.BUILD_INFO_NAME: pub.sha256_file(info)}, pub.PAYLOAD_ASSETS).encode()
                (root / pub.CHECKSUMS_NAME).write_bytes(sums)
                pin = hashlib.sha256(sums).hexdigest()
                if should_pass:
                    self.assertEqual(verify(root, commit, "42", pin), digest)
                else:
                    with self.assertRaises(pub.PublishError):
                        verify(root, commit, "42", pin)
