<#
.SYNOPSIS
    Diagnóstico estrictamente de solo lectura del estado de corte para Blanco y sucursales.
.DESCRIPTION
    Evalúa prerrequisitos por rol, identidad del kit, salud de Tailscale/PostgreSQL/respaldos,
    instalaciones existentes, interrupciones de Apply y paquetes USB de transferencia/retorno.
    NO crea carpetas, archivos ni llaves de registro.
    Compatible estrictamente con Windows PowerShell 5.1.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS",
    [string]$KitRoot = "",
    [string]$UsbRoot = "",
    [string]$StoreCode = "",
    [string]$OfflineInstallersDir = "",
    [string]$ProbeOverridesPath = "",
    [switch]$AsJson
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

. (Join-Path $PSScriptRoot "cutover-common.ps1")

function Get-OverrideBool {
    param($Overrides, [string]$Name, [bool]$Default)
    if ($null -eq $Overrides) { return $Default }
    $prop = $Overrides.PSObject.Properties[$Name]
    if ($null -eq $prop -or $null -eq $prop.Value) { return $Default }
    return [bool]$prop.Value
}

function Get-OverrideValue {
    param($Overrides, [string]$Name, $Default = $null)
    if ($null -eq $Overrides) { return $Default }
    $prop = $Overrides.PSObject.Properties[$Name]
    if ($null -eq $prop) { return $Default }
    return $prop.Value
}

function Get-ToolAvailable {
    param($Overrides, [string]$ToolName, [string[]]$CommandNames)
    $toolsMap = Get-OverrideValue -Overrides $Overrides -Name "tools" -Default $null
    if ($null -ne $toolsMap) {
        $prop = $toolsMap.PSObject.Properties[$ToolName]
        if ($null -ne $prop -and $null -ne $prop.Value) {
            return [bool]$prop.Value
        }
    }
    foreach ($cmd in $CommandNames) {
        if ($null -ne (Get-Command $cmd -ErrorAction SilentlyContinue)) {
            return $true
        }
    }
    return $false
}

function Test-LocalTcpPort {
    param([string]$TargetHost, [int]$Port, [int]$TimeoutMs = 800)
    $client = $null
    try {
        $client = New-Object System.Net.Sockets.TcpClient
        $iar = $client.BeginConnect($TargetHost, $Port, $null, $null)
        $connected = $iar.AsyncWaitHandle.WaitOne($TimeoutMs, $false)
        if (-not $connected) {
            return $false
        }
        $client.EndConnect($iar)
        return $true
    } catch {
        return $false
    } finally {
        if ($null -ne $client) {
            $client.Close()
        }
    }
}

function Test-HttpHealthOk {
    param([string]$Url, [int]$TimeoutSec = 3)
    if ([string]::IsNullOrWhiteSpace($Url)) { return $false }
    try {
        $resp = Invoke-WebRequest -Uri $Url -Method Get -TimeoutSec $TimeoutSec -UseBasicParsing -ErrorAction Stop
        return ($resp.StatusCode -ge 200 -and $resp.StatusCode -lt 300)
    } catch {
        return $false
    }
}

function Test-DirectoryLikelyWritableReadOnly {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) { return $false }
    try {
        $item = Get-Item -LiteralPath $Path -ErrorAction Stop
        if ($item.Attributes -band [System.IO.FileAttributes]::ReadOnly) {
            return $false
        }
        $acl = Get-Acl -LiteralPath $Path -ErrorAction Stop
        $current = [System.Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = New-Object System.Security.Principal.WindowsPrincipal($current)
        $writeMask = [System.Security.AccessControl.FileSystemRights]::Write -bor
                     [System.Security.AccessControl.FileSystemRights]::Modify -bor
                     [System.Security.AccessControl.FileSystemRights]::FullControl -bor
                     [System.Security.AccessControl.FileSystemRights]::WriteData -bor
                     [System.Security.AccessControl.FileSystemRights]::CreateFiles
        $hasAllow = $false
        foreach ($rule in $acl.Access) {
            $matchesIdentity = $false
            try {
                if ($current.User -and $rule.IdentityReference.Value -ieq $current.Name) {
                    $matchesIdentity = $true
                } else {
                    $sid = $rule.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier])
                    if ($current.User -and $sid.Value -eq $current.User.Value) {
                        $matchesIdentity = $true
                    } elseif ($principal.IsInRole($sid)) {
                        $matchesIdentity = $true
                    }
                }
            } catch {}
            if (-not $matchesIdentity) { continue }
            if (($rule.FileSystemRights -band $writeMask) -ne 0) {
                if ($rule.AccessControlType -eq [System.Security.AccessControl.AccessControlType]::Deny) {
                    return $false
                }
                if ($rule.AccessControlType -eq [System.Security.AccessControl.AccessControlType]::Allow) {
                    $hasAllow = $true
                }
            }
        }
        return $hasAllow
    } catch {
        return $false
    }
}

function Find-RemovableDrives {
    param($Overrides, [string]$ExplicitUsbRoot)
    $overrideDrives = Get-OverrideValue -Overrides $Overrides -Name "removable_drives" -Default $null
    if ($null -ne $overrideDrives) {
        $list = @()
        foreach ($d in $overrideDrives) {
            if (-not [string]::IsNullOrWhiteSpace([string]$d)) {
                $list += [string]$d
            }
        }
        if (-not [string]::IsNullOrWhiteSpace($ExplicitUsbRoot) -and ($list -notcontains $ExplicitUsbRoot)) {
            $list = @($ExplicitUsbRoot) + $list
        }
        return $list
    }

    $drives = @()
    if (-not [string]::IsNullOrWhiteSpace($ExplicitUsbRoot)) {
        $drives += $ExplicitUsbRoot
    }
    try {
        foreach ($di in [System.IO.DriveInfo]::GetDrives()) {
            if ($di.DriveType -eq [System.IO.DriveType]::Removable -and $di.IsReady) {
                $root = $di.RootDirectory.FullName
                if ($drives -notcontains $root) {
                    $drives += $root
                }
            }
        }
    } catch {}
    return $drives
}

