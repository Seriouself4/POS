<#
.SYNOPSIS
Admin-only maintenance script to upgrade master-server.exe safely while preserving
the existing PosMasterServer service identity, BinaryPathName, REG_MULTI_SZ Environment,
DPAPI/age keys, and scheduled backup tasks.
#>
[CmdletBinding()]
param(
    [string]$KitPath = "",
    [string]$MasterDir = "C:\POS\master-server",
    [string]$ServiceName = "PosMasterServer",
    [string]$BackupScript = "",
    [string]$BackupStatusPath = "",
    [string]$BackupDir = "C:\POS\backups",
    [int]$MaxBackupAgeHours = 24,
    [string]$LocalHealthUrl = "http://127.0.0.1:8080",
    [int]$MinCompatibleSchemaVersion = 0,
    [switch]$AllowIncompatibleSchema,
    [switch]$DryRun,
    [switch]$TestMode,
    [switch]$NonInteractive,
    [switch]$StatusJson
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

function Get-PropValue {
    param(
        $Object,
        [Parameter(Mandatory = $true)][string]$Name,
        $Default = $null
    )
    if ($null -eq $Object) { return $Default }
    if ($Object -is [System.Collections.IDictionary]) {
        if ($Object.Contains($Name) -and $null -ne $Object[$Name]) {
            return $Object[$Name]
        }
        return $Default
    }
    $match = $Object.PSObject.Properties.Match($Name)
    if ($match.Count -gt 0 -and $null -ne $match[0].Value) {
        return $match[0].Value
    }
    return $Default
}

function Write-Result {
    param([Parameter(Mandatory = $true)]$Result)
    if ($StatusJson) {
        $Result | ConvertTo-Json -Depth 6 -Compress
    } else {
        Write-Host ("Estado          : {0}" -f $Result.status)
        Write-Host ("Servicio        : {0}" -f $Result.service_name)
        if (-not [string]::IsNullOrWhiteSpace($Result.backup_gate)) {
            Write-Host ("Respaldo previo : {0}" -f $Result.backup_gate)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.schema_check)) {
            Write-Host ("Compatibilidad  : {0}" -f $Result.schema_check)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.preservation_plan)) {
            Write-Host ("Preservacion    : {0}" -f $Result.preservation_plan)
        }
        if ($Result.rolled_back) {
            Write-Host "Rollback        : Ejecutado (binario anterior restaurado)." -ForegroundColor Yellow
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.message)) {
            Write-Host ("Detalle         : {0}" -f $Result.message)
        }
    }
}

function Get-FileSha256Lower {
    param([Parameter(Mandatory = $true)][string]$Path)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $hashBytes = $sha.ComputeHash($stream)
        return ([System.BitConverter]::ToString($hashBytes)).Replace("-", "").ToLowerInvariant()
    } finally {
        $stream.Dispose()
        $sha.Dispose()
    }
}

function Read-JsonFile {
    param([Parameter(Mandatory = $true)][string]$Path)
    $text = [System.IO.File]::ReadAllText($Path, [System.Text.UTF8Encoding]::new($false))
    return ($text | ConvertFrom-Json)
}

function Expand-KitZipSafely {
    param(
        [Parameter(Mandatory = $true)][string]$ZipPath,
        [Parameter(Mandatory = $true)][string]$DestinationDir
    )
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    New-Item -ItemType Directory -Force -Path $DestinationDir | Out-Null
    $destFull = [System.IO.Path]::GetFullPath($DestinationDir)
    if (-not $destFull.EndsWith([System.IO.Path]::DirectorySeparatorChar.ToString())) {
        $destFull = $destFull + [System.IO.Path]::DirectorySeparatorChar
    }
    $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($entry in $archive.Entries) {
            if ([string]::IsNullOrEmpty($entry.FullName)) { continue }
            $normalized = $entry.FullName.Replace('/', [System.IO.Path]::DirectorySeparatorChar)
            $targetPath = [System.IO.Path]::GetFullPath((Join-Path -Path $destFull -ChildPath $normalized))
            if (-not $targetPath.StartsWith($destFull, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw "El archivo ZIP contiene una ruta insegura: '$($entry.FullName)'."
            }
            if ($entry.FullName.EndsWith("/") -or $entry.FullName.EndsWith("\")) {
                New-Item -ItemType Directory -Force -Path $targetPath | Out-Null
                continue
            }
            $parentDir = Split-Path -Parent $targetPath
            if (-not (Test-Path -LiteralPath $parentDir -PathType Container)) {
                New-Item -ItemType Directory -Force -Path $parentDir | Out-Null
            }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $targetPath, $true)
        }
    } finally {
        $archive.Dispose()
    }
}

