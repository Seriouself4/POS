<#
.SYNOPSIS
    Configura el servidor Master en producción (elevación UAC, dependencias, firewall y servicio Windows).
.DESCRIPTION
    Se auto-eleva como Administrador; detecta PostgreSQL 16, Tailscale, zstd y age; crea reglas
    de Firewall de Windows para los puertos 8443 y 8080 de master-server; e invoca
    apps/master-server/scripts/install-windows-service.ps1 pasando -BackupTaskUser cuando se
    utiliza Google Drive (G:\).
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS",
    [string]$BinaryPath,
    [string]$DatabaseUrl,
    [string]$BindAddr = "0.0.0.0:8080",
    [string]$AdminToken,
    [string]$UpdaterDir = "C:\POS\updater",
    [string]$BackupLocalDir = "C:\POS\backups",
    [string]$BackupGDriveDir = "",
    [string]$BackupAgeRecipient,
    [int]$BackupRetentionDays = 30,
    [string]$BackupTime = "02:30",
    [string]$BackupTaskUser = "",
    [string]$InstallServiceScriptPath,
    [string]$ServiceName = "PosMasterServer"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

$currentPrincipal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $currentPrincipal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "Solicitando elevación UAC de Administrador..." -ForegroundColor Yellow
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"")
    foreach ($kv in $PSBoundParameters.GetEnumerator()) {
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

function Select-FileViaDialog {
    param(
        [string]$Title,
        [string]$Filter,
        [string]$InitialDirectory = "C:\"
    )

    if (-not [Environment]::UserInteractive) { return $null }
    try {
        Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop
        $dialog = New-Object System.Windows.Forms.OpenFileDialog
        $dialog.Title = $Title
        $dialog.Filter = $Filter
        if (-not [string]::IsNullOrWhiteSpace($InitialDirectory) -and (Test-Path -LiteralPath $InitialDirectory)) {
            $dialog.InitialDirectory = $InitialDirectory
        }
        $owner = New-Object System.Windows.Forms.Form
        $owner.TopMost = $true
        $owner.StartPosition = [System.Windows.Forms.FormStartPosition]::Manual
        $owner.Location = New-Object System.Drawing.Point(-32000, -32000)
        $owner.Show() | Out-Null
        $owner.Hide()
        try {
            if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
                return $dialog.FileName
            }
        } finally {
            $owner.Dispose()
            $dialog.Dispose()
        }
    } catch {
        return $null
    }
    return $null
}

function Get-ProductionKitRoot {
    $parent = Split-Path -Parent $PSScriptRoot
    if ($parent -and ((Split-Path -Leaf $parent) -ieq "tools")) {
        return (Split-Path -Parent $parent)
    }
    return $PSScriptRoot
}

function Add-DiscoveredToolPaths {
    $candidates = @(
        (Join-Path $WorkDir "tools"),
        "C:\POS\tools",
        "C:\Program Files\Tailscale"
    )
    foreach ($pgRoot in @("C:\Program Files\PostgreSQL", "C:\Program Files (x86)\PostgreSQL")) {
        if (Test-Path -LiteralPath $pgRoot) {
            Get-ChildItem -LiteralPath $pgRoot -Directory -ErrorAction SilentlyContinue |
                Sort-Object Name -Descending |
                ForEach-Object { $candidates += (Join-Path $_.FullName "bin") }
        }
    }
    $wingetRoots = @()
    if ($env:LOCALAPPDATA) {
        $wingetRoots += (Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Links")
        $wingetRoots += (Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages")
    }
    if ($env:ProgramData) {
        $wingetRoots += (Join-Path $env:ProgramData "Microsoft\WinGet\Packages")
    }
    foreach ($root in $wingetRoots) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        if ($root -like "*\Links") {
            $candidates += $root
        } else {
            Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue | ForEach-Object {
                $candidates += $_.FullName
                Get-ChildItem -LiteralPath $_.FullName -Directory -ErrorAction SilentlyContinue | ForEach-Object {
                    $candidates += $_.FullName
                }
            }
        }
    }
    $existing = @($env:PATH -split ';' | Where-Object { $_ })
    $toPrepend = @()
    foreach ($dir in ($candidates | Select-Object -Unique)) {
        if ((Test-Path -LiteralPath $dir -PathType Container) -and ($existing -notcontains $dir)) {
            $toPrepend += $dir
        }
    }
    if ($toPrepend.Count -gt 0) {
        $env:PATH = (($toPrepend + $existing) -join ';')
    }
}

function Resolve-BinaryOrPrompt {
    param(
        [string]$ExplicitPath,
        [string]$Title,
        [string]$Filter,
        [string[]]$Candidates
    )
    $all = @()
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) { $all += $ExplicitPath }
    $all += $Candidates
    foreach ($c in $all) {
        if (-not [string]::IsNullOrWhiteSpace($c) -and (Test-Path -LiteralPath $c -PathType Leaf)) {
            return (Resolve-Path -LiteralPath $c).Path
        }
    }
    $picked = Select-FileViaDialog -Title $Title -Filter $Filter -InitialDirectory $WorkDir
    if (-not [string]::IsNullOrWhiteSpace($picked) -and (Test-Path -LiteralPath $picked -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $picked).Path
    }
    $manual = Read-Host "Escriba la ruta completa ($Title)"
    if (-not [string]::IsNullOrWhiteSpace($manual) -and (Test-Path -LiteralPath $manual -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $manual).Path
    }
    throw "No se encontró el archivo requerido: $Title"
}