function Find-FirstMatchingFile {
    param([string[]]$Dirs, [string[]]$Patterns)
    foreach ($dir in $Dirs) {
        if ([string]::IsNullOrWhiteSpace($dir) -or -not (Test-Path -LiteralPath $dir -PathType Container)) {
            continue
        }
        foreach ($pat in $Patterns) {
            $hit = Get-ChildItem -LiteralPath $dir -Filter $pat -File -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($null -ne $hit) {
                return $hit.FullName
            }
        }
    }
    return ""
}

function Test-Firebird13Bundle {
    param([string[]]$Dirs)
    $required = Get-Firebird13Files
    foreach ($dir in $Dirs) {
        if ([string]::IsNullOrWhiteSpace($dir) -or -not (Test-Path -LiteralPath $dir -PathType Container)) {
            continue
        }
        $missing = @()
        foreach ($rel in $required) {
            $candidate = Join-Path $dir $rel
            if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) {
                $missing += $rel
            }
        }
        if ($missing.Count -eq 0) {
            return [PSCustomObject][ordered]@{ ok = $true; dir = $dir; missing = @() }
        }
    }
    return [PSCustomObject][ordered]@{ ok = $false; dir = ""; missing = $required }
}

function Get-ManifestSummary {
    param([string]$ManifestPath, [string]$StoreKey, [string]$Kind)
    $capturedAt = ""
    $commitSha = ""
    $manifestSha = ""
    try {
        $manifestSha = Get-FileSha256Lower -Path $ManifestPath
        $parsed = Get-Content -LiteralPath $ManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $capturedAt = [string](Get-ObjectPropertyValue -Object $parsed -Name "captured_at" -Default "")
        $commitSha = [string](Get-ObjectPropertyValue -Object $parsed -Name "kit_commit_sha" -Default "")
    } catch {}
    return [PSCustomObject][ordered]@{
        store_code      = $StoreKey
        kind            = $Kind
        manifest_path   = $ManifestPath
        manifest_sha256 = $manifestSha
        captured_at     = $capturedAt
        kit_commit_sha  = $commitSha
    }
}

Add-PosCutoverToolPaths -WorkDir $WorkDir

$overrides = $null
if (-not [string]::IsNullOrWhiteSpace($ProbeOverridesPath)) {
    if (-not (Test-Path -LiteralPath $ProbeOverridesPath -PathType Leaf)) {
        throw "No se encontró el archivo ProbeOverridesPath: '$ProbeOverridesPath'"
    }
    $overrides = Get-Content -LiteralPath $ProbeOverridesPath -Raw -Encoding UTF8 | ConvertFrom-Json
}

$effectiveKitRoot = Resolve-ProductionKitRoot -ScriptDir $PSScriptRoot -ExplicitKitRoot $KitRoot
$state = Read-CutoverState -WorkDir $WorkDir
$kitInfo = Get-KitIdentity -KitRoot $effectiveKitRoot

$selectedStoreCode = ""
if (-not [string]::IsNullOrWhiteSpace($StoreCode)) {
    $selectedStoreCode = $StoreCode.Trim().ToLowerInvariant()
} elseif (-not [string]::IsNullOrWhiteSpace([string]$state.store_code)) {
    $selectedStoreCode = [string]$state.store_code
}

$storeSelected = $false
$storeInfo = $null
if (-not [string]::IsNullOrWhiteSpace($selectedStoreCode)) {
    $storeInfo = Get-StoreInfo -StoreCode $selectedStoreCode
    $storeSelected = $true
}

$storeRole = if ($storeSelected) { [string]$storeInfo.role } else { "" }
$isMaster = ($storeRole -eq "master")

$isWindowsOs = $false
$osBuildOk = $false
$is64Bit = $false
try {
    $osVer = [Environment]::OSVersion
    $isWindowsOs = ($osVer.Platform -eq [System.PlatformID]::Win32NT)
    $is64Bit = [Environment]::Is64BitOperatingSystem
    $osBuildOk = ($isWindowsOs -and $osVer.Version.Major -ge 10 -and $is64Bit)
} catch {
    $osBuildOk = $false
}
$windowsOk = Get-OverrideBool -Overrides $overrides -Name "windows_ok" -Default $osBuildOk

$detectedAdmin = $false
try {
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    $detectedAdmin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
} catch {}
$isAdmin = Get-OverrideBool -Overrides $overrides -Name "is_admin" -Default $detectedAdmin

$wingetDetected = ($null -ne (Get-Command winget.exe -ErrorAction SilentlyContinue))
$wingetAvailable = Get-OverrideBool -Overrides $overrides -Name "winget_available" -Default $wingetDetected

$tailscaleCliOk = Get-ToolAvailable -Overrides $overrides -ToolName "tailscale" -CommandNames @("tailscale.exe")
$detectedTsIp = ""
$detectedTsOk = $false
if ($tailscaleCliOk -and $null -eq (Get-OverrideValue -Overrides $overrides -Name "tailscale_ok" -Default $null)) {
    try {
        $ipOut = & tailscale.exe ip -4 2>$null | Select-Object -First 1
        if (-not [string]::IsNullOrWhiteSpace([string]$ipOut)) {
            $detectedTsIp = ([string]$ipOut).Trim()
            $detectedTsOk = $true
        }
    } catch {}
}
$tailscaleOk = Get-OverrideBool -Overrides $overrides -Name "tailscale_ok" -Default $detectedTsOk
$tailscaleIp = [string](Get-OverrideValue -Overrides $overrides -Name "tailscale_ip" -Default $detectedTsIp)

$wizardPath = Find-FirstMatchingFile -Dirs @(
    $effectiveKitRoot,
    (Join-Path $effectiveKitRoot "store-port-wizard"),
    (Join-Path $WorkDir "tools")
) -Patterns @("store-port-wizard.exe")

