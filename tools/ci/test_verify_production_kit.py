import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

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
