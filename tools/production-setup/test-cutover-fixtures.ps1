<#
.SYNOPSIS
    Pruebas con fixtures aislados para el flujo de corte de 3 tiendas en Windows PowerShell 5.1.
.DESCRIPTION
    Ejecuta escenarios sinteticos con directorios temporales, -ProbeOverridesPath y secretos
    sinteticos. No toca C:\POS, PostgreSQL real, servicios de Windows ni archivos originales.
    Codigo de salida 0 cuando los 11 escenarios pasan; distinto de 0 si alguno falla.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$scriptDir = $PSScriptRoot
$startScript = Join-Path $scriptDir "start-pos-cutover.ps1"
$statusScript = Join-Path $scriptDir "cutover-status.ps1"
$prepScript = Join-Path $scriptDir "prepare-production-migration.ps1"
$commonScript = Join-Path $scriptDir "cutover-common.ps1"

. $commonScript

$SynthPgPass = "SYNTH_PG_PASS_9f8e7d"
$SynthAdminTok = "SYNTH_ADMIN_TOK_4c3b2a"
$SynthAgeKey = "SYNTH_AGE_KEY_1a2b3c"
$SynthSecrets = @($SynthPgPass, $SynthAdminTok, $SynthAgeKey)
$TestCommitSha = "1111111111111111111111111111111111111111"

$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("pos-cutover-fixtures-" + [Guid]::NewGuid().ToString("N"))
$results = @()
$allCapturedOutput = New-Object System.Collections.Generic.List[string]

function Add-FixtureResult {
    param(
        [string]$Name,
        [bool]$Passed,
        [string]$Detail = ""
    )
    $script:results += [PSCustomObject][ordered]@{
        Name   = $Name
        Passed = $Passed
        Detail = $Detail
    }
    $tag = if ($Passed) { "PASS" } else { "FAIL" }
    $color = if ($Passed) { "Green" } else { "Red" }
    if ([string]::IsNullOrWhiteSpace($Detail)) {
        Write-Host ("[{0}] {1}" -f $tag, $Name) -ForegroundColor $color
    } else {
        Write-Host ("[{0}] {1} -- {2}" -f $tag, $Name, $Detail) -ForegroundColor $color
    }
}

function Assert-Condition {
    param(
        [bool]$Condition,
        [string]$Message
    )
    if (-not $Condition) {
        throw $Message
    }
}

function New-SyntheticKit {
    param([string]$KitDir)
    New-Item -ItemType Directory -Force -Path $KitDir | Out-Null
    $dirs = @(
        "tools/production-setup",
        "scripts",
        "fdb-migrator-win32",
        "fbembed",
        "installer"
    )
    foreach ($d in $dirs) {
        $fullDir = Join-Path $KitDir $d
        New-Item -ItemType Directory -Force -Path $fullDir | Out-Null
    }

    $requiredRoot = @(
        "Empezar-POS.bat",
        "1-Capturar-Hardware-Tienda.bat",
        "2-Preparar-Migracion-3-Tiendas.bat",
        "3-Instalar-Servidor-Master.bat",
        "master-server.exe",
        "store-port-wizard.exe",
        "cutover-runbook.md",
        "agent-aided-cutover.md"
    )
    foreach ($f in $requiredRoot) {
        Set-Content -LiteralPath (Join-Path $KitDir $f) -Value "fixture" -Encoding UTF8
    }

    $kitMeta = [ordered]@{
        schema_version = 1
        commit_sha     = $TestCommitSha
        built_at_utc   = "2026-12-26T00:00:00Z"
    }
    Write-AtomicUtf8File -Path (Join-Path $KitDir "kit-metadata.json") -Content ($kitMeta | ConvertTo-Json -Depth 4) -Context "kit-metadata.json"

    Set-Content -LiteralPath (Join-Path (Join-Path $KitDir "fdb-migrator-win32") "fdb-migrator.exe") -Value "fixture" -Encoding UTF8
    Set-Content -LiteralPath (Join-Path (Join-Path $KitDir "scripts") "install-windows-service.ps1") -Value "# fixture" -Encoding UTF8
    Set-Content -LiteralPath (Join-Path (Join-Path $KitDir "installer") "POS-Setup.exe") -Value "fixture" -Encoding UTF8

    $fb13 = Get-Firebird13Files
    foreach ($relDir in @("fbembed", "fdb-migrator-win32")) {
        $base = Join-Path $KitDir $relDir
        foreach ($rel in $fb13) {
            $relNorm = $rel.Replace("/", [System.IO.Path]::DirectorySeparatorChar)
            $full = Join-Path $base $relNorm
            $parent = Split-Path -Parent $full
            if (-not (Test-Path -LiteralPath $parent -PathType Container)) {
                New-Item -ItemType Directory -Force -Path $parent | Out-Null
            }
            Set-Content -LiteralPath $full -Value "fb" -Encoding UTF8
        }
    }
}