$installerPath = Find-FirstMatchingFile -Dirs @(
    (Join-Path $effectiveKitRoot "installer"),
    (Join-Path $effectiveKitRoot "installers")
) -Patterns @("*.exe", "*.msi")

$kitMetadataPath = Find-FirstMatchingFile -Dirs @($effectiveKitRoot) -Patterns @("kit-metadata.json")
$missingKitItems = @()
if ([string]::IsNullOrWhiteSpace($wizardPath)) { $missingKitItems += "store-port-wizard.exe" }
if ([string]::IsNullOrWhiteSpace($installerPath)) { $missingKitItems += "installer\*.exe|.msi" }
if ([string]::IsNullOrWhiteSpace($kitMetadataPath)) { $missingKitItems += "kit-metadata.json" }

$checks = [ordered]@{}
$checks["windows_x64"] = [ordered]@{
    status    = if ($windowsOk) { "ok" } else { "fail" }
    required  = $true
    detail_es = if ($windowsOk) { "Windows 10/11 de 64 bits compatible." } else { "Se requiere Windows 10 u 11 de 64 bits." }
}
$checks["is_admin"] = [ordered]@{
    status    = if ($isAdmin) { "ok" } else { "info" }
    required  = $false
    detail_es = if ($isAdmin) { "Sesión con privilegios de Administrador." } else { "Sesión estándar (se pedirá elevación solo si hace falta instalar)." }
}
$checks["winget"] = [ordered]@{
    status    = if ($wingetAvailable) { "ok" } else { "warn" }
    required  = $false
    detail_es = if ($wingetAvailable) { "winget disponible." } else { "winget no disponible (posible Windows LTSC); se verificarán instaladores offline aprobados." }
}
$checks["tailscale"] = [ordered]@{
    status    = if ($tailscaleOk) { "ok" } elseif ($tailscaleCliOk) { "warn" } else { "missing" }
    required  = $true
    detail_es = if ($tailscaleOk) { "Tailscale activo (IP: $tailscaleIp)." } elseif ($tailscaleCliOk) { "Tailscale instalado, falta iniciar sesión en la red privada." } else { "Falta Tailscale." }
    ip        = $tailscaleIp
}

$missingTools = @()
if (-not $tailscaleCliOk) { $missingTools += "tailscale" }

$pgPortOpen = $false
$pgHasLiveData = $false
$serviceExists = $false
$serviceRunning = $false
$localHealthOk = $false
$remoteHealthOk = $false
$backupHealth = $null

$desktopDbPath = ""
if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
    $desktopDbPath = Join-Path (Join-Path $env:LOCALAPPDATA "pos-desktop") "pos.db"
}
$desktopDbDetected = ((-not [string]::IsNullOrWhiteSpace($desktopDbPath)) -and (Test-Path -LiteralPath $desktopDbPath -PathType Leaf))
$desktopLiveDb = Get-OverrideBool -Overrides $overrides -Name "desktop_live_db" -Default $desktopDbDetected

$masterUrl = [string]$state.master_url
if ([string]::IsNullOrWhiteSpace($masterUrl) -and $isMaster -and -not [string]::IsNullOrWhiteSpace($tailscaleIp)) {
    $masterUrl = "http://${tailscaleIp}:8080"
}