function Resolve-KitRoot {
    param([Parameter(Mandatory = $true)][string]$Dir)
    if ((Test-Path -LiteralPath (Join-Path -Path $Dir -ChildPath "kit-metadata.json") -PathType Leaf) -or
        (Test-Path -LiteralPath (Join-Path -Path $Dir -ChildPath "master-server.exe") -PathType Leaf) -or
        (Test-Path -LiteralPath (Join-Path -Path $Dir -ChildPath "master") -PathType Container) -or
        (Test-Path -LiteralPath (Join-Path -Path $Dir -ChildPath "server") -PathType Container)) {
        return $Dir
    }
    $subDirs = @(Get-ChildItem -LiteralPath $Dir -Directory -ErrorAction SilentlyContinue)
    if ($subDirs.Count -eq 1) {
        return $subDirs[0].FullName
    }
    return $Dir
}

function Get-KitMasterExePath {
    param([Parameter(Mandatory = $true)][string]$KitRoot)
    $candidates = @(
        (Join-Path -Path $KitRoot -ChildPath "master-server.exe"),
        (Join-Path -Path (Join-Path -Path $KitRoot -ChildPath "master") -ChildPath "master-server.exe"),
        (Join-Path -Path (Join-Path -Path $KitRoot -ChildPath "server") -ChildPath "master-server.exe")
    )
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c -PathType Leaf) { return $c }
    }
    return ""
}

function Test-Administrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Resolve-BackupScriptPath {
    param(
        [string]$ExplicitPath,
        [Parameter(Mandatory = $true)][string]$MasterBaseDir,
        [Parameter(Mandatory = $true)][string]$KitRoot
    )
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        return $ExplicitPath
    }
    $candidates = @(
        (Join-Path -Path (Join-Path -Path $MasterBaseDir -ChildPath "scripts") -ChildPath "backup.ps1"),
        (Join-Path -Path (Join-Path -Path $KitRoot -ChildPath "scripts") -ChildPath "backup.ps1")
    )
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c -PathType Leaf) { return $c }
    }
    return ""
}

function Test-VerifiedBackupReceipt {
    param(
        [string]$ReceiptPath,
        [string]$SearchDir,
        [int]$MaxAgeHours
    )
    $cutoff = [DateTime]::UtcNow.AddHours(-1 * [Math]::Abs($MaxAgeHours))
    $candidates = New-Object System.Collections.Generic.List[string]
    if (-not [string]::IsNullOrWhiteSpace($ReceiptPath)) {
        $candidates.Add($ReceiptPath)
    } elseif (-not [string]::IsNullOrWhiteSpace($SearchDir) -and (Test-Path -LiteralPath $SearchDir -PathType Container)) {
        foreach ($name in @("last-backup-status.json", "backup-status.json", "status.json", "last-backup.json")) {
            $p = Join-Path -Path $SearchDir -ChildPath $name
            if (Test-Path -LiteralPath $p -PathType Leaf) {
                $candidates.Add($p)
            }
        }
    }

    foreach ($path in $candidates) {
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { continue }
        try {
            $doc = Read-JsonFile -Path $path
            $status = ([string](Get-PropValue -Object $doc -Name "status" -Default "")).Trim().ToLowerInvariant()
            $verified = [bool](Get-PropValue -Object $doc -Name "verified" -Default $false)
            $tsRaw = ([string](Get-PropValue -Object $doc -Name "created_at" -Default "")).Trim()
            if ([string]::IsNullOrWhiteSpace($tsRaw)) {
                $tsRaw = ([string](Get-PropValue -Object $doc -Name "completed_at" -Default "")).Trim()
            }
            if ([string]::IsNullOrWhiteSpace($tsRaw)) {
                $tsRaw = ([string](Get-PropValue -Object $doc -Name "timestamp" -Default "")).Trim()
            }
            $tsOk = $false
            if (-not [string]::IsNullOrWhiteSpace($tsRaw)) {
                $parsedTs = [DateTimeOffset]::Parse($tsRaw).UtcDateTime
                $tsOk = ($parsedTs -ge $cutoff)
            } else {
                $tsOk = ((Get-Item -LiteralPath $path).LastWriteTimeUtc -ge $cutoff)
            }
            if (($verified -or $status -eq "ok" -or $status -eq "success") -and $tsOk) {
                return [ordered]@{
                    ok     = $true
                    path   = $path
                    detail = "Respaldo verificado reciente encontrado en '$path'."
                }
            }
        } catch {
            continue
        }
    }
    return [ordered]@{
        ok     = $false
        path   = ""
        detail = "No se encontro un script de respaldo ni un recibo reciente verificado (ultimas ${MaxAgeHours} h)."
    }
}