function Set-MasterFirewallRules {
    param([int[]]$Ports)
    $uniquePorts = @($Ports | Select-Object -Unique)
    foreach ($port in $uniquePorts) {
        $ruleName = "POS Master Server ($port)"
        if (Get-Command New-NetFirewallRule -ErrorAction SilentlyContinue) {
            Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule -ErrorAction SilentlyContinue
            New-NetFirewallRule `
                -DisplayName $ruleName `
                -Direction Inbound `
                -Action Allow `
                -Protocol TCP `
                -LocalPort $port `
                -Profile Any `
                -Description "Permite tráfico HTTP/HTTPS de POS Master Server en puerto $port (Tailscale/LAN)." | Out-Null
        } else {
            & netsh advfirewall firewall delete rule name="$ruleName" | Out-Null
            & netsh advfirewall firewall add rule name="$ruleName" dir=in action=allow protocol=TCP localport=$port | Out-Null
        }
        Write-Host "  Regla de Firewall configurada: $ruleName (TCP $port)" -ForegroundColor Green
    }
}

Write-Host "=== Instalación de Servidor Master en Producción ===" -ForegroundColor Cyan

New-Item -ItemType Directory -Force -Path $WorkDir, $UpdaterDir, $BackupLocalDir, (Join-Path $WorkDir "keys") | Out-Null
Add-DiscoveredToolPaths

Write-Host ""
Write-Host "Verificando herramientas en el equipo..." -ForegroundColor Cyan
$pgBin = Get-Command psql.exe -ErrorAction SilentlyContinue
$pgDump = Get-Command pg_dump.exe -ErrorAction SilentlyContinue
$pgService = Get-Service -Name "postgresql*" -ErrorAction SilentlyContinue | Select-Object -First 1
$tailscaleCmd = Get-Command tailscale.exe -ErrorAction SilentlyContinue
$zstdCmd = Get-Command zstd.exe -ErrorAction SilentlyContinue
$ageCmd = Get-Command age.exe -ErrorAction SilentlyContinue
$ageKeygenCmd = Get-Command age-keygen.exe -ErrorAction SilentlyContinue

Write-Host ("  PostgreSQL 16 : {0}" -f $(if ($pgBin) { Split-Path -Parent $pgBin.Source } elseif ($pgDump) { Split-Path -Parent $pgDump.Source } else { "NO DETECTADO" }))
if ($pgService) {
    Write-Host ("    Servicio    : {0} ({1})" -f $pgService.Name, $pgService.Status)
}
$tailscaleIp = ""
if ($tailscaleCmd) {
    try {
        $tailscaleIp = (& $tailscaleCmd.Source ip -4 2>$null | Select-Object -First 1).Trim()
    } catch {}
}
Write-Host ("  Tailscale     : {0}" -f $(if ($tailscaleCmd) { "$($tailscaleCmd.Source) (IP: $tailscaleIp)" } else { "NO DETECTADO" }))
Write-Host ("  zstd          : {0}" -f $(if ($zstdCmd) { $zstdCmd.Source } else { "NO DETECTADO" }))
Write-Host ("  age           : {0}" -f $(if ($ageCmd) { $ageCmd.Source } else { "NO DETECTADO" }))

$missingTools = @()
if (-not $pgDump) { $missingTools += "pg_dump (PostgreSQL 16)" }
if (-not $zstdCmd) { $missingTools += "zstd" }
if (-not $ageCmd) { $missingTools += "age" }
if ($missingTools.Count -gt 0) {
    throw "Faltan herramientas requeridas para operación y respaldos: $($missingTools -join ', '). Instálelas (ej. winget) antes de continuar."
}

$kitRoot = Get-ProductionKitRoot

$resolvedBinary = Resolve-BinaryOrPrompt `
    -ExplicitPath $BinaryPath `
    -Title "Seleccione master-server.exe" `
    -Filter "master-server.exe|master-server.exe|Ejecutables (*.exe)|*.exe" `
    -Candidates @(
        (Join-Path $kitRoot "master-server.exe"),
        (Join-Path $WorkDir "master-server\master-server.exe"),
        (Join-Path $WorkDir "bin\master-server.exe"),
        (Join-Path $WorkDir "tools\master-server.exe"),
        (Join-Path $kitRoot "apps\master-server\target\release\master-server.exe"),
        ".\master-server.exe"
    )

$resolvedInstallScript = Resolve-BinaryOrPrompt `
    -ExplicitPath $InstallServiceScriptPath `
    -Title "Seleccione install-windows-service.ps1" `
    -Filter "install-windows-service.ps1|install-windows-service.ps1|PowerShell (*.ps1)|*.ps1" `
    -Candidates @(
        (Join-Path $kitRoot "scripts\install-windows-service.ps1"),
        (Join-Path $kitRoot "apps\master-server\scripts\install-windows-service.ps1"),
        (Join-Path $WorkDir "scripts\install-windows-service.ps1"),
        (Join-Path $PSScriptRoot "install-windows-service.ps1")
    )

$targetScriptsDir = Join-Path $WorkDir "scripts"
New-Item -ItemType Directory -Force -Path $targetScriptsDir | Out-Null
$sourceScriptsDir = Split-Path -Parent $resolvedInstallScript
$normSourceScriptsDir = [System.IO.Path]::GetFullPath($sourceScriptsDir).TrimEnd('\', '/')
$normTargetScriptsDir = [System.IO.Path]::GetFullPath($targetScriptsDir).TrimEnd('\', '/')
if ($normSourceScriptsDir -ine $normTargetScriptsDir) {
    if ((Split-Path -Leaf $normSourceScriptsDir) -ieq "scripts") {
        Copy-Item -Path (Join-Path $sourceScriptsDir "*") -Destination $targetScriptsDir -Recurse -Force
    } else {
        Copy-Item -LiteralPath $resolvedInstallScript -Destination $targetScriptsDir -Force
        foreach ($helperScript in @("backup.ps1", "restore.ps1", "verify-backup.ps1")) {
            $helperPath = Join-Path $sourceScriptsDir $helperScript
            if (Test-Path -LiteralPath $helperPath -PathType Leaf) {
                Copy-Item -LiteralPath $helperPath -Destination $targetScriptsDir -Force
            }
        }
    }
    $resolvedInstallScript = Join-Path $targetScriptsDir (Split-Path -Leaf $resolvedInstallScript)
    Write-Host "Scripts de servicio y respaldo copiados a '$targetScriptsDir'." -ForegroundColor Cyan
}

if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) {
    $DatabaseUrl = Read-Host "Ingrese DATABASE_URL (ej. postgres://pos:PASSWORD@127.0.0.1:5432/pos_master)"
}
if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) {
    throw "DatabaseUrl es obligatorio."
}

if ([string]::IsNullOrWhiteSpace($AdminToken)) {
    $bytes = New-Object byte[] 24
    [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
    $AdminToken = ([BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
    Write-Host "AdminToken generado automáticamente (guárdelo en lugar seguro): $AdminToken" -ForegroundColor Yellow
}

if ([string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
    foreach ($gdCandidate in @("G:\My Drive\POS-Backups", "G:\Mi unidad\POS-Backups")) {
        $gdParent = Split-Path -Parent $gdCandidate
        if (Test-Path -LiteralPath $gdParent -PathType Container) {
            $BackupGDriveDir = $gdCandidate
            break
        }
    }
    if ([string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
        $gdInput = Read-Host "Carpeta de respaldo Google Drive (ej. G:\My Drive\POS-Backups, Enter para omitir)"
        if (-not [string]::IsNullOrWhiteSpace($gdInput)) {
            $BackupGDriveDir = $gdInput.Trim()
        }
    }
}

if (-not [string]::IsNullOrWhiteSpace($BackupGDriveDir) -and ($BackupGDriveDir -match '^[A-Za-z]:\\' -and $BackupGDriveDir -notmatch '^C:\\')) {
    if ([string]::IsNullOrWhiteSpace($BackupTaskUser)) {
        $defaultUser = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
        if ([string]::IsNullOrWhiteSpace($defaultUser)) {
            $defaultUser = "$env:COMPUTERNAME\$env:USERNAME"
        }
        $userInput = Read-Host "Usuario Windows para tarea de respaldo con acceso a '$BackupGDriveDir' [$defaultUser]"
        $BackupTaskUser = if ([string]::IsNullOrWhiteSpace($userInput)) { $defaultUser } else { $userInput.Trim() }
    }
}

if ([string]::IsNullOrWhiteSpace($BackupAgeRecipient)) {
    $keyFile = Join-Path $WorkDir "keys\backup-age-key.txt"
    if (Test-Path -LiteralPath $keyFile -PathType Leaf) {
        $pubLine = Get-Content -LiteralPath $keyFile | Where-Object { $_ -match '^# public key:\s*(age1\S+)' } | Select-Object -First 1
        if ($pubLine -match '^# public key:\s*(age1\S+)') {
            $BackupAgeRecipient = $Matches[1]
            Write-Host "Llave pública age detectada en '$keyFile': $BackupAgeRecipient" -ForegroundColor Green
        }
    }
    if ([string]::IsNullOrWhiteSpace($BackupAgeRecipient)) {
        $ageInput = Read-Host "Llave pública age1... para respaldos (o Enter para generar par de llaves en '$keyFile')"
        if (-not [string]::IsNullOrWhiteSpace($ageInput)) {
            $BackupAgeRecipient = $ageInput.Trim()
        } elseif ($ageKeygenCmd) {
            & $ageKeygenCmd.Source -o $keyFile
            $pubLine = Get-Content -LiteralPath $keyFile | Where-Object { $_ -match '^# public key:\s*(age1\S+)' } | Select-Object -First 1
            if ($pubLine -match '^# public key:\s*(age1\S+)') {
                $BackupAgeRecipient = $Matches[1]
            }
            Write-Host "Llave age generada en '$keyFile'. Respalde la llave privada fuera de este equipo!" -ForegroundColor Yellow
        }
    }
}
if ([string]::IsNullOrWhiteSpace($BackupAgeRecipient)) {
    throw "BackupAgeRecipient (age1...) es obligatorio."
}

$portsToOpen = @(8080, 8443)
if ($BindAddr -match ':(\d+)$') {
    $portsToOpen += [int]$Matches[1]
}
Write-Host ""
Write-Host "Configurando Firewall de Windows..." -ForegroundColor Cyan
Set-MasterFirewallRules -Ports $portsToOpen

$binDir = Join-Path $WorkDir "bin"
New-Item -ItemType Directory -Force -Path $binDir | Out-Null
$persistentBinary = Join-Path $binDir "master-server.exe"
if ([System.IO.Path]::GetFullPath($resolvedBinary) -ine [System.IO.Path]::GetFullPath($persistentBinary)) {
    $existingSvc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
    if ($existingSvc -and $existingSvc.Status -ne "Stopped") {
        Stop-Service -Name $ServiceName -Force
    }
    Copy-Item -LiteralPath $resolvedBinary -Destination $persistentBinary -Force
    $resolvedBinary = $persistentBinary
}

$previousDatabaseUrl = $env:DATABASE_URL
try {
    $env:DATABASE_URL = $DatabaseUrl
    & $resolvedBinary --bootstrap-admin
    if ($LASTEXITCODE -ne 0) { throw "No se pudo configurar la cuenta inicial." }
} finally {
    $env:DATABASE_URL = $previousDatabaseUrl
}

$installParams = @{
    ServiceName         = $ServiceName
    BinaryPath          = $resolvedBinary
    DatabaseUrl         = $DatabaseUrl
    BindAddr            = $BindAddr
    AdminToken          = $AdminToken
    UpdaterDir          = $UpdaterDir
    BackupLocalDir      = $BackupLocalDir
    BackupAgeRecipient  = $BackupAgeRecipient
    BackupRetentionDays = $BackupRetentionDays
    BackupTime          = $BackupTime
}
if (-not [string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
    $installParams.BackupGDriveDir = $BackupGDriveDir
}
if (-not [string]::IsNullOrWhiteSpace($BackupTaskUser)) {
    $installParams.BackupTaskUser = $BackupTaskUser
}

Write-Host ""
Write-Host "Instalando servicio Windows '$ServiceName' y tarea programada de respaldo..." -ForegroundColor Cyan
& $resolvedInstallScript @installParams
if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {
    throw "install-windows-service.ps1 falló con código de salida $LASTEXITCODE"
}

Write-Host ""
Write-Host "Servidor Master instalado y ejecutándose." -ForegroundColor Green
if ($tailscaleIp) {
    $portPart = if ($BindAddr -match ':(\d+)$') { $Matches[1] } else { "8080" }
    Write-Host "  URL Tailscale sugerida : http://$tailscaleIp`:$portPart" -ForegroundColor Cyan
}
Write-Host "  Verificación local     : Invoke-RestMethod http://127.0.0.1:8080/health" -ForegroundColor Cyan