if ($isMaster) {
    $psqlOk = Get-ToolAvailable -Overrides $overrides -ToolName "psql" -CommandNames @("psql.exe")
    $pgDumpOk = Get-ToolAvailable -Overrides $overrides -ToolName "pg_dump" -CommandNames @("pg_dump.exe")
    $pgRestoreOk = Get-ToolAvailable -Overrides $overrides -ToolName "pg_restore" -CommandNames @("pg_restore.exe")
    $zstdOk = Get-ToolAvailable -Overrides $overrides -ToolName "zstd" -CommandNames @("zstd.exe")
    $ageOk = Get-ToolAvailable -Overrides $overrides -ToolName "age" -CommandNames @("age.exe")
    $ageKeygenOk = Get-ToolAvailable -Overrides $overrides -ToolName "age-keygen" -CommandNames @("age-keygen.exe")

    if (-not $psqlOk -or -not $pgDumpOk -or -not $pgRestoreOk) { $missingTools += "postgresql" }
    if (-not $zstdOk) { $missingTools += "zstd" }
    if (-not $ageOk -or -not $ageKeygenOk) { $missingTools += "age" }

    $pgPortDetected = if ($null -eq (Get-OverrideValue -Overrides $overrides -Name "pg_port_open" -Default $null)) {
        Test-LocalTcpPort -TargetHost "127.0.0.1" -Port 5432
    } else {
        $false
    }
    $pgPortOpen = Get-OverrideBool -Overrides $overrides -Name "pg_port_open" -Default $pgPortDetected
    $pgHasLiveData = Get-OverrideBool -Overrides $overrides -Name "pg_has_live_data" -Default $false

    $gdriveCandidates = @("G:\My Drive\POS-Backups", "G:\Mi unidad\POS-Backups")
    $gdriveDetectedWritable = $false
    foreach ($gd in $gdriveCandidates) {
        if (Test-DirectoryLikelyWritableReadOnly -Path $gd) {
            $gdriveDetectedWritable = $true
            break
        }
    }
    $gdriveWritable = Get-OverrideBool -Overrides $overrides -Name "gdrive_writable" -Default $gdriveDetectedWritable

    $fbResult = Test-Firebird13Bundle -Dirs @(
        (Join-Path $effectiveKitRoot "fbembed"),
        (Join-Path $effectiveKitRoot "fdb-migrator-win32"),
        (Join-Path $WorkDir "fbembed"),
        (Join-Path $WorkDir "fdb-migrator-win32")
    )
    $masterServerExe = Find-FirstMatchingFile -Dirs @(
        $effectiveKitRoot,
        (Join-Path $WorkDir "bin"),
        (Join-Path $WorkDir "master-server")
    ) -Patterns @("master-server.exe")
    $fdbMigratorExe = Find-FirstMatchingFile -Dirs @(
        (Join-Path $effectiveKitRoot "fdb-migrator-win32"),
        $effectiveKitRoot,
        (Join-Path $WorkDir "tools"),
        (Join-Path $WorkDir "fdb-migrator-win32")
    ) -Patterns @("fdb-migrator.exe")

    if (-not $fbResult.ok) { $missingKitItems += "firebird-win32-13-files" }
    if ([string]::IsNullOrWhiteSpace($masterServerExe)) { $missingKitItems += "master-server.exe" }
    if ([string]::IsNullOrWhiteSpace($fdbMigratorExe)) { $missingKitItems += "fdb-migrator.exe" }

    $svcDetected = $null
    if (Get-Command Get-Service -ErrorAction SilentlyContinue) {
        $svcDetected = Get-Service -Name "PosMasterServer" -ErrorAction SilentlyContinue
    }
    $serviceExists = Get-OverrideBool -Overrides $overrides -Name "service_exists" -Default ($null -ne $svcDetected)
    $serviceRunning = Get-OverrideBool -Overrides $overrides -Name "service_running" -Default (($null -ne $svcDetected) -and ($svcDetected.Status -eq "Running"))

    $localHealthDetected = if ($serviceRunning -and $null -eq (Get-OverrideValue -Overrides $overrides -Name "local_health_ok" -Default $null)) {
        Test-HttpHealthOk -Url "http://127.0.0.1:8080/health"
    } else {
        $false
    }
    $localHealthOk = Get-OverrideBool -Overrides $overrides -Name "local_health_ok" -Default $localHealthDetected

    $remoteHealthUrl = if (-not [string]::IsNullOrWhiteSpace($masterUrl)) { ($masterUrl.TrimEnd('/') + "/health") } else { "" }
    $remoteHealthDetected = if ($serviceRunning -and -not [string]::IsNullOrWhiteSpace($remoteHealthUrl) -and $null -eq (Get-OverrideValue -Overrides $overrides -Name "remote_health_ok" -Default $null)) {
        Test-HttpHealthOk -Url $remoteHealthUrl
    } else {
        $false
    }
    $remoteHealthOk = Get-OverrideBool -Overrides $overrides -Name "remote_health_ok" -Default $remoteHealthDetected

    $taskDetectedExists = $false
    $taskDetectedLastResult = $null
    if (Get-Command Get-ScheduledTask -ErrorAction SilentlyContinue) {
        try {
            $task = Get-ScheduledTask -TaskName "PosMasterServer-DailyBackup" -ErrorAction SilentlyContinue
            if ($null -ne $task) {
                $taskDetectedExists = $true
                $taskInfo = Get-ScheduledTaskInfo -TaskName "PosMasterServer-DailyBackup" -ErrorAction SilentlyContinue
                if ($null -ne $taskInfo) {
                    $taskDetectedLastResult = [int]$taskInfo.LastTaskResult
                }
            }
        } catch {}
    }
    $backupTaskExists = Get-OverrideBool -Overrides $overrides -Name "backup_task_exists" -Default $taskDetectedExists
    $backupTaskLastResultRaw = Get-OverrideValue -Overrides $overrides -Name "backup_task_last_result" -Default $taskDetectedLastResult
    $backupTaskLastResult = if ($null -ne $backupTaskLastResultRaw) { [int]$backupTaskLastResultRaw } else { $null }
    $backupUserSignedIn = Get-OverrideBool -Overrides $overrides -Name "backup_user_signed_in" -Default $true

    $lastBackupStatus = Get-OverrideValue -Overrides $overrides -Name "last_backup_status" -Default $null
    if ($null -eq $lastBackupStatus) {
        $lbsPath = Join-Path (Join-Path $WorkDir "backups") "last-backup-status.json"
        if (Test-Path -LiteralPath $lbsPath -PathType Leaf) {
            try {
                $lastBackupStatus = Get-Content -LiteralPath $lbsPath -Raw -Encoding UTF8 | ConvertFrom-Json
            } catch {}
        }
    }

    $backupStatusCode = "pending"
    $lbsReason = ""
    $lbsOk = $null
    if ($null -ne $lastBackupStatus) {
        $lbsStatus = [string](Get-ObjectPropertyValue -Object $lastBackupStatus -Name "status" -Default "")
        $lbsReason = [string](Get-ObjectPropertyValue -Object $lastBackupStatus -Name "reason" -Default "")
        $lbsErr = [string](Get-ObjectPropertyValue -Object $lastBackupStatus -Name "error" -Default "")
        if ([string]::IsNullOrWhiteSpace($lbsReason)) { $lbsReason = $lbsErr }
        $okVal = Get-ObjectPropertyValue -Object $lastBackupStatus -Name "ok" -Default $null
        if ($null -ne $okVal) { $lbsOk = [bool]$okVal }
        elseif ($lbsStatus -ieq "ok" -or $lbsStatus -ieq "success") { $lbsOk = $true }
        elseif ($lbsStatus -ieq "failed" -or $lbsStatus -ieq "error") { $lbsOk = $false }
    }

    $signedOutDetected = ((-not $backupUserSignedIn) -or ($lbsReason -match '(?i)signed[_\s-]?out|sesi[oó]n\s+cerrada|drive.*not.*available|no\s+session'))
    $backupFailedDetected = (($null -ne $backupTaskLastResult -and $backupTaskLastResult -ne 0) -or ($lbsOk -eq $false))
    if ($backupTaskExists -and $signedOutDetected) {
        $backupStatusCode = "missed_user_signed_out"
    } elseif ($backupFailedDetected) {
        $backupStatusCode = "failed"
    } elseif ($backupTaskExists -and $lbsOk -eq $true -and ($null -eq $backupTaskLastResult -or $backupTaskLastResult -eq 0)) {
        $backupStatusCode = "ok"
    } elseif ($backupTaskExists) {
        $backupStatusCode = "configured"
    }

    $checks["postgresql_tools"] = [ordered]@{
        status    = if ($psqlOk -and $pgDumpOk -and $pgRestoreOk) { "ok" } else { "missing" }
        required  = $true
        detail_es = if ($psqlOk -and $pgDumpOk -and $pgRestoreOk) { "PostgreSQL CLI listo (psql, pg_dump, pg_restore)." } else { "Faltan herramientas de PostgreSQL 16/18 (psql, pg_dump, pg_restore)." }
    }
    $checks["postgresql_port"] = [ordered]@{
        status    = if ($pgPortOpen) { "ok" } else { "warn" }
        required  = $true
        detail_es = if ($pgPortOpen) { "PostgreSQL local escuchando en TCP 5432." } else { "PostgreSQL local no responde en TCP 5432." }
    }
    $checks["zstd"] = [ordered]@{
        status    = if ($zstdOk) { "ok" } else { "missing" }
        required  = $true
        detail_es = if ($zstdOk) { "zstd disponible." } else { "Falta zstd." }
    }
    $checks["age"] = [ordered]@{
        status    = if ($ageOk -and $ageKeygenOk) { "ok" } else { "missing" }
        required  = $true
        detail_es = if ($ageOk -and $ageKeygenOk) { "age y age-keygen disponibles." } else { "Falta age o age-keygen." }
    }
    $checks["gdrive_backups"] = [ordered]@{
        status    = if ($gdriveWritable) { "ok" } else { "warn" }
        required  = $false
        detail_es = if ($gdriveWritable) { "Carpeta POS-Backups en Google Drive disponible y con permiso de escritura." } else { "No se detectó carpeta POS-Backups escribible en Google Drive." }
    }
    $checks["firebird_bundle"] = [ordered]@{
        status    = if ($fbResult.ok) { "ok" } else { "missing" }
        required  = $true
        detail_es = if ($fbResult.ok) { "Paquete Firebird Win32 de 13 archivos completo." } else { "Falta el paquete Firebird Win32 de 13 archivos." }
    }
    $checks["master_binaries"] = [ordered]@{
        status    = if (-not [string]::IsNullOrWhiteSpace($masterServerExe) -and -not [string]::IsNullOrWhiteSpace($fdbMigratorExe)) { "ok" } else { "missing" }
        required  = $true
        detail_es = if (-not [string]::IsNullOrWhiteSpace($masterServerExe) -and -not [string]::IsNullOrWhiteSpace($fdbMigratorExe)) { "master-server.exe y fdb-migrator.exe presentes." } else { "Faltan master-server.exe o fdb-migrator.exe en el kit." }
    }
    $checks["master_service"] = [ordered]@{
        status    = if ($serviceExists -and $serviceRunning -and $localHealthOk) { "ok" } elseif ($serviceExists) { "warn" } else { "missing" }
        required  = $false
        detail_es = if ($serviceExists -and $serviceRunning -and $localHealthOk) { "PosMasterServer activo y saludable." } elseif ($serviceExists) { "PosMasterServer existe pero requiere verificación de salud." } else { "PosMasterServer aún no está instalado." }
    }

    $backupHealth = [ordered]@{
        status                        = $backupStatusCode
        task_exists                   = $backupTaskExists
        task_last_result              = $backupTaskLastResult
        user_signed_in                = $backupUserSignedIn
        gdrive_writable               = $gdriveWritable
        last_backup_status            = $lastBackupStatus
        offline_key_custody_confirmed = [bool]$state.offline_key_custody_confirmed
    }
}

