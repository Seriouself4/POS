#!/usr/bin/env python3
"""Static contract checks for Windows production cutover PowerShell scripts and guides."""

from __future__ import annotations

from pathlib import Path
import re
import subprocess
import tempfile
import sys
import unittest

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "tools" / "ci"))

import publish_rolling_prerelease as pub  # noqa: E402

PROD_SETUP_DIR = REPO_ROOT / "tools" / "production-setup"
MASTER_SCRIPTS_DIR = REPO_ROOT / "apps" / "master-server" / "scripts"
LOCAL_TEST_DIR = REPO_ROOT / "tools" / "local-test"
PS1_DIRS = (PROD_SETUP_DIR, MASTER_SCRIPTS_DIR)
PS_SCOPE_PREFIXES = frozenset(
    {"env", "script", "global", "local", "private", "using", "variable", "function"}
)

MUTATING_CMDLETS = (
    "Set-Content",
    "Add-Content",
    "Out-File",
    "New-Item",
    "Remove-Item",
    "Copy-Item",
    "Move-Item",
    "Rename-Item",
    "Clear-Content",
    "Start-Service",
    "Stop-Service",
    "Restart-Service",
    "New-Service",
    "Start-ScheduledTask",
    "Register-ScheduledTask",
    "Unregister-ScheduledTask",
    "Set-ItemProperty",
    "New-ItemProperty",
    "Remove-ItemProperty",
    "Set-Acl",
    "Write-CutoverState",
    "Write-AtomicUtf8File",
    "Write-RedactedLog",
)


def _iter_ps1_files() -> list[Path]:
    files: list[Path] = []
    for directory in PS1_DIRS:
        files.extend(sorted(directory.glob("*.ps1")))
    return files


def _iter_all_ps1_files(root: Path = REPO_ROOT) -> list[Path]:
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--", ":(icase)*.ps1"], cwd=root
    ).decode("utf-8")
    return [root / path for path in paths.split("\0") if path and (root / path).is_file()]


def _unsafe_questions(root: Path = REPO_ROOT) -> list[str]:
    return [
        f"{path.relative_to(root)}:{number}"
        for path in _iter_all_ps1_files(root)
        for number, line in enumerate(path.read_text(encoding="utf-8-sig").splitlines(), 1)
        if re.search(r"\$[A-Za-z_][A-Za-z0-9_]*\?", line)
    ]


