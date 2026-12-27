# /// script
# dependencies = []
# ///
"""Verify a production-only download against independently authenticated pins."""
import argparse
import hashlib
import json
from pathlib import Path
import re

from publish_rolling_prerelease import (
    BUILD_INFO_NAME, CHECKSUMS_NAME, PAYLOAD_ASSETS, PROD_ZIP,
    PublishError, is_symlink_or_reparse, parse_checksums, sha256_file,
    validate_production_zip_updater,
)


def verify(directory: Path, commit: str, run_id: str, checksums_sha256: str) -> str:
    for name in (CHECKSUMS_NAME, BUILD_INFO_NAME, PROD_ZIP):
        path = directory / name
        if not path.is_file() or is_symlink_or_reparse(path):
            raise PublishError(f"Missing or unsafe file: {name}")
    raw = (directory / CHECKSUMS_NAME).read_bytes()
    if hashlib.sha256(raw).hexdigest() != checksums_sha256:
        raise PublishError("Untrusted SHA256SUMS.txt")
    sums = parse_checksums(raw, PAYLOAD_ASSETS)
    metadata = (directory / BUILD_INFO_NAME).read_bytes()
    if hashlib.sha256(metadata).hexdigest() != sums[BUILD_INFO_NAME]:
        raise PublishError("Metadata checksum mismatch")
    info = json.loads(metadata)
    if not (isinstance(info, dict) and info.get("schema_version") == 1
            and info.get("repo") == "Seriouself4/POS" and info.get("tag") == "rolling"
            and re.fullmatch("[a-f0-9]{40}", commit) and info.get("commit_sha") == commit
            and run_id.isdigit() and str(info.get("run_id")) == run_id):
        raise PublishError("Wrong repository, commit or build")
    assets = info.get("assets")
    entry = assets.get(PROD_ZIP) if isinstance(assets, dict) else None
    kit = directory / PROD_ZIP
    if not (isinstance(entry, dict) and entry.get("sha256") == sums[PROD_ZIP]
            and entry.get("size_bytes") == kit.stat().st_size > 0
            and sha256_file(kit) == sums[PROD_ZIP]):
        raise PublishError("Production kit size or digest mismatch")
    validate_production_zip_updater(kit, info)
    return sums[PROD_ZIP]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--checksums-sha256", required=True,
                        help="Trusted digest from the authenticated release API or approval record")
    args = parser.parse_args()
    try:
        print(verify(args.directory, args.commit, args.run_id, args.checksums_sha256))
    except (OSError, ValueError, PublishError) as exc:
        parser.error(str(exc))