$checks["kit_files"] = [ordered]@{
    status    = if ($missingKitItems.Count -eq 0) { "ok" } else { "missing" }
    required  = $true
    detail_es = if ($missingKitItems.Count -eq 0) { "Archivos del kit completos." } else { "Faltan archivos del kit: $($missingKitItems -join ', ')." }
    missing   = $missingKitItems
}

$offlineCoverage = @()
$uncoveredMissingTools = @()
if ($missingTools.Count -gt 0 -and -not $wingetAvailable) {
    $overrideInstallers = Get-OverrideValue -Overrides $overrides -Name "offline_installers" -Default $null
    if ($null -ne $overrideInstallers) {
        $coveredSet = @()
        foreach ($item in $overrideInstallers) {
            if ($item -is [string]) {
                if (-not [string]::IsNullOrWhiteSpace($item)) {
                    $coveredSet += $item.Trim().ToLowerInvariant()
                }
            } elseif ($null -ne $item) {
                $toolVal = [string](Get-ObjectPropertyValue -Object $item -Name "tool" -Default "")
                if (-not [string]::IsNullOrWhiteSpace($toolVal)) {
                    $coveredSet += $toolVal.Trim().ToLowerInvariant()
                }
            }
        }
        foreach ($entry in (Get-ApprovedOfflineInstallerCatalog)) {
            if ($missingTools -notcontains $entry.tool) { continue }
            $isCovered = ($coveredSet -contains $entry.tool.ToLowerInvariant())
            $offlineCoverage += [PSCustomObject][ordered]@{
                tool           = $entry.tool
                label_es       = $entry.label_es
                suggested_file = $entry.suggested_file
                found          = $isCovered
                path           = ""
            }
            if (-not $isCovered) {
                $uncoveredMissingTools += $entry
            }
        }
    } else {
        $offlineCoverage = @(Get-OfflineInstallers -KitRoot $effectiveKitRoot -OfflineInstallersDir $OfflineInstallersDir -MissingTools $missingTools)
        foreach ($entry in $offlineCoverage) {
            if (-not $entry.found) {
                $uncoveredMissingTools += $entry
            }
        }
    }
}

