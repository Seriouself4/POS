<#
.SYNOPSIS
    Punto de entrada único en español para instalar y cortar las 3 tiendas POS.
.DESCRIPTION
Inspección local, recuperación de Blanco y vinculación de sucursales.
    Compatible estrictamente con Windows PowerShell 5.1.
#>
[CmdletBinding()]
param(
    [switch]$StatusJson,
    [string]$StoreCode = "",
    [string]$WorkDir = "C:\POS",
    [string]$KitRoot = "",
    [string]$OfflineInstallersDir = "",
    [string]$ProbeOverridesPath = "",
    [switch]$NonInteractive,
    [switch]$DryRun,
    [switch]$ConfirmInstallDeps,
    [switch]$ConfirmNoPostFreezeSales,
    [switch]$ResetDbUrl,
[switch]$OwnerApprove,
[switch]$IncludeBranch,
[switch]$ElevatedSetup,
[string]$DesktopSid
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
    if (-not [string]::IsNullOrWhiteSpace($StoreCode)) { $statusParams.StoreCode = $StoreCode }
    if (-not [string]::IsNullOrWhiteSpace($OfflineInstallersDir)) { $statusParams.OfflineInstallersDir = $OfflineInstallersDir }
    if (-not [string]::IsNullOrWhiteSpace($ProbeOverridesPath)) { $statusParams.ProbeOverridesPath = $ProbeOverridesPath }
    if (-not [string]::IsNullOrWhiteSpace($DesktopSid)) { $statusParams.DesktopSid = $DesktopSid }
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
    if (-not [string]::IsNullOrWhiteSpace($EffectiveStoreCode)) { $statusParams.StoreCode = $EffectiveStoreCode }
    if (-not [string]::IsNullOrWhiteSpace($OfflineInstallersDir)) { $statusParams.OfflineInstallersDir = $OfflineInstallersDir }
    if (-not [string]::IsNullOrWhiteSpace($ProbeOverridesPath)) { $statusParams.ProbeOverridesPath = $ProbeOverridesPath }
    if (-not [string]::IsNullOrWhiteSpace($DesktopSid)) { $statusParams.DesktopSid = $DesktopSid }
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
$resolvedStoreCode = ""
$effectiveKitRoot = Resolve-ProductionKitRoot -ScriptDir $PSScriptRoot -ExplicitKitRoot $KitRoot

function Install-DesktopForCurrentUser {
    $bundle = Join-Path $effectiveKitRoot "installer"
    $nsis = @(Get-ChildItem -LiteralPath $bundle -File -Filter "*.exe")
    if ($nsis.Count -ne 1) { throw "Extraiga el kit aprobado con un solo instalador de escritorio." }
    $setup = Start-Process -FilePath $nsis[0].FullName -Wait -PassThru
    if ($setup.ExitCode -ne 0) { throw "No se pudo completar la instalación de escritorio. Vuelva a abrir Empezar POS." }
}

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
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ('"' + $PSCommandPath + '"'), "-ElevatedSetup", "-DesktopSid", $sid)
    if (-not $launchArguments.ContainsKey("StoreCode") -and -not $IncludeBranch -and -not [string]::IsNullOrWhiteSpace($resolvedStoreCode)) {
        $argList += @("-StoreCode", $resolvedStoreCode)
    }
    foreach ($kv in $launchArguments.GetEnumerator()) {
        if ($kv.Key -in @("DesktopSid","ElevatedSetup")) { continue }
        if ($kv.Value -is [switch]) {
            if ($kv.Value.IsPresent) { $argList += "-$($kv.Key)" }
        } else {
            $escaped = ($kv.Value.ToString()).Replace('"', '\"')
            $argList += "-$($kv.Key)"
            $argList += "`"$escaped`""
        }
    }
    try {
        $elevated = Start-Process -FilePath "powershell.exe" -ArgumentList $argList -Verb RunAs -Wait -PassThru
    } catch {
        Write-Host "[ERROR] Elevación UAC cancelada o rechazada. Vuelva a abrir Empezar POS y acepte el aviso de Administrador para continuar." -ForegroundColor Red
        exit 5
    }
    if ($elevated.ExitCode -eq 42) {
        Install-DesktopForCurrentUser
        exit 0
    }
    exit $elevated.ExitCode
}

function Start-Enrollment {
    param([string]$DesktopSid, [switch]$Blanco)
    if ($NonInteractive -or $DryRun -or $ProbeOverridesPath) { return }
    if ($WorkDir -ne "C:\POS") { throw "El enrolamiento de producción requiere C:\POS." }
    $folder = Join-Path $WorkDir "state"
    if ($Blanco) {
        $folder = Join-Path $folder "Blanco"
        New-Item -ItemType Directory -Force -Path $folder | Out-Null
    }
    if ((Get-Item -LiteralPath $folder).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Ruta de enrolamiento insegura." }
    $acl = New-Object Security.AccessControl.DirectorySecurity
    $acl.SetAccessRuleProtection($true,$false)
    foreach ($sid in @("S-1-5-18","S-1-5-32-544",$DesktopSid)) {
        $identity = New-Object Security.Principal.SecurityIdentifier($sid)
        $rights = if ($sid -eq $DesktopSid) { "ReadAndExecute" } else { "FullControl" }
        $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($identity,$rights,"ContainerInherit,ObjectInherit","None","Allow")))
    }
    $acl.SetOwner((New-Object Security.Principal.SecurityIdentifier("S-1-5-32-544")))
    Set-Acl -LiteralPath $folder -AclObject $acl
    if ($Blanco) {
        $source = Join-Path $WorkDir "migration/sqlite/pos-master.db"
        $seed = Join-Path $folder "seed.sqlite3"
        $digest = Get-FileSha256Lower -Path $source
        if (-not (Test-Path -LiteralPath $seed)) { [IO.File]::Copy($source,$seed,$false) }
        if ((Get-FileSha256Lower -Path $seed) -ne $digest) { throw "La semilla local cambió. Conserve ambos archivos para soporte." }
        [IO.File]::WriteAllText((Join-Path $folder "sha256.txt"), $digest, [Text.Encoding]::ASCII)
        Write-Host "Gómez Palacio y Carranza pendientes de corte final."
    } else {
        $dns = (Read-Host "Nombre DNS de Blanco confirmado por el dueño (equipo.red.ts.net)").Trim()
        if ($dns -notmatch '^[a-z0-9-]+\.[a-z0-9-]+\.ts\.net$') { throw "Verifique el nombre de Blanco en Tailscale." }
        $originFile = Join-Path $folder "enrollment-origin.txt"
        if ((Test-Path -LiteralPath $originFile) -and [IO.File]::ReadAllText($originFile) -ne "https://$dns") { throw "Servidor distinto. Solicite revisión del dueño." }
        [IO.File]::WriteAllText($originFile,"https://$dns",[Text.Encoding]::ASCII)
    }
    if ($ElevatedSetup) { exit 42 }
    Write-Host "Inicie el instalador de la carpeta installer como usuario de caja."
}
$state = Read-CutoverState -WorkDir $WorkDir
$kitInfo = Get-KitIdentity -KitRoot $effectiveKitRoot


if ($IncludeBranch) {
    Request-UacElevationIfNeeded -Required
    if ($DryRun) { exit 0 }
    if ($state.apply_state -ne "completed" -or $state.journal.service -ne "verified") {
        throw "Primero termine la importación y el servicio de Blanco."
    }
    $code = (Read-Host "Sucursal (store2 = Gómez Palacio, store3 = Carranza)").Trim()
    if ($code -notin @("store2","store3")) { throw "Seleccione store2 o store3." }
    Add-PosCutoverToolPaths -WorkDir $WorkDir
    $hostName = ((& tailscale.exe status --json | ConvertFrom-Json).Self.DNSName).TrimEnd(".")
    if ($hostName -notmatch '^[a-z0-9-]+\.[a-z0-9-]+\.ts\.net$') { throw "Verifique el nombre HTTPS privado de Blanco." }
    & tailscale.exe serve --bg --https=443 http://127.0.0.1:8091
    if ($LASTEXITCODE) { throw "Active HTTPS privado en Tailscale y compruebe el puerto 443." }
    Write-Host "Confirme este nombre en la PC de la sucursal: $hostName"
    & (Join-Path $PSScriptRoot "reconcile-staggered-store.ps1") -WorkDir $WorkDir -StoreCode $code -ServerUrl $state.master_url
    $sessionId = (Read-Host "Confirme la tienda y copie el identificador mostrado por la caja").Trim()
    if ($sessionId -notmatch '^[a-f0-9]{64}$') { throw "Sesión inválida." }
    $seed = Join-Path $WorkDir "enrollment/$code/pos-$code.db"
    $credentials = Join-Path $WorkDir "migration/sqlite/store-credentials-$code.json"
    $priorDb = $env:DATABASE_URL
    try {
        $env:DATABASE_URL = Read-ProtectedMasterDbUrl -SecretFile (Join-Path $WorkDir "keys/master-db.dpapi")
        & (Join-Path $effectiveKitRoot "master-server.exe") --issue-pairing $code $sessionId $seed $credentials
        if ($LASTEXITCODE) { throw "Compruebe el corte final y la sesión de la sucursal." }
    } finally {
        [Environment]::SetEnvironmentVariable("DATABASE_URL", $priorDb, "Process")
    }
    exit 0
}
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
Write-Host "Seleccione la operación para esta PC:"
Write-Host "  1) Configurar Blanco"
    Write-Host "  2) Gómez Palacio"
    Write-Host "  3) Carranza"
Write-Host "  4) Incorporar sucursal desde Blanco"
$choice = Read-Host "Opción (1-4)"
    switch ($choice.Trim()) {
        "1" { $resolvedStoreCode = "master" }
        "2" { $resolvedStoreCode = "store2" }
        "3" { $resolvedStoreCode = "store3" }
"4" {
    $IncludeBranch = $true
    $launchArguments["IncludeBranch"] = [switch]$true
    & $PSCommandPath -IncludeBranch -WorkDir $WorkDir -KitRoot $effectiveKitRoot -DryRun:$DryRun
    exit $LASTEXITCODE
}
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
if (-not $DryRun -and -not $ProbeOverridesPath) {
    Request-UacElevationIfNeeded -Required
}
if (-not $DryRun -and -not $ProbeOverridesPath -and -not $NonInteractive -and -not $DesktopSid) {
    $DesktopSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
}

# 2. Diagnóstico de solo lectura
$status = Invoke-ReadOnlyStatus -EffectiveStoreCode $storeInfo.code
if ($ProbeOverridesPath -and -not $DryRun) { throw "Diagnóstico simulado. Use -DryRun." }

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
        $secretFileForInstall = Join-Path (Join-Path $WorkDir "keys") "master-db.dpapi"
        foreach ($entry in $toInstall) {
            $match = $offlineMatches | Where-Object { $_.tool -eq $entry.tool -and $_.found } | Select-Object -First 1
            if ($null -ne $match) {
                Write-Host ("Instalando {0} desde instalador offline: {1}" -f $entry.label_es, $match.path) -ForegroundColor Cyan
                Write-RedactedLog -WorkDir $WorkDir -Message "Instalando $($entry.tool) desde instalador offline: $($match.path)" | Out-Null
                Install-PosOfflineTool -Tool $entry.tool -InstallerPath $match.path -WorkDir $WorkDir -SecretFile $secretFileForInstall | Out-Null
            } elseif (Get-Command winget.exe -ErrorAction SilentlyContinue) {
                Write-Host ("Instalando {0} con winget ({1})..." -f $entry.label_es, $entry.winget_id) -ForegroundColor Cyan
                & winget.exe install --id $entry.winget_id --exact --accept-package-agreements --accept-source-agreements
                if ($LASTEXITCODE -ne 0) {
                    throw "winget falló al instalar '$($entry.winget_id)' (código $LASTEXITCODE)."
                }
            }
        }
        Add-PosCutoverToolPaths -WorkDir $WorkDir
        $status = Invoke-ReadOnlyStatus -EffectiveStoreCode $storeInfo.code
        $remainingMissing = @()
        if ($null -ne $status.blocker) {
            $remainingMissing = @(Get-ObjectPropertyValue -Object $status.blocker.details -Name "missing_tools" -Default @())
        }
        if ($remainingMissing.Count -gt 0) {
            throw ("Herramientas aún faltantes tras la instalación: {0}. Revise los instaladores e intente nuevamente." -f ($remainingMissing -join ", "))
        }
    }
    if ($null -ne $status.blocker) { throw $status.blocker.message_es }
}
$setupMasterScript = Join-Path $PSScriptRoot "setup-master-production.ps1"
$secretFile = Join-Path (Join-Path $WorkDir "keys") "master-db.dpapi"
$masterParams = @{
    WorkDir               = $WorkDir
    DatabaseUrlSecretFile = $secretFile
    ResetDbUrl            = $ResetDbUrl
    NonInteractive        = $NonInteractive
}

function Complete-MasterSetup {
    param([string]$WorkDir)
    $services = @(Get-Service -ErrorAction Stop | Where-Object { $_.Name -eq "PosMasterServer" })
    if ($services.Count -eq 0) {
        & $setupMasterScript @masterParams
    }
    $current = Read-CutoverState -WorkDir $WorkDir
    $health = Invoke-ReadOnlyStatus -EffectiveStoreCode "master"
    $healthChecks = Get-ObjectPropertyValue -Object $health -Name "checks" -Default $null
    $masterSvcCheck = Get-ObjectPropertyValue -Object $healthChecks -Name "master_service" -Default $null
    $masterSvcStatus = [string](Get-ObjectPropertyValue -Object $masterSvcCheck -Name "status" -Default "")
    if ($masterSvcStatus -ne "ok") {
        throw "Revise el servicio PosMasterServer y su estado de salud. Se conservó la importación."
    }
    $backupHealthObj = Get-ObjectPropertyValue -Object $health -Name "backup_health" -Default $null
    $backupHealthStatus = [string](Get-ObjectPropertyValue -Object $backupHealthObj -Name "status" -Default "")
    if ($backupHealthStatus -eq "ok") { $current.journal.backup = "verified" }
    $existingInstallObj = Get-ObjectPropertyValue -Object $health -Name "existing_installation" -Default $null
    $hasDesktopLiveDb = [bool](Get-ObjectPropertyValue -Object $existingInstallObj -Name "desktop_live_db" -Default $false)
    if ($hasDesktopLiveDb) { $current.journal.enrollment = "existing" }
    $current.journal.service = "verified"
    $current.stage = if ($current.journal.enrollment -eq "existing") { "verify_existing_enrollment" } else { "enrollment_pending" }
    $current.last_verified_at = Get-CutoverUtcNowIso
    $current.last_verified_summary = "Servidor de Blanco verificado. Compruebe el enrolamiento local."
    Write-CutoverState -WorkDir $WorkDir -State $current | Out-Null
    if ($current.journal.enrollment -ne "existing") { Start-Enrollment -DesktopSid $DesktopSid -Blanco }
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
    $existingInstall = Get-ObjectPropertyValue -Object $status -Name "existing_installation" -Default $null
    $desktopLiveDb = [bool](Get-ObjectPropertyValue -Object $existingInstall -Name "desktop_live_db" -Default $false)
    if ($state.journal.service -ne "verified") {
        if (-not $DryRun -and -not $ProbeOverridesPath) {
            $migrationWriter = Enter-CutoverWriter -WorkDir $WorkDir
            try {
                Complete-MasterSetup -WorkDir $WorkDir
            } finally {
                $migrationWriter.Dispose()
            }
        }
    } elseif (-not $desktopLiveDb) {
        if (-not $DryRun -and -not $ProbeOverridesPath) {
            $migrator = Join-Path (Join-Path $effectiveKitRoot "fdb-migrator-win32") "fdb-migrator.exe"
            Get-ImportEvidence -WorkDir $WorkDir -State $state -Migrator $migrator | Out-Null
            Start-Enrollment -DesktopSid $DesktopSid -Blanco
        }
    }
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

if ($storeInfo.role -eq "satellite") {
    Write-Host "Pendiente de corte final. Confirme su sucursal y solicite el código a Blanco."
if (-not $DryRun) { Start-Enrollment -DesktopSid $DesktopSid }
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
& $prepScript @prepParams -Mode Interactive -ResetDbUrl:$ResetDbUrl -NonInteractive:$NonInteractive -ConfirmNoPostFreezeSales:$ConfirmNoPostFreezeSales
if ((Read-CutoverState -WorkDir $WorkDir).apply_state -ne "completed") { exit 0 }
$migrationWriter = Enter-CutoverWriter -WorkDir $WorkDir
try {
    $current = Read-CutoverState -WorkDir $WorkDir
    if ($current.journal.database -ne "committed") { throw "Verifique la importación antes de configurar el servicio." }
    Complete-MasterSetup -WorkDir $WorkDir
} finally {
    $migrationWriter.Dispose()
}