function Get-ServicePreservationSnapshot {
    param([Parameter(Mandatory = $true)][string]$Name)
    $regPath = "HKLM:\SYSTEM\CurrentControlSet\Services\$Name"
    $exists = $false
    $startName = ""
    $imagePath = ""
    $envCount = 0
    $envEntries = @()

    if (Test-Path -LiteralPath $regPath) {
        $exists = $true
        $props = Get-ItemProperty -LiteralPath $regPath -ErrorAction SilentlyContinue
        if ($null -ne $props) {
            $imgProp = $props.PSObject.Properties.Match("ImagePath")
            if ($imgProp.Count -gt 0 -and $null -ne $imgProp[0].Value) {
                $imagePath = [string]$imgProp[0].Value
            }
            $objProp = $props.PSObject.Properties.Match("ObjectName")
            if ($objProp.Count -gt 0 -and $null -ne $objProp[0].Value) {
                $startName = [string]$objProp[0].Value
            }
            $envProp = $props.PSObject.Properties.Match("Environment")
            if ($envProp.Count -gt 0 -and $null -ne $envProp[0].Value) {
                $envEntries = @($envProp[0].Value | ForEach-Object { [string]$_ })
                $envCount = $envEntries.Count
            }
        }
    }
    return [ordered]@{
        exists      = $exists
        start_name  = $startName
        image_path  = $imagePath
        env_count   = $envCount
        env_entries = $envEntries
    }
}

function Probe-MasterHealth {
    param([Parameter(Mandatory = $true)][string]$BaseUrl)
    $trimmed = $BaseUrl.TrimEnd("/")
    $url = "${trimmed}/health"
    try {
        $resp = Invoke-WebRequest -Uri $url -Method Get -UseBasicParsing -TimeoutSec 5 -ErrorAction Stop
        return [ordered]@{
            ok          = ($resp.StatusCode -eq 200)
            status_code = [int]$resp.StatusCode
            body        = [string]$resp.Content
            schema_err  = $false
        }
    } catch {
        $code = 0
        $body = ""
        $exResp = Get-PropValue -Object $_.Exception -Name "Response" -Default $null
        if ($null -ne $exResp) {
            try { $code = [int]$exResp.StatusCode } catch {}
            try {
                $reader = New-Object System.IO.StreamReader($exResp.GetResponseStream())
                $body = $reader.ReadToEnd()
                $reader.Dispose()
            } catch {}
        }
        $schemaErr = ($code -eq 426) -or ($body -match '(?i)incompatible.*schema|schema.*mismatch|migration.*required')
        return [ordered]@{
            ok          = $false
            status_code = $code
            body        = $body
            schema_err  = $schemaErr
        }
    }
}

$result = [ordered]@{
    schema_version    = 1
    status            = "error"
    service_name      = $ServiceName
    master_dir        = $MasterDir
    backup_gate       = ""
    schema_check      = "ok"
    preservation_plan = ""
    previous_sha256   = ""
    new_sha256        = ""
    backup_exe_path   = ""
    rolled_back       = $false
    dry_run           = [bool]$DryRun
    test_mode         = [bool]$TestMode
    message           = ""
}