$removableDrives = @(Find-RemovableDrives -Overrides $overrides -ExplicitUsbRoot $UsbRoot)
$scanRoots = @($removableDrives)
if ((Test-Path -LiteralPath $WorkDir -PathType Container) -and ($scanRoots -notcontains $WorkDir)) {
    $scanRoots += $WorkDir
}
if (-not [string]::IsNullOrWhiteSpace($effectiveKitRoot) -and (Test-Path -LiteralPath $effectiveKitRoot -PathType Container) -and ($scanRoots -notcontains $effectiveKitRoot)) {
    $scanRoots += $effectiveKitRoot
}

$transferPackages = [ordered]@{}
$returnPackages = [ordered]@{}
foreach ($st in (Get-AllStores)) {
    $tFound = $null
    $rFound = $null
    foreach ($root in $scanRoots) {
        $tCandidate = Join-Path (Join-Path (Join-Path $root "transfer") $st.code) "transfer-manifest.json"
        if ($null -eq $tFound -and (Test-Path -LiteralPath $tCandidate -PathType Leaf)) {
            $tFound = Get-ManifestSummary -ManifestPath $tCandidate -StoreKey $st.code -Kind "transfer"
        }
        $rCandidate = Join-Path (Join-Path (Join-Path $root "usb-bundles") $st.code) "return-package-manifest.json"
        if ($null -eq $rFound -and (Test-Path -LiteralPath $rCandidate -PathType Leaf)) {
            $rFound = Get-ManifestSummary -ManifestPath $rCandidate -StoreKey $st.code -Kind "return"
        }
    }
    $transferPackages[$st.code] = $tFound
    $returnPackages[$st.code] = $rFound
}

$allThreeTransfers = (
    ($null -ne $transferPackages["master"]) -and
    ($null -ne $transferPackages["store2"]) -and
    ($null -ne $transferPackages["store3"])
)
$matchingReturnPackage = if ($storeSelected) { $returnPackages[$storeInfo.code] } else { $null }

$ownCompletedInstall = (
    ([string]$state.apply_state -eq "completed") -and
    $storeSelected -and
    ([string]$state.store_code -eq [string]$storeInfo.code)
)
$existingLiveDetected = (
    ($serviceExists -or $pgHasLiveData -or $desktopLiveDb) -and
    (-not $ownCompletedInstall)
)

$blocker = $null
$evidence = $null
$needsRecovery = ($state.apply_state -in @("started","interrupted") -or
    ($state.apply_state -eq "completed" -and $state.approval_manifest_sha256 -and $state.journal.service -ne "verified"))
$recoveryError = "Confirme el equipo de Blanco y su plan aprobado con soporte."
if ($needsRecovery -and $isMaster) {
    . (Join-Path $PSScriptRoot "secret-store.ps1")
    # Only the selected production kit may supply an executable for the protected URL.
    $fdbMigratorExe = Join-Path $effectiveKitRoot "fdb-migrator-win32/fdb-migrator.exe"
    try {
        $evidence = Get-ImportEvidence -WorkDir $WorkDir -State $state -Migrator $fdbMigratorExe
    } catch {
        $recoveryError = $_.Exception.Message
    }
}
if ($needsRecovery -and $null -eq $evidence) {
    $blocker = [ordered]@{
        code       = "APPLY_INTERRUPTED"
        severity   = "critical"
        message_es = $recoveryError
        details    = [ordered]@{ apply_started_at = [string]$state.apply_started_at }
    }
} elseif (-not $windowsOk) {
    $blocker = [ordered]@{
        code       = "WINDOWS_UNSUPPORTED"
        severity   = "critical"
        message_es = "Este equipo no cumple el requisito de Windows 10 u 11 de 64 bits."
        details    = @{}
    }
} elseif ($missingTools.Count -gt 0 -and -not $wingetAvailable -and $uncoveredMissingTools.Count -gt 0) {
    $itemsText = @()
    foreach ($u in $uncoveredMissingTools) {
        $itemsText += "$($u.label_es) [$($u.suggested_file)]"
    }
    $blocker = [ordered]@{
        code       = "MISSING_DEPS_NO_WINGET"
        severity   = "blocking"
        message_es = "Faltan herramientas y este equipo no tiene winget. Copie los instaladores offline aprobados: $($itemsText -join '; ')."
        details    = [ordered]@{
            missing_tools        = $missingTools
            uncovered_tools      = @($uncoveredMissingTools | ForEach-Object { $_.tool })
            approved_installers  = @($uncoveredMissingTools | ForEach-Object { [ordered]@{ tool = $_.tool; label_es = $_.label_es; suggested_file = $_.suggested_file } })
        }
    }
} elseif ($existingLiveDetected -and $null -eq $evidence) {
    $blocker = [ordered]@{
        code       = "EXISTING_LIVE_INSTALL"
        severity   = "blocking"
        message_es = "Se detectó una instalación o base de datos activa previa. No se sobrescribirán archivos ni servicios automáticamente."
        details    = [ordered]@{
            service_exists   = $serviceExists
            pg_has_live_data = $pgHasLiveData
            desktop_live_db  = $desktopLiveDb
        }
    }
} elseif ($missingKitItems.Count -gt 0) {
    $blocker = [ordered]@{
        code       = "MISSING_KIT_FILES"
        severity   = "blocking"
        message_es = "Faltan archivos requeridos en el kit: $($missingKitItems -join ', ')."
        details    = [ordered]@{ missing_files = $missingKitItems }
    }
} elseif ($isMaster -and $null -ne $backupHealth -and $backupHealth.status -eq "missed_user_signed_out") {
    $blocker = [ordered]@{
        code       = "BACKUP_MISSED_USER_SIGNED_OUT"
        severity   = "warning"
        message_es = "El respaldo diario no pudo acceder a Google Drive porque el usuario de Drive no tiene sesión iniciada."
        details    = [ordered]@{ task_last_result = $backupHealth.task_last_result }
    }
} elseif ($isMaster -and $null -ne $backupHealth -and $backupHealth.status -eq "failed") {
    $blocker = [ordered]@{
        code       = "BACKUP_FAILED"
        severity   = "warning"
        message_es = "El último respaldo automático falló. Revise la configuración y ejecute una verificación antes de abrir."
        details    = [ordered]@{ task_last_result = $backupHealth.task_last_result }
    }
} elseif ($isMaster -and $serviceExists -and (-not $serviceRunning -or -not $localHealthOk -or (-not [string]::IsNullOrWhiteSpace($masterUrl) -and -not $remoteHealthOk))) {
    $blocker = [ordered]@{
        code       = "MASTER_UNHEALTHY"
        severity   = "warning"
        message_es = "El servicio PosMasterServer está instalado pero no responde correctamente en las verificaciones de salud."
        details    = [ordered]@{
            service_running  = $serviceRunning
            local_health_ok  = $localHealthOk
            remote_health_ok = $remoteHealthOk
        }
    }
} elseif ($missingTools.Count -gt 0) {
    $blocker = [ordered]@{
        code       = "MISSING_DEPS"
        severity   = "blocking"
        message_es = "Faltan herramientas requeridas: $($missingTools -join ', ')."
        details    = [ordered]@{ missing_tools = $missingTools }
    }
} elseif (-not $tailscaleOk) {
    $blocker = [ordered]@{
        code       = "TAILSCALE_NOT_READY"
        severity   = "blocking"
        message_es = "Tailscale aún no está conectado a la red privada. Inicie sesión en Tailscale."
        details    = @{}
    }
}

