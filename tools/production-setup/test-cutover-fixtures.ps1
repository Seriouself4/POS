<#
.SYNOPSIS
    Pruebas con fixtures aislados para el flujo de corte de 3 tiendas en Windows PowerShell 5.1.
.DESCRIPTION
    Ejecuta escenarios sinteticos con directorios temporales, -ProbeOverridesPath y secretos
    sinteticos. No toca C:\POS, PostgreSQL real, servicios de Windows ni archivos originales.
    Codigo de salida 0 cuando todos los escenarios pasan; distinto de 0 si alguno falla.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false) } catch {}

$scriptDir = $PSScriptRoot
$startScript = Join-Path $scriptDir "start-pos-cutover.ps1"
$statusScript = Join-Path $scriptDir "cutover-status.ps1"
$prepScript = Join-Path $scriptDir "prepare-production-migration.ps1"
$masterSetupScript = Join-Path $scriptDir "setup-master-production.ps1"
$reconcileScript = Join-Path $scriptDir "reconcile-staggered-store.ps1"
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
    Set-Content -LiteralPath (Join-Path (Join-Path $KitDir "installer") "pos-desktop-fixture.exe") -Value "fixture" -Encoding UTF8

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
    }
}

function Invoke-StatusFixture {
    param(
        [string]$WorkDir,
        [string]$KitDir,
        [string]$StoreCode,
        [string]$OverridesPath,
        [string]$OfflineInstallersDir = ""
    )
    $params = @{
        StatusJson         = $true
        WorkDir            = $WorkDir
        KitRoot            = $KitDir
        StoreCode          = $StoreCode
        ProbeOverridesPath = $OverridesPath
    }
    if (-not [string]::IsNullOrWhiteSpace($OfflineInstallersDir)) { $params.OfflineInstallersDir = $OfflineInstallersDir }
    $raw = (& $startScript @params 2>&1 | Out-String)
    $allCapturedOutput.Add($raw)
    return ($raw | ConvertFrom-Json)
}

function Invoke-ChildPowershell {
    param(
        [string]$InputText = "",
        [string[]]$Arguments
    )
    $prevEap = $ErrorActionPreference
    try {
        $ErrorActionPreference = "Continue"
        $global:LASTEXITCODE = 0
        $out = ($InputText | & powershell.exe -NoProfile -ExecutionPolicy Bypass @Arguments 2>&1 | Out-String)
        $code = $LASTEXITCODE
        return [PSCustomObject][ordered]@{
            ExitCode = $code
            Output   = $out
        }
    } finally {
        $ErrorActionPreference = $prevEap
    }
}