$tempExtractDir = ""

try {
    if (-not $DryRun -and -not $TestMode) {
        if (-not (Test-Administrator)) {
            $result.status = "admin_required"
            $result.message = "Se requieren privilegios de Administrador para actualizar el servicio '$ServiceName'. Haga clic derecho en Actualizar-Servidor-Master.bat y elija 'Ejecutar como administrador'."
            Write-Result -Result $result
            exit 2
        }
    }

    if ([string]::IsNullOrWhiteSpace($KitPath)) {
        if ($NonInteractive -or $DryRun -or $TestMode) {
            $result.status = "missing_kit"
            $result.message = "Debe indicar -KitPath con la carpeta o archivo ZIP de POS-Production-Kit."
            Write-Result -Result $result
            exit 2
        }
        $rawKit = Read-Host "Indique la ruta de la carpeta o ZIP de POS-Production-Kit"
        $KitPath = if ($null -ne $rawKit) { $rawKit.Trim().Trim('"') } else { "" }
    }

    if ([string]::IsNullOrWhiteSpace($KitPath) -or -not (Test-Path -LiteralPath $KitPath)) {
        $result.status = "kit_not_found"
        $result.message = "No se encontro el kit en '$KitPath'."
        Write-Result -Result $result
        exit 2
    }

    $resolvedKitInput = (Resolve-Path -LiteralPath $KitPath).Path
    if (Test-Path -LiteralPath $resolvedKitInput -PathType Leaf) {
        if ([System.IO.Path]::GetExtension($resolvedKitInput) -ine ".zip") {
            throw "El archivo '$resolvedKitInput' no es un paquete .zip ni una carpeta."
        }
        $tempExtractDir = Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath ("pos-master-kit-" + [Guid]::NewGuid().ToString("N"))
        Expand-KitZipSafely -ZipPath $resolvedKitInput -DestinationDir $tempExtractDir
        $kitRoot = Resolve-KitRoot -Dir $tempExtractDir
    } else {
        $kitRoot = Resolve-KitRoot -Dir $resolvedKitInput
    }

    $newMasterExe = Get-KitMasterExePath -KitRoot $kitRoot
    if ([string]::IsNullOrWhiteSpace($newMasterExe)) {
        throw "No se encontro master-server.exe dentro del kit '$kitRoot'."
    }
    $newSha = Get-FileSha256Lower -Path $newMasterExe
    $result.new_sha256 = $newSha

    $kitMetadataPath = Join-Path -Path $kitRoot -ChildPath "kit-metadata.json"
    $breakingSchema = $false
    $declaredMasterSha = ""
    $kitSchemaVersion = 0
    if (Test-Path -LiteralPath $kitMetadataPath -PathType Leaf) {
        $meta = Read-JsonFile -Path $kitMetadataPath
        $declaredMasterSha = ([string](Get-PropValue -Object $meta -Name "master_sha256" -Default "")).Trim().ToLowerInvariant()
        $breakingSchema = [bool](Get-PropValue -Object $meta -Name "breaking_schema" -Default $false)
        $rawDbSchema = Get-PropValue -Object $meta -Name "db_schema_version" -Default 0
        if ($rawDbSchema -match '^\d+$') {
            $kitSchemaVersion = [int]$rawDbSchema
        }
    }

    if (-not [string]::IsNullOrWhiteSpace($declaredMasterSha) -and $declaredMasterSha -cne $newSha) {
        throw "El SHA-256 de master-server.exe ($newSha) no coincide con kit-metadata.json ($declaredMasterSha)."
    }

    # Check schema compatibility before touching backup or service
    if ($breakingSchema -and -not $AllowIncompatibleSchema) {
        $result.status = "incompatible_schema"
        $result.schema_check = "blocked_breaking_schema"
        $result.message = "El kit declara un cambio incompatible de esquema de base de datos (breaking_schema=true). Revise la guia de migracion antes de usar -AllowIncompatibleSchema."
        Write-Result -Result $result
        exit 6
    }
    if ($MinCompatibleSchemaVersion -gt 0 -and $kitSchemaVersion -gt 0 -and $kitSchemaVersion -lt $MinCompatibleSchemaVersion -and -not $AllowIncompatibleSchema) {
        $result.status = "incompatible_schema"
        $result.schema_check = "blocked_schema_version"
        $result.message = "Version de esquema del kit ($kitSchemaVersion) menor al minimo compatible ($MinCompatibleSchemaVersion). Operacion detenida."
        Write-Result -Result $result
        exit 6
    }

    # Verify restorable PostgreSQL backup gate BEFORE modifying anything
    $resolvedBackupScript = Resolve-BackupScriptPath -ExplicitPath $BackupScript -MasterBaseDir $MasterDir -KitRoot $kitRoot
    $backupGateOk = $false
    $backupGateDetail = ""
    $useScript = $false

    if (-not [string]::IsNullOrWhiteSpace($resolvedBackupScript) -and (Test-Path -LiteralPath $resolvedBackupScript -PathType Leaf)) {
        $useScript = $true
        $backupGateOk = $true
        $backupGateDetail = "script_ready:$resolvedBackupScript"
    } else {
        $receiptCheck = Test-VerifiedBackupReceipt -ReceiptPath $BackupStatusPath -SearchDir $BackupDir -MaxAgeHours $MaxBackupAgeHours
        $backupGateOk = [bool]$receiptCheck.ok
        $backupGateDetail = [string]$receiptCheck.detail
    }

    $result.backup_gate = $backupGateDetail
    if (-not $backupGateOk) {
        $result.status = "backup_gate_failed"
        $result.message = "Bloqueado antes de modificar el servidor: $backupGateDetail Ejecute primero un respaldo verificable de PostgreSQL o indique -BackupScript / -BackupStatusPath."
        Write-Result -Result $result
        exit 3
    }

    # Inspect existing service preservation snapshot (never recreate or wipe!)
    $snapshot = Get-ServicePreservationSnapshot -Name $ServiceName
    if ($snapshot.exists) {
        $result.preservation_plan = "Preservar servicio '$ServiceName' (identidad=$($snapshot.start_name), ImagePath conservado, Environment REG_MULTI_SZ con $($snapshot.env_count) entradas), llaves DPAPI/age y tarea programada de respaldo."
    } else {
        $result.preservation_plan = "Servicio '$ServiceName' no presente en registro local; se conservaran llaves DPAPI/age y configuracion existente en '$MasterDir'."
    }

    $targetExe = Join-Path -Path $MasterDir -ChildPath "master-server.exe"
    if (Test-Path -LiteralPath $targetExe -PathType Leaf) {
        $result.previous_sha256 = Get-FileSha256Lower -Path $targetExe
    }

    if ($DryRun -or $TestMode) {
        $result.status = "dry_run"
        $result.message = "Simulacion completada: compuerta de respaldo verificada ($backupGateDetail), compatibilidad de esquema aprobada y plan de preservacion listo sin modificar servicios."
        Write-Result -Result $result
        exit 0
    }

    if (-not (Test-Path -LiteralPath $targetExe -PathType Leaf)) {
        throw "No se encontro master-server.exe instalado en '$targetExe'. Use la instalacion inicial para un servidor nuevo."
    }

    # 1. Execute backup script live before stopping service
    if ($useScript) {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $resolvedBackupScript
        if ($LASTEXITCODE -ne 0) {
            $result.status = "backup_gate_failed"
            $result.message = "El script de respaldo '$resolvedBackupScript' fallo con codigo $LASTEXITCODE. No se modifico master-server.exe."
            Write-Result -Result $result
            exit 3
        }
        $result.backup_gate = "script_verified:$resolvedBackupScript"
    }

    # 2. Backup existing master-server.exe to timestamped copy
    $exeBackupDir = Join-Path -Path $MasterDir -ChildPath "backups"
    New-Item -ItemType Directory -Force -Path $exeBackupDir | Out-Null
    $stamp = [DateTime]::UtcNow.ToString("yyyyMMdd-HHmmss")
    $backupExePath = Join-Path -Path $exeBackupDir -ChildPath ("master-server-{0}.exe" -f $stamp)
    [System.IO.File]::Copy($targetExe, $backupExePath, $true)
    $result.backup_exe_path = $backupExePath

    # 3. Stop service cleanly
    $svc = Get-Service -Name $ServiceName -ErrorAction Stop
    if ($svc.Status -ne "Stopped") {
        Stop-Service -Name $ServiceName -Force -ErrorAction Stop
        $svc.WaitForStatus("Stopped", [TimeSpan]::FromSeconds(30))
    }

    # 4. Replace binary atomically
    $tmpExe = Join-Path -Path $MasterDir -ChildPath (".master-server.{0}.tmp" -f [Guid]::NewGuid().ToString("N"))
    try {
        [System.IO.File]::Copy($newMasterExe, $tmpExe, $true)
        [System.IO.File]::Replace($tmpExe, $targetExe, $null, $true)
    } finally {
        if (Test-Path -LiteralPath $tmpExe -PathType Leaf) {
            Remove-Item -LiteralPath $tmpExe -Force -ErrorAction SilentlyContinue
        }
    }

    # 5. Start service and probe /health
    Start-Service -Name $ServiceName -ErrorAction Stop
    $svc.Refresh()
    $svc.WaitForStatus("Running", [TimeSpan]::FromSeconds(30))

    $healthy = $false
    $schemaIncompatible = $false
    for ($attempt = 0; $attempt -lt 15; $attempt++) {
        $probe = Probe-MasterHealth -BaseUrl $LocalHealthUrl
        if ($probe.ok) {
            $healthy = $true
            break
        }
        if ($probe.schema_err) {
            $schemaIncompatible = $true
            break
        }
        Start-Sleep -Seconds 1
    }

    if ($schemaIncompatible) {
        $result.status = "incompatible_schema"
        $result.schema_check = "http_426_or_schema_error"
        $result.message = "El nuevo master-server.exe reporto incompatibilidad de esquema o HTTP 426. No se realizo rollback automatico para evitar danar una base migrada; restaure desde el respaldo verificado si es necesario."
        Write-Result -Result $result
        exit 6
    }

    if (-not $healthy) {
        # Safe rollback of binary only when schema is compatible
        if (-not $breakingSchema) {
            try {
                Stop-Service -Name $ServiceName -Force -ErrorAction SilentlyContinue
                $svc.Refresh()
                $svc.WaitForStatus("Stopped", [TimeSpan]::FromSeconds(30))
                [System.IO.File]::Copy($backupExePath, $targetExe, $true)
                Start-Service -Name $ServiceName -ErrorAction Stop
                $result.rolled_back = $true
            } catch {
                $result.message = "Fallo /health y tambien fallo el rollback automatico: $($_.Exception.Message)"
                Write-Result -Result $result
                exit 1
            }
        }
        $result.status = "health_failed"
        $result.message = "El nuevo master-server.exe no paso /health en '$LocalHealthUrl'. Binario anterior restaurado: $($result.rolled_back)."
        Write-Result -Result $result
        exit 7
    }

    # 6. Verify service registry invariants remain preserved
    $after = Get-ServicePreservationSnapshot -Name $ServiceName
    if ($snapshot.exists -and ($after.env_count -ne $snapshot.env_count -or $after.image_path -cne $snapshot.image_path)) {
        throw "Verificacion posterior detecto cambios inesperados en la configuracion del servicio '$ServiceName'."
    }

    $result.status = "ok"
    $result.message = "Servidor Master actualizado correctamente. Servicio '$ServiceName', Environment, llaves y tareas de respaldo preservados."
    Write-Result -Result $result
    exit 0
} catch {
    $result.status = "error"
    $result.message = $_.Exception.Message
    Write-Result -Result $result
    exit 1
} finally {
    if (-not [string]::IsNullOrWhiteSpace($tempExtractDir) -and (Test-Path -LiteralPath $tempExtractDir -PathType Container)) {
        Remove-Item -LiteralPath $tempExtractDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
