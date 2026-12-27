<#
.SYNOPSIS
Self-contained PowerShell 5.1 StrictMode test suite for POS updater scripts.
Safe to run on Windows 10 LTSC without network, PostgreSQL, or Administrator rights.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

$selfScript = $MyInvocation.MyCommand.Path
$scriptDir = Split-Path -Parent $selfScript
$repoRoot = Resolve-Path -LiteralPath (Join-Path -Path $scriptDir -ChildPath "..\..")

$publishScript = Join-Path -Path $scriptDir -ChildPath "publish-pos-update.ps1"
$pauseScript = Join-Path -Path $scriptDir -ChildPath "pause-pos-update.ps1"
$upgradeMasterScript = Join-Path -Path $scriptDir -ChildPath "upgrade-master-server.ps1"
$upgradeDesktopScript = Join-Path -Path $scriptDir -ChildPath "upgrade-pos-desktop.ps1"
$tailscaleScript = Join-Path -Path $repoRoot.Path -ChildPath "apps\master-server\scripts\configure-tailscale-https.ps1"

$failures = New-Object System.Collections.Generic.List[string]
$passed = 0

function Assert-True {
    param(
        [Parameter(Mandatory = $true)][bool]$Condition,
        [Parameter(Mandatory = $true)][string]$Message
    )
    if (-not $Condition) {
        throw "ASSERT FAILED: $Message"
    }
}

function Invoke-TestCase {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][scriptblock]$Body
    )
    try {
        & $Body
        $script:passed++
        Write-Host ("[PASS] {0}" -f $Name) -ForegroundColor Green
    } catch {
        $script:failures.Add(("{0}: {1}" -f $Name, $_.Exception.Message))
        Write-Host ("[FAIL] {0}: {1}" -f $Name, $_.Exception.Message) -ForegroundColor Red
    }
}

function Write-PlainUtf8 {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Content
    )
    $parent = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $parent -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }
    [System.IO.File]::WriteAllText($Path, $Content, [System.Text.UTF8Encoding]::new($false))
}

function Get-Sha256Lower {
    param([Parameter(Mandatory = $true)][string]$Path)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        return ([System.BitConverter]::ToString($sha.ComputeHash($stream))).Replace("-", "").ToLowerInvariant()
    } finally {
        $stream.Dispose()
        $sha.Dispose()
    }
}

function Assert-NoUtf8Bom {
    param([Parameter(Mandatory = $true)][string]$Path)
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    $hasBom = ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)
    Assert-True (-not $hasBom) "File '$Path' must NOT have a UTF-8 BOM."
}

function New-FakeSignedKit {
    param(
        [Parameter(Mandatory = $true)][string]$KitDir,
        [Parameter(Mandatory = $true)][string]$Version,
        [string]$PayloadContent = "fake-installer-bytes",
        [bool]$Signed = $true,
        [string]$OverrideSha = "",
        [string]$MasterContent = "fake-master-exe",
        [string]$MasterShaOverride = "",
        [bool]$BreakingSchema = $false,
        [bool]$IncludeManifest = $true
    )
    New-Item -ItemType Directory -Force -Path $KitDir | Out-Null
    $updDir = Join-Path -Path $KitDir -ChildPath "updater"
    New-Item -ItemType Directory -Force -Path $updDir | Out-Null

    $fileName = "POS-Boutique_${Version}_x64-setup.exe"
    $payloadPath = Join-Path -Path $updDir -ChildPath $fileName
    Write-PlainUtf8 -Path $payloadPath -Content $PayloadContent
    $size = (Get-Item -LiteralPath $payloadPath).Length
    $sha = Get-Sha256Lower -Path $payloadPath
    $effectiveSha = if ([string]::IsNullOrWhiteSpace($OverrideSha)) { $sha } else { $OverrideSha }

    $masterPath = Join-Path -Path $KitDir -ChildPath "master-server.exe"
    Write-PlainUtf8 -Path $masterPath -Content $MasterContent
    $masterSha = if ([string]::IsNullOrWhiteSpace($MasterShaOverride)) { Get-Sha256Lower -Path $masterPath } else { $MasterShaOverride }

    $sigText = "untrusted comment: minisign test`nRWTESTSIGNATUREDATA=="
    $metaObj = [ordered]@{
        version         = $Version
        updater_signed  = $Signed
        updater_target  = "windows-x86_64"
        commit          = "0123456789abcdef"
        master_sha256   = $masterSha
        breaking_schema = $BreakingSchema
    }
    Write-PlainUtf8 -Path (Join-Path -Path $KitDir -ChildPath "kit-metadata.json") -Content ($metaObj | ConvertTo-Json -Depth 4)

    if ($IncludeManifest) {
        $manifestObj = [ordered]@{
            schema_version = 1
            version        = $Version
            target         = "windows-x86_64"
            file           = $fileName
            signature      = $sigText
            sha256         = $effectiveSha
            size           = $size
            commit         = "0123456789abcdef"
            pub_date       = "2026-12-26T00:00:00Z"
            notes          = "Notas de prueba $Version"
            master_sha256  = $masterSha
        }
        Write-PlainUtf8 -Path (Join-Path -Path $updDir -ChildPath "updater-manifest.json") -Content ($manifestObj | ConvertTo-Json -Depth 4)
    }

    return [ordered]@{
        kit_dir    = $KitDir
        file_name  = $fileName
        sha256     = $sha
        size       = $size
        master_sha = $masterSha
    }
}