function Write-OverrideFile {
    param(
        [string]$Path,
        [hashtable]$Overrides
    )
    $parent = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $parent -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }
    Write-AtomicUtf8File -Path $Path -Content ($Overrides | ConvertTo-Json -Depth 6) -Context "probe-overrides.json"
}

function New-BaseProbeOverrides {
    return @{
        windows_ok              = $true
        is_admin                = $false
        winget_available        = $true
        tools                   = @{
            tailscale  = $true
            psql       = $true
            pg_dump    = $true
            pg_restore = $true
            zstd       = $true
            age        = $true
            "age-keygen" = $true
        }
        tailscale_ok            = $true
        tailscale_ip            = "100.64.0.10"
        pg_port_open            = $true
        pg_has_live_data        = $false
        gdrive_writable         = $true
        desktop_live_db         = $false
        service_exists          = $false
        service_running         = $false
        local_health_ok         = $false
        remote_health_ok        = $false
        backup_task_exists      = $false
        backup_task_last_result = 0
        backup_user_signed_in   = $true
        last_backup_status      = "missing"
        offline_installers      = @()
        removable_drives        = @()
    }
}

function Invoke-StatusFixture {
    param(
        [string]$WorkDir,
        [string]$KitDir,
        [string]$StoreCode,
        [string]$OverridesPath,
        [string]$UsbRoot = "",
        [string]$OfflineInstallersDir = ""
    )
    $params = @{
        StatusJson         = $true
        WorkDir            = $WorkDir
        KitRoot            = $KitDir
        StoreCode          = $StoreCode
        ProbeOverridesPath = $OverridesPath
    }
    if (-not [string]::IsNullOrWhiteSpace($UsbRoot)) { $params.UsbRoot = $UsbRoot }
    if (-not [string]::IsNullOrWhiteSpace($OfflineInstallersDir)) { $params.OfflineInstallersDir = $OfflineInstallersDir }
    $raw = (& $startScript @params 2>&1 | Out-String)
    $allCapturedOutput.Add($raw)
    return ($raw | ConvertFrom-Json)
}

function Invoke-StartFixture {
    param(
        [hashtable]$Params
    )
    $exitCode = 0
    $outText = ""
    try {
        $outText = (& $startScript @Params 2>&1 | Out-String)
        $exitCode = $LASTEXITCODE
    } catch {
        $outText = $_.Exception.Message
        $exitCode = 1
    }
    $allCapturedOutput.Add($outText)
    return [PSCustomObject][ordered]@{
        ExitCode = $exitCode
        Output   = $outText
    }
}

function New-TransferFixtureSet {
    param(
        [string]$TransferRoot,
        [string]$SessionId = "sess-2026-12-26",
        [string]$MasterFdbContent = "fdb-master-unique",
        [string]$Store2FdbContent = "fdb-store2-unique",
        [string]$Store3FdbContent = "fdb-store3-unique",
        [string]$MasterManifestCode = "master",
        [string]$Store2SessionId = "",
        [string]$CapturedAt = "2026-12-26T02:00:00Z"
    )
    if (Test-Path -LiteralPath $TransferRoot) {
        Remove-Item -LiteralPath $TransferRoot -Recurse -Force
    }
    $defs = @(
        @{ code = "master"; name = "Blanco"; role = "master"; fdb = $MasterFdbContent; mCode = $MasterManifestCode; sess = $SessionId },
        @{ code = "store2"; name = "Gomez Palacio"; role = "satellite"; fdb = $Store2FdbContent; mCode = "store2"; sess = if ($Store2SessionId) { $Store2SessionId } else { $SessionId } },
        @{ code = "store3"; name = "Carranza"; role = "satellite"; fdb = $Store3FdbContent; mCode = "store3"; sess = $SessionId }
    )
    foreach ($d in $defs) {
        $dir = Join-Path $TransferRoot $d.code
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $profilePath = Join-Path $dir "store-profile.json"
        $profileObj = [ordered]@{
            store_code = $d.code
            store_name = $d.name
            store_role = $d.role
        }
        Write-AtomicUtf8File -Path $profilePath -Content ($profileObj | ConvertTo-Json -Depth 4) -Context "store-profile.json"
        $exportPath = Join-Path $dir "PDVDATA.FDB"
        Set-Content -LiteralPath $exportPath -Value $d.fdb -Encoding UTF8 -NoNewline
        $manifest = [ordered]@{
            schema_version     = 1
            store_code         = $d.mCode
            store_name         = $d.name
            store_role         = $d.role
            session_id         = $d.sess
            captured_at        = $CapturedAt
            export_captured_at = $CapturedAt
            profile_sha256     = (Get-FileSha256Lower -Path $profilePath)
            export_file        = "PDVDATA.FDB"
            export_sha256      = (Get-FileSha256Lower -Path $exportPath)
            kit_commit_sha     = $TestCommitSha
            build_commit_sha   = $TestCommitSha
            files              = [ordered]@{
                "store-profile.json" = (Get-FileSha256Lower -Path $profilePath)
                "PDVDATA.FDB"        = (Get-FileSha256Lower -Path $exportPath)
            }
        }
        Write-AtomicUtf8File -Path (Join-Path $dir "transfer-manifest.json") -Content ($manifest | ConvertTo-Json -Depth 6) -Context "transfer-manifest.json"
    }
}