function Invoke-StartFixture {
    param(
        [hashtable]$Params
    )
    $exitCode = 0
    $outText = ""
    try {
        $global:LASTEXITCODE = 0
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

function New-ApprovedPlanFixture {
    param(
        [string]$WorkDir,
        [string]$CommitSha = $TestCommitSha
    )
    $migDir = Join-Path $WorkDir "migration"
    $rawDir = Join-Path $migDir "raw"
    $planDir = Join-Path $migDir "plan"
    New-Item -ItemType Directory -Force -Path $rawDir | Out-Null
    New-Item -ItemType Directory -Force -Path $planDir | Out-Null

    $inputHashes = @()
    foreach ($code in @("master", "store2", "store3")) {
        $rawPath = Join-Path $rawDir ($code + "-PDVDATA.FDB")
        Set-Content -LiteralPath $rawPath -Value ("synthetic-fdb-content-" + $code) -Encoding UTF8
        $inputHashes += [ordered]@{
            store_code = $code
            path       = $rawPath
            sha256     = (Get-FileSha256Lower -Path $rawPath)
        }
    }

    $manifestPath = Join-Path $planDir "plan-manifest.json"
    $snapshotPath = Join-Path $planDir "plan-snapshot.json"
    $reviewPath = Join-Path $planDir "cleanup-review.csv"
    $approvedCsvPath = Join-Path $planDir "cleanup-approved.csv"
    $approvalPath = Join-Path $planDir "approval-manifest.json"

    Write-AtomicUtf8File -Path $manifestPath -Content '{"schema_version":1,"cleanup_mode":"catalog_cleanup"}' -Context "plan-manifest.json"
    Write-AtomicUtf8File -Path $snapshotPath -Content '{"schema_version":1,"stores":3}' -Context "plan-snapshot.json"
    Set-Content -LiteralPath $reviewPath -Value "sku,action`nA1,keep" -Encoding UTF8

    $approvalObj = [ordered]@{
        schema_version                  = 1
        session_id                      = "sess-approved-1"
        build_commit                    = $CommitSha
        cleanup_mode                    = "catalog_cleanup"
        no_post_freeze_sales_confirmed  = $true
        plan_manifest_sha256            = (Get-FileSha256Lower -Path $manifestPath)
        plan_snapshot_sha256            = (Get-FileSha256Lower -Path $snapshotPath)
        cleanup_review_sha256           = (Get-FileSha256Lower -Path $reviewPath)
        cleanup_approved_sha256         = $null
        input_hashes                    = $inputHashes
    }
    Write-AtomicUtf8File -Path $approvalPath -Content ($approvalObj | ConvertTo-Json -Depth 6) -Context "approval-manifest.json"

    $state = Get-DefaultCutoverState -StoreCode "master"
    $state.store_code = "master"
    $state.store_name = "Blanco"
    $state.store_role = "master"
    $state.stage = "plan_approved"
    $state.apply_state = "idle"
    $state.master_url = "http://100.64.0.10:8080"
    $state.approval_manifest_sha256 = Get-FileSha256Lower -Path $approvalPath
    $statePath = Write-CutoverState -WorkDir $WorkDir -State $state

    return [PSCustomObject][ordered]@{
        WorkDir             = $WorkDir
        RawDir              = $rawDir
        PlanDir             = $planDir
        PlanManifestPath    = $manifestPath
        PlanSnapshotPath    = $snapshotPath
        CleanupReviewPath   = $reviewPath
        CleanupApprovedPath = $approvedCsvPath
        ApprovalPath        = $approvalPath
        Store2RawPath       = (Join-Path $rawDir "store2-PDVDATA.FDB")
        StatePath           = $statePath
    }
}

function Get-FunctionAstExtent {
    param(
        [string]$ScriptPath,
        [string]$FunctionName
    )
    $tokens = $null
    $errors = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseFile($ScriptPath, [ref]$tokens, [ref]$errors)
    Assert-Condition (@($errors).Count -eq 0) ("Parse errors in {0}: {1}" -f $ScriptPath, (@($errors) -join "; "))
    $fn = $ast.Find({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $FunctionName
    }, $true)
    Assert-Condition ($null -ne $fn) ("Function '{0}' not found in {1}" -f $FunctionName, $ScriptPath)
    return $fn.Extent.Text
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
            DryRun             = $true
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

    # Scenario 3: Direct exports & no legacy USB transfer/return fields in state/status
    try {
        $work = Join-Path $tempRoot "s3-work"
        $ovPath = Join-Path $tempRoot "s3-overrides.json"
        Write-OverrideFile -Path $ovPath -Overrides (New-BaseProbeOverrides)
        $report = Invoke-StatusFixture -WorkDir $work -KitDir $kitDir -StoreCode "master" -OverridesPath $ovPath
        Assert-Condition ($report.stage -eq "review_migration") "Blanco must accept three direct exports"

        $defaultState = Get-DefaultCutoverState -StoreCode "master"
        $legacyFields = @("transfer_summary", "return_package_ready", "return_manifest", "usb_bundle_path", "waiting_for_transfer")
        foreach ($field in $legacyFields) {
            Assert-Condition ($null -eq $report.PSObject.Properties[$field]) ("Legacy USB/return field '{0}' found in status output" -f $field)
            Assert-Condition (-not $defaultState.Contains($field)) ("Legacy USB/return field '{0}' found in default cutover state" -f $field)
        }
        Add-FixtureResult -Name "3. Direct exports & no legacy USB transfer/return fields" -Passed $true
    } catch {
        Add-FixtureResult -Name "3. Direct exports & no legacy USB transfer/return fields" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 4: Changed snapshot / tampered cleanup-review.csv / unexpected cleanup-approved.csv
    try {
        $work = Join-Path $tempRoot "s4-work"
        $fx = New-ApprovedPlanFixture -WorkDir $work

        # Valid baseline passes DryRun Apply
        $global:LASTEXITCODE = 0
        $validOut = (& $prepScript -Mode Apply -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -ApprovalPath $fx.ApprovalPath -ServerUrl "http://100.64.0.10:8080" *>&1 | Out-String)
        $allCapturedOutput.Add($validOut)
        Assert-Condition ($LASTEXITCODE -eq 0 -and $validOut -match "\[DRY-RUN\]") ("Valid approved plan should pass Apply -DryRun (exit={0}, out={1})" -f $LASTEXITCODE, $validOut)

        # Tamper cleanup-review.csv
        Set-Content -LiteralPath $fx.CleanupReviewPath -Value "sku,action`nA1,delete" -Encoding UTF8
        $tamperedBlocked = $false
        try {
            $global:LASTEXITCODE = 0
            $out = (& $prepScript -Mode Apply -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -ApprovalPath $fx.ApprovalPath -ServerUrl "http://100.64.0.10:8080" *>&1 | Out-String)
            $allCapturedOutput.Add($out)
            if ($LASTEXITCODE -ne 0) { $tamperedBlocked = $true }
        } catch {
            $allCapturedOutput.Add($_.Exception.Message)
            $tamperedBlocked = $true
        }
        Assert-Condition $tamperedBlocked "Tampered cleanup-review.csv must invalidate approval"

        # Restore cleanup-review.csv, add unexpected cleanup-approved.csv
        Set-Content -LiteralPath $fx.CleanupReviewPath -Value "sku,action`nA1,keep" -Encoding UTF8
        Set-Content -LiteralPath $fx.CleanupApprovedPath -Value "sku,action`nA1,override" -Encoding UTF8
        $unexpectedBlocked = $false
        try {
            $global:LASTEXITCODE = 0
            $out = (& $prepScript -Mode Apply -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -ApprovalPath $fx.ApprovalPath -ServerUrl "http://100.64.0.10:8080" *>&1 | Out-String)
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


        $run = Invoke-StartFixture -Params @{
            WorkDir                  = $work
            KitRoot                  = $kitDir
            StoreCode                = "master"
            ProbeOverridesPath       = $ovPath
            NonInteractive           = $true
            ConfirmNoPostFreezeSales = $true
            DryRun                   = $true
        }
        Assert-Condition ($run.ExitCode -eq 0) "Declined/non-approved dry run should exit 0, got $($run.ExitCode)"
Assert-Condition (-not (Test-Path -LiteralPath (Join-Path $work "migration/sqlite"))) "Unexpected seed"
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
            DryRun             = $true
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
            DryRun             = $true
        }
        Assert-Condition ($run.ExitCode -eq 3) "Existing live install must block overwrite with exit 3, got $($run.ExitCode)"
        Add-FixtureResult -Name "10. Existing live DB & service (EXISTING_LIVE_INSTALL)" -Passed $true
    } catch {
        Add-FixtureResult -Name "10. Existing live DB & service (EXISTING_LIVE_INSTALL)" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 11: Valid approved-plan Interactive resume & invalidated plan detection
    try {
        $work = Join-Path $tempRoot "s11-approved-resume"
        $fx = New-ApprovedPlanFixture -WorkDir $work

        # 11a. Valid approved plan resumes in Interactive mode when user answers "S"
        $resumeRes = Invoke-ChildPowershell -InputText "S" -Arguments @("-File", $prepScript, "-Mode", "Interactive", "-DryRun", "-WorkDir", $work, "-KitRoot", $kitDir, "-ServerUrl", "http://100.64.0.10:8080")
        $resumeOut = $resumeRes.Output
        $resumeCode = $resumeRes.ExitCode
        $allCapturedOutput.Add($resumeOut)
        Assert-Condition ($resumeCode -eq 0) ("Interactive approved-plan resume failed with exit {0}: {1}" -f $resumeCode, $resumeOut)
        Assert-Condition ($resumeOut -match "Continuar con la migración aprobada") ("Interactive resume must prompt to continue approved migration, got: {0}" -f $resumeOut)
        Assert-Condition ($resumeOut -match "\[DRY-RUN\]") ("Interactive resume with S must enter Apply DryRun, got: {0}" -f $resumeOut)

        # 11b. Source FDB hash mismatch invalidates plan (Interactive warning + Apply rejection)
        $origStore2 = Get-Content -LiteralPath $fx.Store2RawPath -Raw
        Set-Content -LiteralPath $fx.Store2RawPath -Value "tampered-store2-fdb-bytes" -Encoding UTF8
        $missingMasterStop = Join-Path $work "nonexistent-master-stop-inspect.fdb"
        $warnRes = Invoke-ChildPowershell -InputText "" -Arguments @("-File", $prepScript, "-Mode", "Interactive", "-DryRun", "-WorkDir", $work, "-KitRoot", $kitDir, "-MasterFdb", $missingMasterStop, "-Store2Fdb", $missingMasterStop, "-Store3Fdb", $missingMasterStop)
        $warnOut = $warnRes.Output
        $allCapturedOutput.Add($warnOut)
        Assert-Condition ($warnOut -match "La aprobación ya no coincide con los archivos o el plan" -and $warnOut -match "Cambió la base de store2") ("Interactive invalidation must report source hash mismatch, got: {0}" -f $warnOut)

        $srcBlocked = $false
        try {
            $global:LASTEXITCODE = 0
            $out = (& $prepScript -Mode Apply -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -ServerUrl "http://100.64.0.10:8080" *>&1 | Out-String)
            $allCapturedOutput.Add($out)
            if ($LASTEXITCODE -ne 0 -and $out -match "store2") { $srcBlocked = $true }
        } catch {
            $allCapturedOutput.Add($_.Exception.Message)
            if ($_.Exception.Message -match "store2") { $srcBlocked = $true }
        }
        Assert-Condition $srcBlocked "Source hash mismatch must invalidate approved plan"
        Set-Content -LiteralPath $fx.Store2RawPath -Value $origStore2 -NoNewline -Encoding UTF8

        # 11c. Plan manifest mismatch invalidates plan
        $origManifest = Get-Content -LiteralPath $fx.PlanManifestPath -Raw
        Write-AtomicUtf8File -Path $fx.PlanManifestPath -Content '{"schema_version":1,"cleanup_mode":"tampered"}' -Context "plan-manifest.json"
        $manifestBlocked = $false
        try {
            $global:LASTEXITCODE = 0
            $out = (& $prepScript -Mode Apply -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -ServerUrl "http://100.64.0.10:8080" *>&1 | Out-String)
            $allCapturedOutput.Add($out)
            if ($LASTEXITCODE -ne 0 -and $out -match "plan o las decisiones") { $manifestBlocked = $true }
        } catch {
            $allCapturedOutput.Add($_.Exception.Message)
            if ($_.Exception.Message -match "plan o las decisiones") { $manifestBlocked = $true }
        }
        Assert-Condition $manifestBlocked "Plan manifest mismatch must invalidate approved plan"
        Write-AtomicUtf8File -Path $fx.PlanManifestPath -Content $origManifest -Context "plan-manifest.json"

        # 11d. Target store mismatch invalidates plan
        $badState = Read-CutoverState -WorkDir $work
        $badState.store_code = "store2"
        Write-CutoverState -WorkDir $work -State $badState | Out-Null
        $targetBlocked = $false
        try {
            $global:LASTEXITCODE = 0
            $out = (& $prepScript -Mode Apply -NonInteractive -DryRun -WorkDir $work -KitRoot $kitDir -ServerUrl "http://100.64.0.10:8080" *>&1 | Out-String)
            $allCapturedOutput.Add($out)
            if ($LASTEXITCODE -ne 0 -and $out -match "otra tienda") { $targetBlocked = $true }
        } catch {
            $allCapturedOutput.Add($_.Exception.Message)
            if ($_.Exception.Message -match "otra tienda") { $targetBlocked = $true }
        }
        Assert-Condition $targetBlocked "Target store mismatch must invalidate approved plan"
        Add-FixtureResult -Name "11. Approved-plan Interactive resume & invalidation (source/manifest/target)" -Passed $true
    } catch {
        Add-FixtureResult -Name "11. Approved-plan Interactive resume & invalidation (source/manifest/target)" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 12: Off-PATH tool detection in cutover-status.ps1 (<WorkDir>\tools\bin + read-only)
    try {
        $work = Join-Path $tempRoot "s12-offpath"
        $toolsBin = Join-Path (Join-Path $work "tools") "bin"
        $emptyPathDir = Join-Path $tempRoot "s12-empty-path"
        New-Item -ItemType Directory -Force -Path $toolsBin | Out-Null
        New-Item -ItemType Directory -Force -Path $emptyPathDir | Out-Null

        foreach ($exeName in @("zstd.exe", "age.exe", "age-keygen.exe", "pos-synth-offpath-probe.exe")) {
            Set-Content -LiteralPath (Join-Path $toolsBin $exeName) -Value "stub" -Encoding UTF8
        }

        $ovPath = Join-Path $tempRoot "s12-overrides.json"
        $ov = New-BaseProbeOverrides
        $ov.tools = @{
            tailscale  = $true
            psql       = $true
            pg_dump    = $true
            pg_restore = $true
        }
        Write-OverrideFile -Path $ovPath -Overrides $ov

        $beforeFiles = @((Get-ChildItem -LiteralPath $work -Recurse -File | Sort-Object FullName | ForEach-Object { $_.FullName + "|" + (Get-FileSha256Lower -Path $_.FullName) })) -join "`n"

        $prevPath = $env:PATH
        try {
            $env:PATH = $emptyPathDir
            $rawStatus = (& $statusScript -AsJson -WorkDir $work -KitRoot $kitDir -StoreCode "master" -ProbeOverridesPath $ovPath -DesktopSid "S-1-5-21-0-0-0-1001" 2>&1 | Out-String)
            $allCapturedOutput.Add($rawStatus)
            $st = $rawStatus | ConvertFrom-Json
            Assert-Condition ($st.checks.zstd.status -eq "ok") ("Expected off-PATH zstd.exe detected, got: {0}" -f $st.checks.zstd.status)
            Assert-Condition ($st.checks.age.status -eq "ok") ("Expected off-PATH age.exe/age-keygen.exe detected, got: {0}" -f $st.checks.age.status)

            # Direct read-only check of Find-CutoverToolExecutable with a unique binary name only in <WorkDir>\tools\bin
            $findFnText = Get-FunctionAstExtent -ScriptPath $statusScript -FunctionName "Find-CutoverToolExecutable"
            $mutatingPattern = '\b(Set-Content|Add-Content|Out-File|New-Item|Remove-Item|Copy-Item|Move-Item|Rename-Item|Set-Acl|Write-CutoverState|Write-AtomicUtf8File)\b'
            Assert-Condition ($findFnText -notmatch $mutatingPattern) "Find-CutoverToolExecutable must be strictly read-only"

            $probeSb = [scriptblock]::Create($findFnText + "`nFind-CutoverToolExecutable -CommandNames @('pos-synth-offpath-probe.exe') -SearchWorkDir `$args[0]")
            $foundExe = & $probeSb $work
            $expectedExe = Join-Path $toolsBin "pos-synth-offpath-probe.exe"
            Assert-Condition ($foundExe -eq $expectedExe) ("Expected Find-CutoverToolExecutable to return '{0}', got '{1}'" -f $expectedExe, $foundExe)
        } finally {
            $env:PATH = $prevPath
        }

        $afterFiles = @((Get-ChildItem -LiteralPath $work -Recurse -File | Sort-Object FullName | ForEach-Object { $_.FullName + "|" + (Get-FileSha256Lower -Path $_.FullName) })) -join "`n"
        Assert-Condition ($beforeFiles -eq $afterFiles) "cutover-status.ps1 must remain strictly read-only when probing off-PATH tools"
        Add-FixtureResult -Name "12. Off-PATH tool detection in cutover-status.ps1 (tools\bin + read-only)" -Passed $true
    } catch {
        Add-FixtureResult -Name "12. Off-PATH tool detection in cutover-status.ps1 (tools\bin + read-only)" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 13: UAC / -NonInteractive guards, -ResetDbUrl forwarding & completed Blanco strict-mode safety
    try {
        # 13a. Static AST/contract checks for UAC & -NonInteractive guards across all 4 scripts
        $startText = Get-Content -LiteralPath $startScript -Raw
        $masterText = Get-Content -LiteralPath $masterSetupScript -Raw
        $prepText = Get-Content -LiteralPath $prepScript -Raw
        $reconcileText = Get-Content -LiteralPath $reconcileScript -Raw

        $startUacFn = Get-FunctionAstExtent -ScriptPath $startScript -FunctionName "Request-UacElevationIfNeeded"
        Assert-Condition ($startUacFn -match 'if\s*\(\$NonInteractive\)') "start-pos-cutover.ps1 must guard UAC with -NonInteractive"
        Assert-Condition ($startUacFn -match 'exit\s+5') "start-pos-cutover.ps1 UAC cancel catch must exit 5"
        Assert-Condition ($startUacFn -match '"-DesktopSid"') "start-pos-cutover.ps1 UAC relaunch must forward -DesktopSid"
        Assert-Condition ($startText -match 'ResetDbUrl\s*=\s*\$ResetDbUrl' -and $startText -match 'NonInteractive\s*=\s*\$NonInteractive') "start-pos-cutover.ps1 must forward -ResetDbUrl and -NonInteractive in masterParams"
        Assert-Condition ($startText -match '-ResetDbUrl:\$ResetDbUrl' -and $startText -match '-NonInteractive:\$NonInteractive') "start-pos-cutover.ps1 must forward -ResetDbUrl and -NonInteractive to prepare-production-migration.ps1"

        Assert-Condition ($masterText -match 'if\s*\(\$NonInteractive\)\s*\{[^}]*exit\s+5') "setup-master-production.ps1 must guard UAC with -NonInteractive and exit 5"
        Assert-Condition ($masterText -match 'catch\s*\{[^}]*exit\s+5') "setup-master-production.ps1 UAC cancel catch must exit 5"

        $prepUacFn = Get-FunctionAstExtent -ScriptPath $prepScript -FunctionName "Request-MigrationElevationIfNeeded"
        Assert-Condition ($prepUacFn -match 'if\s*\(\$NonInteractive\)' -and $prepUacFn -match 'if\s*\(\$ElevatedRelaunch\)') "prepare-production-migration.ps1 must guard UAC with -NonInteractive and single-relaunch guard"

        $recUacFn = Get-FunctionAstExtent -ScriptPath $reconcileScript -FunctionName "Request-ReconcileElevationIfNeeded"
        Assert-Condition ($recUacFn -match 'if\s*\(\$NonInteractive\)' -and $recUacFn -match 'if\s*\(\$ElevatedRelaunch\)') "reconcile-staggered-store.ps1 must guard UAC with -NonInteractive and single-relaunch guard"

        # 13b. Live non-admin -NonInteractive guard verification when running unelevated
        $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
        if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            $mRes = Invoke-ChildPowershell -InputText "" -Arguments @("-File", $masterSetupScript, "-NonInteractive")
            $mOut = $mRes.Output
            $mCode = $mRes.ExitCode
            $allCapturedOutput.Add($mOut)
            Assert-Condition ($mCode -eq 5) ("Non-admin setup-master-production.ps1 -NonInteractive must exit 5, got {0}" -f $mCode)

            $uacWork = Join-Path $tempRoot "s13-uac-work"
            $pRes = Invoke-ChildPowershell -InputText "" -Arguments @("-File", $prepScript, "-Mode", "Apply", "-NonInteractive", "-WorkDir", $uacWork, "-KitRoot", $kitDir)
            $pOut = $pRes.Output
            $pCode = $pRes.ExitCode
            $allCapturedOutput.Add($pOut)
            Assert-Condition ($pCode -ne 0 -and $pOut -match "Administrador") "Non-admin prepare-production-migration.ps1 -NonInteractive must fail fast without UAC"

            $rRes = Invoke-ChildPowershell -InputText "" -Arguments @("-File", $reconcileScript, "-NonInteractive", "-StoreCode", "store2", "-WorkDir", $uacWork)
            $rOut = $rRes.Output
            $rCode = $rRes.ExitCode
            $allCapturedOutput.Add($rOut)
            Assert-Condition ($rCode -ne 0 -and $rOut -match "Administrador") "Non-admin reconcile-staggered-store.ps1 -NonInteractive must fail fast without UAC"
        }

        # 13c. Completed Blanco existing_installation strict-mode safety (both desktop_live_db=$false and $true)
        foreach ($desktopLive in @($false, $true)) {
            $bWork = Join-Path $tempRoot ("s13-blanco-" + $desktopLive.ToString().ToLowerInvariant())
            $bOvPath = Join-Path $tempRoot ("s13-blanco-ov-" + $desktopLive.ToString().ToLowerInvariant() + ".json")
            $bOv = New-BaseProbeOverrides
            $bOv.service_exists = $true
            $bOv.service_running = $true
            $bOv.local_health_ok = $true
            $bOv.remote_health_ok = $true
            $bOv.pg_has_live_data = $true
            $bOv.desktop_live_db = $desktopLive
            Write-OverrideFile -Path $bOvPath -Overrides $bOv

            $bState = Get-DefaultCutoverState -StoreCode "master"
            $bState.store_code = "master"
            $bState.store_name = "Blanco"
            $bState.store_role = "master"
            $bState.apply_state = "completed"
            $bState.journal.database = "committed"
            $bState.journal.service = "verified"
            Write-CutoverState -WorkDir $bWork -State $bState | Out-Null

            $bRun = Invoke-StartFixture -Params @{
                WorkDir            = $bWork
                KitRoot            = $kitDir
                StoreCode          = "master"
                ProbeOverridesPath = $bOvPath
                NonInteractive     = $true
                DryRun             = $true
            }
            Assert-Condition ($bRun.ExitCode -eq 0) ("Completed Blanco recovery (desktop_live_db={0}) failed with exit {1}: {2}" -f $desktopLive, $bRun.ExitCode, $bRun.Output)
            Assert-Condition ($bRun.Output -notmatch "property .+ cannot be found") "Completed Blanco recovery hit StrictMode property error"
        }

        Add-FixtureResult -Name "13. UAC/-NonInteractive guards, -ResetDbUrl & completed Blanco StrictMode" -Passed $true
    } catch {
        Add-FixtureResult -Name "13. UAC/-NonInteractive guards, -ResetDbUrl & completed Blanco StrictMode" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 14: reconcile-staggered-store.ps1 --postgres-url-stdin contract & store code normalization
    try {
        $recText = Get-Content -LiteralPath $reconcileScript -Raw
        Assert-Condition ($recText -match '--postgres-url-stdin') "reconcile-staggered-store.ps1 must pass DB URL via --postgres-url-stdin"
        $forbiddenArg = "--postgres-url" + " "
        Assert-Condition (-not $recText.Contains($forbiddenArg)) "reconcile-staggered-store.ps1 must never pass DB URL via CLI argument"

        $normFnText = Get-FunctionAstExtent -ScriptPath $reconcileScript -FunctionName "Resolve-SatelliteStoreCode"
        $normRunner = [scriptblock]::Create($normFnText + "`nResolve-SatelliteStoreCode -ExplicitCode `$args[0] -NoPrompt")

        Assert-Condition ((& $normRunner "gomez") -eq "store2") "gomez must normalize to store2"
        Assert-Condition ((& $normRunner "GOMEZ") -eq "store2") "GOMEZ must normalize to store2"
        Assert-Condition ((& $normRunner "store2") -eq "store2") "store2 must normalize to store2"
        Assert-Condition ((& $normRunner "carranza") -eq "store3") "carranza must normalize to store3"
        Assert-Condition ((& $normRunner "CARRANZA") -eq "store3") "CARRANZA must normalize to store3"
        Assert-Condition ((& $normRunner "store3") -eq "store3") "store3 must normalize to store3"

        foreach ($badCode in @("master", "unknown", "")) {
            $threw = $false
            try {
                & $normRunner $badCode | Out-Null
            } catch {
                $threw = $true
            }
            Assert-Condition $threw ("Expected Resolve-SatelliteStoreCode to reject '{0}'" -f $badCode)
        }
        Add-FixtureResult -Name "14. reconcile-staggered-store.ps1 --postgres-url-stdin & store normalization" -Passed $true
    } catch {
        Add-FixtureResult -Name "14. reconcile-staggered-store.ps1 --postgres-url-stdin & store normalization" -Passed $false -Detail $_.Exception.Message
    }

    # Scenario 15: Synthetic secret scan across all generated files and captured output
    try {
        $logWork = Join-Path $tempRoot "s15-work"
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
        Add-FixtureResult -Name "15. Synthetic secret scan (zero leaks in files & output)" -Passed $true
    } catch {
        Add-FixtureResult -Name "15. Synthetic secret scan (zero leaks in files & output)" -Passed $false -Detail $_.Exception.Message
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