function Invoke-PsJson {
    param(
        [Parameter(Mandatory = $true)][string]$ScriptPath,
        [Parameter(Mandatory = $true)][string[]]$Arguments
    )
    $allArgs = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $ScriptPath) + $Arguments
    $output = & powershell.exe @allArgs 2>&1
    $exitCode = $LASTEXITCODE
    $text = ($output | ForEach-Object { [string]$_ }) -join "`n"
    $json = $null
    $lines = @($output | ForEach-Object { [string]$_ } | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    if ($lines.Count -gt 0) {
        try {
            $json = $lines[$lines.Count - 1] | ConvertFrom-Json
        } catch {
            $json = $null
        }
    }
    return [ordered]@{
        exit_code = $exitCode
        raw       = $text
        json      = $json
    }
}

$tempRoot = Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath ("pos-updater-tests-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tempRoot | Out-Null

try {
    Invoke-TestCase "Syntax check on all updater PowerShell scripts" {
        $scripts = @(
            $publishScript,
            $pauseScript,
            $upgradeMasterScript,
            $upgradeDesktopScript,
            $tailscaleScript,
            $selfScript
        )
        foreach ($path in $scripts) {
            Assert-True (Test-Path -LiteralPath $path -PathType Leaf) "Missing script: $path"
            $tokens = $null
            $parseErrors = $null
            $null = [System.Management.Automation.Language.Parser]::ParseFile($path, [ref]$tokens, [ref]$parseErrors)
            $errCount = if ($null -eq $parseErrors) { 0 } else { $parseErrors.Count }
            Assert-True ($errCount -eq 0) "Parse errors in '${path}': $($parseErrors -join '; ')"
        }
    }

    Invoke-TestCase "publish-pos-update rejects unsigned kit" {
        $kitDir = Join-Path -Path $tempRoot -ChildPath "kit-unsigned"
        $updDir = Join-Path -Path $tempRoot -ChildPath "upd-unsigned"
        $null = New-FakeSignedKit -KitDir $kitDir -Version "1.0.0" -Signed $false
        $res = Invoke-PsJson -ScriptPath $publishScript -Arguments @("-KitPath", $kitDir, "-UpdaterDir", $updDir, "-SkipLiveProbe", "-NonInteractive", "-StatusJson")
        Assert-True ($res.exit_code -ne 0) "Expected non-zero exit for unsigned kit"
        Assert-True ($null -ne $res.json -and $res.json.status -eq "unsigned_kit") "Expected unsigned_kit status, got: $($res.raw)"
    }

    Invoke-TestCase "publish-pos-update rejects missing manifest" {
        $kitDir = Join-Path -Path $tempRoot -ChildPath "kit-nomanifest"
        $updDir = Join-Path -Path $tempRoot -ChildPath "upd-nomanifest"
        $null = New-FakeSignedKit -KitDir $kitDir -Version "1.0.0" -Signed $true -IncludeManifest $false
        $res = Invoke-PsJson -ScriptPath $publishScript -Arguments @("-KitPath", $kitDir, "-UpdaterDir", $updDir, "-SkipLiveProbe", "-NonInteractive", "-StatusJson")
        Assert-True ($res.exit_code -ne 0) "Expected non-zero exit for missing manifest"
        Assert-True ($null -ne $res.json -and $res.json.status -eq "unsigned_kit") "Expected unsigned_kit status"
    }

    Invoke-TestCase "publish-pos-update rejects tampered SHA-256" {
        $kitDir = Join-Path -Path $tempRoot -ChildPath "kit-tampered"
        $updDir = Join-Path -Path $tempRoot -ChildPath "upd-tampered"
        $null = New-FakeSignedKit -KitDir $kitDir -Version "1.0.0" -OverrideSha ("0" * 64)
        $res = Invoke-PsJson -ScriptPath $publishScript -Arguments @("-KitPath", $kitDir, "-UpdaterDir", $updDir, "-SkipLiveProbe", "-NonInteractive", "-StatusJson")
        Assert-True ($res.exit_code -ne 0) "Expected non-zero exit for tampered hash"
    }

    $sharedUpdDir = Join-Path -Path $tempRoot -ChildPath "upd-shared"
    $kit123Dir = Join-Path -Path $tempRoot -ChildPath "kit-123"
    $kit123 = New-FakeSignedKit -KitDir $kit123Dir -Version "1.2.3" -PayloadContent "payload-v123" -MasterContent "new-master-v123"
    $fakeInstalledMaster = Join-Path -Path $tempRoot -ChildPath "installed-master-server.exe"
    Write-PlainUtf8 -Path $fakeInstalledMaster -Content "old-master-v100"

    Invoke-TestCase "publish-pos-update publishes signed kit atomically without BOM" {
        $res = Invoke-PsJson -ScriptPath $publishScript -Arguments @(
            "-KitPath", $kit123Dir,
            "-UpdaterDir", $sharedUpdDir,
            "-InstalledMasterExe", $fakeInstalledMaster,
            "-SkipLiveProbe",
            "-NonInteractive",
            "-StatusJson"
        )
        Assert-True ($res.exit_code -eq 0) "Expected exit 0, got $($res.exit_code): $($res.raw)"
        Assert-True ($res.json.status -eq "ok") "Expected status ok"
        Assert-True ($res.json.message -like "Versi*1.2.3 disponible para las 3 cajas*") "Missing Spanish availability phrase: $($res.json.message)"
        Assert-True ([bool]$res.json.master_upgrade_needed) "Expected master_upgrade_needed warning when master-server.exe differs"

        $releasesPath = Join-Path -Path $sharedUpdDir -ChildPath "releases.json"
        Assert-True (Test-Path -LiteralPath $releasesPath -PathType Leaf) "releases.json missing"
        Assert-NoUtf8Bom -Path $releasesPath
        $doc = [System.IO.File]::ReadAllText($releasesPath, [System.Text.UTF8Encoding]::new($false)) | ConvertFrom-Json
        Assert-True ($doc.version -eq "1.2.3") "Expected version 1.2.3"
        $win = $doc.platforms."windows-x86_64"
        Assert-True ($win.file -eq $kit123.file_name) "file mismatch"
        Assert-True ($win.filename -eq $kit123.file_name) "filename mismatch"
        Assert-True ($win.sha256 -eq $kit123.sha256) "sha256 mismatch"
        Assert-True ([int64]$win.size -eq [int64]$kit123.size) "size mismatch"
        Assert-True (-not [string]::IsNullOrWhiteSpace($win.signature)) "signature empty"
    }

    Invoke-TestCase "publish-pos-update allows idempotent retry for same version and hash" {
        $res = Invoke-PsJson -ScriptPath $publishScript -Arguments @("-KitPath", $kit123Dir, "-UpdaterDir", $sharedUpdDir, "-SkipLiveProbe", "-NonInteractive", "-StatusJson")
        Assert-True ($res.exit_code -eq 0) "Expected exit 0 on idempotent retry: $($res.raw)"
        Assert-True ([bool]$res.json.idempotent) "Expected idempotent=true"
    }

    Invoke-TestCase "publish-pos-update rejects same version with different hash" {
        $kitConflictDir = Join-Path -Path $tempRoot -ChildPath "kit-123-conflict"
        $null = New-FakeSignedKit -KitDir $kitConflictDir -Version "1.2.3" -PayloadContent "different-bytes-v123"
        $res = Invoke-PsJson -ScriptPath $publishScript -Arguments @("-KitPath", $kitConflictDir, "-UpdaterDir", $sharedUpdDir, "-SkipLiveProbe", "-NonInteractive", "-StatusJson")
        Assert-True ($res.exit_code -eq 5) "Expected exit 5 for version conflict, got $($res.exit_code): $($res.raw)"
    }

    Invoke-TestCase "publish-pos-update rejects downgrade" {
        $kitDownDir = Join-Path -Path $tempRoot -ChildPath "kit-122"
        $null = New-FakeSignedKit -KitDir $kitDownDir -Version "1.2.2" -PayloadContent "payload-v122"
        $res = Invoke-PsJson -ScriptPath $publishScript -Arguments @("-KitPath", $kitDownDir, "-UpdaterDir", $sharedUpdDir, "-SkipLiveProbe", "-NonInteractive", "-StatusJson")
        Assert-True ($res.exit_code -eq 4) "Expected exit 4 for downgrade, got $($res.exit_code): $($res.raw)"
    }

    Invoke-TestCase "pause-pos-update Pause, Status, and Resume cycle" {
        $p1 = Invoke-PsJson -ScriptPath $pauseScript -Arguments @("-Action", "Pause", "-Reason", "Mantenimiento", "-UpdaterDir", $sharedUpdDir, "-NonInteractive", "-StatusJson")
        Assert-True ($p1.exit_code -eq 0 -and [bool]$p1.json.paused) "Pause failed: $($p1.raw)"
        $pausedPath = Join-Path -Path $sharedUpdDir -ChildPath "paused.json"
        Assert-True (Test-Path -LiteralPath $pausedPath -PathType Leaf) "paused.json missing"
        Assert-NoUtf8Bom -Path $pausedPath

        $p2 = Invoke-PsJson -ScriptPath $pauseScript -Arguments @("-Action", "Status", "-UpdaterDir", $sharedUpdDir, "-NonInteractive", "-StatusJson")
        Assert-True ($p2.exit_code -eq 0 -and [bool]$p2.json.paused) "Status should report paused: $($p2.raw)"

        $kit130Dir = Join-Path -Path $tempRoot -ChildPath "kit-130"
        $null = New-FakeSignedKit -KitDir $kit130Dir -Version "1.3.0" -PayloadContent "payload-v130"
        $pubPaused = Invoke-PsJson -ScriptPath $publishScript -Arguments @("-KitPath", $kit130Dir, "-UpdaterDir", $sharedUpdDir, "-SkipLiveProbe", "-NonInteractive", "-StatusJson")
        Assert-True ($pubPaused.exit_code -eq 0 -and [bool]$pubPaused.json.paused) "Publish while paused should succeed and report paused=true: $($pubPaused.raw)"
        Assert-True (Test-Path -LiteralPath (Join-Path -Path $sharedUpdDir -ChildPath $kit123.file_name) -PathType Leaf) "Prior payload 1.2.3 must be retained"
        Assert-True (Test-Path -LiteralPath (Join-Path -Path $sharedUpdDir -ChildPath "POS-Boutique_1.3.0_x64-setup.exe") -PathType Leaf) "New payload 1.3.0 missing"

        $p3 = Invoke-PsJson -ScriptPath $pauseScript -Arguments @("-Action", "Resume", "-UpdaterDir", $sharedUpdDir, "-NonInteractive", "-StatusJson")
        Assert-True ($p3.exit_code -eq 0 -and -not [bool]$p3.json.paused) "Resume failed: $($p3.raw)"
        Assert-True (-not (Test-Path -LiteralPath $pausedPath -PathType Leaf)) "paused.json should be removed on resume"
    }

    Invoke-TestCase "upgrade-master-server DryRun enforces backup gate, preservation plan, and breaking schema check" {
        $emptyBackups = Join-Path -Path $tempRoot -ChildPath "empty-backups"
        New-Item -ItemType Directory -Force -Path $emptyBackups | Out-Null

        $noBackup = Invoke-PsJson -ScriptPath $upgradeMasterScript -Arguments @("-KitPath", $kit123Dir, "-BackupDir", $emptyBackups, "-DryRun", "-NonInteractive", "-StatusJson")
        Assert-True ($noBackup.exit_code -eq 3 -and $noBackup.json.status -eq "backup_gate_failed") "Expected backup_gate_failed, got: $($noBackup.raw)"

        $receiptPath = Join-Path -Path $tempRoot -ChildPath "backup-status.json"
        $receiptObj = [ordered]@{
            status     = "ok"
            verified   = $true
            created_at = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
        }
        Write-PlainUtf8 -Path $receiptPath -Content ($receiptObj | ConvertTo-Json)

        $okDryRun = Invoke-PsJson -ScriptPath $upgradeMasterScript -Arguments @("-KitPath", $kit123Dir, "-BackupStatusPath", $receiptPath, "-DryRun", "-NonInteractive", "-StatusJson")
        Assert-True ($okDryRun.exit_code -eq 0 -and $okDryRun.json.status -eq "dry_run") "Expected dry_run ok, got: $($okDryRun.raw)"
        Assert-True (-not [string]::IsNullOrWhiteSpace($okDryRun.json.preservation_plan)) "Expected preservation plan"

        $kitBreakingDir = Join-Path -Path $tempRoot -ChildPath "kit-breaking"
        $null = New-FakeSignedKit -KitDir $kitBreakingDir -Version "2.0.0" -BreakingSchema $true
        $brkRes = Invoke-PsJson -ScriptPath $upgradeMasterScript -Arguments @("-KitPath", $kitBreakingDir, "-BackupStatusPath", $receiptPath, "-DryRun", "-NonInteractive", "-StatusJson")
        Assert-True ($brkRes.exit_code -eq 6 -and $brkRes.json.status -eq "incompatible_schema") "Expected incompatible_schema exit 6, got: $($brkRes.raw)"
    }

    Invoke-TestCase "upgrade-master-server recognizes canonical last-backup-status.json (fresh pass and stale exit 3)" {
        $runId = [Guid]::NewGuid().ToString("N")
        $kitDir = Join-Path -Path $tempRoot -ChildPath ("kit-canonical-backup-" + $runId)
        $backupDir = Join-Path -Path $tempRoot -ChildPath ("backups-canonical-" + $runId)
        New-Item -ItemType Directory -Force -Path $backupDir | Out-Null
        $null = New-FakeSignedKit -KitDir $kitDir -Version "1.2.4" -BreakingSchema $false

        $canonicalReceipt = Join-Path -Path $backupDir -ChildPath "last-backup-status.json"
        $freshObj = [ordered]@{
            schema_version = 1
            status         = "ok"
            verified       = $true
            created_at     = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
        }
        Write-PlainUtf8 -Path $canonicalReceipt -Content ($freshObj | ConvertTo-Json)
        $freshRes = Invoke-PsJson -ScriptPath $upgradeMasterScript -Arguments @("-KitPath", $kitDir, "-BackupDir", $backupDir, "-MaxBackupAgeHours", "24", "-DryRun", "-NonInteractive", "-StatusJson")
        Assert-True ($freshRes.exit_code -eq 0 -and $freshRes.json.status -eq "dry_run") "Expected fresh last-backup-status.json dry_run exit 0, got: $($freshRes.raw)"

        $staleUtc = [DateTime]::UtcNow.AddHours(-48)
        $staleObj = [ordered]@{
            schema_version = 1
            status         = "ok"
            verified       = $true
            created_at     = $staleUtc.ToString("yyyy-MM-ddTHH:mm:ssZ")
        }
        Write-PlainUtf8 -Path $canonicalReceipt -Content ($staleObj | ConvertTo-Json)
        (Get-Item -LiteralPath $canonicalReceipt).LastWriteTimeUtc = $staleUtc
        $staleRes = Invoke-PsJson -ScriptPath $upgradeMasterScript -Arguments @("-KitPath", $kitDir, "-BackupDir", $backupDir, "-MaxBackupAgeHours", "24", "-DryRun", "-NonInteractive", "-StatusJson")
        Assert-True ($staleRes.exit_code -eq 3 -and $staleRes.json.status -eq "backup_gate_failed") "Expected stale last-backup-status.json exit 3 backup_gate_failed, got: $($staleRes.raw)"
    }

    Invoke-TestCase "upgrade-pos-desktop handles missing current-user install (not_installed exit 2 or wrong_user exit 3) and inaccessible sibling profiles" {
        $runId = [Guid]::NewGuid().ToString("N")
        $fakeUsersRoot = Join-Path -Path $tempRoot -ChildPath ("fake-users-" + $runId)
        $fakeSelf = Join-Path -Path $fakeUsersRoot -ChildPath "cashier"
        $fakeSibling = Join-Path -Path $fakeUsersRoot -ChildPath "otheradmin"
        $fakeLocalAppData = Join-Path -Path $fakeSelf -ChildPath "AppData\Local"
        $fakeSetup = Join-Path -Path $tempRoot -ChildPath ("POS-Boutique_1.2.4_x64-setup-" + $runId + ".exe")
        New-Item -ItemType Directory -Force -Path $fakeLocalAppData | Out-Null
        New-Item -ItemType Directory -Force -Path $fakeSibling | Out-Null
        Write-PlainUtf8 -Path $fakeSetup -Content "fake-setup"

        $origUserProfile = $env:USERPROFILE
        $origLocalAppData = $env:LOCALAPPDATA
        $origReg = Get-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*" -ErrorAction SilentlyContinue | Where-Object {
            try { $_.PSObject.Properties["DisplayName"] -and ([string]$_.DisplayName -match '(?i)POS Boutique') } catch { $false }
        }
        try {
            $env:USERPROFILE = $fakeSelf
            $env:LOCALAPPDATA = $fakeLocalAppData
            if (-not $origReg) {
                $notInstalledRes = Invoke-PsJson -ScriptPath $upgradeDesktopScript -Arguments @("-InstallerPath", $fakeSetup, "-DryRun", "-NonInteractive", "-StatusJson")
                Assert-True ($notInstalledRes.exit_code -eq 2 -and $notInstalledRes.json.status -eq "not_installed") "Expected exit 2 not_installed, got: $($notInstalledRes.raw)"

                $otherExe = Join-Path -Path $fakeSibling -ChildPath "AppData\Local\POS Boutique\pos-desktop.exe"
                New-Item -ItemType Directory -Force -Path (Split-Path -Parent $otherExe) | Out-Null
                Write-PlainUtf8 -Path $otherExe -Content "fake-pos"
                $wrongUserRes = Invoke-PsJson -ScriptPath $upgradeDesktopScript -Arguments @("-InstallerPath", $fakeSetup, "-DryRun", "-NonInteractive", "-StatusJson")
                Assert-True ($wrongUserRes.exit_code -eq 3 -and $wrongUserRes.json.status -eq "wrong_user") "Expected exit 3 wrong_user, got: $($wrongUserRes.raw)"
            }
        } finally {
            $env:USERPROFILE = $origUserProfile
            $env:LOCALAPPDATA = $origLocalAppData
        }

        $astErrors = $null
        $null = [System.Management.Automation.Language.Parser]::ParseFile($upgradeDesktopScript, [ref]$null, [ref]$astErrors)
        Assert-True ($astErrors.Count -eq 0) "Expected zero parse errors in upgrade-pos-desktop.ps1"
        $src = [System.IO.File]::ReadAllText($upgradeDesktopScript)
        Assert-True ($src -match 'function Find-OtherProfilePosInstalls[\s\S]*?catch\s*\{\s*continue\s*\}') "Expected try/catch continue inside Find-OtherProfilePosInstalls"
    }

    Invoke-TestCase "upgrade-pos-desktop tolerates malformed and quoted HKCU InstallLocation entries" {
        $runId = [Guid]::NewGuid().ToString("N")
        $regBase = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall"
        $badKey = Join-Path -Path $regBase -ChildPath ("0000-POS-Boutique-Test-Bad-" + $runId)
        $quotedKey = Join-Path -Path $regBase -ChildPath ("ZZZZ-POS-Boutique-Test-Quoted-" + $runId)
        $fakeAppDir = Join-Path -Path $tempRoot -ChildPath ("fake-pos-app-" + $runId)
        $fakeExe = Join-Path -Path $fakeAppDir -ChildPath "pos-desktop.exe"
        $fakeSetup = Join-Path -Path $tempRoot -ChildPath "POS-Boutique_1.2.3_x64-setup.exe"
        New-Item -ItemType Directory -Force -Path $fakeAppDir | Out-Null
        Write-PlainUtf8 -Path $fakeExe -Content "fake-pos-desktop"
        Write-PlainUtf8 -Path $fakeSetup -Content "fake-setup"

        $hadExisting = $false
        $existingItems = Get-ItemProperty -Path ($regBase + "\*") -ErrorAction SilentlyContinue
        foreach ($item in $existingItems) {
            try {
                if ($item.PSObject.Properties["DisplayName"] -and ([string]$item.DisplayName -match '(?i)POS Boutique')) {
                    $hadExisting = $true
                    break
                }
            } catch {}
        }

        try {
            New-Item -Path $badKey -Force | Out-Null
            New-ItemProperty -Path $badKey -Name "DisplayName" -Value "POS Boutique Test Bad" -PropertyType String -Force | Out-Null
            New-ItemProperty -Path $badKey -Name "InstallLocation" -Value '"C:\invalid|path<>?"' -PropertyType String -Force | Out-Null
            New-ItemProperty -Path $badKey -Name "DisplayVersion" -Value "0.0.1" -PropertyType String -Force | Out-Null

            New-Item -Path $quotedKey -Force | Out-Null
            New-ItemProperty -Path $quotedKey -Name "DisplayName" -Value "POS Boutique Test Quoted" -PropertyType String -Force | Out-Null
            New-ItemProperty -Path $quotedKey -Name "InstallLocation" -Value ('"' + $fakeAppDir + '"') -PropertyType String -Force | Out-Null
            New-ItemProperty -Path $quotedKey -Name "DisplayVersion" -Value "0.1.0" -PropertyType String -Force | Out-Null

            $res = Invoke-PsJson -ScriptPath $upgradeDesktopScript -Arguments @(
                "-InstallerPath", $fakeSetup,
                "-DryRun",
                "-NonInteractive",
                "-StatusJson"
            )
            Assert-True ($res.exit_code -eq 0) "Expected exit 0 despite malformed HKCU entry, got $($res.exit_code): $($res.raw)"
            Assert-True ($null -ne $res.json -and $res.json.status -eq "dry_run") "Expected status dry_run, got: $($res.raw)"
            if (-not $hadExisting) {
                Assert-True ($res.json.install_path -ieq $fakeExe) "Expected quoted InstallLocation to resolve to '$fakeExe', got '$($res.json.install_path)'"
            }
        } finally {
            foreach ($k in @($badKey, $quotedKey)) {
                if (Test-Path -LiteralPath $k) {
                    Remove-Item -LiteralPath $k -Recurse -Force -ErrorAction SilentlyContinue
                }
            }
        }
    }
} finally {
    if (Test-Path -LiteralPath $tempRoot -PathType Container) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Write-Host ""
Write-Host ("Resumen: {0} pruebas exitosas, {1} fallidas." -f $passed, $failures.Count)
if ($failures.Count -gt 0) {
    foreach ($f in $failures) {
        Write-Host (" - {0}" -f $f) -ForegroundColor Red
    }
    exit 1
}
exit 0
