#!/usr/bin/env python3
"""Unit tests for tools/ci/publish_rolling_prerelease.py and workflow policies."""

from __future__ import annotations

from dataclasses import dataclass, field
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
import zipfile

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "tools" / "ci"))

import publish_rolling_prerelease as pub  # noqa: E402

try:
    import yaml  # type: ignore
except ImportError:
    yaml = None

SHA_A = "a" * 40
SHA_B = "b" * 40
SHA_C = "c" * 40
SHA_D = "d" * 40


def _write_file(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def _create_valid_staging(base: Path, *, marker: bytes = b"v1") -> tuple[Path, Path]:
    local_dir = base / "POS-LocalTest"
    prod_dir = base / "POS-Production-Kit"

    for rel in pub.LOCAL_SENTINELS:
        _write_file(local_dir / rel, f"local:{rel}:".encode() + marker)
    _write_file(local_dir / "installer" / "POS-Setup.msi", b"msi:" + marker)

    for rel in pub.PROD_SENTINELS:
        _write_file(prod_dir / rel, f"prod:{rel}:".encode() + marker)
    _write_file(prod_dir / "installer" / "POS-Setup.exe", b"exe:" + marker)

    return local_dir, prod_dir


@dataclass
class FakeRelease:
    id: int
    tag_name: str
    name: str
    body: str
    draft: bool
    prerelease: bool
    is_latest: bool
    target_commitish: str
    assets: dict[str, tuple[int, bytes]] = field(default_factory=dict)

    def to_info(self) -> pub.ReleaseInfo:
        return pub.ReleaseInfo(
            id=self.id,
            tag_name=self.tag_name,
            name=self.name,
            body=self.body,
            draft=self.draft,
            prerelease=self.prerelease,
            is_latest=self.is_latest,
            target_commitish=self.target_commitish,
            assets=tuple(
                pub.ReleaseAsset(id=aid, name=name, size=len(data))
                for name, (aid, data) in self.assets.items()
            ),
        )


class FakeGitHubClient:
    def __init__(self, main_sha: str) -> None:
        self.main_sha = main_sha
        self.tags: dict[str, str] = {}
        self.releases: dict[int, FakeRelease] = {}
        self.next_release_id = 1
        self.next_asset_id = 100
        self.calls: list[tuple[str, object]] = []
        self.hooks: dict[str, object] = {}

    def _fire(self, event: str, *args: object) -> None:
        hook = self.hooks.get(event)
        if callable(hook):
            hook(self, *args)

    def _find_by_id(self, release_id: int) -> FakeRelease:
        if release_id not in self.releases:
            raise pub.GitHubError("Not found", status=404, retryable=False)
        return self.releases[release_id]

    def get_branch_sha(self, repo: str, branch: str) -> str:
        self.calls.append(("get_branch_sha", branch))
        self._fire("get_branch_sha", branch)
        return self.main_sha

    def get_tag_sha(self, repo: str, tag: str) -> str | None:
        self.calls.append(("get_tag_sha", tag))
        self._fire("get_tag_sha", tag)
        return self.tags.get(tag)

    def get_release_by_tag(self, repo: str, tag: str) -> pub.ReleaseInfo | None:
        self.calls.append(("get_release_by_tag", tag))
        for rel in self.releases.values():
            if rel.tag_name == tag and not rel.draft:
                return rel.to_info()
        return None

    def get_release(self, repo: str, release_id: int) -> pub.ReleaseInfo:
        return self._find_by_id(release_id).to_info()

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
    ) -> pub.ReleaseInfo:
        self.calls.append(("create_release", tag_name, draft, prerelease, make_latest))
        self._fire("create_release", tag_name)
        rid = self.next_release_id
        self.next_release_id += 1
        rel = FakeRelease(
            id=rid,
            tag_name=tag_name,
            name=name,
            body=body,
            draft=draft,
            prerelease=prerelease,
            is_latest=(make_latest == "true"),
            target_commitish=target_commitish,
        )
        self.releases[rid] = rel
        if not draft:
            self.tags[tag_name] = target_commitish
        return rel.to_info()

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
    ) -> pub.ReleaseInfo:
        self.calls.append(("update_release", release_id, target_commitish, draft, prerelease, make_latest))
        self._fire("update_release", release_id, draft)
        rel = self._find_by_id(release_id)
        was_draft = rel.draft
        if target_commitish is not None:
            rel.target_commitish = target_commitish
        if name is not None:
            rel.name = name
        if body is not None:
            rel.body = body
        if draft is not None:
            rel.draft = draft
        if prerelease is not None:
            rel.prerelease = prerelease
        if make_latest is not None:
            rel.is_latest = (make_latest == "true")
        if was_draft and not rel.draft:
            self.tags[rel.tag_name] = rel.target_commitish
        return rel.to_info()

    def delete_release(self, repo: str, release_id: int) -> None:
        self.calls.append(("delete_release", release_id))
        self.releases.pop(release_id, None)

    def update_tag_ref(self, repo: str, tag: str, commit_sha: str, *, force: bool = True) -> None:
        self.calls.append(("update_tag_ref", tag, commit_sha, force))
        self._fire("update_tag_ref", tag, commit_sha)
        self.tags[tag] = commit_sha

    def upload_asset(self, repo: str, release_id: int, asset_name: str, file_path: Path) -> pub.ReleaseAsset:
        self.calls.append(("upload_asset", asset_name))
        self._fire("upload_asset", asset_name)
        rel = self._find_by_id(release_id)
        if asset_name in rel.assets:
            raise pub.GitHubError("already_exists", status=422, retryable=False)
        data = file_path.read_bytes()
        aid = self.next_asset_id
        self.next_asset_id += 1
        rel.assets[asset_name] = (aid, data)
        return pub.ReleaseAsset(id=aid, name=asset_name, size=len(data))

    def download_asset(self, repo: str, asset_id: int, dest_path: Path) -> None:
        for rel in self.releases.values():
            for name, (aid, data) in rel.assets.items():
                if aid == asset_id:
                    self.calls.append(("download_asset", name))
                    hook = self.hooks.get("download_asset")
                    if callable(hook):
                        data = hook(self, name, data)
                    dest_path.parent.mkdir(parents=True, exist_ok=True)
                    dest_path.write_bytes(data)
                    return
        raise pub.GitHubError("Asset not found", status=404, retryable=False)

    def delete_asset(self, repo: str, asset_id: int) -> None:
        for rel in self.releases.values():
            for name, (aid, _) in list(rel.assets.items()):
                if aid == asset_id:
                    self.calls.append(("delete_asset", name))
                    self._fire("delete_asset", name)
                    del rel.assets[name]
                    return
        raise pub.GitHubError("Asset not found", status=404, retryable=False)


