#!/usr/bin/env python3
"""Package and safely publish the rolling Windows prerelease assets for POS.

Uses Python 3 standard library only, works on Linux and Windows, and never
invokes a shell.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from datetime import datetime, timezone
import fnmatch
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from typing import Callable, Protocol
from urllib.parse import quote
import zipfile

ALLOWED_REPO = "Seriouself4/POS"
ALLOWED_REF = "refs/heads/main"
ALLOWED_BRANCH = "main"
ALLOWED_EVENTS = frozenset({"push", "workflow_dispatch"})
DEFAULT_TAG = "rolling"

DEFAULT_MAX_FILE_BYTES = 250 * 1024 * 1024
DEFAULT_MAX_ZIP_BYTES = 500 * 1024 * 1024

LOCAL_ZIP = "POS-LocalTest.zip"
PROD_ZIP = "POS-Production-Kit.zip"
BUILD_INFO_NAME = "build-info.json"
CHECKSUMS_NAME = "SHA256SUMS.txt"

PAYLOAD_ASSETS = (LOCAL_ZIP, PROD_ZIP, BUILD_INFO_NAME)
ALL_STABLE_ASSETS = (LOCAL_ZIP, PROD_ZIP, BUILD_INFO_NAME, CHECKSUMS_NAME)

STAGE_PREFIX_ROOT = "__pos_stage_"
PREV_PREFIX = "__pos_prev__"
PREV_META_NAME = "__pos_prev_meta.json"
PUBLISHER_MARKERS = frozenset({BUILD_INFO_NAME, CHECKSUMS_NAME, PREV_META_NAME})

FIREBIRD_WIN32_FILES = (
    "fbembed.dll",
    "fbclient.dll",
    "gbak.exe",
    "isql.exe",
    "icudt30.dll",
    "icuin30.dll",
    "icuuc30.dll",
    "ib_util.dll",
    "firebird.msg",
    "msvcr80.dll",
    "msvcp80.dll",
    "Microsoft.VC80.CRT.manifest",
    "intl/fbintl.dll",
)

LOCAL_SENTINELS = (
    "pos-desktop.exe",
    "store-port-wizard.exe",
    "1-Preparar-Prueba-Local.bat",
    "tools/local-test/prepare-local-test.ps1",
    "fdb-migrator-win32/fdb-migrator.exe",
    "local-test-handbook.md",
    *tuple(f"fbembed/{rel}" for rel in FIREBIRD_WIN32_FILES),
    *tuple(f"fdb-migrator-win32/{rel}" for rel in FIREBIRD_WIN32_FILES),
)

PROD_SENTINELS = (
    "master-server.exe",
    "store-port-wizard.exe",
    "Empezar-POS.bat",
    "tools/production-setup/prepare-production-migration.ps1",
    "tools/production-setup/reconcile-staggered-store.ps1",
    "Opcional-Actualizar-Sucursal-Rezagada.bat",
    "2-Preparar-Migracion-3-Tiendas.bat",
    "3-Instalar-Servidor-Master.bat",
    "Configurar-Hardware-POS.bat",
    "Actualizar-POS-Existente.bat",
    "Publicar-Actualizacion-POS.bat",
    "Pausar-Distribucion-POS.bat",
    "Actualizar-Servidor-Master.bat",
    "tools/production-setup/start-pos-cutover.ps1",
    "tools/production-setup/configure-production-hardware.ps1",
    "tools/production-setup/cutover-status.ps1",
    "tools/production-setup/cutover-common.ps1",
    "tools/production-setup/secret-store.ps1",
    "tools/production-setup/setup-master-production.ps1",
    "tools/production-setup/upgrade-pos-desktop.ps1",
    "tools/production-setup/publish-pos-update.ps1",
    "tools/production-setup/pause-pos-update.ps1",
    "tools/production-setup/upgrade-master-server.ps1",
    "scripts/install-windows-service.ps1",
    "scripts/configure-tailscale-https.ps1",
    "fdb-migrator-win32/fdb-migrator.exe",
    "cutover-runbook.md",
    "agent-aided-cutover.md",
    "kit-metadata.json",
    *tuple(f"fbembed/{rel}" for rel in FIREBIRD_WIN32_FILES),
    *tuple(f"fdb-migrator-win32/{rel}" for rel in FIREBIRD_WIN32_FILES),
)

UPDATER_MANIFEST_REL = "updater/updater-manifest.json"
UPDATER_TARGET = "windows-x86_64"
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+$")

SHA_RE = re.compile(r"^[0-9a-f]{40}$")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
SAFE_ID_RE = re.compile(r"^[A-Za-z0-9_-]+$")
HTTP_STATUS_RE = re.compile(r"\bHTTP\s+(\d{3})\b", re.IGNORECASE)

SENSITIVE_NAME_PATTERNS = (
    ".env",
    ".env.*",
    "*.env",
    "*.env.*",
    "*.key",
    "*.pem",
    "*.pfx",
    "*.p12",
    "*age-key*",
    "*secret*",
    "*.fdb",
    "*.fbk",
    "*.db",
    "id_rsa*",
    "id_ed25519*",
)

ALLOWED_SENSITIVE_NAME_PATHS = frozenset({
    "tools/production-setup/secret-store.ps1",
    "scripts/secret-store.ps1",
})

TRANSIENT_STATUS_CODES = frozenset({429, 500, 502, 503, 504})
NON_RETRYABLE_STATUS_CODES = frozenset({400, 401, 403, 404, 405, 409, 422})
TRANSIENT_MESSAGE_MARKERS = (
    "timed out",
    "timeout",
    "connection reset",
    "connection refused",
    "unexpected eof",
    "eof",
    "temporary failure",
    "tls handshake",
    "name resolution",
    "could not resolve host",
    "broken pipe",
    "network is unreachable",
    "bad gateway",
    "service unavailable",
    "gateway timeout",
)

DETERMINISTIC_ZIP_TIME = (2026, 1, 1, 0, 0, 0)
HASH_CHUNK_SIZE = 1024 * 1024


class PublishError(RuntimeError):
    """Domain error raised when packaging or publishing validation fails."""


class GitHubError(RuntimeError):
    """Error raised by GitHub API calls."""

    def __init__(self, message: str, status: int | None = None, retryable: bool = False) -> None:
        super().__init__(message)
        self.status = status
        self.retryable = retryable


@dataclass(frozen=True)
class ReleaseAsset:
    id: int
    name: str
    size: int


@dataclass(frozen=True)
class ReleaseInfo:
    id: int
    tag_name: str
    name: str
    body: str
    draft: bool
    prerelease: bool
    is_latest: bool
    target_commitish: str
    assets: tuple[ReleaseAsset, ...]

    def asset_map(self) -> dict[str, ReleaseAsset]:
        return {asset.name: asset for asset in self.assets}


class GitHubClient(Protocol):
    def get_branch_sha(self, repo: str, branch: str) -> str: ...
    def get_tag_sha(self, repo: str, tag: str) -> str | None: ...
    def get_release_by_tag(self, repo: str, tag: str) -> ReleaseInfo | None: ...
    def get_release(self, repo: str, release_id: int) -> ReleaseInfo: ...
    def create_release(
        self,
        repo: str,
        *,
        tag_name: str,
        target_commitish: str,
        name: str,
        body: str,
        draft: bool,
        prerelease: bool,
        make_latest: str,
    ) -> ReleaseInfo: ...
    def update_release(
        self,
        repo: str,
        release_id: int,
        *,
        target_commitish: str | None = None,
        name: str | None = None,
        body: str | None = None,
        draft: bool | None = None,
        prerelease: bool | None = None,
        make_latest: str | None = None,
    ) -> ReleaseInfo: ...
    def delete_release(self, repo: str, release_id: int) -> None: ...
    def update_tag_ref(self, repo: str, tag: str, commit_sha: str, *, force: bool = True) -> None: ...
    def upload_asset(self, repo: str, release_id: int, asset_name: str, file_path: Path) -> ReleaseAsset: ...
    def download_asset(self, repo: str, asset_id: int, dest_path: Path) -> None: ...
    def delete_asset(self, repo: str, asset_id: int) -> None: ...


def stage_prefix(run_id: str, run_attempt: str) -> str:
    return f"{STAGE_PREFIX_ROOT}{run_id}_{run_attempt}__"


def is_publisher_temp_asset(name: str) -> bool:
    return name.startswith(STAGE_PREFIX_ROOT) or name.startswith(PREV_PREFIX) or name == PREV_META_NAME


def utc_now_iso() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while True:
            chunk = handle.read(HASH_CHUNK_SIZE)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def is_symlink_or_reparse(path: Path) -> bool:
    try:
        st = os.lstat(path)
    except OSError as exc:
        raise PublishError(f"Unable to stat {path}: {exc}") from exc
    if stat.S_ISLNK(st.st_mode):
        return True
    reparse_attr = getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
    file_attrs = getattr(st, "st_file_attributes", 0)
    if reparse_attr and (file_attrs & reparse_attr):
        return True
    return False


def _validate_rel_posix(rel_posix: str) -> None:
    if not rel_posix or rel_posix.startswith("/") or "\\" in rel_posix or ":" in rel_posix:
        raise PublishError(f"Unsafe relative path: {rel_posix!r}")
    parts = rel_posix.split("/")
    if any(part in ("", ".", "..") for part in parts):
        raise PublishError(f"Path traversal or invalid segment in: {rel_posix!r}")


def _is_sensitive_path(rel_posix: str) -> bool:
    parts = rel_posix.split("/")
    if any(part.lower() == ".git" for part in parts):
        return True
    if rel_posix in ALLOWED_SENSITIVE_NAME_PATHS:
        return False
    name_lower = parts[-1].lower()
    return any(fnmatch.fnmatch(name_lower, pattern) for pattern in SENSITIVE_NAME_PATTERNS)


def _scan_staging_dir(
    root: Path,
    sentinels: tuple[str, ...],
    label: str,
    max_file_bytes: int,
) -> dict[str, tuple[Path, str, int]]:
    if not root.exists():
        raise PublishError(f"{label} staging directory does not exist: {root}")
    if is_symlink_or_reparse(root):
        raise PublishError(f"{label} staging directory must not be a symlink: {root}")
    if not root.is_dir():
        raise PublishError(f"{label} staging path is not a directory: {root}")

    root_real = os.path.realpath(root)
    files: dict[str, tuple[Path, str, int]] = {}

    for current_root, dirnames, filenames in os.walk(root, followlinks=False):
        current_path = Path(current_root)
        dirnames.sort()
        filenames.sort()

        for dirname in dirnames:
            dpath = current_path / dirname
            if is_symlink_or_reparse(dpath):
                raise PublishError(f"{label}: symlink directory rejected: {dpath}")
            rel_dir = dpath.relative_to(root).as_posix()
            _validate_rel_posix(rel_dir)
            if rel_dir.split("/")[0].lower() == ".git":
                raise PublishError(f"{label}: sensitive .git directory rejected: {rel_dir}")

        for filename in filenames:
            fpath = current_path / filename
            if is_symlink_or_reparse(fpath):
                raise PublishError(f"{label}: symlink file rejected: {fpath}")
            real_path = os.path.realpath(fpath)
            if os.path.commonpath([root_real, real_path]) != root_real:
                raise PublishError(f"{label}: path escapes staging root: {fpath}")

            rel_posix = fpath.relative_to(root).as_posix()
            _validate_rel_posix(rel_posix)

            if _is_sensitive_path(rel_posix):
                raise PublishError(f"{label}: unexpected sensitive file rejected: {rel_posix}")

            st = os.lstat(fpath)
            if not stat.S_ISREG(st.st_mode):
                raise PublishError(f"{label}: non-regular file rejected: {rel_posix}")
            if st.st_size == 0:
                raise PublishError(f"{label}: 0-byte file rejected: {rel_posix}")
            if st.st_size > max_file_bytes:
                raise PublishError(
                    f"{label}: oversized file rejected ({st.st_size} > {max_file_bytes} bytes): {rel_posix}"
                )

            files[rel_posix] = (fpath, sha256_file(fpath), st.st_size)

    if not files:
        raise PublishError(f"{label}: staging directory is empty: {root}")

    missing = [req for req in sentinels if req not in files]
    if missing:
        raise PublishError(f"{label}: missing required sentinel files: {', '.join(missing)}")

    has_installer = any(
        len(rel.split("/")) == 2
        and rel.split("/")[0] == "installer"
        and PurePosixPath(rel).suffix.lower() in {".exe", ".msi"}
        for rel in files
    )
    if not has_installer:
        raise PublishError(f"{label}: missing installer (*.exe or *.msi) under installer/")

    return files


def _write_and_verify_zip(
    files: dict[str, tuple[Path, str, int]],
    zip_path: Path,
    label: str,
    max_zip_bytes: int,
) -> tuple[str, int]:
    zip_path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(zip_path, mode="w", compression=zipfile.ZIP_DEFLATED) as zf:
        for rel_posix in sorted(files):
            src_path, _, _ = files[rel_posix]
            info = zipfile.ZipInfo(filename=rel_posix, date_time=DETERMINISTIC_ZIP_TIME)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            with src_path.open("rb") as src, zf.open(info, mode="w") as dst:
                shutil.copyfileobj(src, dst, length=HASH_CHUNK_SIZE)

    zip_size = zip_path.stat().st_size
    if zip_size == 0:
        raise PublishError(f"{label}: created ZIP is 0 bytes: {zip_path}")
    if zip_size > max_zip_bytes:
        raise PublishError(
            f"{label}: created ZIP exceeds size limit ({zip_size} > {max_zip_bytes} bytes): {zip_path}"
        )

    with tempfile.TemporaryDirectory(prefix="pos_zip_verify_") as tmp:
        tmp_root = Path(tmp)
        tmp_real = os.path.realpath(tmp_root)
        seen: set[str] = set()
        with zipfile.ZipFile(zip_path, mode="r") as zf:
            for info in zf.infolist():
                if info.is_dir():
                    continue
                _validate_rel_posix(info.filename)
                mode = (info.external_attr >> 16) & 0o170000
                if mode == stat.S_IFLNK:
                    raise PublishError(f"{label}: symlink entry inside ZIP: {info.filename}")
                if info.filename in seen:
                    raise PublishError(f"{label}: duplicate entry inside ZIP: {info.filename}")
                seen.add(info.filename)
                dest = tmp_root.joinpath(*info.filename.split("/"))
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest_real = os.path.realpath(dest.parent)
                if os.path.commonpath([tmp_real, dest_real]) != tmp_real:
                    raise PublishError(f"{label}: ZIP extraction escapes temp dir: {info.filename}")
                with zf.open(info, mode="r") as src, dest.open("wb") as dst:
                    shutil.copyfileobj(src, dst, length=HASH_CHUNK_SIZE)

        expected_keys = set(files)
        if seen != expected_keys:
            extra = sorted(seen - expected_keys)
            missing = sorted(expected_keys - seen)
            raise PublishError(
                f"{label}: ZIP path parity mismatch (missing={missing}, extra={extra})"
            )

        for rel_posix, (_, expected_sha, expected_size) in files.items():
            extracted = tmp_root.joinpath(*rel_posix.split("/"))
            actual_size = extracted.stat().st_size
            actual_sha = sha256_file(extracted)
            if actual_size != expected_size or actual_sha != expected_sha:
                raise PublishError(
                    f"{label}: ZIP parity mismatch for {rel_posix} "
                    f"(expected {expected_sha}/{expected_size}, got {actual_sha}/{actual_size})"
                )

    return sha256_file(zip_path), zip_size


def format_checksums(entries: dict[str, str], ordered_names: tuple[str, ...] = PAYLOAD_ASSETS) -> str:
    lines = []
    for name in ordered_names:
        digest = entries[name]
        if not SHA256_RE.fullmatch(digest):
            raise PublishError(f"Invalid SHA-256 digest for {name}: {digest!r}")
        lines.append(f"{digest}  {name}")
    return "\n".join(lines) + "\n"


def parse_checksums(content: bytes, expected_names: tuple[str, ...] = PAYLOAD_ASSETS) -> dict[str, str]:
    if b"\r" in content:
        raise PublishError("SHA256SUMS.txt must use LF line endings only")
    try:
        text = content.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise PublishError(f"SHA256SUMS.txt is not valid UTF-8: {exc}") from exc

    parsed: dict[str, str] = {}
    for raw_line in text.splitlines():
        if not raw_line:
            continue
        parts = raw_line.split("  ")
        if len(parts) != 2:
            raise PublishError(f"Malformed SHA256SUMS.txt line: {raw_line!r}")
        digest, name = parts
        if not SHA256_RE.fullmatch(digest):
            raise PublishError(f"Invalid SHA-256 digest in SHA256SUMS.txt: {digest!r}")
        if name in parsed:
            raise PublishError(f"Duplicate filename in SHA256SUMS.txt: {name}")
        parsed[name] = digest

    expected_set = set(expected_names)
    if set(parsed) != expected_set:
        raise PublishError(
            f"SHA256SUMS.txt entries mismatch (expected={sorted(expected_set)}, got={sorted(parsed)})"
        )
    return parsed


def _write_lf_text(path: Path, text: str) -> None:
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)


def _validate_identifiers(*, repo: str, commit_sha: str, run_id: str, run_attempt: str) -> None:
    if not repo or "/" not in repo:
        raise PublishError(f"Invalid repository identifier: {repo!r}")
    if not SHA_RE.fullmatch(commit_sha):
        raise PublishError(f"commit_sha must be a 40-char lowercase hex SHA: {commit_sha!r}")
    if not SAFE_ID_RE.fullmatch(run_id):
        raise PublishError(f"Invalid run_id: {run_id!r}")
    if not SAFE_ID_RE.fullmatch(run_attempt):
        raise PublishError(f"Invalid run_attempt: {run_attempt!r}")


def _validate_updater_manifest_fields(
    manifest: object,
    *,
    expected_version: str | None = None,
) -> tuple[str, str, int, str]:
    if not isinstance(manifest, dict):
        raise PublishError("updater-manifest.json must be a JSON object")
    if manifest.get("schema_version") != 1:
        raise PublishError(
            f"Unsupported updater-manifest.json schema_version: {manifest.get('schema_version')!r}"
        )
    target = manifest.get("target")
    if target != UPDATER_TARGET:
        raise PublishError(f"updater-manifest.json target mismatch: {target!r} != {UPDATER_TARGET!r}")
    version = manifest.get("version")
    if not isinstance(version, str) or not SEMVER_RE.fullmatch(version):
        raise PublishError(f"Invalid updater-manifest.json version: {version!r}")
    if expected_version and version != expected_version:
        raise PublishError(
            f"updater-manifest.json version mismatch: {version!r} != {expected_version!r}"
        )
    file_name = manifest.get("file")
    if not isinstance(file_name, str) or not file_name or "/" in file_name or "\\" in file_name:
        raise PublishError(f"Invalid updater-manifest.json file name: {file_name!r}")
    if not file_name.lower().endswith(".exe"):
        raise PublishError(f"updater-manifest.json file must be an .exe: {file_name!r}")
    signature = manifest.get("signature")
    if not isinstance(signature, str) or not signature.strip():
        raise PublishError("updater-manifest.json signature must be a non-empty string")
    sha256 = manifest.get("sha256")
    if not isinstance(sha256, str) or not SHA256_RE.fullmatch(sha256):
        raise PublishError(f"Invalid updater-manifest.json sha256: {sha256!r}")
    size = manifest.get("size")
    if isinstance(size, bool) or not isinstance(size, int) or size <= 0:
        raise PublishError(f"Invalid updater-manifest.json size: {size!r}")
    master_sha = manifest.get("master_sha256", "")
    if master_sha != "" and (not isinstance(master_sha, str) or not SHA256_RE.fullmatch(master_sha)):
        raise PublishError(f"Invalid updater-manifest.json master_sha256: {master_sha!r}")
    return file_name, sha256, size, signature.strip()


def _extract_updater_metadata(
    prod_files: dict[str, tuple[Path, str, int]],
) -> tuple[str, bool, str]:
    """Validate kit-metadata.json and updater/ artifacts in the staging directory."""
    meta_path = prod_files["kit-metadata.json"][0]
    try:
        meta_raw = meta_path.read_text(encoding="utf-8-sig")
        meta = json.loads(meta_raw)
    except (OSError, json.JSONDecodeError):
        if UPDATER_MANIFEST_REL in prod_files:
            raise PublishError("updater/updater-manifest.json present without valid JSON kit-metadata.json")
        return "", False, UPDATER_TARGET

    if not isinstance(meta, dict):
        raise PublishError("kit-metadata.json must be a JSON object")

    version_raw = meta.get("version", "")
    if version_raw is None:
        version_raw = ""
    if not isinstance(version_raw, str):
        raise PublishError(f"kit-metadata.json version must be a string: {version_raw!r}")
    if version_raw and not SEMVER_RE.fullmatch(version_raw):
        raise PublishError(f"kit-metadata.json version must be SemVer X.Y.Z: {version_raw!r}")

    updater_target = meta.get("updater_target", UPDATER_TARGET)
    if not isinstance(updater_target, str) or not updater_target:
        raise PublishError(f"kit-metadata.json updater_target must be a non-empty string: {updater_target!r}")

    updater_signed = meta.get("updater_signed", False)
    if not isinstance(updater_signed, bool):
        raise PublishError(f"kit-metadata.json updater_signed must be a boolean: {updater_signed!r}")

    has_manifest = UPDATER_MANIFEST_REL in prod_files
    if not updater_signed:
        if has_manifest:
            raise PublishError("kit-metadata.json has updater_signed=false but updater-manifest.json is staged")
        return version_raw, False, updater_target

    if not has_manifest:
        raise PublishError("kit-metadata.json claims updater_signed=true but updater/updater-manifest.json is missing")

    manifest_path = prod_files[UPDATER_MANIFEST_REL][0]
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
    except (OSError, json.JSONDecodeError) as exc:
        raise PublishError(f"Invalid updater/updater-manifest.json: {exc}") from exc

    file_name, expected_sha, expected_size, expected_sig = _validate_updater_manifest_fields(
        manifest,
        expected_version=version_raw or None,
    )
    exe_rel = f"updater/{file_name}"
    sig_rel = f"updater/{file_name}.sig"
    if exe_rel not in prod_files:
        raise PublishError(f"Missing signed updater installer in staging dir: {exe_rel}")
    if sig_rel not in prod_files:
        raise PublishError(f"Missing signed updater signature in staging dir: {sig_rel}")

    _, actual_sha, actual_size = prod_files[exe_rel]
    if actual_sha != expected_sha or actual_size != expected_size:
        raise PublishError(
            f"Signed updater digest/size mismatch for {exe_rel}: "
            f"manifest={expected_sha}/{expected_size}, actual={actual_sha}/{actual_size}"
        )

    actual_sig = prod_files[sig_rel][0].read_text(encoding="utf-8-sig").strip()
    if not actual_sig or actual_sig != expected_sig:
        raise PublishError(f"Signed updater signature mismatch for {sig_rel}")

    master_sha = manifest.get("master_sha256", "")
    if master_sha and "master-server.exe" in prod_files and prod_files["master-server.exe"][1] != master_sha:
        raise PublishError("updater-manifest.json master_sha256 does not match staged master-server.exe")

    return str(manifest["version"]), True, updater_target


def validate_production_zip_updater(prod_zip_path: Path, build_info: dict[str, object]) -> None:
    """Validate updater consistency inside POS-Production-Kit.zip against build-info.json."""
    updater_signed = build_info.get("updater_signed")
    if updater_signed is not None and not isinstance(updater_signed, bool):
        raise PublishError(f"build-info.json updater_signed must be a boolean: {updater_signed!r}")

    if updater_signed is not True and not zipfile.is_zipfile(prod_zip_path):
        return

    try:
        zf = zipfile.ZipFile(prod_zip_path, mode="r")
    except (OSError, zipfile.BadZipFile) as exc:
        raise PublishError(f"Invalid production kit ZIP: {exc}") from exc

    with zf:
        names = set(zf.namelist())
        has_manifest = UPDATER_MANIFEST_REL in names
        if updater_signed is not True:
            if updater_signed is False and has_manifest:
                raise PublishError(
                    "build-info.json has updater_signed=false but POS-Production-Kit.zip contains updater-manifest.json"
                )
            return

        if not has_manifest:
            raise PublishError(
                "build-info.json claims updater_signed=true but updater/updater-manifest.json is missing from ZIP"
            )
        try:
            manifest = json.loads(zf.read(UPDATER_MANIFEST_REL).decode("utf-8-sig"))
        except (KeyError, UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise PublishError(f"Invalid updater/updater-manifest.json inside ZIP: {exc}") from exc

        expected_ver = build_info.get("version")
        file_name, expected_sha, expected_size, expected_sig = _validate_updater_manifest_fields(
            manifest,
            expected_version=expected_ver if isinstance(expected_ver, str) and expected_ver else None,
        )
        exe_rel = f"updater/{file_name}"
        sig_rel = f"updater/{file_name}.sig"
        if exe_rel not in names:
            raise PublishError(f"Missing {exe_rel} in POS-Production-Kit.zip")
        if sig_rel not in names:
            raise PublishError(f"Missing {sig_rel} in POS-Production-Kit.zip")

        exe_bytes = zf.read(exe_rel)
        actual_size = len(exe_bytes)
        actual_sha = hashlib.sha256(exe_bytes).hexdigest()
        if actual_size != expected_size or actual_sha != expected_sha:
            raise PublishError(
                f"Updater installer hash/size mismatch inside ZIP for {exe_rel}: "
                f"manifest={expected_sha}/{expected_size}, actual={actual_sha}/{actual_size}"
            )
        try:
            actual_sig = zf.read(sig_rel).decode("utf-8-sig").strip()
        except UnicodeDecodeError as exc:
            raise PublishError(f"Invalid UTF-8 signature file {sig_rel} in ZIP: {exc}") from exc
        if not actual_sig or actual_sig != expected_sig:
            raise PublishError(f"Updater signature mismatch inside ZIP for {sig_rel}")


def validate_local_assets(
    assets_dir: Path,
    *,
    expected_repo: str,
    expected_tag: str,
    expected_commit_sha: str | None = None,
    expected_run_id: str | None = None,
    expected_run_attempt: str | None = None,
) -> tuple[dict[str, str], dict[str, object]]:
    """Validate local 4-file release bundle and return (checksums, build_info)."""
    if not assets_dir.is_dir():
        raise PublishError(f"Assets directory does not exist: {assets_dir}")

    for name in ALL_STABLE_ASSETS:
        p = assets_dir / name
        if not p.exists():
            raise PublishError(f"Missing required release asset: {p}")
        if is_symlink_or_reparse(p):
            raise PublishError(f"Release asset must not be a symlink: {p}")
        if not p.is_file() or p.stat().st_size == 0:
            raise PublishError(f"Release asset must be a non-empty regular file: {p}")

    sums = parse_checksums((assets_dir / CHECKSUMS_NAME).read_bytes(), PAYLOAD_ASSETS)
    for name in PAYLOAD_ASSETS:
        actual = sha256_file(assets_dir / name)
        if actual != sums[name]:
            raise PublishError(
                f"Checksum mismatch for {name}: expected {sums[name]}, got {actual}"
            )

    try:
        build_info = json.loads((assets_dir / BUILD_INFO_NAME).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise PublishError(f"Invalid build-info.json: {exc}") from exc

    if not isinstance(build_info, dict):
        raise PublishError("build-info.json must be a JSON object")
    if build_info.get("schema_version") != 1:
        raise PublishError(f"Unsupported build-info.json schema_version: {build_info.get('schema_version')!r}")
    if build_info.get("repo") != expected_repo:
        raise PublishError(f"build-info.json repo mismatch: {build_info.get('repo')!r} != {expected_repo!r}")
    if build_info.get("tag") != expected_tag:
        raise PublishError(f"build-info.json tag mismatch: {build_info.get('tag')!r} != {expected_tag!r}")

    commit_sha = build_info.get("commit_sha")
    if not isinstance(commit_sha, str) or not SHA_RE.fullmatch(commit_sha):
        raise PublishError(f"Invalid build-info.json commit_sha: {commit_sha!r}")
    if expected_commit_sha is not None and commit_sha != expected_commit_sha:
        raise PublishError(
            f"build-info.json commit_sha mismatch: {commit_sha} != {expected_commit_sha}"
        )
    if expected_run_id is not None and str(build_info.get("run_id")) != expected_run_id:
        raise PublishError(
            f"build-info.json run_id mismatch: {build_info.get('run_id')!r} != {expected_run_id!r}"
        )
    if expected_run_attempt is not None and str(build_info.get("run_attempt")) != expected_run_attempt:
        raise PublishError(
            f"build-info.json run_attempt mismatch: {build_info.get('run_attempt')!r} != {expected_run_attempt!r}"
        )

    assets_meta = build_info.get("assets")
    if not isinstance(assets_meta, dict):
        raise PublishError("build-info.json missing assets map")
    for zip_name in (LOCAL_ZIP, PROD_ZIP):
        entry = assets_meta.get(zip_name)
        if not isinstance(entry, dict):
            raise PublishError(f"build-info.json missing asset entry for {zip_name}")
        zip_path = assets_dir / zip_name
        actual_size = zip_path.stat().st_size
        if entry.get("sha256") != sums[zip_name]:
            raise PublishError(f"build-info.json sha256 mismatch for {zip_name}")
        if entry.get("size_bytes") != actual_size:
            raise PublishError(f"build-info.json size_bytes mismatch for {zip_name}")

    validate_production_zip_updater(assets_dir / PROD_ZIP, build_info)

    return sums, build_info


def package_assets(
    *,
    local_dir: Path,
    prod_dir: Path,
    out_dir: Path,
    repo: str,
    commit_sha: str,
    run_id: str,
    run_attempt: str,
    tag: str = DEFAULT_TAG,
    max_file_bytes: int = DEFAULT_MAX_FILE_BYTES,
    max_zip_bytes: int = DEFAULT_MAX_ZIP_BYTES,
) -> dict[str, object]:
    """Validate staging dirs, build root-layout ZIPs, verify parity, and write metadata."""
    _validate_identifiers(repo=repo, commit_sha=commit_sha, run_id=run_id, run_attempt=run_attempt)
    if max_file_bytes <= 0 or max_zip_bytes <= 0:
        raise PublishError("Size limits must be positive integers")

    local_files = _scan_staging_dir(local_dir, LOCAL_SENTINELS, "POS-LocalTest", max_file_bytes)
    prod_files = _scan_staging_dir(prod_dir, PROD_SENTINELS, "POS-Production-Kit", max_file_bytes)
    kit_version, updater_signed, updater_target = _extract_updater_metadata(prod_files)

    out_dir.mkdir(parents=True, exist_ok=True)
    local_zip_path = out_dir / LOCAL_ZIP
    prod_zip_path = out_dir / PROD_ZIP

    local_sha, local_size = _write_and_verify_zip(local_files, local_zip_path, "POS-LocalTest", max_zip_bytes)
    prod_sha, prod_size = _write_and_verify_zip(prod_files, prod_zip_path, "POS-Production-Kit", max_zip_bytes)

    build_info: dict[str, object] = {
        "schema_version": 1,
        "repo": repo,
        "tag": tag,
        "branch": ALLOWED_BRANCH,
        "commit_sha": commit_sha,
        "run_id": str(run_id),
        "run_attempt": str(run_attempt),
        "run_url": f"https://github.com/{repo}/actions/runs/{run_id}",
        "built_at_utc": utc_now_iso(),
        "version": kit_version,
        "updater_signed": updater_signed,
        "updater_target": updater_target,
        "assets": {
            LOCAL_ZIP: {"sha256": local_sha, "size_bytes": local_size},
            PROD_ZIP: {"sha256": prod_sha, "size_bytes": prod_size},
        },
    }
    build_info_path = out_dir / BUILD_INFO_NAME
    _write_lf_text(build_info_path, json.dumps(build_info, indent=2) + "\n")
    build_info_sha = sha256_file(build_info_path)

    checksums_text = format_checksums(
        {
            LOCAL_ZIP: local_sha,
            PROD_ZIP: prod_sha,
            BUILD_INFO_NAME: build_info_sha,
        },
        PAYLOAD_ASSETS,
    )
    _write_lf_text(out_dir / CHECKSUMS_NAME, checksums_text)

    validate_local_assets(
        out_dir,
        expected_repo=repo,
        expected_tag=tag,
        expected_commit_sha=commit_sha,
        expected_run_id=str(run_id),
        expected_run_attempt=str(run_attempt),
    )
    return build_info


def _parse_http_status(text: str) -> int | None:
    match = HTTP_STATUS_RE.search(text)
    if match:
        return int(match.group(1))
    return None


def _is_retryable_failure(status: int | None, message: str) -> bool:
    if status in NON_RETRYABLE_STATUS_CODES:
        return False
    if status in TRANSIENT_STATUS_CODES:
        return True
    if status is not None and 500 <= status <= 599:
        return True
    if status is not None and 400 <= status <= 499:
        return False
    lower = message.lower()
    return any(marker in lower for marker in TRANSIENT_MESSAGE_MARKERS)


class GhCliClient:
    """Production GitHubClient backed by `gh api` (no shell=True)."""

    def __init__(
        self,
        *,
        max_attempts: int = 4,
        base_delay_seconds: float = 1.0,
        sleep_fn: Callable[[float], None] = time.sleep,
        runner: Callable[..., subprocess.CompletedProcess] = subprocess.run,
    ) -> None:
        self._max_attempts = max_attempts
        self._base_delay = base_delay_seconds
        self._sleep = sleep_fn
        self._runner = runner

    def _run_with_retry(self, cmd: list[str], *, stdout_path: Path | None = None) -> bytes:
        last_err: GitHubError | None = None
        for attempt in range(1, self._max_attempts + 1):
            try:
                if stdout_path is not None:
                    with stdout_path.open("wb") as out_f:
                        proc = self._runner(
                            cmd,
                            stdout=out_f,
                            stderr=subprocess.PIPE,
                            check=False,
                            shell=False,
                        )
                    stderr_text = (proc.stderr or b"").decode("utf-8", errors="replace").strip()
                    stdout_bytes = b""
                else:
                    proc = self._runner(
                        cmd,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        check=False,
                        shell=False,
                    )
                    stdout_bytes = proc.stdout or b""
                    stderr_text = (proc.stderr or b"").decode("utf-8", errors="replace").strip()
            except OSError as exc:
                last_err = GitHubError(f"gh invocation failed: {exc}", status=None, retryable=True)
                if attempt < self._max_attempts:
                    self._sleep(self._base_delay * (2 ** (attempt - 1)))
                    continue
                raise last_err from exc

            if proc.returncode == 0:
                return stdout_bytes

            status = _parse_http_status(stderr_text)
            retryable = _is_retryable_failure(status, stderr_text)
            last_err = GitHubError(
                f"gh api failed (status={status}, rc={proc.returncode}): {stderr_text or 'no stderr'}",
                status=status,
                retryable=retryable,
            )
            if retryable and attempt < self._max_attempts:
                self._sleep(self._base_delay * (2 ** (attempt - 1)))
                continue
            raise last_err

        assert last_err is not None
        raise last_err

    def _api_json(self, method: str, endpoint: str, payload: dict[str, object] | None = None) -> object:
        cmd = ["gh", "api", "-X", method, "-H", "Accept: application/vnd.github+json", endpoint]
        if payload is not None:
            with tempfile.NamedTemporaryFile(mode="w", suffix=".json", delete=False, encoding="utf-8") as tmp:
                json.dump(payload, tmp)
                tmp_path = Path(tmp.name)
            try:
                raw = self._run_with_retry([*cmd, "--input", str(tmp_path)])
            finally:
                tmp_path.unlink(missing_ok=True)
        else:
            raw = self._run_with_retry(cmd)
        if not raw.strip():
            return None
        return json.loads(raw.decode("utf-8"))

    def _to_release_info(self, repo: str, data: dict[str, object]) -> ReleaseInfo:
        release_id = int(data["id"])  # type: ignore[arg-type]
        is_latest = False
        if not bool(data.get("draft")) and not bool(data.get("prerelease")):
            try:
                latest_data = self._api_json("GET", f"repos/{repo}/releases/latest")
                if isinstance(latest_data, dict) and latest_data.get("id") == release_id:
                    is_latest = True
            except GitHubError as exc:
                if exc.status != 404:
                    raise
        raw_assets = data.get("assets") or []
        assets = tuple(
            ReleaseAsset(
                id=int(a["id"]),
                name=str(a["name"]),
                size=int(a.get("size", 0)),
            )
            for a in raw_assets  # type: ignore[union-attr]
        )
        return ReleaseInfo(
            id=release_id,
            tag_name=str(data.get("tag_name") or ""),
            name=str(data.get("name") or ""),
            body=str(data.get("body") or ""),
            draft=bool(data.get("draft")),
            prerelease=bool(data.get("prerelease")),
            is_latest=is_latest,
            target_commitish=str(data.get("target_commitish") or ""),
            assets=assets,
        )

    def get_branch_sha(self, repo: str, branch: str) -> str:
        data = self._api_json("GET", f"repos/{repo}/git/ref/heads/{quote(branch, safe='/')}")
        assert isinstance(data, dict)
        return str(data["object"]["sha"]).lower()  # type: ignore[index]

    def get_tag_sha(self, repo: str, tag: str) -> str | None:
        try:
            data = self._api_json("GET", f"repos/{repo}/git/ref/tags/{quote(tag, safe='/')}")
        except GitHubError as exc:
            if exc.status == 404:
                return None
            raise
        assert isinstance(data, dict)
        return str(data["object"]["sha"]).lower()  # type: ignore[index]

    def get_release_by_tag(self, repo: str, tag: str) -> ReleaseInfo | None:
        try:
            data = self._api_json("GET", f"repos/{repo}/releases/tags/{quote(tag, safe='')}")
        except GitHubError as exc:
            if exc.status == 404:
                return None
            raise
        assert isinstance(data, dict)
        return self._to_release_info(repo, data)

    def get_release(self, repo: str, release_id: int) -> ReleaseInfo:
        data = self._api_json("GET", f"repos/{repo}/releases/{release_id}")
        assert isinstance(data, dict)
        return self._to_release_info(repo, data)

    def create_release(
        self,
        repo: str,
        *,
        tag_name: str,
        target_commitish: str,
        name: str,
        body: str,
        draft: bool,
        prerelease: bool,
        make_latest: str,
    ) -> ReleaseInfo:
        payload = {
            "tag_name": tag_name,
            "target_commitish": target_commitish,
            "name": name,
            "body": body,
            "draft": draft,
            "prerelease": prerelease,
            "make_latest": make_latest,
        }
        data = self._api_json("POST", f"repos/{repo}/releases", payload)
        assert isinstance(data, dict)
        return self._to_release_info(repo, data)

    def update_release(
        self,
        repo: str,
        release_id: int,
        *,
        target_commitish: str | None = None,
        name: str | None = None,
        body: str | None = None,
        draft: bool | None = None,
        prerelease: bool | None = None,
        make_latest: str | None = None,
    ) -> ReleaseInfo:
        payload: dict[str, object] = {}
        if target_commitish is not None:
            payload["target_commitish"] = target_commitish
        if name is not None:
            payload["name"] = name
        if body is not None:
            payload["body"] = body
        if draft is not None:
            payload["draft"] = draft
        if prerelease is not None:
            payload["prerelease"] = prerelease
        if make_latest is not None:
            payload["make_latest"] = make_latest
        data = self._api_json("PATCH", f"repos/{repo}/releases/{release_id}", payload)
        assert isinstance(data, dict)
        return self._to_release_info(repo, data)

    def delete_release(self, repo: str, release_id: int) -> None:
        self._api_json("DELETE", f"repos/{repo}/releases/{release_id}")

    def update_tag_ref(self, repo: str, tag: str, commit_sha: str, *, force: bool = True) -> None:
        self._api_json(
            "PATCH",
            f"repos/{repo}/git/refs/tags/{quote(tag, safe='/')}",
            {"sha": commit_sha, "force": force},
        )

    def upload_asset(self, repo: str, release_id: int, asset_name: str, file_path: Path) -> ReleaseAsset:
        encoded = quote(asset_name, safe="")
        url = f"https://uploads.github.com/repos/{repo}/releases/{release_id}/assets?name={encoded}"
        cmd = [
            "gh",
            "api",
            "-X",
            "POST",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "Content-Type: application/octet-stream",
            "--input",
            str(file_path),
            url,
        ]
        raw = self._run_with_retry(cmd)
        data = json.loads(raw.decode("utf-8"))
        return ReleaseAsset(id=int(data["id"]), name=str(data["name"]), size=int(data.get("size", 0)))

    def download_asset(self, repo: str, asset_id: int, dest_path: Path) -> None:
        dest_path.parent.mkdir(parents=True, exist_ok=True)
        cmd = [
            "gh",
            "api",
            "-H",
            "Accept: application/octet-stream",
            f"repos/{repo}/releases/assets/{asset_id}",
        ]
        self._run_with_retry(cmd, stdout_path=dest_path)

    def delete_asset(self, repo: str, asset_id: int) -> None:
        self._api_json("DELETE", f"repos/{repo}/releases/assets/{asset_id}")


def format_release_title(commit_sha: str) -> str:
    return f"POS Rolling Prerelease ({commit_sha[:7]})"


def format_release_body(build_info: dict[str, object], checksums: dict[str, str]) -> str:
    commit_sha = str(build_info["commit_sha"])
    run_url = str(build_info["run_url"])
    run_id = str(build_info["run_id"])
    run_attempt = str(build_info["run_attempt"])
    built_at = str(build_info["built_at_utc"])
    lines = [
        "Automated rolling Windows prerelease built from `main`.",
        "",
        f"- **Commit**: `{commit_sha}`",
        f"- **Branch**: `{ALLOWED_BRANCH}`",
        f"- **Workflow Run**: [{run_id} (attempt {run_attempt})]({run_url})",
        f"- **Built (UTC)**: `{built_at}`",
        "",
        "## SHA-256 Checksums",
        "",
        "```text",
        format_checksums(checksums, PAYLOAD_ASSETS).rstrip("\n"),
        "```",
        "",
        "`SHA256SUMS.txt` is published last as the completion signal for consumers.",
    ]
    return "\n".join(lines) + "\n"


def format_incomplete_body(
    existing_body: str,
    *,
    target_sha: str,
    run_id: str,
    run_attempt: str,
    reason: str,
) -> str:
    banner = "\n".join(
        [
            "> **[INCOMPLETE / RECOVERY REQUIRED]**",
            ">",
            f"> Rolling prerelease update to `{target_sha}` (run `{run_id}`, attempt `{run_attempt}`) failed: {reason}",
            ">",
            "> **Recovery instructions:**",
            "> 1. Do **not** consume this release until `SHA256SUMS.txt` is restored and verified.",
            f"> 2. Inspect preserved backup assets prefixed with `{PREV_PREFIX}` and `{PREV_META_NAME}`.",
            "> 3. Re-run the `main` Windows build workflow to heal automatically, or restore the prior assets and `refs/tags/rolling` SHA listed in `" + PREV_META_NAME + "` before re-uploading `SHA256SUMS.txt` last.",
            "",
        ]
    )
    cleaned = existing_body.lstrip("\n")
    return f"{banner}\n{cleaned}" if cleaned else banner


def _replace_asset(
    client: GitHubClient,
    repo: str,
    release_id: int,
    asset_name: str,
    file_path: Path,
) -> ReleaseAsset:
    release = client.get_release(repo, release_id)
    for asset in release.assets:
        if asset.name == asset_name:
            client.delete_asset(repo, asset.id)
    return client.upload_asset(repo, release_id, asset_name, file_path)


def _delete_assets_matching(
    client: GitHubClient,
    repo: str,
    release_id: int,
    predicate: Callable[[str], bool],
) -> None:
    release = client.get_release(repo, release_id)
    for asset in release.assets:
        if predicate(asset.name):
            client.delete_asset(repo, asset.id)


def _download_and_verify_exact(
    client: GitHubClient,
    repo: str,
    release_id: int,
    name_map: dict[str, str],
    expected_sha256: dict[str, str],
    dest_dir: Path,
) -> None:
    release = client.get_release(repo, release_id)
    assets_by_name = release.asset_map()
    for logical_name, remote_name in name_map.items():
        asset = assets_by_name.get(remote_name)
        if asset is None:
            raise PublishError(f"Expected remote asset missing: {remote_name}")
        out_path = dest_dir / logical_name
        client.download_asset(repo, asset.id, out_path)
        actual = sha256_file(out_path)
        expected = expected_sha256[logical_name]
        if actual != expected:
            raise PublishError(
                f"Downloaded asset hash mismatch for {remote_name}: expected {expected}, got {actual}"
            )


def _try_download_verified_bundle(
    client: GitHubClient,
    repo: str,
    release: ReleaseInfo,
    prefix: str,
    dest_dir: Path,
    *,
    expected_commit_sha: str | None = None,
    expected_asset_hashes: dict[str, str] | None = None,
) -> dict[str, str] | None:
    """Download and verify a 4-file set (stable or prefixed). Return hashes or None."""
    assets_by_name = release.asset_map()
    remote_names = {name: f"{prefix}{name}" for name in ALL_STABLE_ASSETS}
    if any(rname not in assets_by_name for rname in remote_names.values()):
        return None

    dest_dir.mkdir(parents=True, exist_ok=True)
    hashes: dict[str, str] = {}
    try:
        for logical_name, remote_name in remote_names.items():
            out_path = dest_dir / logical_name
            client.download_asset(repo, assets_by_name[remote_name].id, out_path)
            digest = sha256_file(out_path)
            if expected_asset_hashes is not None and digest != expected_asset_hashes.get(logical_name):
                return None
            hashes[logical_name] = digest

        sums = parse_checksums((dest_dir / CHECKSUMS_NAME).read_bytes(), PAYLOAD_ASSETS)
        for name in PAYLOAD_ASSETS:
            if hashes[name] != sums[name]:
                return None

        build_info = json.loads((dest_dir / BUILD_INFO_NAME).read_text(encoding="utf-8"))
        if not isinstance(build_info, dict):
            return None
        if expected_commit_sha is not None and build_info.get("commit_sha") != expected_commit_sha:
            return None
        return hashes
    except (PublishError, GitHubError, OSError, json.JSONDecodeError):
        return None


def _check_existing_ownership(tag: str, tag_sha: str | None, release: ReleaseInfo | None) -> None:
    if tag_sha is not None and release is None:
        raise PublishError(
            f"Refusing to modify tag '{tag}': tag exists ({tag_sha}) without an associated release."
        )
    if release is not None:
        if not release.prerelease:
            raise PublishError(
                f"Refusing to modify release '{tag}': existing release is not a prerelease."
            )
        if release.is_latest:
            raise PublishError(
                f"Refusing to modify release '{tag}': existing release is marked Latest."
            )
        asset_names = {a.name for a in release.assets}
        has_marker = bool(asset_names & PUBLISHER_MARKERS)
        if asset_names and not has_marker:
            raise PublishError(
                f"Refusing to modify release '{tag}': release has non-empty assets without publisher metadata."
            )


def _upload_backup(
    client: GitHubClient,
    repo: str,
    release_id: int,
    backup_dir: Path,
    backup_hashes: dict[str, str],
    *,
    old_tag_sha: str,
    old_title: str,
    old_body: str,
) -> None:
    for name in ALL_STABLE_ASSETS:
        _replace_asset(client, repo, release_id, f"{PREV_PREFIX}{name}", backup_dir / name)

    meta = {
        "schema_version": 1,
        "old_tag_sha": old_tag_sha,
        "old_title": old_title,
        "old_body": old_body,
        "backed_up_at_utc": utc_now_iso(),
        "assets": {name: backup_hashes[name] for name in ALL_STABLE_ASSETS},
    }
    meta_path = backup_dir / PREV_META_NAME
    _write_lf_text(meta_path, json.dumps(meta, indent=2) + "\n")
    _replace_asset(client, repo, release_id, PREV_META_NAME, meta_path)


def _try_load_prev_backup(
    client: GitHubClient,
    repo: str,
    release: ReleaseInfo,
    backup_dir: Path,
) -> tuple[str, str, str, dict[str, str]] | None:
    assets_by_name = release.asset_map()
    if PREV_META_NAME not in assets_by_name:
        return None
    if any(f"{PREV_PREFIX}{name}" not in assets_by_name for name in ALL_STABLE_ASSETS):
        return None

    backup_dir.mkdir(parents=True, exist_ok=True)
    meta_path = backup_dir / PREV_META_NAME
    try:
        client.download_asset(repo, assets_by_name[PREV_META_NAME].id, meta_path)
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        if not isinstance(meta, dict):
            return None
        old_tag_sha = meta.get("old_tag_sha")
        old_title = meta.get("old_title")
        old_body = meta.get("old_body")
        expected_hashes = meta.get("assets")
        if (
            not isinstance(old_tag_sha, str)
            or not SHA_RE.fullmatch(old_tag_sha)
            or not isinstance(old_title, str)
            or not isinstance(old_body, str)
            or not isinstance(expected_hashes, dict)
        ):
            return None
        if set(expected_hashes) != set(ALL_STABLE_ASSETS):
            return None
        verified_hashes = _try_download_verified_bundle(
            client,
            repo,
            release,
            PREV_PREFIX,
            backup_dir,
            expected_commit_sha=old_tag_sha,
            expected_asset_hashes={k: str(v) for k, v in expected_hashes.items()},
        )
        if verified_hashes is None:
            return None
        return old_tag_sha, old_title, old_body, verified_hashes
    except (GitHubError, OSError, json.JSONDecodeError):
        return None


def _verify_published_state(
    client: GitHubClient,
    repo: str,
    tag: str,
    expected_tag_sha: str,
    expected_hashes: dict[str, str],
    verify_dir: Path,
) -> None:
    actual_tag_sha = client.get_tag_sha(repo, tag)
    if actual_tag_sha != expected_tag_sha:
        raise PublishError(
            f"Tag verification failed for '{tag}': expected {expected_tag_sha}, got {actual_tag_sha}"
        )
    release = client.get_release_by_tag(repo, tag)
    if release is None:
        raise PublishError(f"Release verification failed: release for '{tag}' not found")
    if release.draft:
        raise PublishError(f"Release verification failed: '{tag}' is still a draft")
    if not release.prerelease:
        raise PublishError(f"Release verification failed: '{tag}' is not marked prerelease")
    if release.is_latest:
        raise PublishError(f"Release verification failed: '{tag}' is incorrectly marked Latest")
    if release.target_commitish != expected_tag_sha:
        raise PublishError(
            f"Release verification failed: '{tag}' target_commitish expected "
            f"{expected_tag_sha}, got {release.target_commitish}"
        )
    _download_and_verify_exact(
        client,
        repo,
        release.id,
        {name: name for name in ALL_STABLE_ASSETS},
        expected_hashes,
        verify_dir,
    )


def publish_assets(
    *,
    assets_dir: Path,
    tag: str = DEFAULT_TAG,
    repo: str,
    ref: str,
    event_name: str,
    commit_sha: str,
    run_id: str,
    run_attempt: str,
    client: GitHubClient | None = None,
    log: Callable[[str], None] = print,
) -> int:
    """Publish validated local assets to the rolling prerelease tag.

    Returns 0 on success or stale-run skip; raises PublishError / GitHubError on failure.
    """
    if repo != ALLOWED_REPO:
        raise PublishError(f"Refusing to publish: repository {repo!r} != {ALLOWED_REPO!r}")
    if ref != ALLOWED_REF:
        raise PublishError(f"Refusing to publish: ref {ref!r} != {ALLOWED_REF!r}")
    if event_name not in ALLOWED_EVENTS:
        raise PublishError(
            f"Refusing to publish: event {event_name!r} not in {sorted(ALLOWED_EVENTS)}"
        )
    _validate_identifiers(repo=repo, commit_sha=commit_sha, run_id=run_id, run_attempt=run_attempt)

    checksums, build_info = validate_local_assets(
        assets_dir,
        expected_repo=repo,
        expected_tag=tag,
        expected_commit_sha=commit_sha,
        expected_run_id=run_id,
        expected_run_attempt=run_attempt,
    )
    local_hashes = {
        LOCAL_ZIP: checksums[LOCAL_ZIP],
        PROD_ZIP: checksums[PROD_ZIP],
        BUILD_INFO_NAME: checksums[BUILD_INFO_NAME],
        CHECKSUMS_NAME: sha256_file(assets_dir / CHECKSUMS_NAME),
    }
    title = format_release_title(commit_sha)
    body = format_release_body(build_info, checksums)

    gh = client if client is not None else GhCliClient()

    # Stale check #1 before any mutation.
    remote_main_sha = gh.get_branch_sha(repo, ALLOWED_BRANCH)
    if remote_main_sha != commit_sha:
        log(f"Skipping stale publish: main is at {remote_main_sha}, build is for {commit_sha}")
        return 0

    existing_tag_sha = gh.get_tag_sha(repo, tag)
    existing_release = gh.get_release_by_tag(repo, tag)
    _check_existing_ownership(tag, existing_tag_sha, existing_release)

    with tempfile.TemporaryDirectory(prefix="pos_publish_") as tmp:
        tmp_root = Path(tmp)

        if existing_release is None:
            # First publish flow: create draft, upload, verify, stale check #2, publish, final verify.
            log(f"Creating draft prerelease '{tag}' for {commit_sha}")
            draft = gh.create_release(
                repo,
                tag_name=tag,
                target_commitish=commit_sha,
                name=title,
                body=body,
                draft=True,
                prerelease=True,
                make_latest="false",
            )
            published = False
            try:
                for name in ALL_STABLE_ASSETS:
                    gh.upload_asset(repo, draft.id, name, assets_dir / name)

                _download_and_verify_exact(
                    gh,
                    repo,
                    draft.id,
                    {name: name for name in ALL_STABLE_ASSETS},
                    local_hashes,
                    tmp_root / "draft_verify",
                )

                remote_main_sha = gh.get_branch_sha(repo, ALLOWED_BRANCH)
                if remote_main_sha != commit_sha:
                    log(
                        f"Skipping stale publish before finalizing draft: main is at {remote_main_sha}, "
                        f"build is for {commit_sha}"
                    )
                    gh.delete_release(repo, draft.id)
                    return 0

                gh.update_release(
                    repo,
                    draft.id,
                    name=title,
                    body=body,
                    draft=False,
                    prerelease=True,
                    make_latest="false",
                )
                published = True
                _verify_published_state(
                    gh,
                    repo,
                    tag,
                    commit_sha,
                    local_hashes,
                    tmp_root / "final_verify",
                )
            except Exception:
                if not published:
                    try:
                        gh.delete_release(repo, draft.id)
                    except Exception as cleanup_exc:
                        log(f"Warning: failed to delete draft release {draft.id}: {cleanup_exc}")
                raise
            log(f"Published first rolling prerelease '{tag}' at {commit_sha}")
            return 0

        # Refresh flow.
        if existing_tag_sha is None:
            raise PublishError(
                f"Refusing to refresh release '{tag}': release exists but tag ref is missing."
            )

        release_id = existing_release.id
        old_tag_sha = existing_tag_sha
        old_title = existing_release.name
        old_body = existing_release.body
        prefix = stage_prefix(run_id, run_attempt)

        backup_dir = tmp_root / "backup"
        backup_info: tuple[str, str, str, dict[str, str]] | None = None

        stable_hashes = _try_download_verified_bundle(
            gh,
            repo,
            existing_release,
            "",
            backup_dir,
            expected_commit_sha=old_tag_sha,
        )
        if stable_hashes is not None:
            log(f"Backing up current verified rolling release ({old_tag_sha})")
            _upload_backup(
                gh,
                repo,
                release_id,
                backup_dir,
                stable_hashes,
                old_tag_sha=old_tag_sha,
                old_title=old_title,
                old_body=old_body,
            )
            backup_info = (old_tag_sha, old_title, old_body, stable_hashes)
        else:
            prev_dir = tmp_root / "prev_backup"
            recovered = _try_load_prev_backup(gh, repo, existing_release, prev_dir)
            if recovered is not None:
                log(
                    "Warning: current stable assets failed verification; "
                    f"reusing preserved {PREV_PREFIX}* backup ({recovered[0]})"
                )
                backup_dir = prev_dir
                backup_info = recovered
            else:
                log(
                    "Warning: neither current stable assets nor backup assets verified cleanly; "
                    "proceeding to heal without rollback backup"
                )

        # Stage and download-verify candidate assets.
        try:
            for name in ALL_STABLE_ASSETS:
                _replace_asset(gh, repo, release_id, f"{prefix}{name}", assets_dir / name)
            _download_and_verify_exact(
                gh,
                repo,
                release_id,
                {name: f"{prefix}{name}" for name in ALL_STABLE_ASSETS},
                local_hashes,
                tmp_root / "stage_verify",
            )
        except Exception:
            try:
                _delete_assets_matching(gh, repo, release_id, lambda n: n.startswith(prefix))
            except Exception as cleanup_exc:
                log(f"Warning: failed cleaning staged assets ({prefix}*): {cleanup_exc}")
            raise

        # Stale check #2 before mutating stable assets or tag.
        remote_main_sha = gh.get_branch_sha(repo, ALLOWED_BRANCH)
        if remote_main_sha != commit_sha:
            log(
                f"Skipping stale publish before swap: main is at {remote_main_sha}, "
                f"build is for {commit_sha}"
            )
            _delete_assets_matching(gh, repo, release_id, lambda n: n.startswith(prefix))
            return 0

        # Commit swap.
        tag_patched = False
        tag_drifted = False
        try:
            for name in PAYLOAD_ASSETS:
                _replace_asset(gh, repo, release_id, name, assets_dir / name)

            observed_tag_sha = gh.get_tag_sha(repo, tag)
            if observed_tag_sha != old_tag_sha:
                tag_drifted = True
                raise PublishError(
                    f"Expected-old-SHA guard failed for '{tag}': expected {old_tag_sha}, "
                    f"found {observed_tag_sha}"
                )

            gh.update_tag_ref(repo, tag, commit_sha, force=True)
            tag_patched = True

            gh.update_release(
                repo,
                release_id,
                target_commitish=commit_sha,
                name=title,
                body=body,
                prerelease=True,
                make_latest="false",
            )

            _replace_asset(gh, repo, release_id, CHECKSUMS_NAME, assets_dir / CHECKSUMS_NAME)

            _verify_published_state(
                gh,
                repo,
                tag,
                commit_sha,
                local_hashes,
                tmp_root / "final_verify",
            )
        except Exception as swap_exc:
            if tag_drifted:
                log(
                    f"ERROR: tag '{tag}' drifted concurrently during swap; "
                    f"leaving tag untouched and preserving {PREV_PREFIX}* assets."
                )
                try:
                    _delete_assets_matching(gh, repo, release_id, lambda n: n.startswith(prefix))
                except Exception as cleanup_exc:
                    log(f"Warning: failed cleaning staged assets ({prefix}*): {cleanup_exc}")
                raise

            rollback_ok = False
            if backup_info is not None:
                b_sha, b_title, b_body, b_hashes = backup_info
                log(f"Swap failed ({swap_exc}); attempting rollback to {b_sha}")
                try:
                    for name in PAYLOAD_ASSETS:
                        _replace_asset(gh, repo, release_id, name, backup_dir / name)
                    if tag_patched or gh.get_tag_sha(repo, tag) != b_sha:
                        gh.update_tag_ref(repo, tag, b_sha, force=True)
                    gh.update_release(
                        repo,
                        release_id,
                        target_commitish=b_sha,
                        name=b_title,
                        body=b_body,
                        prerelease=True,
                        make_latest="false",
                    )
                    _replace_asset(gh, repo, release_id, CHECKSUMS_NAME, backup_dir / CHECKSUMS_NAME)
                    _verify_published_state(
                        gh,
                        repo,
                        tag,
                        b_sha,
                        b_hashes,
                        tmp_root / "rollback_verify",
                    )
                    rollback_ok = True
                    log(f"Rollback succeeded; restored '{tag}' to {b_sha}")
                except Exception as rollback_exc:
                    log(f"ERROR: rollback failed: {rollback_exc}")

            if rollback_ok:
                try:
                    _delete_assets_matching(
                        gh,
                        repo,
                        release_id,
                        lambda n: n.startswith(prefix) or n.startswith(PREV_PREFIX) or n == PREV_META_NAME,
                    )
                except Exception as cleanup_exc:
                    log(f"Warning: failed cleaning temp assets after rollback: {cleanup_exc}")
            else:
                try:
                    _delete_assets_matching(gh, repo, release_id, lambda n: n == CHECKSUMS_NAME)
                except Exception as del_exc:
                    log(f"Warning: failed removing {CHECKSUMS_NAME}: {del_exc}")
                try:
                    incomplete_body = format_incomplete_body(
                        old_body,
                        target_sha=commit_sha,
                        run_id=run_id,
                        run_attempt=run_attempt,
                        reason=str(swap_exc),
                    )
                    gh.update_release(
                        repo,
                        release_id,
                        body=incomplete_body,
                        prerelease=True,
                        make_latest="false",
                    )
                except Exception as note_exc:
                    log(f"Warning: failed updating release notes with incomplete banner: {note_exc}")
            raise

        # Post-success cleanup: remove only publisher-owned temp assets.
        _delete_assets_matching(gh, repo, release_id, is_publisher_temp_asset)
        log(f"Refreshed rolling prerelease '{tag}' from {old_tag_sha} to {commit_sha}")
        return 0


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    pkg = sub.add_parser("package", help="Validate staging directories and create verified ZIPs")
    pkg.add_argument("--local-dir", type=Path, required=True)
    pkg.add_argument("--prod-dir", type=Path, required=True)
    pkg.add_argument("--out-dir", type=Path, required=True)
    pkg.add_argument("--repo", required=True)
    pkg.add_argument("--commit-sha", required=True)
    pkg.add_argument("--run-id", required=True)
    pkg.add_argument("--run-attempt", required=True)
    pkg.add_argument("--tag", default=DEFAULT_TAG)
    pkg.add_argument("--max-file-bytes", type=int, default=DEFAULT_MAX_FILE_BYTES)
    pkg.add_argument("--max-zip-bytes", type=int, default=DEFAULT_MAX_ZIP_BYTES)

    pub = sub.add_parser("publish", help="Publish verified assets to the rolling prerelease")
    pub.add_argument("--assets-dir", type=Path, required=True)
    pub.add_argument("--tag", default=DEFAULT_TAG)
    pub.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    pub.add_argument("--ref", default=os.environ.get("GITHUB_REF", ""))
    pub.add_argument("--event-name", default=os.environ.get("GITHUB_EVENT_NAME", ""))
    pub.add_argument("--commit-sha", default=os.environ.get("GITHUB_SHA", ""))
    pub.add_argument("--run-id", default=os.environ.get("GITHUB_RUN_ID", ""))
    pub.add_argument("--run-attempt", default=os.environ.get("GITHUB_RUN_ATTEMPT", ""))

    return parser


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    try:
        if args.command == "package":
            package_assets(
                local_dir=args.local_dir,
                prod_dir=args.prod_dir,
                out_dir=args.out_dir,
                repo=args.repo,
                commit_sha=args.commit_sha,
                run_id=str(args.run_id),
                run_attempt=str(args.run_attempt),
                tag=args.tag,
                max_file_bytes=args.max_file_bytes,
                max_zip_bytes=args.max_zip_bytes,
            )
            return 0
        if args.command == "publish":
            return publish_assets(
                assets_dir=args.assets_dir,
                tag=args.tag,
                repo=args.repo,
                ref=args.ref,
                event_name=args.event_name,
                commit_sha=args.commit_sha,
                run_id=str(args.run_id),
                run_attempt=str(args.run_attempt),
            )
        raise PublishError(f"Unknown command: {args.command}")
    except (PublishError, GitHubError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