$stage = "select_store"
$nextAction = [ordered]@{
    id                 = "select_store"
    title_es           = "Elegir tienda"
    description_es     = "Seleccione Blanco, Gómez Palacio o Carranza una sola vez."
    requires_elevation = $false
    requires_owner     = $false
}

if ($null -ne $blocker) {
    switch ($blocker.code) {
        "APPLY_INTERRUPTED" {
            $stage = "verify_import"
            $nextAction = [ordered]@{ id = "reconcile_interrupted_apply"; title_es = "Reconciliar corte interrumpido"; description_es = "Conserve los archivos originales y solicite a soporte verificar el plan y el comprobante de PostgreSQL."; requires_elevation = $false; requires_owner = $true }
        }
        "WINDOWS_UNSUPPORTED" {
            $stage = "blocked_windows"
            $nextAction = [ordered]@{ id = "use_supported_windows"; title_es = "Usar Windows 10/11 x64"; description_es = "Ejecute el asistente en una PC con Windows 10 u 11 de 64 bits."; requires_elevation = $false; requires_owner = $false }
        }
        "MISSING_DEPS_NO_WINGET" {
            $stage = "install_deps"
            $nextAction = [ordered]@{ id = "supply_offline_installers"; title_es = "Agregar instaladores offline"; description_es = "Copie los instaladores aprobados indicados en la carpeta offline-installers y vuelva a abrir."; requires_elevation = $true; requires_owner = $false }
        }
        "EXISTING_LIVE_INSTALL" {
            $stage = "existing_install"
            $nextAction = [ordered]@{ id = "review_existing_install"; title_es = "Revisar instalación existente"; description_es = "Confirme si esta PC ya está en operación antes de tocar archivos o servicios."; requires_elevation = $false; requires_owner = $true }
        }
        "MISSING_KIT_FILES" {
            $stage = "missing_kit"
            $nextAction = [ordered]@{ id = "restore_kit_files"; title_es = "Completar archivos del kit"; description_es = "Vuelva a extraer POS-Production-Kit.zip completo."; requires_elevation = $false; requires_owner = $false }
        }
        "BACKUP_MISSED_USER_SIGNED_OUT" {
            $stage = "verify_backup"
            $nextAction = [ordered]@{ id = "signin_drive_user"; title_es = "Iniciar sesión en usuario de Google Drive"; description_es = "Inicie sesión en la cuenta de Google Drive y ejecute verificación de respaldo."; requires_elevation = $false; requires_owner = $false }
        }
        "BACKUP_FAILED" {
            $stage = "verify_backup"
            $nextAction = [ordered]@{ id = "repair_backup"; title_es = "Corregir respaldo diario"; description_es = "Revise el error del respaldo y confirme una copia verificada."; requires_elevation = $true; requires_owner = $false }
        }
        "MASTER_UNHEALTHY" {
            $stage = "setup_master"
            $nextAction = [ordered]@{ id = "check_master_service"; title_es = "Verificar servicio PosMasterServer"; description_es = "Compruebe el servicio y la conectividad local y por Tailscale."; requires_elevation = $true; requires_owner = $false }
        }
        "MISSING_DEPS" {
            $stage = "install_deps"
            $nextAction = [ordered]@{ id = "install_missing_deps"; title_es = "Instalar herramientas faltantes"; description_es = "Autorice la instalación resumida para este rol."; requires_elevation = $true; requires_owner = $false }
        }
        "TAILSCALE_NOT_READY" {
            $stage = "connect_tailscale"
            $nextAction = [ordered]@{ id = "signin_tailscale"; title_es = "Conectar Tailscale"; description_es = "Inicie sesión en Tailscale en esta PC."; requires_elevation = $false; requires_owner = $false }
        }
    }
} elseif ($null -ne $evidence) {
    $stage = "resume_master"
    $nextAction = [ordered]@{
        id = "resume_master"
        title_es = "Continuar configuración de Blanco"
        description_es = "PostgreSQL y las tres tiendas coinciden con el plan aprobado. Confirme el respaldo y los pasos pendientes."
        requires_elevation = $true
        requires_owner = $true
    }
} elseif ($storeSelected) {
    if ($null -ne $matchingReturnPackage) {
        $allReady = ($isMaster -and $null -ne $backupHealth -and $backupHealth.status -eq "ok" -and [bool]$state.offline_key_custody_confirmed -and $allThreeTransfers)
        if ($allReady) {
            $stage = "ready_to_open"
            $nextAction = [ordered]@{ id = "open_pos"; title_es = "Listo para abrir"; description_es = "El dueño puede autorizar el inicio de ventas."; requires_elevation = $false; requires_owner = $true }
        } else {
            $stage = "return_package_ready"
            $nextAction = [ordered]@{ id = "apply_return_package"; title_es = "Aplicar paquete de retorno"; description_es = "Instale y verifique el paquete correspondiente a $($storeInfo.name)."; requires_elevation = $false; requires_owner = $false }
        }
    } elseif ($isMaster) {
        if (-not $allThreeTransfers) {
            $stage = "waiting_for_transfer"
            $nextAction = [ordered]@{ id = "collect_store_transfers"; title_es = "Esperando paquetes de las 3 tiendas"; description_es = "Reúna los paquetes de Blanco, Gómez Palacio y Carranza en la USB."; requires_elevation = $false; requires_owner = $false }
        } elseif ([string]$state.apply_state -ne "completed") {
            $stage = "review_migration"
            $nextAction = [ordered]@{ id = "inspect_and_approve"; title_es = "Revisar y aprobar migración"; description_es = "Inspeccione las 3 tiendas, confirme que no hay ventas posteriores al cierre y apruebe una vez."; requires_elevation = $true; requires_owner = $true }
        } elseif (-not $serviceExists -or -not $serviceRunning -or -not $localHealthOk) {
            $stage = "setup_master"
            $nextAction = [ordered]@{ id = "setup_master_service"; title_es = "Configurar servidor Master"; description_es = "Instale el servicio PosMasterServer y verifique salud."; requires_elevation = $true; requires_owner = $false }
        } else {
            $stage = "verify_backup"
            $nextAction = [ordered]@{ id = "verify_backup_and_custody"; title_es = "Verificar respaldo y custodia de llave"; description_es = "Confirme el respaldo cifrado y la custodia offline de la llave age."; requires_elevation = $false; requires_owner = $true }
        }
    } else {
        $ownTransfer = $transferPackages[$storeInfo.code]
        if ($null -eq $ownTransfer) {
            $stage = "capture_hardware"
            $nextAction = [ordered]@{ id = "capture_and_export"; title_es = "Capturar equipo y preparar USB"; description_es = "Ejecute la captura de hardware y genere el paquete de transferencia para Blanco."; requires_elevation = $false; requires_owner = $false }
        } else {
            $stage = "waiting_for_return"
            $nextAction = [ordered]@{ id = "take_usb_to_blanco"; title_es = "Lleva esta USB a Blanco"; description_es = "El paquete de $($storeInfo.name) está listo. Llévelo a Blanco y espere el paquete de retorno."; requires_elevation = $false; requires_owner = $false }
        }
    }
}