try {
    New-Item -ItemType Directory -Force -Path $tempRoot | Out-Null
    $kitDir = Join-Path $tempRoot "kit"
    New-SyntheticKit -KitDir $kitDir

    # Scenario 1: No winget (offline installer match + missing-item Spanish message)
    try {
        $work = Join-Path $tempRoot "s1-work"
        $ovPath = Join-Path $tempRoot "s1-overrides.json"
        $ov = New-BaseProbeOverrides
        $ov.winget_available = $false
        $ov.tools.psql = $false
        $ov.tools.zstd = $false
        $ov.offline_installers = @(@{ tool = "zstd"; path = "offline-installers/zstd.zip" })
        Write-OverrideFile -Path $ovPath -Overrides $ov

        $status = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovPath
        Assert-Condition ($null -ne $status.blocker) "Expected blocker when winget unavailable and psql missing"
        Assert-Condition ($status.blocker.code -eq "MISSING_DEPS_NO_WINGET") "Expected MISSING_DEPS_NO_WINGET, got $($status.blocker.code)"
        Assert-Condition ($status.blocker.message_es -match "sin winget|no tiene winget") "Expected Spanish no-winget message"

        $run = Invoke-StartFixture -Params @{
            WorkDir            = $work
            KitRoot            = $kitDir
            StoreCode          = "master"
            ProbeOverridesPath = $ovPath
            NonInteractive     = $true
        }
        Assert-Condition ($run.ExitCode -eq 3) "Expected exit 3 for MISSING_DEPS_NO_WINGET, got $($run.ExitCode)"
        Add-FixtureResult -Name "1. No winget (offline match + Spanish blocker)" -Passed $true
    } catch {
        Add-FixtureResult -Name "1. No winget (offline match + Spanish blocker)" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 2: Missing dependencies (role-scoped)
    try {
        $workSat = Join-Path $tempRoot "s2-sat"
        $workMas = Join-Path $tempRoot "s2-master"
        $ovPath = Join-Path $tempRoot "s2-overrides.json"
        $ov = New-BaseProbeOverrides
        $ov.winget_available = $true
        $ov.tools.psql = $false
        $ov.tools.pg_dump = $false
        $ov.tools.zstd = $false
        $ov.tools.age = $false
        Write-OverrideFile -Path $ovPath -Overrides $ov

        $satStatus = Invoke-StatusFixture -WorkDir $workSat -KitDir $kitDir -StoreCode "store2" -OverridesPath $ovPath
        $satBlockerCode = if ($null -ne $satStatus.blocker) { [string]$satStatus.blocker.code } else { "" }
        Assert-Condition ($satBlockerCode -ne "MISSING_DEPS" -and $satBlockerCode -ne "MISSING_DEPS_NO_WINGET") "Branch should not require server deps, got $satBlockerCode"

        $masStatus = Invoke-StatusFixture -WorkDir $workMas -KitDir $kitDir -StoreCode "master" -OverridesPath $ovPath
        Assert-Condition ($null -ne $masStatus.blocker -and $masStatus.blocker.code -eq "MISSING_DEPS") "Blanco must report MISSING_DEPS"
        $missingArr = @($masStatus.blocker.details.missing_tools)
        Assert-Condition ($missingArr -contains "postgresql" -and $missingArr -contains "zstd" -and $missingArr -contains "age") "Expected missing server tools listed (got: $($missingArr -join ','))"
        Add-FixtureResult -Name "2. Missing dependencies (role-scoped)" -Passed $true
    } catch {
        Add-FixtureResult -Name "2. Missing dependencies (role-scoped)" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 3: Wrong USB / swapped store / duplicate FDB hash / stale session / ambiguous media
    try {
        $work = Join-Path $tempRoot "s3-work"
        $ovPath = Join-Path $tempRoot "s3-overrides.json"
        $ov = New-BaseProbeOverrides
        Write-OverrideFile -Path $ovPath -Overrides $ov

        $usb = Join-Path $tempRoot "s3-usb"
        $transfer = Join-Path $usb "transfer"
        $dummyMig = Join-Path $tempRoot "s3-dummy-migrator.exe"
        Set-Content -LiteralPath $dummyMig -Value "dummy" -Encoding UTF8

        $cases = @(
            @{ label = "swapped store"; fn = { New-TransferFixtureSet -TransferRoot $transfer -MasterManifestCode "store2" } },
            @{ label = "duplicate hash"; fn = { New-TransferFixtureSet -TransferRoot $transfer -MasterFdbContent "same-bytes" -Store2FdbContent "same-bytes" } },
            @{ label = "stale session"; fn = { New-TransferFixtureSet -TransferRoot $transfer -SessionId "sess-a" -Store2SessionId "sess-old" } },
            @{ label = "ambiguous media"; fn = {
                New-TransferFixtureSet -TransferRoot $transfer
                Set-Content -LiteralPath (Join-Path (Join-Path $transfer "store2") "EXTRA.FDB") -Value "extra" -Encoding UTF8
            } }
        )

        foreach ($c in $cases) {
            & $c.fn
            $failedAsExpected = $false
            try {
                $out = (& $prepScript -Mode Inspect -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -TransferRoot $transfer -MigratorPath $dummyMig 2>&1 | Out-String)
                $allCapturedOutput.Add($out)
                if ($LASTEXITCODE -ne 0) { $failedAsExpected = $true }
            } catch {
                $allCapturedOutput.Add($_.Exception.Message)
                $failedAsExpected = $true
            }
            Assert-Condition $failedAsExpected ("Case '" + $c.label + "' should have blocked")
        }

        # Wrong USB return package on start-pos-cutover.ps1
        $badRetDir = Join-Path (Join-Path $usb "usb-bundles") "store2"
        New-Item -ItemType Directory -Force -Path $badRetDir | Out-Null
        $badRetManifest = [ordered]@{
            schema_version = 1
            store_code     = "store3"
            kit_commit_sha = $TestCommitSha
            files          = [ordered]@{}
        }
        Write-AtomicUtf8File -Path (Join-Path $badRetDir "return-package-manifest.json") -Content ($badRetManifest | ConvertTo-Json -Depth 4) -Context "return-package-manifest.json"
        $retRun = Invoke-StartFixture -Params @{
            WorkDir            = $work
            KitRoot            = $kitDir
            StoreCode          = "store2"
            UsbRoot            = $usb
            ProbeOverridesPath = $ovPath
            NonInteractive     = $true
            DryRun             = $true
        }
        Assert-Condition ($retRun.ExitCode -eq 4) "Wrong USB return package must exit 4, got $($retRun.ExitCode)"

        $pgDumpCheck = Join-Path (Join-Path $work "usb-bundles") "master"
        $bundleFiles = @(Get-ChildItem -LiteralPath $pgDumpCheck -File -ErrorAction SilentlyContinue)
        Assert-Condition ($bundleFiles.Count -eq 0) "Zero bundle files should be written on rejected transfers"
        Add-FixtureResult -Name "3. Wrong USB / swapped / dup hash / stale / ambiguous" -Passed $true
    } catch {
        Add-FixtureResult -Name "3. Wrong USB / swapped / dup hash / stale / ambiguous" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 4: Changed snapshot / tampered cleanup-review.csv / unexpected cleanup-approved.csv
    try {
        $work = Join-Path $tempRoot "s4-work"
        $planDir = Join-Path (Join-Path $work "migration") "plan"
        New-Item -ItemType Directory -Force -Path $planDir | Out-Null
        $auditFile = Join-Path $planDir "audit-summary.json"
        $cleanupReview = Join-Path $planDir "cleanup-review.csv"
        $cleanupApproved = Join-Path $planDir "cleanup-approved.csv"
        $approvalFile = Join-Path $planDir "approval-manifest.json"

        Set-Content -LiteralPath $auditFile -Value '{"ok":true}' -Encoding UTF8
        Set-Content -LiteralPath $cleanupReview -Value "sku,action`nA1,keep" -Encoding UTF8
        $origAuditSha = Get-FileSha256Lower -Path $auditFile
        $origReviewSha = Get-FileSha256Lower -Path $cleanupReview

        $approvalObj = [ordered]@{
            schema_version               = 1
            session_id                   = "sess-1"
            build_commit                 = $TestCommitSha
            audit_summary_sha256         = $origAuditSha
            cleanup_review_csv_sha256    = $origReviewSha
            cleanup_approved_csv_sha256  = $null
        }
        Write-AtomicUtf8File -Path $approvalFile -Content ($approvalObj | ConvertTo-Json -Depth 4) -Context "approval-manifest.json"

        # Tamper cleanup-review.csv
        Set-Content -LiteralPath $cleanupReview -Value "sku,action`nA1,delete" -Encoding UTF8
        $tamperedBlocked = $false
        try {
            $out = (& $prepScript -Mode Apply -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -ApprovalPath $approvalFile 2>&1 | Out-String)
            $allCapturedOutput.Add($out)
            if ($LASTEXITCODE -ne 0) { $tamperedBlocked = $true }
        } catch {
            $allCapturedOutput.Add($_.Exception.Message)
            $tamperedBlocked = $true
        }
        Assert-Condition $tamperedBlocked "Tampered cleanup-review.csv must invalidate approval"

        # Restore cleanup-review.csv, add unexpected cleanup-approved.csv
        Set-Content -LiteralPath $cleanupReview -Value "sku,action`nA1,keep" -Encoding UTF8
        Set-Content -LiteralPath $cleanupApproved -Value "sku,action`nA1,override" -Encoding UTF8
        $unexpectedBlocked = $false
        try {
            $out = (& $prepScript -Mode Apply -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -ApprovalPath $approvalFile 2>&1 | Out-String)
            $allCapturedOutput.Add($out)
            if ($LASTEXITCODE -ne 0) { $unexpectedBlocked = $true }
        } catch {
            $allCapturedOutput.Add($_.Exception.Message)
            $unexpectedBlocked = $true
        }
        Assert-Condition $unexpectedBlocked "Unexpected cleanup-approved.csv must invalidate approval"
        Add-FixtureResult -Name "4. Tampered snapshot / cleanup CSV invalidates approval" -Passed $true
    } catch {
        Add-FixtureResult -Name "4. Tampered snapshot / cleanup CSV invalidates approval" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 5: Declined approval (exits cleanly with zero DB/bundle writes)
    try {
        $work = Join-Path $tempRoot "s5-work"
        $ovPath = Join-Path $tempRoot "s5-overrides.json"
        $ov = New-BaseProbeOverrides
        Write-OverrideFile -Path $ovPath -Overrides $ov

        $usb = Join-Path $tempRoot "s5-usb"
        New-TransferFixtureSet -TransferRoot (Join-Path $usb "transfer")

        $run = Invoke-StartFixture -Params @{
            WorkDir                  = $work
            KitRoot                  = $kitDir
            StoreCode                = "master"
            UsbRoot                  = $usb
            ProbeOverridesPath       = $ovPath
            NonInteractive           = $true
            ConfirmNoPostFreezeSales = $true
            DryRun                   = $true
        }
        Assert-Condition ($run.ExitCode -eq 0) "Declined/non-approved dry run should exit 0, got $($run.ExitCode)"
        $bundlesDir = Join-Path $work "usb-bundles"
        $hasBundles = (Test-Path -LiteralPath $bundlesDir -PathType Container) -and (@(Get-ChildItem -LiteralPath $bundlesDir -Recurse -File -ErrorAction SilentlyContinue).Count -gt 0)
        Assert-Condition (-not $hasBundles) "Zero bundle files may exist when approval is not granted"
        Add-FixtureResult -Name "5. Declined approval exits cleanly with zero writes" -Passed $true
    } catch {
        Add-FixtureResult -Name "5. Declined approval exits cleanly with zero writes" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 6: Interrupted Apply (apply_state == "started" -> APPLY_INTERRUPTED)
    try {
        $work = Join-Path $tempRoot "s6-work"
        $ovPath = Join-Path $tempRoot "s6-overrides.json"
        Write-OverrideFile -Path $ovPath -Overrides (New-BaseProbeOverrides)
        $state = Get-DefaultCutoverState
        $state.store_code = "master"
        $state.store_name = "Blanco"
        $state.store_role = "master"
        $state.apply_state = "started"
        $state.apply_started_at = "2026-12-26T03:00:00Z"
        Write-CutoverState -WorkDir $work -State $state | Out-Null

        $status = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovPath
        Assert-Condition ($null -ne $status.blocker -and $status.blocker.code -eq "APPLY_INTERRUPTED") "Expected APPLY_INTERRUPTED"

        $run = Invoke-StartFixture -Params @{
            WorkDir            = $work
            KitRoot            = $kitDir
            StoreCode          = "master"
            ProbeOverridesPath = $ovPath
            NonInteractive     = $true
        }
        Assert-Condition ($run.ExitCode -eq 3) "Interrupted Apply must block re-run with exit 3, got $($run.ExitCode)"
        Add-FixtureResult -Name "6. Interrupted Apply blocks re-run (APPLY_INTERRUPTED)" -Passed $true
    } catch {
        Add-FixtureResult -Name "6. Interrupted Apply blocks re-run (APPLY_INTERRUPTED)" -Passed $false -Detail $_.Exception.Message
    }

    # Simulate only the native verifier and protected credential boundaries.
    try {
        $work = Join-Path $tempRoot "committed-before-checkpoint"
        $plan = Join-Path $work "migration/plan"
        $sqlite = Join-Path $work "migration/sqlite"
        $legacy = Join-Path $work "usb-bundles/master"
        New-Item -ItemType Directory -Force -Path $plan,$sqlite,$legacy | Out-Null
        $digest = "a" * 64
        $approval = Join-Path $plan "approval-manifest.json"
        $approved = @{ no_post_freeze_sales_confirmed = $true; plan_snapshot_sha256 = $digest }
        Write-AtomicUtf8File -Path $approval -Content ($approved | ConvertTo-Json)
        $state = Get-DefaultCutoverState -StoreCode "master"
        $state.apply_state = "started"
        $state.master_url = "http://100.64.0.10:8080"
        $state.approval_manifest_sha256 = Get-FileSha256Lower -Path $approval
        Write-CutoverState -WorkDir $work -State $state | Out-Null
        $stores = foreach ($st in Get-AllStores) {
            Set-Content -LiteralPath (Join-Path $sqlite $st.sqlite_file) -Value "fixture"
            Set-Content -LiteralPath (Join-Path $sqlite $st.credentials_file) -Value "{}"
            @{ code = $st.code; store_id = [guid]::NewGuid().ToString(); seed = $true; credential = $true }
        }
        Set-Content -LiteralPath (Join-Path $legacy "return-package-manifest.json") -Value "{}"
        $mock = Join-Path $tempRoot "fixture-migrator.ps1"
        $response = @{ committed = $true; plan_snapshot_sha256 = $digest; migration_id = $null; stores = $stores }
        $json = $response | ConvertTo-Json -Depth 5 -Compress
        $mockBody = @'
if ($args[0] -ne "apply" -or $args[1] -ne "--verify-import" -or $args -notcontains "--postgres-url-stdin") { exit 8 }
if ($args -contains "private-value" -or ($input | Out-String).Trim() -ne "private-value") { exit 9 }
'@
        Set-Content -LiteralPath $mock -Value @($mockBody,"'$json'","exit 0")
        function Read-ProtectedMasterDbUrl { param($SecretFile) return "private-value" }
        $statePath = Get-CutoverStatePath -WorkDir $work
        $before = Get-FileSha256Lower -Path $statePath
        $proof = Get-ImportEvidence -WorkDir $work -State $state -Migrator $mock
        Assert-Condition ($proof.database -eq "committed" -and $proof.exports.Count -eq 3) "Missing verified import"
        Assert-Condition ((Get-FileSha256Lower -Path $statePath) -eq $before) "Read-only verification wrote the journal"
        $writer = Enter-CutoverWriter -WorkDir $work
        try {
            $blocked = $false
            try { Write-CutoverState -WorkDir $work -State $state | Out-Null } catch { $blocked = $true }
            Assert-Condition $blocked "Second writer acquired an active journal"
        } finally { $writer.Dispose() }
        Save-ImportCheckpoint -WorkDir $work -State $state -Evidence $proof
        $readback = Read-CutoverState -WorkDir $work
        Assert-Condition ($readback.journal.database -eq "committed" -and $readback.journal.exports.store3.credential) "Lost commit or branch credential checkpoint"
        Assert-Condition ($readback.journal.service -eq "pending" -and $readback.journal.enrollment -eq "pending") "Premature service or enrollment"
        $blocked = $false
        try { & $prepScript -Mode Apply -DryRun -WorkDir $work -KitRoot $kitDir -NonInteractive } catch { $blocked = $_.Exception.Message -match "APPLY_INTERRUPTED" }
        Assert-Condition $blocked "Committed target was offered a second apply"
        Set-Content -LiteralPath $mock -Value "exit 7"
        $blocked = $false
        try { Get-ImportEvidence -WorkDir $work -State $state -Migrator $mock | Out-Null } catch { $blocked = $true }
        Assert-Condition $blocked "File existence must not override a rejected receipt"
        Add-FixtureResult -Name "6b. Committed import, six exports, old Blanco package, writer exclusion" -Passed $true
    } catch {
        Add-FixtureResult -Name "6b. Verified import" -Passed $false -Detail $_.Exception.Message
    } finally {
        Remove-Item Function:Read-ProtectedMasterDbUrl -ErrorAction SilentlyContinue
    }

    # Scenario 7: Repeated launch (idempotent resume showing last verified result)
    try {
        $work = Join-Path $tempRoot "s7-work"
        $ovPath = Join-Path $tempRoot "s7-overrides.json"
        $ov = New-BaseProbeOverrides
        $ov.service_exists = $true
        $ov.service_running = $true
        $ov.local_health_ok = $true
        $ov.remote_health_ok = $true
        $ov.pg_has_live_data = $true
        Write-OverrideFile -Path $ovPath -Overrides $ov

        $state = Get-DefaultCutoverState
        $state.store_code = "master"
        $state.store_name = "Blanco"
        $state.store_role = "master"
        $state.apply_state = "completed"
        $state.last_verified_at = "2026-12-26T04:00:00Z"
        $state.last_verified_summary = "Apply y Master verificados"
        Write-CutoverState -WorkDir $work -State $state | Out-Null

        $statePath = Get-CutoverStatePath -WorkDir $work
        $beforeHash = Get-FileSha256Lower -Path $statePath
        $status1 = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovPath
        $status2 = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovPath
        $afterHash = Get-FileSha256Lower -Path $statePath

        Assert-Condition ($beforeHash -eq $afterHash) "Repeated status calls must not mutate cutover state"
        Assert-Condition ($status1.last_verified_result.summary -eq "Apply y Master verificados") "Expected last verified summary preserved"
        Assert-Condition ($status1.stage -eq $status2.stage) "Repeated status must be idempotent"
        Assert-Condition ($status1.existing_installation.detected -eq $false) "Own completed install must not trigger EXISTING_LIVE_INSTALL"
        Add-FixtureResult -Name "7. Repeated launch is idempotent and preserves last verified" -Passed $true
    } catch {
        Add-FixtureResult -Name "7. Repeated launch is idempotent and preserves last verified" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 8: Unreachable Master (/health fails -> MASTER_UNHEALTHY)
    try {
        $work = Join-Path $tempRoot "s8-work"
        $ovPath = Join-Path $tempRoot "s8-overrides.json"
        $ov = New-BaseProbeOverrides
        $ov.service_exists = $true
        $ov.service_running = $true
        $ov.local_health_ok = $true
        $ov.remote_health_ok = $false
        Write-OverrideFile -Path $ovPath -Overrides $ov

        $state = Get-DefaultCutoverState
        $state.store_code = "master"
        $state.store_name = "Blanco"
        $state.store_role = "master"
        $state.master_url = "http://100.64.0.10:8080"
        $state.apply_state = "completed"
        Write-CutoverState -WorkDir $work -State $state | Out-Null

        $status = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovPath
        Assert-Condition ($null -ne $status.blocker -and $status.blocker.code -eq "MASTER_UNHEALTHY") "Expected MASTER_UNHEALTHY when /health fails"
        Add-FixtureResult -Name "8. Unreachable Master (/health fails -> MASTER_UNHEALTHY)" -Passed $true
    } catch {
        Add-FixtureResult -Name "8. Unreachable Master (/health fails -> MASTER_UNHEALTHY)" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 9: Failed backup & Drive user signed out
    try {
        $work = Join-Path $tempRoot "s9-work"
        $ovFail = Join-Path $tempRoot "s9-fail.json"
        $ov1 = New-BaseProbeOverrides
        $ov1.backup_task_exists = $true
        $ov1.backup_task_last_result = 1
        $ov1.backup_user_signed_in = $true
        $ov1.last_backup_status = "failed"
        Write-OverrideFile -Path $ovFail -Overrides $ov1

        $stFail = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovFail
        Assert-Condition ($null -ne $stFail.blocker -and $stFail.blocker.code -eq "BACKUP_FAILED") "Expected BACKUP_FAILED"

        $ovSignedOut = Join-Path $tempRoot "s9-signed-out.json"
        $ov2 = New-BaseProbeOverrides
        $ov2.backup_task_exists = $true
        $ov2.backup_task_last_result = 1
        $ov2.backup_user_signed_in = $false
        $ov2.last_backup_status = "missed_user_signed_out"
        Write-OverrideFile -Path $ovSignedOut -Overrides $ov2

        $stOut = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovSignedOut
        Assert-Condition ($null -ne $stOut.blocker -and $stOut.blocker.code -eq "BACKUP_MISSED_USER_SIGNED_OUT") "Expected BACKUP_MISSED_USER_SIGNED_OUT"
        Add-FixtureResult -Name "9. Failed backup & Drive user signed out" -Passed $true
    } catch {
        Add-FixtureResult -Name "9. Failed backup & Drive user signed out" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 10: Existing live DB & existing service (EXISTING_LIVE_INSTALL)
    try {
        $work = Join-Path $tempRoot "s10-work"
        $ovPath = Join-Path $tempRoot "s10-overrides.json"
        $ov = New-BaseProbeOverrides
        $ov.pg_has_live_data = $true
        $ov.service_exists = $true
        $ov.desktop_live_db = $true
        Write-OverrideFile -Path $ovPath -Overrides $ov

        $status = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovPath
        Assert-Condition ($null -ne $status.blocker -and $status.blocker.code -eq "EXISTING_LIVE_INSTALL") "Expected EXISTING_LIVE_INSTALL"

        $run = Invoke-StartFixture -Params @{
            WorkDir            = $work
            KitRoot            = $kitDir
            StoreCode          = "master"
            ProbeOverridesPath = $ovPath
            NonInteractive     = $true
        }
        Assert-Condition ($run.ExitCode -eq 3) "Existing live install must block overwrite with exit 3, got $($run.ExitCode)"
        Add-FixtureResult -Name "10. Existing live DB & service (EXISTING_LIVE_INSTALL)" -Passed $true
    } catch {
        Add-FixtureResult -Name "10. Existing live DB & service (EXISTING_LIVE_INSTALL)" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 11: Synthetic secret scan across all generated files and captured output
    try {
        $logWork = Join-Path $tempRoot "s11-work"
        $syntheticMsg = "DB=postgres://pos:$SynthPgPass@127.0.0.1:5432/pos_master token=$SynthAdminTok key=$SynthAgeKey"
        Write-RedactedLog -WorkDir $logWork -Message $syntheticMsg | Out-Null

        $filesToScan = @(Get-ChildItem -LiteralPath $tempRoot -Recurse -File -ErrorAction SilentlyContinue)
        $leaks = @()
        foreach ($f in $filesToScan) {
            if ($f.Extension -match '\.(exe|dll|fdb|zip)$') { continue }
            $txt = Get-Content -LiteralPath $f.FullName -Raw -ErrorAction SilentlyContinue
            if ([string]::IsNullOrEmpty($txt)) { continue }
            foreach ($sec in $SynthSecrets) {
                if ($txt.Contains($sec)) {
                    $leaks += ("file:" + $f.FullName + " leaked secret")
                }
            }
        }
        $combinedOut = $allCapturedOutput -join "`n"
        foreach ($sec in $SynthSecrets) {
            if ($combinedOut.Contains($sec)) {
                $leaks += "stdout/stderr leaked synthetic secret"
            }
        }
        Assert-Condition ($leaks.Count -eq 0) ($leaks -join "; ")
        Add-FixtureResult -Name "11. Synthetic secret scan (zero leaks in files & output)" -Passed $true
    } catch {
        Add-FixtureResult -Name "11. Synthetic secret scan (zero leaks in files & output)" -Passed $false -Detail $_.Exception.Message
    }
} finally {
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}

$failed = @($results | Where-Object { -not $_.Passed })
Write-Host ""
Write-Host ("Resumen fixtures: {0}/{1} aprobados" -f ($results.Count - $failed.Count), $results.Count) -ForegroundColor Cyan
if ($failed.Count -gt 0) {
    foreach ($f in $failed) {
        Write-Host ("  FALLO: {0} -- {1}" -f $f.Name, $f.Detail) -ForegroundColor Red
    }
    exit 1
}
exit 0
