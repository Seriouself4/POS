<#
.SYNOPSIS
    Punto de entrada único en español para instalar y cortar las 3 tiendas POS.
.DESCRIPTION
    Envuelve los scripts existentes con detección de solo lectura, selección única de tienda,
    instalación resumida por rol, transferencia USB guiada, revisión de las 3 tiendas en Blanco
    y verificación de paquete de retorno.
    Compatible estrictamente con Windows PowerShell 5.1.
#>
[CmdletBinding()]
param(
    [switch]$StatusJson,
    [string]$StoreCode = "",
    [string]$WorkDir = "C:\POS",
    [string]$KitRoot = "",
    [string]$UsbRoot = "",
    [string]$OfflineInstallersDir = "",
    [string]$ProbeOverridesPath = "",
    [switch]$NonInteractive,
    [switch]$DryRun,
    [switch]$ConfirmInstallDeps,
    [switch]$ConfirmNoPostFreezeSales,
    [switch]$ResetDbUrl,
    [switch]$OwnerApprove
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

$statusScript = Join-Path $PSScriptRoot "cutover-status.ps1"

if ($StatusJson) {
    $statusParams = @{
        WorkDir = $WorkDir
        AsJson  = $true
    }
    if (-not [string]::IsNullOrWhiteSpace($KitRoot)) { $statusParams.KitRoot = $KitRoot }
    if (-not [string]::IsNullOrWhiteSpace($UsbRoot)) { $statusParams.UsbRoot = $UsbRoot }
    if (-not [string]::IsNullOrWhiteSpace($StoreCode)) { $statusParams.StoreCode = $StoreCode }
    if (-not [string]::IsNullOrWhiteSpace($OfflineInstallersDir)) { $statusParams.OfflineInstallersDir = $OfflineInstallersDir }
    if (-not [string]::IsNullOrWhiteSpace($ProbeOverridesPath)) { $statusParams.ProbeOverridesPath = $ProbeOverridesPath }
    & $statusScript @statusParams
    exit $LASTEXITCODE
}

. (Join-Path $PSScriptRoot "cutover-common.ps1")
. (Join-Path $PSScriptRoot "secret-store.ps1")

function Invoke-ReadOnlyStatus {
    param([string]$EffectiveStoreCode = "")
    $statusParams = @{
        WorkDir = $WorkDir
        AsJson  = $true
    }
    if (-not [string]::IsNullOrWhiteSpace($KitRoot)) { $statusParams.KitRoot = $KitRoot }
    if (-not [string]::IsNullOrWhiteSpace($UsbRoot)) { $statusParams.UsbRoot = $UsbRoot }
    if (-not [string]::IsNullOrWhiteSpace($EffectiveStoreCode)) { $statusParams.StoreCode = $EffectiveStoreCode }
    if (-not [string]::IsNullOrWhiteSpace($OfflineInstallersDir)) { $statusParams.OfflineInstallersDir = $OfflineInstallersDir }
    if (-not [string]::IsNullOrWhiteSpace($ProbeOverridesPath)) { $statusParams.ProbeOverridesPath = $ProbeOverridesPath }
    $raw = (& $statusScript @statusParams) | Out-String
    return ($raw | ConvertFrom-Json)
}

function Prompt-YesNo {
    param(
        [string]$PromptText,
        [bool]$DefaultYes = $false
    )
    if ($NonInteractive) { return $false }
    $hint = if ($DefaultYes) { "[S/n]" } else { "[s/N]" }
    $answer = Read-Host "$PromptText $hint"
    if ([string]::IsNullOrWhiteSpace($answer)) {
        return $DefaultYes
    }
    return ($answer.Trim() -match '^[SsYy]')
}

$launchArguments = $PSBoundParameters
function Request-UacElevationIfNeeded {
    param([switch]$Required)
    if (-not $Required -or [Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) { return }
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        return
    }
    if ($DryRun) {
        Write-Host "[DryRun] Se solicitaría elevación UAC de Administrador." -ForegroundColor Yellow
        return
    }
    if ($NonInteractive) {
        throw "Se requieren privilegios de Administrador para continuar en modo no interactivo."
    }
    Write-Host "Solicitando elevación UAC de Administrador..." -ForegroundColor Yellow
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"")
    foreach ($kv in $launchArguments.GetEnumerator()) {
        if ($kv.Value -is [switch]) {
            if ($kv.Value.IsPresent) { $argList += "-$($kv.Key)" }
        } else {
            $escaped = ($kv.Value.ToString()).Replace('"', '\"')
            $argList += "-$($kv.Key)"
            $argList += "`"$escaped`""
        }
    }
    $elevated = Start-Process -FilePath "powershell.exe" -ArgumentList $argList -Verb RunAs -Wait -PassThru
    exit $elevated.ExitCode
}

function Find-CutoverContext {
    param([string[]]$CandidateRoots)
    foreach ($root in $CandidateRoots) {
        if ([string]::IsNullOrWhiteSpace($root) -or -not (Test-Path -LiteralPath $root -PathType Container)) {
            continue
        }
        $ctxPath = Join-Path $root "cutover-context.json"
        if (Test-Path -LiteralPath $ctxPath -PathType Leaf) {
            try {
                $parsed = Get-Content -LiteralPath $ctxPath -Raw -Encoding UTF8 | ConvertFrom-Json
                return [PSCustomObject][ordered]@{
                    path = $ctxPath
                    data = $parsed
                }
            } catch {}
        }
    }
    return $null
}

function Verify-PackageManifest {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ManifestPath,
        [Parameter(Mandatory = $true)]
        [string]$ExpectedStoreCode,
        [string]$ExpectedCommitSha = ""
    )

    if (-not (Test-Path -LiteralPath $ManifestPath -PathType Leaf)) {
        return [PSCustomObject][ordered]@{ ok = $false; reason_es = "No existe el manifiesto: $ManifestPath"; data = $null; sha256 = "" }
    }
    try {
        $manifest = Get-Content -LiteralPath $ManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    } catch {
        return [PSCustomObject][ordered]@{ ok = $false; reason_es = "Manifiesto JSON ilegible: $ManifestPath"; data = $null; sha256 = "" }
    }

    $mStore = [string](Get-ObjectPropertyValue -Object $manifest -Name "store_code" -Default "")
    if ($mStore.Trim().ToLowerInvariant() -ne $ExpectedStoreCode.Trim().ToLowerInvariant()) {
        return [PSCustomObject][ordered]@{
            ok        = $false
            reason_es = "El paquete pertenece a '$mStore' pero esta PC es '$ExpectedStoreCode'."
            data      = $manifest
            sha256    = ""
        }
    }

    $mCommit = [string](Get-ObjectPropertyValue -Object $manifest -Name "kit_commit_sha" -Default "")
    if (-not [string]::IsNullOrWhiteSpace($ExpectedCommitSha) -and -not [string]::IsNullOrWhiteSpace($mCommit)) {
        if ($mCommit -ine $ExpectedCommitSha) {
            return [PSCustomObject][ordered]@{
                ok        = $false
                reason_es = "La versión del paquete ($mCommit) no coincide con la del kit ($ExpectedCommitSha)."
                data      = $manifest
                sha256    = ""
            }
        }
    }

    $pkgDir = Split-Path -Parent $ManifestPath
    $filesProp = Get-ObjectPropertyValue -Object $manifest -Name "files" -Default $null
    if ($null -ne $filesProp) {
        if ($filesProp -is [System.Array]) {
            foreach ($entry in $filesProp) {
                $rel = [string](Get-ObjectPropertyValue -Object $entry -Name "path" -Default "")
                $expectedHash = [string](Get-ObjectPropertyValue -Object $entry -Name "sha256" -Default "")
                if ([string]::IsNullOrWhiteSpace($rel)) { continue }
                $full = Join-Path $pkgDir $rel
                if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
                    return [PSCustomObject][ordered]@{ ok = $false; reason_es = "Falta el archivo '$rel' del paquete."; data = $manifest; sha256 = "" }
                }
                if (-not [string]::IsNullOrWhiteSpace($expectedHash)) {
                    $actualHash = Get-FileSha256Lower -Path $full
                    if ($actualHash -ine $expectedHash.Trim()) {
                        return [PSCustomObject][ordered]@{ ok = $false; reason_es = "El hash SHA-256 de '$rel' no coincide."; data = $manifest; sha256 = "" }
                    }
                }
            }
        } else {
            foreach ($prop in $filesProp.PSObject.Properties) {
                $rel = [string]$prop.Name
                $expectedHash = [string]$prop.Value
                $full = Join-Path $pkgDir $rel
                if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
                    return [PSCustomObject][ordered]@{ ok = $false; reason_es = "Falta el archivo '$rel' del paquete."; data = $manifest; sha256 = "" }
                }
                if (-not [string]::IsNullOrWhiteSpace($expectedHash)) {
                    $actualHash = Get-FileSha256Lower -Path $full
                    if ($actualHash -ine $expectedHash.Trim()) {
                        return [PSCustomObject][ordered]@{ ok = $false; reason_es = "El hash SHA-256 de '$rel' no coincide."; data = $manifest; sha256 = "" }
                    }
                }
            }
        }
    }

    return [PSCustomObject][ordered]@{
        ok        = $true
        reason_es = ""
        data      = $manifest
        sha256    = (Get-FileSha256Lower -Path $ManifestPath)
    }
}

function Build-FileHashMap {
    param([string]$Directory)
    $map = [ordered]@{}
    if (-not (Test-Path -LiteralPath $Directory -PathType Container)) {
        return $map
    }
    Get-ChildItem -LiteralPath $Directory -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -ine "transfer-manifest.json" -and $_.Name -ine "return-package-manifest.json" } |
        Sort-Object Name |
        ForEach-Object {
            $map[$_.Name] = Get-FileSha256Lower -Path $_.FullName
        }
    return $map
}

$effectiveKitRoot = Resolve-ProductionKitRoot -ScriptDir $PSScriptRoot -ExplicitKitRoot $KitRoot
$state = Read-CutoverState -WorkDir $WorkDir
$kitInfo = Get-KitIdentity -KitRoot $effectiveKitRoot

# 1. Selección única de tienda
$resolvedStoreCode = ""
if (-not [string]::IsNullOrWhiteSpace($StoreCode)) {
    $resolvedStoreCode = (Get-StoreInfo -StoreCode $StoreCode).code
} elseif (-not [string]::IsNullOrWhiteSpace([string]$state.store_code)) {
    $resolvedStoreCode = (Get-StoreInfo -StoreCode ([string]$state.store_code)).code
} else {
    if ($NonInteractive) {
        Write-Host "[ERROR] Debe indicar -StoreCode (master, store2 o store3) en modo no interactivo." -ForegroundColor Red
        exit 2
    }
    Write-Host "=== Empezar POS ===" -ForegroundColor Cyan
    Write-Host "Seleccione la tienda física de esta computadora (solo se pregunta una vez):"
    Write-Host "  1) Blanco"
    Write-Host "  2) Gómez Palacio"
    Write-Host "  3) Carranza"
    $choice = Read-Host "Opción (1-3)"
    switch ($choice.Trim()) {
        "1" { $resolvedStoreCode = "master" }
        "2" { $resolvedStoreCode = "store2" }
        "3" { $resolvedStoreCode = "store3" }
        default {
            Write-Host "[ERROR] Opción inválida. Vuelva a ejecutar Empezar POS." -ForegroundColor Red
            exit 2
        }
    }
}

$storeInfo = Get-StoreInfo -StoreCode $resolvedStoreCode
if ($state.apply_state -ne "idle" -and $state.store_code -and $state.store_code -ne $storeInfo.code) {
    throw "La tienda seleccionada no coincide con el corte registrado."
}
if ($storeInfo.role -eq "master" -and -not $DryRun -and -not $ProbeOverridesPath) {
    Request-UacElevationIfNeeded -Required
}

# 2. Diagnóstico de solo lectura
$status = Invoke-ReadOnlyStatus -EffectiveStoreCode $storeInfo.code

Write-Host ""
Write-Host ("=== Empezar POS — {0} ({1}) ===" -f $storeInfo.name, $storeInfo.role) -ForegroundColor Cyan
if (-not [string]::IsNullOrWhiteSpace([string]$status.last_verified_result.summary)) {
    Write-Host ("Último verificado : {0} ({1})" -f $status.last_verified_result.summary, $status.last_verified_result.at) -ForegroundColor Gray
}
if ($null -ne $status.blocker) {
    Write-Host ("Bloqueo           : [{0}] {1}" -f $status.blocker.code, $status.blocker.message_es) -ForegroundColor Yellow
}
Write-Host ("Siguiente acción  : {0} — {1}" -f $status.next_action.title_es, $status.next_action.description_es) -ForegroundColor Green

# 3. Bloqueos duros (no continuar ni sobrescribir)
if ($null -ne $status.blocker) {
    $bCode = [string]$status.blocker.code
    if ($bCode -eq "APPLY_INTERRUPTED" -or $bCode -eq "EXISTING_LIVE_INSTALL" -or $bCode -eq "WINDOWS_UNSUPPORTED" -or $bCode -eq "MISSING_KIT_FILES") {
        exit 3
    }
    if ($bCode -eq "MISSING_DEPS_NO_WINGET") {
        Write-Host ""
        Write-Host "Instaladores offline aprobados requeridos:" -ForegroundColor Yellow
        $approvedList = Get-ObjectPropertyValue -Object $status.blocker.details -Name "approved_installers" -Default @()
        foreach ($item in $approvedList) {
            Write-Host ("  - {0} -> {1}" -f $item.label_es, $item.suggested_file)
        }
        exit 3
    }
    if ($bCode -eq "MISSING_DEPS") {
        $missing = @(Get-ObjectPropertyValue -Object $status.blocker.details -Name "missing_tools" -Default @())
        $catalog = Get-ApprovedOfflineInstallerCatalog
        Write-Host ""
        Write-Host ("Herramientas faltantes para {0}:" -f $storeInfo.name) -ForegroundColor Yellow
        $toInstall = @()
        foreach ($entry in $catalog) {
            if ($missing -contains $entry.tool -and ($entry.roles -contains $storeInfo.role)) {
                $toInstall += $entry
                Write-Host ("  - {0}" -f $entry.label_es)
            }
        }
        $consented = $ConfirmInstallDeps.IsPresent -or (Prompt-YesNo -PromptText "¿Desea instalar estas herramientas ahora?" -DefaultYes $false)
        if (-not $consented) {
            Write-Host "Instalación cancelada por el operador. Puede volver a abrir Empezar POS cuando esté listo." -ForegroundColor Yellow
            exit 0
        }
        if ($DryRun) {
            Write-Host "[DryRun] Se instalarían: $(($toInstall | ForEach-Object { $_.tool }) -join ', ')" -ForegroundColor Cyan
            exit 0
        }
        Request-UacElevationIfNeeded -Required
        $offlineMatches = @(Get-OfflineInstallers -KitRoot $effectiveKitRoot -OfflineInstallersDir $OfflineInstallersDir -MissingTools $missing)
        foreach ($entry in $toInstall) {
            $match = $offlineMatches | Where-Object { $_.tool -eq $entry.tool -and $_.found } | Select-Object -First 1
            if ($null -ne $match) {
                Write-Host ("Instalador offline encontrado para {0}: {1}" -f $entry.tool, $match.path) -ForegroundColor Cyan
                Write-RedactedLog -WorkDir $WorkDir -Message "Instalador offline disponible para $($entry.tool): $($match.path)" | Out-Null
            } elseif (Get-Command winget.exe -ErrorAction SilentlyContinue) {
                Write-Host ("Instalando {0} con winget ({1})..." -f $entry.label_es, $entry.winget_id) -ForegroundColor Cyan
                & winget.exe install --id $entry.winget_id --exact --accept-package-agreements --accept-source-agreements
                if ($LASTEXITCODE -ne 0) {
                    throw "winget falló al instalar '$($entry.winget_id)' (código $LASTEXITCODE)."
                }
            }
        }
        $status = Invoke-ReadOnlyStatus -EffectiveStoreCode $storeInfo.code
    }
}

$setupMasterScript = Join-Path $PSScriptRoot "setup-master-production.ps1"
$secretFile = Join-Path $WorkDir "keys/master-db.dpapi"
$masterParams = @{ WorkDir = $WorkDir; DatabaseUrlSecretFile = $secretFile }

function Complete-MasterSetup {
    param([string]$WorkDir)
    $services = @(Get-Service -ErrorAction Stop | Where-Object { $_.Name -eq "PosMasterServer" })
    if ($services.Count -eq 0) {
        & $setupMasterScript @masterParams
    }
    $current = Read-CutoverState -WorkDir $WorkDir
    $health = Invoke-ReadOnlyStatus -EffectiveStoreCode "master"
    if ($health.checks.master_service.status -ne "ok") {
        throw "Revise el servicio PosMasterServer y su estado de salud. Se conservó la importación."
    }
    if ($health.backup_health.status -eq "ok") { $current.journal.backup = "verified" }
    if ($health.existing_installation.desktop_live_db) { $current.journal.enrollment = "existing" }
    $current.journal.service = "verified"
    $current.stage = if ($current.journal.enrollment -eq "existing") { "verify_existing_enrollment" } else { "enrollment_pending" }
    $current.last_verified_at = Get-CutoverUtcNowIso
    $current.last_verified_summary = "Servidor de Blanco verificado. Compruebe el enrolamiento local."
    Write-CutoverState -WorkDir $WorkDir -State $current | Out-Null
}

if ($null -ne $status.import_evidence) {
    Write-Host "Plan aprobado: $($status.import_evidence.plan_snapshot_sha256)"
    foreach ($store in $status.import_evidence.exports.PSObject.Properties) {
        Write-Host ("{0} ({1}) SQLite={2}, credencial={3}" -f $store.Name,$store.Value.store_id,$store.Value.seed,$store.Value.credential)
    }
    if ($DryRun) { exit 0 }
    if ($null -ne $status.blocker -or $ProbeOverridesPath) { exit 3 }
    if (-not (Prompt-YesNo -PromptText "¿Autoriza el dueño respaldar y continuar la configuración de Blanco sin repetir la importación?")) {
        exit 0
    }
    $migrationWriter = Enter-CutoverWriter -WorkDir $WorkDir
    try {
        $current = Read-CutoverState -WorkDir $WorkDir
        if ($current.revision -ne $state.revision) { throw "Cambió el corte. Consulte el diagnóstico." }
        $migrator = Join-Path $effectiveKitRoot "fdb-migrator-win32/fdb-migrator.exe"
        Get-ImportEvidence -WorkDir $WorkDir -State $current -Migrator $migrator | Out-Null
        & $setupMasterScript @masterParams -BackupOnly
        $verified = Get-ImportEvidence -WorkDir $WorkDir -State $current -Migrator $migrator -RestoreExports
        $current.journal.backup = "verified"
        Save-ImportCheckpoint -WorkDir $WorkDir -State $current -Evidence $verified
        Complete-MasterSetup -WorkDir $WorkDir
    } finally {
        $migrationWriter.Dispose()
    }
    exit 0
}

if ($state.apply_state -in @("started","interrupted")) { exit 3 }
if ($storeInfo.role -eq "master" -and $state.apply_state -eq "completed") {
    Write-Host "Importación completada. Verifique el servicio, el respaldo y el enrolamiento de Blanco."
    exit 0
}
$state.store_code = $storeInfo.code
$state.store_name = $storeInfo.name
$state.store_role = $storeInfo.role
if (-not [string]::IsNullOrWhiteSpace($kitInfo.kit_commit_sha)) { $state.kit_commit_sha = $kitInfo.kit_commit_sha }
if (-not [string]::IsNullOrWhiteSpace($kitInfo.kit_tag)) { $state.kit_tag = $kitInfo.kit_tag }
if (-not [string]::IsNullOrWhiteSpace($kitInfo.kit_sha256)) { $state.kit_sha256 = $kitInfo.kit_sha256 }

if (-not $DryRun) {
    Write-CutoverState -WorkDir $WorkDir -State $state | Out-Null
}

# 4. Contexto de Blanco en sucursales (master_url + identidad del kit)
$searchRoots = @()
if (-not [string]::IsNullOrWhiteSpace($UsbRoot)) { $searchRoots += $UsbRoot }
if ($null -ne $status.transfer_summary.removable_drives) {
    foreach ($rd in $status.transfer_summary.removable_drives) {
        if (-not [string]::IsNullOrWhiteSpace([string]$rd) -and ($searchRoots -notcontains [string]$rd)) {
            $searchRoots += [string]$rd
        }
    }
}
if ($searchRoots -notcontains $effectiveKitRoot) { $searchRoots += $effectiveKitRoot }

if ($storeInfo.role -eq "satellite") {
    $ctx = Find-CutoverContext -CandidateRoots $searchRoots
    if ($null -ne $ctx) {
        $ctxMasterUrl = [string](Get-ObjectPropertyValue -Object $ctx.data -Name "master_url" -Default "")
        $ctxCommit = [string](Get-ObjectPropertyValue -Object $ctx.data -Name "kit_commit_sha" -Default "")
        $ctxTag = [string](Get-ObjectPropertyValue -Object $ctx.data -Name "kit_tag" -Default "")
        $ctxSha = [string](Get-ObjectPropertyValue -Object $ctx.data -Name "kit_sha256" -Default "")
        if (-not [string]::IsNullOrWhiteSpace($ctxMasterUrl)) { $state.master_url = $ctxMasterUrl }
        if (-not [string]::IsNullOrWhiteSpace($ctxCommit)) { $state.kit_commit_sha = $ctxCommit }
        if (-not [string]::IsNullOrWhiteSpace($ctxTag)) { $state.kit_tag = $ctxTag }
        if (-not [string]::IsNullOrWhiteSpace($ctxSha)) { $state.kit_sha256 = $ctxSha }
        if (-not $DryRun) {
            Write-CutoverState -WorkDir $WorkDir -State $state | Out-Null
        }
        Write-Host ("Contexto heredado de Blanco: {0} (URL: {1})" -f $ctx.path, $state.master_url) -ForegroundColor Gray
    }
}

# 5. Flujo de paquete de retorno (si existe para esta tienda)
$returnPkg = $status.transfer_summary.matching_return_package
if ($null -ne $returnPkg) {
    $manifestPath = [string]$returnPkg.manifest_path
    $verify = Verify-PackageManifest -ManifestPath $manifestPath -ExpectedStoreCode $storeInfo.code -ExpectedCommitSha ([string]$kitInfo.kit_commit_sha)
    if (-not $verify.ok) {
        Write-Host ("[ERROR] Paquete de retorno rechazado: {0}" -f $verify.reason_es) -ForegroundColor Red
        exit 4
    }

    $pkgDir = Split-Path -Parent $manifestPath
    $pendingPath = Join-Path (Join-Path $WorkDir "state") "pending-package.json"
    $pendingPayload = [ordered]@{
        schema_version  = 1
        store_code      = $storeInfo.code
        store_name      = $storeInfo.name
        store_role      = $storeInfo.role
        package_dir     = $pkgDir
        manifest_path   = $manifestPath
        manifest_sha256 = $verify.sha256
        kit_commit_sha  = [string]$kitInfo.kit_commit_sha
        kit_tag         = [string]$kitInfo.kit_tag
        master_url      = [string]$state.master_url
        verified_at     = (Get-CutoverUtcNowIso)
    }

    if ($DryRun) {
        Write-Host "[DryRun] Paquete de retorno verificado. Se escribiría '$pendingPath'." -ForegroundColor Cyan
    } else {
        Write-AtomicUtf8File -Path $pendingPath -Content ($pendingPayload | ConvertTo-Json -Depth 6) -Context "pending-package.json"
        $excludedExes = @("store-port-wizard.exe", "master-server.exe", "fdb-migrator.exe")
        $installer = Get-ChildItem -LiteralPath $pkgDir -Filter "*.exe" -File -ErrorAction SilentlyContinue |
            Where-Object { $excludedExes -notcontains $_.Name.ToLowerInvariant() } |
            Select-Object -First 1
        if ($null -ne $installer -and -not $NonInteractive) {
            Write-Host ("Iniciando instalador verificado: {0}" -f $installer.Name) -ForegroundColor Cyan
            Start-Process -FilePath $installer.FullName -Wait | Out-Null
        }
    }

    $backupOk = ($null -ne $status.backup_health -and $status.backup_health.status -eq "ok")
    $allThreeVerified = [bool]$status.transfer_summary.all_three_transfers_found
    $custodyConfirmed = [bool]$state.offline_key_custody_confirmed
    $enrolledOk = ($verify.ok -and ([string]$state.last_verified_summary -ne ""))

    if ($enrolledOk -and $allThreeVerified -and $backupOk -and $custodyConfirmed) {
        Write-Host ""
        Write-Host "Listo para abrir" -ForegroundColor Green
        Write-Host ("Tienda: {0}. El dueño decide cuándo iniciar ventas." -f $storeInfo.name) -ForegroundColor Green
    } else {
        Write-Host ""
        Write-Host "Paquete de retorno verificado, pendiente completar validaciones finales antes de abrir:" -ForegroundColor Yellow
        if (-not $enrolledOk) { Write-Host "  - Falta verificar enrolamiento e inicio en pos-desktop." }
        if (-not $allThreeVerified) { Write-Host "  - Falta verificar las 3 tiendas (Blanco, Gómez Palacio, Carranza)." }
        if (-not $backupOk) { Write-Host "  - Falta verificar el respaldo cifrado." }
        if (-not $custodyConfirmed) { Write-Host "  - Falta confirmar custodia offline de la llave age." }
    }
    exit 0
}

# 6. Flujo de sucursal (pre-cierre / cierre)
if ($storeInfo.role -eq "satellite") {
    $targetUsb = ""
    if (-not [string]::IsNullOrWhiteSpace($UsbRoot)) {
        $targetUsb = $UsbRoot
    } elseif ($null -ne $status.transfer_summary.removable_drives -and @($status.transfer_summary.removable_drives).Count -gt 0) {
        $targetUsb = [string]@($status.transfer_summary.removable_drives)[0]
    }
    if ([string]::IsNullOrWhiteSpace($targetUsb)) {
        Write-Host "[AVISO] Conecte la USB de transferencia o pase -UsbRoot para preparar el paquete de $($storeInfo.name)." -ForegroundColor Yellow
        exit 0
    }

    $captureScript = Join-Path $PSScriptRoot "capture-store-hardware.ps1"
    $transferDir = Join-Path (Join-Path $targetUsb "transfer") $storeInfo.code
    $manifestPath = Join-Path $transferDir "transfer-manifest.json"

    if ($DryRun) {
        Write-Host ("[DryRun] Se ejecutaría '{0}' para {1} ({2}) y se escribiría '{3}'." -f $captureScript, $storeInfo.name, $storeInfo.code, $manifestPath) -ForegroundColor Cyan
        Write-Host ("Lleva esta USB a Blanco — {0} ({1}) [EN ESPERA]" -f $storeInfo.name, $targetUsb) -ForegroundColor Green
        exit 0
    }

    $captureParams = @{
        WorkDir   = $WorkDir
        StoreCode = $storeInfo.code
        StoreName = $storeInfo.name
        StoreRole = $storeInfo.role
    }
    if (-not [string]::IsNullOrWhiteSpace([string]$state.master_url)) {
        $captureParams.MasterUrl = [string]$state.master_url
    }
    if ($NonInteractive) {
        $captureParams.NonInteractive = $true
    }
    & $captureScript @captureParams

    New-Item -ItemType Directory -Force -Path $transferDir | Out-Null
    $profileSrc = Join-Path (Join-Path (Join-Path $WorkDir "profiles") $storeInfo.code) "store-profile.json"
    if (Test-Path -LiteralPath $profileSrc -PathType Leaf) {
        Copy-Item -LiteralPath $profileSrc -Destination (Join-Path $transferDir "store-profile.json") -Force
    }
    $closingSrc = Join-Path (Join-Path (Join-Path $WorkDir "exports") $storeInfo.code) "PDVDATA.FDB"
    if (Test-Path -LiteralPath $closingSrc -PathType Leaf) {
        Copy-Item -LiteralPath $closingSrc -Destination (Join-Path $transferDir "PDVDATA.FDB") -Force
    }

    $fileMap = Build-FileHashMap -Directory $transferDir
    $manifest = [ordered]@{
        schema_version = 1
        store_code     = $storeInfo.code
        store_name     = $storeInfo.name
        store_role     = $storeInfo.role
        kit_commit_sha = [string]$state.kit_commit_sha
        kit_tag        = [string]$state.kit_tag
        master_url     = [string]$state.master_url
        captured_at    = (Get-CutoverUtcNowIso)
        files          = $fileMap
    }
    Write-AtomicUtf8File -Path $manifestPath -Content ($manifest | ConvertTo-Json -Depth 6) -Context "transfer-manifest.json"
    $state.stage = "waiting_for_return"
    $state.last_verified_at = (Get-CutoverUtcNowIso)
    $state.last_verified_summary = "Paquete de transferencia preparado en $targetUsb"
    Write-CutoverState -WorkDir $WorkDir -State $state | Out-Null

    Write-Host ""
    Write-Host "Lleva esta USB a Blanco" -ForegroundColor Green
    Write-Host ("  Tienda : {0}" -f $storeInfo.name)
    Write-Host ("  USB    : {0}" -f $targetUsb)
    Write-Host "  Estado : Esperando paquete de retorno desde Blanco"
    exit 0
}

# 7. Flujo de Blanco (master)
Write-Host ""
Write-Host "Resumen de las 3 tiendas:" -ForegroundColor Cyan
$verifiedTransfers = [ordered]@{}
$missingTransfers = @()
foreach ($st in (Get-AllStores)) {
    $pkg = $status.transfer_summary.transfer_packages.($st.code)
    if ($null -eq $pkg) {
        $missingTransfers += $st.name
        Write-Host ("  - {0,-15} | FALTANTE" -f $st.name) -ForegroundColor Yellow
        $verifiedTransfers[$st.code] = $null
    } else {
        $v = Verify-PackageManifest -ManifestPath ([string]$pkg.manifest_path) -ExpectedStoreCode $st.code -ExpectedCommitSha ([string]$kitInfo.kit_commit_sha)
        if ($v.ok) {
            Write-Host ("  - {0,-15} | OK | capturado: {1} | sha256: {2}" -f $st.name, $pkg.captured_at, $v.sha256.Substring(0, 12)) -ForegroundColor Green
            $verifiedTransfers[$st.code] = $v
        } else {
            $missingTransfers += $st.name
            Write-Host ("  - {0,-15} | INVÁLIDO: {1}" -f $st.name, $v.reason_es) -ForegroundColor Red
            $verifiedTransfers[$st.code] = $null
        }
    }
}

if ($missingTransfers.Count -gt 0) {
    Write-Host ""
    Write-Host ("Esperando paquetes válidos para: {0}" -f ($missingTransfers -join ", ")) -ForegroundColor Yellow
    exit 0
}

$prepScript = Join-Path $PSScriptRoot "prepare-production-migration.ps1"
if ($DryRun) {
    Write-Host ""
    Write-Host "[DryRun] Se ejecutaría inspección de las 3 tiendas (prepare-production-migration.ps1 -Mode Inspect)." -ForegroundColor Cyan
    exit 0
}

Request-UacElevationIfNeeded -Required
$prepParams = @{ WorkDir = $WorkDir; KitRoot = $effectiveKitRoot }
$prepCmd = Get-Command $prepScript -ErrorAction SilentlyContinue
if ($null -ne $prepCmd -and $prepCmd.Parameters.ContainsKey("Mode")) {
    $prepParams.Mode = "Inspect"
}
Write-Host ""
Write-Host "Inspeccionando datos de las 3 tiendas (sin escribir en PostgreSQL)..." -ForegroundColor Cyan
& $prepScript @prepParams
$inspection = Read-CutoverState -WorkDir $WorkDir
if ($inspection.stage -ne "plan_approved" -or $inspection.revision -eq $state.revision -or -not $inspection.approval_manifest_sha256) {
    Write-Host "Se requiere un plan aprobado para continuar." -ForegroundColor Yellow
    exit 0
}

$noPostFreeze = $ConfirmNoPostFreezeSales.IsPresent -or (Prompt-YesNo -PromptText "¿Confirma que no hubo ventas posteriores al congelamiento en ninguna de las 3 tiendas?" -DefaultYes $false)
if (-not $noPostFreeze) {
    Write-Host "Corte detenido hasta confirmar ausencia de ventas posteriores al cierre." -ForegroundColor Yellow
    exit 0
}

$approved = $OwnerApprove.IsPresent -or (Prompt-YesNo -PromptText "¿Aprueba el dueño aplicar la migración y configurar Blanco?" -DefaultYes $false)
if (-not $approved) {
    Write-Host "Aprobación rechazada. No se realizaron cambios en PostgreSQL." -ForegroundColor Yellow
    exit 0
}

Request-UacElevationIfNeeded -Required

& $prepScript -Mode Apply -WorkDir $WorkDir -KitRoot $effectiveKitRoot -ResetDbUrl:$ResetDbUrl
$migrationWriter = Enter-CutoverWriter -WorkDir $WorkDir
try {
    $current = Read-CutoverState -WorkDir $WorkDir
    if ($current.journal.database -ne "committed") { throw "Verifique la importación antes de configurar el servicio." }
    Complete-MasterSetup -WorkDir $WorkDir
} finally {
    $migrationWriter.Dispose()
}