class RepositoryScripts(unittest.TestCase):
    def test_question_mark_scan(self) -> None:
        self.assertEqual(_unsafe_questions(), [])

    def test_nested_tracked_script(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            path = root / "another" / "nested" / "bad.ps1"
            path.parent.mkdir(parents=True)
            path.write_text('"${StoreLabel}?"\n"$StoreLabel?"', encoding="utf-8")
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            self.assertEqual(_unsafe_questions(root), [f"{path.relative_to(root)}:2"])


UNBRACED_VAR_INTERP_RE = re.compile(r"\$([A-Za-z_][A-Za-z0-9_]*)([?:])")


def _find_unbraced_var_interpolations(text: str) -> list[tuple[int, str]]:
    """Find unbraced `$Var?` or `$Var:` inside PowerShell double-quoted strings and here-strings."""
    hits: list[tuple[int, str]] = []
    i = 0
    n = len(text)
    line_no = 1
    in_block_comment = False
    in_line_comment = False
    in_single = False
    in_double = False
    in_here_single = False
    in_here_double = False
    subexpr_stack: list[list[object]] = []  # [outer_mode, paren_depth]

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        if in_block_comment:
            if ch == "#" and nxt == ">":
                in_block_comment = False
                i += 2
                continue
            if ch == "\n":
                line_no += 1
            i += 1
            continue

        if in_line_comment:
            if ch == "\n":
                in_line_comment = False
                line_no += 1
            i += 1
            continue

        if in_here_single:
            if ch == "\n":
                line_no += 1
                if text[i + 1 : i + 3] == "'@":
                    in_here_single = False
                    i += 3
                    continue
            i += 1
            continue

        if in_here_double:
            if ch == "`" and i + 1 < n:
                if nxt == "\n":
                    line_no += 1
                i += 2
                continue
            if ch == "\n":
                line_no += 1
                if text[i + 1 : i + 3] == '"@':
                    in_here_double = False
                    i += 3
                    continue
                i += 1
                continue
            if ch == "$" and nxt == "(":
                subexpr_stack.append(["here_double", 1])
                in_here_double = False
                i += 2
                continue
            if ch == "$":
                match = UNBRACED_VAR_INTERP_RE.match(text, i)
                if match:
                    var_name, punct = match.group(1), match.group(2)
                    if not (punct == ":" and var_name.lower() in PS_SCOPE_PREFIXES):
                        hits.append((line_no, match.group(0)))
                    i = match.end()
                    continue
            i += 1
            continue

        if in_single:
            if ch == "'" and nxt == "'":
                i += 2
                continue
            if ch == "'":
                in_single = False
            elif ch == "\n":
                line_no += 1
            i += 1
            continue

        if in_double:
            if ch == "`" and i + 1 < n:
                if nxt == "\n":
                    line_no += 1
                i += 2
                continue
            if ch == '"' and nxt == '"':
                i += 2
                continue
            if ch == '"':
                in_double = False
                i += 1
                continue
            if ch == "\n":
                line_no += 1
                i += 1
                continue
            if ch == "$" and nxt == "(":
                subexpr_stack.append(["double", 1])
                in_double = False
                i += 2
                continue
            if ch == "$":
                match = UNBRACED_VAR_INTERP_RE.match(text, i)
                if match:
                    var_name, punct = match.group(1), match.group(2)
                    if not (punct == ":" and var_name.lower() in PS_SCOPE_PREFIXES):
                        hits.append((line_no, match.group(0)))
                    i = match.end()
                    continue
            i += 1
            continue

        # Normal code context
        if ch == "<" and nxt == "#":
            in_block_comment = True
            i += 2
            continue
        if ch == "#":
            in_line_comment = True
            i += 1
            continue
        if ch == "@" and nxt == "'":
            in_here_single = True
            i += 2
            continue
        if ch == "@" and nxt == '"':
            in_here_double = True
            i += 2
            continue
        if ch == "'":
            in_single = True
            i += 1
            continue
        if ch == '"':
            in_double = True
            i += 1
            continue
        if subexpr_stack:
            if ch == "(":
                subexpr_stack[-1][1] = int(subexpr_stack[-1][1]) + 1
            elif ch == ")":
                depth = int(subexpr_stack[-1][1]) - 1
                if depth == 0:
                    mode = subexpr_stack.pop()[0]
                    if mode == "double":
                        in_double = True
                    else:
                        in_here_double = True
                else:
                    subexpr_stack[-1][1] = depth
        if ch == "\n":
            line_no += 1
        i += 1

    return hits


def _strip_ps_comments_and_strings(text: str) -> tuple[str, str]:
    """Return (code_without_comments_or_strings, code_without_comments)."""
    no_comments_lines: list[str] = []
    code_only_chars: list[str] = []

    i = 0
    n = len(text)
    in_block_comment = False
    in_line_comment = False
    in_single = False
    in_double = False
    in_here_single = False
    in_here_double = False

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        if in_block_comment:
            if ch == "#" and nxt == ">":
                in_block_comment = False
                i += 2
                continue
            if ch == "\n":
                no_comments_lines.append("\n")
                code_only_chars.append("\n")
            i += 1
            continue

        if in_line_comment:
            if ch == "\n":
                in_line_comment = False
                no_comments_lines.append("\n")
                code_only_chars.append("\n")
            i += 1
            continue

        if in_here_single:
            no_comments_lines.append(ch)
            if ch == "\n" and text[i + 1 : i + 3] == "'@":
                in_here_single = False
                no_comments_lines.append("'@")
                code_only_chars.append("\n")
                i += 3
                continue
            if ch == "\n":
                code_only_chars.append("\n")
            i += 1
            continue

        if in_here_double:
            no_comments_lines.append(ch)
            if ch == "\n" and text[i + 1 : i + 3] == '"@':
                in_here_double = False
                no_comments_lines.append('"@')
                code_only_chars.append("\n")
                i += 3
                continue
            if ch == "\n":
                code_only_chars.append("\n")
            i += 1
            continue

        if in_single:
            no_comments_lines.append(ch)
            if ch == "'" and nxt == "'":
                no_comments_lines.append("'")
                i += 2
                continue
            if ch == "'":
                in_single = False
            elif ch == "\n":
                code_only_chars.append("\n")
            i += 1
            continue

        if in_double:
            no_comments_lines.append(ch)
            if ch == "`" and i + 1 < n:
                no_comments_lines.append(nxt)
                i += 2
                continue
            if ch == '"':
                in_double = False
            elif ch == "\n":
                code_only_chars.append("\n")
            i += 1
            continue

        # Normal code context
        if ch == "<" and nxt == "#":
            in_block_comment = True
            i += 2
            continue
        if ch == "#":
            in_line_comment = True
            i += 1
            continue
        if ch == "@" and nxt == "'":
            in_here_single = True
            no_comments_lines.append("@'")
            i += 2
            continue
        if ch == "@" and nxt == '"':
            in_here_double = True
            no_comments_lines.append('@"')
            i += 2
            continue
        if ch == "'":
            in_single = True
            no_comments_lines.append("'")
            code_only_chars.append("''")
            i += 1
            continue
        if ch == '"':
            in_double = True
            no_comments_lines.append('"')
            code_only_chars.append('""')
            i += 1
            continue

        no_comments_lines.append(ch)
        code_only_chars.append(ch)
        i += 1

    return "".join(code_only_chars), "".join(no_comments_lines)


def _split_ps_command_args(line: str, start: int) -> list[str]:
    """Extract top-level command argument tokens from `line[start:]` until `;`, `|`, or unmatched closer."""
    tokens: list[str] = []
    buf: list[str] = []
    depth = 0
    in_single = False
    in_double = False
    i = start
    n = len(line)

    while i < n:
        ch = line[i]
        nxt = line[i + 1] if i + 1 < n else ""

        if in_single:
            buf.append(ch)
            if ch == "'" and nxt == "'":
                buf.append("'")
                i += 2
                continue
            if ch == "'":
                in_single = False
            i += 1
            continue

        if in_double:
            buf.append(ch)
            if ch == "`" and i + 1 < n:
                buf.append(nxt)
                i += 2
                continue
            if ch == '"':
                in_double = False
            i += 1
            continue

        if ch == "'":
            in_single = True
            buf.append(ch)
        elif ch == '"':
            in_double = True
            buf.append(ch)
        elif ch in "([{":
            depth += 1
            buf.append(ch)
        elif ch in ")]}":
            if depth == 0:
                break
            depth -= 1
            buf.append(ch)
        elif depth == 0 and ch in "|;":
            break
        elif depth == 0 and ch.isspace():
            if buf:
                tokens.append("".join(buf))
                buf.clear()
        else:
            buf.append(ch)
        i += 1

    if buf:
        tokens.append("".join(buf))
    return tokens


def _has_three_arg_join_path(code_without_comments: str) -> list[int]:
    """Detect Join-Path calls with 3+ positional arguments (PS 7+ only)."""
    hits: list[int] = []
    for line_no, line in enumerate(code_without_comments.splitlines(), start=1):
        for match in re.finditer(r"\bJoin-Path\b", line):
            tokens = _split_ps_command_args(line, match.end())
            if not tokens:
                continue
            positional: list[str] = []
            skip_next = False
            flagged = False
            for tok in tokens:
                if skip_next:
                    skip_next = False
                    continue
                if tok.startswith("-"):
                    low = tok.lower()
                    if low == "-additionalchildpath":
                        hits.append(line_no)
                        flagged = True
                        break
                    if low in {"-path", "-childpath"}:
                        skip_next = True
                    continue
                positional.append(tok)
            if not flagged and len(positional) >= 3:
                hits.append(line_no)
                break
    return hits


class CutoverContractTests(unittest.TestCase):
    def test_all_ps1_files_utf8_bom_and_crlf(self) -> None:
        ps1_files = _iter_ps1_files()
        self.assertGreater(len(ps1_files), 0)
        for path in ps1_files:
            raw = path.read_bytes()
            with self.subTest(file=str(path.relative_to(REPO_ROOT))):
                self.assertTrue(raw.startswith(b"\xef\xbb\xbf"), msg="Missing UTF-8 BOM")
                self.assertIn(b"\r\n", raw, msg="Expected CRLF line endings")
                self.assertNotIn(b"\n", raw.replace(b"\r\n", b""), msg="Found bare LF line ending")

    def test_no_powershell_7_only_syntax(self) -> None:
        for path in _iter_ps1_files():
            text = path.read_bytes().decode("utf-8-sig")
            code_only, no_comments = _strip_ps_comments_and_strings(text)
            rel = str(path.relative_to(REPO_ROOT))
            with self.subTest(file=rel):
                self.assertNotIn("??", code_only, msg=f"Null-coalescing operator '??' in {rel}")
                self.assertNotRegex(
                    code_only,
                    r"\)\s*\?\s*[^:\n]+\s*:\s*",
                    msg=f"Ternary operator '?:' in {rel}",
                )
                self.assertNotRegex(no_comments, r"(?i)-AsHashtable\b", msg=f"-AsHashtable in {rel}")
                self.assertNotRegex(no_comments, r"(?i)(?<!\$)\bUTF8NoBOM\b", msg=f"UTF8NoBOM in {rel}")
                self.assertEqual(
                    _has_three_arg_join_path(no_comments),
                    [],
                    msg=f"3-arg Join-Path or -AdditionalChildPath in {rel}",
                )

    def test_secret_store_byte_equality(self) -> None:
        left = (PROD_SETUP_DIR / "secret-store.ps1").read_bytes()
        right = (MASTER_SCRIPTS_DIR / "secret-store.ps1").read_bytes()
        self.assertEqual(left, right, msg="secret-store.ps1 must be byte-identical in both directories")

    def test_no_start_transcript_in_prepare_production_migration(self) -> None:
        text = (PROD_SETUP_DIR / "prepare-production-migration.ps1").read_bytes().decode("utf-8-sig")
        _, no_comments = _strip_ps_comments_and_strings(text)
        self.assertNotRegex(no_comments, r"(?i)\bStart-Transcript\b")

    def test_no_postgres_url_cli_arg_in_production_scripts(self) -> None:
        for path in _iter_ps1_files():
            text = path.read_bytes().decode("utf-8-sig")
            _, no_comments = _strip_ps_comments_and_strings(text)
            with self.subTest(file=str(path.relative_to(REPO_ROOT))):
                self.assertNotIn("--postgres-url ", no_comments)

    def test_install_windows_service_no_machine_env_secret_writes(self) -> None:
        text = (MASTER_SCRIPTS_DIR / "install-windows-service.ps1").read_bytes().decode("utf-8-sig")
        _, no_comments = _strip_ps_comments_and_strings(text)
        for line in no_comments.splitlines():
            if re.search(r"SetEnvironmentVariable", line, re.IGNORECASE) and re.search(r"Machine", line, re.IGNORECASE):
                self.assertNotRegex(line, r"DATABASE_URL|ADMIN_TOKEN")

    def test_setup_master_production_no_uac_secret_forwarding(self) -> None:
        text = (PROD_SETUP_DIR / "setup-master-production.ps1").read_bytes().decode("utf-8-sig")
        _, no_comments = _strip_ps_comments_and_strings(text)
        # Ensure the UAC relaunch block skips DatabaseUrl and AdminToken and never forwards them.
        match = re.search(
            r"if\s*\(-not\s+\$currentPrincipal\.IsInRole\([^\n]+\)\s*\{.*?exit\s+\$elevated\.ExitCode\s*\}",
            no_comments,
            re.DOTALL,
        )
        self.assertIsNotNone(match, msg="UAC relaunch block not found in setup-master-production.ps1")
        uac_block = match.group(0)
        self.assertNotRegex(uac_block, r'(?i)(?:"|\')-(?:DatabaseUrl|AdminToken)(?:"|\')')
        self.assertNotRegex(uac_block, r"(?i)\$argList\b[^\n]*(?:-DatabaseUrl|-AdminToken)")
        self.assertNotRegex(uac_block, r"(?i)-(?:DatabaseUrl|AdminToken)\s+\$")
        self.assertRegex(
            uac_block,
            r'if\s*\(\$kv\.Key\s+-ieq\s+"DatabaseUrl"\s+-or\s+\$kv\.Key\s+-ieq\s+"AdminToken"\)\s*\{\s*continue\s*\}',
        )

    def test_cutover_status_has_no_mutating_commands(self) -> None:
        text = (PROD_SETUP_DIR / "cutover-status.ps1").read_bytes().decode("utf-8-sig")
        _, no_comments = _strip_ps_comments_and_strings(text)
        for cmd in MUTATING_CMDLETS:
            with self.subTest(cmdlet=cmd):
                self.assertNotRegex(no_comments, rf"(?i)\b{re.escape(cmd)}\b")

    def test_no_unbraced_var_question_or_colon_in_double_quoted_strings(self) -> None:
        # Sanity-check lexer on positive and negative synthetic samples.
        sample = (
            '# comment "$Ignored?"\n'
            "<# block \"$AlsoIgnored:\" #>\n"
            "'single $SingleIgnored? $SingleColon:'\n"
            '"escaped `$Escaped? `$Escaped: braced ${Ok}? ${Ok}: scope $env:PATH $script:Foo"\n'
            '"bad $StoreLabel? and $Other:"\n'
            '@"\n'
            'here $HereBad? `$HereEscaped: $global:Ok\n'
            '"@\n'
        )
        self.assertEqual(
            _find_unbraced_var_interpolations(sample),
            [(5, "$StoreLabel?"), (5, "$Other:"), (7, "$HereBad?")],
        )

        ps1_files = _iter_all_ps1_files()
        self.assertGreater(len(ps1_files), 0)
        for path in ps1_files:
            text = path.read_bytes().decode("utf-8-sig")
            rel = str(path.relative_to(REPO_ROOT))
            with self.subTest(file=rel):
                self.assertEqual(
                    _find_unbraced_var_interpolations(text),
                    [],
                    msg=f"Unbraced $Var? or $Var: in double-quoted string in {rel}",
                )

    def test_agent_aided_cutover_links_resolve_in_docs_and_kit_root(self) -> None:
        guide = (REPO_ROOT / "docs" / "agent-aided-cutover.md").read_text(encoding="utf-8")
        sentinel_set = set(pub.PROD_SENTINELS)
        links = re.findall(r"\[[^\]]+\]\(([^)]+)\)", guide)
        self.assertGreater(len(links), 0)
        for raw_target in links:
            if raw_target.startswith(("http://", "https://", "mailto:", "#")):
                continue
            rel = raw_target.split("#", 1)[0].strip()
            if not rel:
                continue
            with self.subTest(link=raw_target):
                self.assertTrue((REPO_ROOT / "docs" / rel).is_file())
                self.assertIn(rel, sentinel_set)

    def test_bat_invocation_contracts(self) -> None:
        bat_files = sorted(PROD_SETUP_DIR.glob("*.bat"))
        self.assertGreater(len(bat_files), 0)
        for bat_path in bat_files:
            text = bat_path.read_text(encoding="utf-8-sig")
            rel = str(bat_path.relative_to(REPO_ROOT))
            with self.subTest(file=rel):
                self.assertRegex(
                    text,
                    r"(?i)\bpowershell(?:\.exe)?\s+-NoProfile\s+-ExecutionPolicy\s+Bypass\s+-File\b",
                )
                targets = re.findall(r"(?:%~dp0|[\\/\s\"'])([A-Za-z0-9_.-]+\.ps1)\b", text)
                self.assertGreater(len(targets), 0, msg=f"No .ps1 target found in {rel}")
                for ps1_name in targets:
                    self.assertTrue(
                        (PROD_SETUP_DIR / ps1_name).is_file(),
                        msg=f"Missing .ps1 target {ps1_name} referenced by {rel}",
                    )

        empezar = (PROD_SETUP_DIR / "Empezar-POS.bat").read_text(encoding="utf-8-sig")
        self.assertRegex(
            empezar,
            r'(?i)\bpowershell(?:\.exe)?\s+-NoProfile\s+-ExecutionPolicy\s+Bypass\s+-File\s+"%PS_SCRIPT%"\s+%\*',
        )
        self.assertIn("-StatusJson", empezar)
        self.assertRegex(empezar, r'(?i)findstr\b[^\n]*-StatusJson[^\n]*\n\s*if\s+not\s+errorlevel\s+1\s+set\s+"SKIP_PAUSE=1"')
        self.assertRegex(empezar, r'(?i)if\s+"%SKIP_PAUSE%"=="0"\s+pause\b')

        start_ps1 = (PROD_SETUP_DIR / "start-pos-cutover.ps1").read_bytes().decode("utf-8-sig")
        _, start_no_comments = _strip_ps_comments_and_strings(start_ps1)
        self.assertRegex(start_no_comments, r"(?i)\[switch\]\s*\$StatusJson\b")
        self.assertRegex(start_no_comments, r"(?i)\[switch\]\s*\$ResetDbUrl\b")

    def test_legacy_hardware_capture_removed(self) -> None:
        self.assertFalse((PROD_SETUP_DIR / "1-Capturar-Hardware-Tienda.bat").exists())
        self.assertFalse((PROD_SETUP_DIR / "capture-store-hardware.ps1").exists())
        for sentinel in pub.PROD_SENTINELS:
            self.assertNotIn("1-Capturar-Hardware-Tienda.bat", sentinel)
            self.assertNotIn("capture-store-hardware.ps1", sentinel)

    def test_configure_hardware_launcher_and_sentinels(self) -> None:
        bat_path = PROD_SETUP_DIR / "Configurar-Hardware-POS.bat"
        ps1_path = PROD_SETUP_DIR / "configure-production-hardware.ps1"
        self.assertTrue(bat_path.is_file())
        self.assertTrue(ps1_path.is_file())

        bat_text = bat_path.read_text(encoding="utf-8-sig")
        self.assertIn("configure-production-hardware.ps1", bat_text)
        self.assertRegex(
            bat_text,
            r'(?i)\bpowershell(?:\.exe)?\s+-NoProfile\s+-ExecutionPolicy\s+Bypass\s+-File\s+"%PS_SCRIPT%"\s+%\*',
        )
        bat_raw = bat_path.read_bytes()
        self.assertIn(b"\r\n", bat_raw)
        self.assertNotIn(b"\n", bat_raw.replace(b"\r\n", b""))

        ps1_text = ps1_path.read_bytes().decode("utf-8-sig")
        _, ps1_no_comments = _strip_ps_comments_and_strings(ps1_text)
        self.assertIn("--hardware-only", ps1_text)
        self.assertIn("Importar perfil de hardware", ps1_text)
        self.assertIn('.Trim().Trim(\'"\').Trim()', ps1_text)
        self.assertNotRegex(ps1_no_comments, r"(?i)\bStop-Process\b")
        self.assertNotRegex(ps1_no_comments, r"(?i)\bExpand-Archive\b")
        self.assertNotRegex(ps1_no_comments, r"(?i)\bsqlite3?\b")

        sentinel_set = set(pub.PROD_SENTINELS)
        self.assertIn("Configurar-Hardware-POS.bat", sentinel_set)
        self.assertIn("tools/production-setup/configure-production-hardware.ps1", sentinel_set)

    def test_prepare_migration_reconciles_labels_before_export(self) -> None:
        text = (PROD_SETUP_DIR / "prepare-production-migration.ps1").read_bytes().decode("utf-8-sig")
        _, no_comments = _strip_ps_comments_and_strings(text)
        pg_branch_start = no_comments.index("--skip-export")
        sqlite_only_snippet = no_comments[no_comments.index("--sqlite-only") : pg_branch_start]
        self.assertIn("reconcile-labels", sqlite_only_snippet)
        snippet = no_comments[pg_branch_start:]
        skip_export_pos = snippet.index("--skip-export")
        apply_export_dir_pos = snippet.index("--export-sqlite-dir")
        reconcile_pos = snippet.index("reconcile-labels")
        export_match = re.search(r"(?<!-)export-sqlite(?!-)", snippet)
        self.assertIsNotNone(export_match)
        export_pos = export_match.start()
        evidence_pos = snippet.index("Get-ImportEvidence")
        self.assertLess(skip_export_pos, apply_export_dir_pos)
        self.assertLess(apply_export_dir_pos, reconcile_pos)
        self.assertLess(reconcile_pos, export_pos)
        self.assertLess(export_pos, evidence_pos)

    def test_no_legacy_transfer_or_return_manifest_emission(self) -> None:
        forbidden_re = re.compile(
            r"(?i)\b(?:waiting_for_transfer|return[-_]manifest|return_package_ready)\b"
        )
        legacy_migration_re = re.compile(
            r"(?ms)if\s*\(\s*\$stage\s+-in\s+@\([^)]*\)\s*\)\s*\{[^}]*\}"
        )
        for path in sorted(PROD_SETUP_DIR.glob("*.ps1")):
            if path.name.startswith("test-"):
                continue
            text = path.read_bytes().decode("utf-8-sig")
            _, no_comments = _strip_ps_comments_and_strings(text)
            if path.name == "cutover-common.ps1":
                no_comments = legacy_migration_re.sub("", no_comments)
            with self.subTest(file=str(path.relative_to(REPO_ROOT))):
                self.assertIsNone(
                    forbidden_re.search(no_comments),
                    msg=f"Unexpected legacy transfer/return-manifest token in {path.name}",
                )


if __name__ == "__main__":
    unittest.main()