class PackagingTests(unittest.TestCase):
    def test_package_creates_root_layout_zips_and_valid_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = _create_valid_staging(base, marker=b"build1")
            out_dir = base / "out"

            info = pub.package_assets(
                local_dir=local_dir,
                prod_dir=prod_dir,
                out_dir=out_dir,
                repo=pub.ALLOWED_REPO,
                commit_sha=SHA_A,
                run_id="101",
                run_attempt="1",
            )

            self.assertEqual(info["schema_version"], 1)
            self.assertEqual(info["repo"], pub.ALLOWED_REPO)
            self.assertEqual(info["tag"], "rolling")
            self.assertEqual(info["branch"], "main")
            self.assertEqual(info["commit_sha"], SHA_A)
            self.assertEqual(info["run_id"], "101")
            self.assertEqual(info["run_attempt"], "1")
            self.assertTrue(str(info["built_at_utc"]).endswith("Z"))
            self.assertEqual(
                sorted(p.name for p in out_dir.iterdir()),
                sorted(pub.ALL_STABLE_ASSETS),
            )

            with zipfile.ZipFile(out_dir / pub.LOCAL_ZIP) as zf:
                names = set(zf.namelist())
                self.assertIn("pos-desktop.exe", names)
                self.assertFalse(any(n.startswith("POS-LocalTest/") for n in names))
            with zipfile.ZipFile(out_dir / pub.PROD_ZIP) as zf:
                names = set(zf.namelist())
                self.assertIn("master-server.exe", names)
                self.assertFalse(any(n.startswith("POS-Production-Kit/") for n in names))

            sums_raw = (out_dir / pub.CHECKSUMS_NAME).read_bytes()
            self.assertNotIn(b"\r", sums_raw)
            sums = pub.parse_checksums(sums_raw)
            self.assertEqual(set(sums), set(pub.PAYLOAD_ASSETS))

    def test_package_rejects_missing_sentinel(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = _create_valid_staging(base)
            (local_dir / "fbembed" / "intl" / "fbintl.dll").unlink()
            with self.assertRaisesRegex(pub.PublishError, "fbembed/intl/fbintl.dll"):
                pub.package_assets(
                    local_dir=local_dir,
                    prod_dir=prod_dir,
                    out_dir=base / "out",
                    repo=pub.ALLOWED_REPO,
                    commit_sha=SHA_A,
                    run_id="1",
                    run_attempt="1",
                )

    def test_package_rejects_zero_byte_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = _create_valid_staging(base)
            _write_file(prod_dir / "empty.txt", b"")
            with self.assertRaisesRegex(pub.PublishError, "0-byte"):
                pub.package_assets(
                    local_dir=local_dir,
                    prod_dir=prod_dir,
                    out_dir=base / "out",
                    repo=pub.ALLOWED_REPO,
                    commit_sha=SHA_A,
                    run_id="1",
                    run_attempt="1",
                )

    def test_package_rejects_sensitive_files(self) -> None:
        for bad_name in (".env", "signing.key", "legacy.fdb", "prod.env.local", "id_rsa"):
            with self.subTest(bad_name=bad_name), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp)
                local_dir, prod_dir = _create_valid_staging(base)
                _write_file(local_dir / bad_name, b"nope")
                with self.assertRaisesRegex(pub.PublishError, "sensitive"):
                    pub.package_assets(
                        local_dir=local_dir,
                        prod_dir=prod_dir,
                        out_dir=base / "out",
                        repo=pub.ALLOWED_REPO,
                        commit_sha=SHA_A,
                        run_id="1",
                        run_attempt="1",
                    )

    def test_sensitive_path_exact_allowlist(self) -> None:
        self.assertFalse(pub._is_sensitive_path("tools/production-setup/secret-store.ps1"))
        self.assertFalse(pub._is_sensitive_path("scripts/secret-store.ps1"))
        self.assertTrue(pub._is_sensitive_path("foo/secret-store.ps1"))
        self.assertTrue(pub._is_sensitive_path("tools/production-setup/my-secret.txt"))

    def test_package_rejects_oversized_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = _create_valid_staging(base)
            _write_file(local_dir / "big.bin", b"x" * 2048)
            with self.assertRaisesRegex(pub.PublishError, "oversized"):
                pub.package_assets(
                    local_dir=local_dir,
                    prod_dir=prod_dir,
                    out_dir=base / "out",
                    repo=pub.ALLOWED_REPO,
                    commit_sha=SHA_A,
                    run_id="1",
                    run_attempt="1",
                    max_file_bytes=1024,
                )

    def test_validate_local_assets_detects_checksum_tamper(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            local_dir, prod_dir = _create_valid_staging(base)
            out_dir = base / "out"
            pub.package_assets(
                local_dir=local_dir,
                prod_dir=prod_dir,
                out_dir=out_dir,
                repo=pub.ALLOWED_REPO,
                commit_sha=SHA_A,
                run_id="1",
                run_attempt="1",
            )
            _write_file(out_dir / pub.LOCAL_ZIP, b"corrupted")
            with self.assertRaisesRegex(pub.PublishError, "Checksum mismatch"):
                pub.validate_local_assets(
                    out_dir,
                    expected_repo=pub.ALLOWED_REPO,
                    expected_tag="rolling",
                    expected_commit_sha=SHA_A,
                )


class PublishTests(unittest.TestCase):
    def _build_bundle(self, base: Path, name: str, sha: str, run_id: str, attempt: str = "1") -> Path:
        root = base / name
        local_dir, prod_dir = _create_valid_staging(root, marker=f"{name}:{sha}".encode())
        out_dir = root / "assets"
        pub.package_assets(
            local_dir=local_dir,
            prod_dir=prod_dir,
            out_dir=out_dir,
            repo=pub.ALLOWED_REPO,
            commit_sha=sha,
            run_id=run_id,
            run_attempt=attempt,
        )
        return out_dir

    def test_guard_rejects_pr_non_main_and_wrong_repo(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets = self._build_bundle(Path(tmp), "b1", SHA_A, "1")
            client = FakeGitHubClient(SHA_A)
            cases = [
                ("Seriouself4/POS", "refs/heads/main", "pull_request"),
                ("Seriouself4/POS", "refs/heads/feature", "push"),
                ("other/POS", "refs/heads/main", "push"),
            ]
            for repo, ref, event in cases:
                with self.subTest(repo=repo, ref=ref, event=event):
                    with self.assertRaises(pub.PublishError):
                        pub.publish_assets(
                            assets_dir=assets,
                            repo=repo,
                            ref=ref,
                            event_name=event,
                            commit_sha=SHA_A,
                            run_id="1",
                            run_attempt="1",
                            client=client,
                        )
            self.assertEqual(client.calls, [])

    def test_first_publish_and_checksums_last(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets = self._build_bundle(Path(tmp), "b1", SHA_A, "10")
            client = FakeGitHubClient(SHA_A)

            rc = pub.publish_assets(
                assets_dir=assets,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="10",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )
            self.assertEqual(rc, 0)
            self.assertEqual(client.tags["rolling"], SHA_A)
            rel = client.get_release_by_tag(pub.ALLOWED_REPO, "rolling")
            self.assertIsNotNone(rel)
            assert rel is not None
            self.assertTrue(rel.prerelease)
            self.assertFalse(rel.draft)
            self.assertFalse(rel.is_latest)
            self.assertEqual(set(rel.asset_map()), set(pub.ALL_STABLE_ASSETS))

            uploads = [c[1] for c in client.calls if c[0] == "upload_asset"]
            self.assertEqual(uploads, list(pub.ALL_STABLE_ASSETS))

    def test_refresh_preserves_unknown_asset_and_cleans_temp_assets(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            a1 = self._build_bundle(base, "b1", SHA_A, "10")
            a2 = self._build_bundle(base, "b2", SHA_B, "11")
            client = FakeGitHubClient(SHA_A)
            pub.publish_assets(
                assets_dir=a1,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="10",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )
            # Inject an unrelated asset and an old stage leftover.
            rel_obj = next(iter(client.releases.values()))
            rel_obj.assets["operator-notes.txt"] = (9001, b"keep me")
            rel_obj.assets["__pos_stage_9_1__SHA256SUMS.txt"] = (9002, b"old")

            client.main_sha = SHA_B
            rc = pub.publish_assets(
                assets_dir=a2,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="workflow_dispatch",
                commit_sha=SHA_B,
                run_id="11",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )
            self.assertEqual(rc, 0)
            self.assertEqual(client.tags["rolling"], SHA_B)
            self.assertEqual(rel_obj.target_commitish, SHA_B)
            self.assertIn("operator-notes.txt", rel_obj.assets)
            self.assertFalse(any(pub.is_publisher_temp_asset(n) for n in rel_obj.assets))
            self.assertEqual(
                set(rel_obj.assets),
                set(pub.ALL_STABLE_ASSETS) | {"operator-notes.txt"},
            )

    def test_stale_check_1_exits_zero_without_mutations(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets = self._build_bundle(Path(tmp), "b1", SHA_A, "1")
            client = FakeGitHubClient(SHA_B)
            rc = pub.publish_assets(
                assets_dir=assets,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="1",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )
            self.assertEqual(rc, 0)
            self.assertEqual(client.calls, [("get_branch_sha", "main")])

    def test_stale_check_2_cleans_only_own_staged_assets(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            a1 = self._build_bundle(base, "b1", SHA_A, "10")
            a2 = self._build_bundle(base, "b2", SHA_B, "11")
            client = FakeGitHubClient(SHA_A)
            pub.publish_assets(
                assets_dir=a1,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="10",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )

            rel_obj = next(iter(client.releases.values()))
            rel_obj.assets["__pos_stage_99_1__POS-LocalTest.zip"] = (9999, b"other")
            branch_checks = {"count": 0}

            def advance_main(fake: FakeGitHubClient, _branch: str) -> None:
                branch_checks["count"] += 1
                if branch_checks["count"] == 2:
                    fake.main_sha = SHA_C

            client.main_sha = SHA_B
            client.hooks["get_branch_sha"] = advance_main

            rc = pub.publish_assets(
                assets_dir=a2,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_B,
                run_id="11",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )
            self.assertEqual(rc, 0)
            self.assertEqual(client.tags["rolling"], SHA_A)
            self.assertIn("__pos_stage_99_1__POS-LocalTest.zip", rel_obj.assets)
            self.assertFalse(any(n.startswith("__pos_stage_11_1__") for n in rel_obj.assets))

    def test_403_denied_fails_without_retry(self) -> None:
        calls = 0

        def fake_runner(*_args: object, **_kwargs: object) -> subprocess.CompletedProcess:
            nonlocal calls
            calls += 1
            return subprocess.CompletedProcess(
                args=[],
                returncode=1,
                stdout=b"",
                stderr=b"gh: Resource not accessible by integration (HTTP 403)",
            )

        gh = pub.GhCliClient(runner=fake_runner, sleep_fn=lambda _: None, max_attempts=4)
        with self.assertRaises(pub.GitHubError) as ctx:
            gh.get_branch_sha(pub.ALLOWED_REPO, "main")
        self.assertEqual(ctx.exception.status, 403)
        self.assertFalse(ctx.exception.retryable)
        self.assertEqual(calls, 1)

    def test_transient_503_retries_then_succeeds(self) -> None:
        calls = 0
        sleeps: list[float] = []

        def fake_runner(*_args: object, **_kwargs: object) -> subprocess.CompletedProcess:
            nonlocal calls
            calls += 1
            if calls < 3:
                return subprocess.CompletedProcess(
                    args=[],
                    returncode=1,
                    stdout=b"",
                    stderr=b"gh: Service Unavailable (HTTP 503)",
                )
            return subprocess.CompletedProcess(
                args=[],
                returncode=0,
                stdout=json.dumps({"object": {"sha": SHA_A}}).encode(),
                stderr=b"",
            )

        gh = pub.GhCliClient(runner=fake_runner, sleep_fn=sleeps.append, max_attempts=4)
        self.assertEqual(gh.get_branch_sha(pub.ALLOWED_REPO, "main"), SHA_A)
        self.assertEqual(calls, 3)
        self.assertEqual(len(sleeps), 2)

    def test_unrelated_tag_or_release_refused_without_mutation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets = self._build_bundle(Path(tmp), "b1", SHA_A, "1")

            # Tag exists with no release.
            c1 = FakeGitHubClient(SHA_A)
            c1.tags["rolling"] = SHA_D
            with self.assertRaisesRegex(pub.PublishError, "without an associated release"):
                pub.publish_assets(
                    assets_dir=assets,
                    repo=pub.ALLOWED_REPO,
                    ref=pub.ALLOWED_REF,
                    event_name="push",
                    commit_sha=SHA_A,
                    run_id="1",
                    run_attempt="1",
                    client=c1,
                )
            self.assertEqual(c1.tags["rolling"], SHA_D)

            # Release marked Latest or non-prerelease.
            c2 = FakeGitHubClient(SHA_A)
            c2.tags["rolling"] = SHA_D
            c2.releases[1] = FakeRelease(
                id=1,
                tag_name="rolling",
                name="prod",
                body="",
                draft=False,
                prerelease=False,
                is_latest=True,
                target_commitish=SHA_D,
            )
            with self.assertRaisesRegex(pub.PublishError, "not a prerelease"):
                pub.publish_assets(
                    assets_dir=assets,
                    repo=pub.ALLOWED_REPO,
                    ref=pub.ALLOWED_REF,
                    event_name="push",
                    commit_sha=SHA_A,
                    run_id="1",
                    run_attempt="1",
                    client=c2,
                )

            # Non-empty assets without publisher markers.
            c3 = FakeGitHubClient(SHA_A)
            c3.tags["rolling"] = SHA_D
            c3.releases[1] = FakeRelease(
                id=1,
                tag_name="rolling",
                name="other",
                body="",
                draft=False,
                prerelease=True,
                is_latest=False,
                target_commitish=SHA_D,
                assets={"manual.zip": (50, b"data")},
            )
            with self.assertRaisesRegex(pub.PublishError, "without publisher metadata"):
                pub.publish_assets(
                    assets_dir=assets,
                    repo=pub.ALLOWED_REPO,
                    ref=pub.ALLOWED_REF,
                    event_name="push",
                    commit_sha=SHA_A,
                    run_id="1",
                    run_attempt="1",
                    client=c3,
                )

    def test_corrupt_staged_download_aborts_and_cleans_stage_only(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            a1 = self._build_bundle(base, "b1", SHA_A, "10")
            a2 = self._build_bundle(base, "b2", SHA_B, "11")
            client = FakeGitHubClient(SHA_A)
            pub.publish_assets(
                assets_dir=a1,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="10",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )

            def corrupt_stage(_fake: FakeGitHubClient, name: str, data: bytes) -> bytes:
                if name.startswith("__pos_stage_11_1__") and name.endswith(pub.LOCAL_ZIP):
                    return b"corrupted"
                return data

            client.main_sha = SHA_B
            client.hooks["download_asset"] = corrupt_stage

            with self.assertRaisesRegex(pub.PublishError, "hash mismatch"):
                pub.publish_assets(
                    assets_dir=a2,
                    repo=pub.ALLOWED_REPO,
                    ref=pub.ALLOWED_REF,
                    event_name="push",
                    commit_sha=SHA_B,
                    run_id="11",
                    run_attempt="1",
                    client=client,
                    log=lambda _: None,
                )
            self.assertEqual(client.tags["rolling"], SHA_A)
            rel_obj = next(iter(client.releases.values()))
            self.assertFalse(any(n.startswith("__pos_stage_11_1__") for n in rel_obj.assets))
            self.assertEqual(
                rel_obj.assets[pub.BUILD_INFO_NAME][1],
                (a1 / pub.BUILD_INFO_NAME).read_bytes(),
            )

    def test_interrupted_swap_rolls_back_to_prior_release(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            a1 = self._build_bundle(base, "b1", SHA_A, "10")
            a2 = self._build_bundle(base, "b2", SHA_B, "11")
            client = FakeGitHubClient(SHA_A)
            pub.publish_assets(
                assets_dir=a1,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="10",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )
            orig_body = next(iter(client.releases.values())).body
            failed_once = {"flag": False}

            def fail_final_sums(_fake: FakeGitHubClient, asset_name: str) -> None:
                if asset_name == pub.CHECKSUMS_NAME and not failed_once["flag"]:
                    failed_once["flag"] = True
                    raise pub.GitHubError("Boom during final checksum upload", status=500, retryable=False)

            client.main_sha = SHA_B
            client.hooks["upload_asset"] = fail_final_sums

            with self.assertRaises(pub.GitHubError):
                pub.publish_assets(
                    assets_dir=a2,
                    repo=pub.ALLOWED_REPO,
                    ref=pub.ALLOWED_REF,
                    event_name="push",
                    commit_sha=SHA_B,
                    run_id="11",
                    run_attempt="1",
                    client=client,
                    log=lambda _: None,
                )

            self.assertEqual(client.tags["rolling"], SHA_A)
            rel_obj = next(iter(client.releases.values()))
            self.assertEqual(rel_obj.target_commitish, SHA_A)
            self.assertEqual(rel_obj.body, orig_body)
            self.assertFalse(any(pub.is_publisher_temp_asset(n) for n in rel_obj.assets))
            for name in pub.ALL_STABLE_ASSETS:
                self.assertEqual(rel_obj.assets[name][1], (a1 / name).read_bytes())

    def test_rollback_failure_marks_incomplete_and_next_run_recovers(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            a1 = self._build_bundle(base, "b1", SHA_A, "10")
            a2 = self._build_bundle(base, "b2", SHA_B, "11")
            a3 = self._build_bundle(base, "b3", SHA_C, "12")
            client = FakeGitHubClient(SHA_A)
            pub.publish_assets(
                assets_dir=a1,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="10",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )

            def fail_all_stable_sums(_fake: FakeGitHubClient, asset_name: str) -> None:
                if asset_name == pub.CHECKSUMS_NAME:
                    raise pub.GitHubError("Down", status=500, retryable=False)

            client.main_sha = SHA_B
            client.hooks["upload_asset"] = fail_all_stable_sums

            with self.assertRaises(pub.GitHubError):
                pub.publish_assets(
                    assets_dir=a2,
                    repo=pub.ALLOWED_REPO,
                    ref=pub.ALLOWED_REF,
                    event_name="push",
                    commit_sha=SHA_B,
                    run_id="11",
                    run_attempt="1",
                    client=client,
                    log=lambda _: None,
                )

            rel_obj = next(iter(client.releases.values()))
            self.assertNotIn(pub.CHECKSUMS_NAME, rel_obj.assets)
            self.assertIn("[INCOMPLETE / RECOVERY REQUIRED]", rel_obj.body)
            self.assertIn(pub.PREV_META_NAME, rel_obj.assets)
            self.assertIn(f"{pub.PREV_PREFIX}{pub.LOCAL_ZIP}", rel_obj.assets)

            # Next run should heal cleanly using preserved backup without overwriting it with broken state.
            client.hooks.clear()
            client.main_sha = SHA_C
            rc = pub.publish_assets(
                assets_dir=a3,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_C,
                run_id="12",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )
            self.assertEqual(rc, 0)
            self.assertEqual(client.tags["rolling"], SHA_C)
            self.assertEqual(rel_obj.target_commitish, SHA_C)
            self.assertNotIn("[INCOMPLETE / RECOVERY REQUIRED]", rel_obj.body)
            self.assertFalse(any(pub.is_publisher_temp_asset(n) for n in rel_obj.assets))
            for name in pub.ALL_STABLE_ASSETS:
                self.assertEqual(rel_obj.assets[name][1], (a3 / name).read_bytes())

    def test_expected_old_sha_tag_drift_guard(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            a1 = self._build_bundle(base, "b1", SHA_A, "10")
            a2 = self._build_bundle(base, "b2", SHA_B, "11")
            client = FakeGitHubClient(SHA_A)
            pub.publish_assets(
                assets_dir=a1,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="10",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )

            def drift_tag(fake: FakeGitHubClient, asset_name: str) -> None:
                if asset_name == pub.BUILD_INFO_NAME:
                    fake.tags["rolling"] = SHA_D

            client.main_sha = SHA_B
            client.hooks["upload_asset"] = drift_tag

            with self.assertRaisesRegex(pub.PublishError, "Expected-old-SHA guard failed"):
                pub.publish_assets(
                    assets_dir=a2,
                    repo=pub.ALLOWED_REPO,
                    ref=pub.ALLOWED_REF,
                    event_name="push",
                    commit_sha=SHA_B,
                    run_id="11",
                    run_attempt="1",
                    client=client,
                    log=lambda _: None,
                )
            self.assertEqual(client.tags["rolling"], SHA_D)
            update_tag_calls = [c for c in client.calls if c[0] == "update_tag_ref"]
            self.assertEqual(update_tag_calls, [])

    def test_post_swap_target_commitish_mismatch_triggers_rollback(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            a1 = self._build_bundle(base, "b1", SHA_A, "10")
            a2 = self._build_bundle(base, "b2", SHA_B, "11")
            client = FakeGitHubClient(SHA_A)
            pub.publish_assets(
                assets_dir=a1,
                repo=pub.ALLOWED_REPO,
                ref=pub.ALLOWED_REF,
                event_name="push",
                commit_sha=SHA_A,
                run_id="10",
                run_attempt="1",
                client=client,
                log=lambda _: None,
            )
            rel_obj = next(iter(client.releases.values()))
            orig_body = rel_obj.body
            stale_once = {"flag": False}

            client.main_sha = SHA_B
            # Patch update_release directly so the refresh call ignores target_commitish while rollback applies it.
            orig_update = client.update_release

            def ignore_first_target(
                repo: str,
                rid: int,
                *,
                target_commitish: str | None = None,
                name: str | None = None,
                body: str | None = None,
                draft: bool | None = None,
                prerelease: bool | None = None,
                make_latest: str | None = None,
            ) -> pub.ReleaseInfo:
                effective_target = target_commitish
                if not stale_once["flag"]:
                    stale_once["flag"] = True
                    effective_target = SHA_A
                return orig_update(
                    repo,
                    rid,
                    target_commitish=effective_target,
                    name=name,
                    body=body,
                    draft=draft,
                    prerelease=prerelease,
                    make_latest=make_latest,
                )

            client.update_release = ignore_first_target  # type: ignore[method-assign]

            with self.assertRaisesRegex(pub.PublishError, "target_commitish"):
                pub.publish_assets(
                    assets_dir=a2,
                    repo=pub.ALLOWED_REPO,
                    ref=pub.ALLOWED_REF,
                    event_name="push",
                    commit_sha=SHA_B,
                    run_id="11",
                    run_attempt="1",
                    client=client,
                    log=lambda _: None,
                )

            self.assertEqual(client.tags["rolling"], SHA_A)
            self.assertEqual(rel_obj.target_commitish, SHA_A)
            self.assertEqual(rel_obj.body, orig_body)
            self.assertFalse(any(pub.is_publisher_temp_asset(n) for n in rel_obj.assets))
            for name in pub.ALL_STABLE_ASSETS:
                self.assertEqual(rel_obj.assets[name][1], (a1 / name).read_bytes())


class WorkflowPolicyTests(unittest.TestCase):
    def setUp(self) -> None:
        self.caller_path = REPO_ROOT / ".github" / "workflows" / "build-windows.yml"
        self.reusable_path = REPO_ROOT / ".github" / "workflows" / "_build-windows-reusable.yml"
        self.caller_text = self.caller_path.read_text(encoding="utf-8")
        self.reusable_text = self.reusable_path.read_text(encoding="utf-8")

    def test_yaml_parses_when_pyyaml_available(self) -> None:
        if yaml is None:
            self.skipTest("PyYAML not installed")
        caller = yaml.safe_load(self.caller_text)
        reusable = yaml.safe_load(self.reusable_text)
        self.assertIsInstance(caller, dict)
        self.assertIsInstance(reusable, dict)

    def test_security_and_artifact_invariants(self) -> None:
        for label, text in (("caller", self.caller_text), ("reusable", self.reusable_text)):
            with self.subTest(workflow=label):
                self.assertNotIn("actions/upload-artifact", text)
                self.assertNotIn("actions/download-artifact", text)
                self.assertNotIn("pull_request_target", text)
                self.assertIn("persist-credentials: false", text)
                for match in re.finditer(r"^\s*uses:\s*([^\s#]+)", text, re.MULTILINE):
                    ref = match.group(1)
                    if ref.startswith("./"):
                        continue
                    self.assertRegex(ref, r"@[0-9a-f]{40}$", msg=f"Unpinned action in {label}: {ref}")

    def test_caller_permissions_needs_and_concurrency(self) -> None:
        self.assertRegex(self.caller_text, r"(?m)^permissions:\s*\n\s+contents:\s*read\s*$")
        self.assertIn("python3 -m unittest discover -s tools/ci", self.caller_text)
        self.assertIn("needs:\n      - test-linux", self.caller_text)
        self.assertIn("contents: write", self.caller_text)
        self.assertIn("group: pos-rolling-prerelease-publish", self.caller_text)
        self.assertIn("cancel-in-progress: false", self.caller_text)
        self.assertIn("publish: false", self.caller_text)
        self.assertIn("publish: true", self.caller_text)
        self.assertIn("!(github.repository == 'Seriouself4/POS'", self.caller_text)

    def test_reusable_permissions_gh_token_and_single_fdb_target(self) -> None:
        self.assertNotRegex(self.reusable_text, r"(?m)^\s*permissions:")
        self.assertEqual(self.reusable_text.count("GH_TOKEN"), 1)
        self.assertIn("Publish rolling prerelease", self.reusable_text)
        self.assertIn("i686-pc-windows-msvc", self.reusable_text)
        self.assertNotIn("fdb-migrator --target x86_64-pc-windows-msvc", self.reusable_text)

        # Ensure no raw ${{ }} expressions appear inside any shell run block.
        lines = self.reusable_text.splitlines()
        i = 0
        while i < len(lines):
            match = re.match(r"^([ \t]+)run:\s*\|\s*$", lines[i])
            if match:
                base_indent = len(match.group(1))
                block_lines: list[str] = []
                i += 1
                while i < len(lines):
                    line = lines[i]
                    if line.strip() == "":
                        block_lines.append(line)
                        i += 1
                        continue
                    indent = len(line) - len(line.lstrip(" \t"))
                    if indent <= base_indent:
                        break
                    block_lines.append(line)
                    i += 1
                block_text = "\n".join(block_lines)
                self.assertNotIn("${{", block_text, msg="Raw expression found in reusable run block")
                continue
            i += 1

    def test_reusable_stages_agent_guide_and_kit_metadata(self) -> None:
        self.assertIn("docs/agent-aided-cutover.md", self.reusable_text)
        self.assertIn("$prodKit/agent-aided-cutover.md", self.reusable_text)
        meta_idx = self.reusable_text.find("dist-windows/POS-Production-Kit/kit-metadata.json")
        pkg_idx = self.reusable_text.find("publish_rolling_prerelease.py package")
        self.assertGreater(meta_idx, -1)
        self.assertGreater(pkg_idx, meta_idx)
        self.assertIn("schema_version = 1", self.reusable_text)
        self.assertIn("commit_sha     = $env:GITHUB_SHA", self.reusable_text)
        self.assertIn("built_at_utc", self.reusable_text)

    def test_agent_aided_cutover_relative_links_resolve_in_prod_kit(self) -> None:
        guide = (REPO_ROOT / "docs" / "agent-aided-cutover.md").read_text(encoding="utf-8")
        sentinel_set = set(pub.PROD_SENTINELS)
        links = re.findall(r"\[[^\]]+\]\(([^)]+)\)", guide)
        self.assertGreater(len(links), 0, msg="Expected at least one relative link in docs/agent-aided-cutover.md")
        for raw_target in links:
            if raw_target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            rel = raw_target.split("#", 1)[0].strip()
            if not rel:
                continue
            with self.subTest(link=raw_target):
                self.assertTrue((REPO_ROOT / "docs" / rel).is_file(), msg=f"Link missing under docs/: {rel}")
                self.assertIn(rel, sentinel_set, msg=f"Link target not packaged in PROD_SENTINELS: {rel}")


if __name__ == "__main__":
    unittest.main()