$output = [ordered]@{
    schema_version        = 1
    store                 = [ordered]@{
        selected         = $storeSelected
        code             = if ($storeSelected) { [string]$storeInfo.code } else { "" }
        name             = if ($storeSelected) { [string]$storeInfo.name } else { "" }
        role             = if ($storeSelected) { [string]$storeInfo.role } else { "" }
        sqlite_file      = if ($storeSelected) { [string]$storeInfo.sqlite_file } else { "" }
        credentials_file = if ($storeSelected) { [string]$storeInfo.credentials_file } else { "" }
    }
    build                 = [ordered]@{
        kit_root       = $kitInfo.kit_root
        kit_commit_sha = $kitInfo.kit_commit_sha
        kit_tag        = $kitInfo.kit_tag
        kit_sha256     = $kitInfo.kit_sha256
        version        = $kitInfo.version
    }
    import_evidence       = $evidence
    journal               = $state.journal
    stage                 = $stage
    checks                = $checks
    blocker               = $blocker
    next_action           = $nextAction
    existing_installation = [ordered]@{
        detected         = $existingLiveDetected
        apply_state      = [string]$state.apply_state
        service_exists   = $serviceExists
        pg_has_live_data = $pgHasLiveData
        desktop_live_db  = $desktopLiveDb
    }
    last_verified_result  = [ordered]@{
        at      = [string]$state.last_verified_at
        summary = [string]$state.last_verified_summary
    }
    backup_health         = $backupHealth
    hardware_checks       = [ordered]@{
        scanner = [string]$state.hardware_checks.scanner
        receipt = [string]$state.hardware_checks.receipt
        drawer  = [string]$state.hardware_checks.drawer
    }
    transfer_summary      = [ordered]@{
        removable_drives          = $removableDrives
        transfer_packages         = $transferPackages
        return_packages           = $returnPackages
        matching_return_package   = $matchingReturnPackage
        all_three_transfers_found = $allThreeTransfers
    }
}

$json = $output | ConvertTo-Json -Depth 10
Assert-NoSecretLeak -Text $json -Context "cutover-status"

if ($AsJson) {
    Write-Output $json
    exit 0
}

Write-Host "=== Estado del Corte POS ===" -ForegroundColor Cyan
if ($storeSelected) {
    Write-Host ("Tienda            : {0} ({1}, rol: {2})" -f $storeInfo.name, $storeInfo.code, $storeInfo.role)
} else {
    Write-Host "Tienda            : (sin elegir)"
}
if (-not [string]::IsNullOrWhiteSpace($kitInfo.kit_tag) -or -not [string]::IsNullOrWhiteSpace($kitInfo.kit_commit_sha)) {
    Write-Host ("Versión del kit   : {0} ({1})" -f $kitInfo.kit_tag, $kitInfo.kit_commit_sha)
}
Write-Host ("Etapa             : {0}" -f $stage)
if (-not [string]::IsNullOrWhiteSpace([string]$state.last_verified_summary)) {
    Write-Host ("Último verificado : {0} ({1})" -f $state.last_verified_summary, $state.last_verified_at)
}
if ($null -ne $blocker) {
    Write-Host ("Bloqueo [{0}]     : {1}" -f $blocker.code, $blocker.message_es) -ForegroundColor Yellow
}
Write-Host ("Siguiente acción  : {0} - {1}" -f $nextAction.title_es, $nextAction.description_es) -ForegroundColor Green
exit 0
