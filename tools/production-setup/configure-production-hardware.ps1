<#
.SYNOPSIS
Configura y prueba el hardware local (impresora ESC/POS, cajon, escaner HID y
etiquetadora EPL2) generando un perfil hardware-profile.json sin firma para
importarlo dentro de POS Boutique.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "",
    [string]$OutPath = "",
    [switch]$Mock,
    [switch]$NonInteractive,
    [switch]$StatusJson
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

function Write-HardwareResult {
    param([Parameter(Mandatory = $true)]$Result)
    if ($StatusJson) {
        $Result | ConvertTo-Json -Depth 5 -Compress
    } else {
        Write-Host ""
        Write-Host ("Perfil generado : {0}" -f $Result.profile_path)
        Write-Host ("POS ejecutando  : {0}" -f $(if ($Result.pos_running) { "Si" } else { "No" }))
        Write-Host ("BD POS hallada  : {0}" -f $(if ($Result.pos_db_found) { "Si ($($Result.pos_db_path))" } else { "No" }))
        Write-Host ""
        Write-Host $Result.instructions_es
    }
}

function Resolve-KitRoot {
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace($PSScriptRoot)) {
        $candidates += $PSScriptRoot
        $parent = Split-Path -Parent $PSScriptRoot
        if (-not [string]::IsNullOrWhiteSpace($parent)) {
            $candidates += $parent
            $grandParent = Split-Path -Parent $parent
            if (-not [string]::IsNullOrWhiteSpace($grandParent)) {
                $candidates += $grandParent
            }
        }
    }
    foreach ($dir in $candidates) {
        $exe = Join-Path $dir "store-port-wizard.exe"
        if (Test-Path -LiteralPath $exe -PathType Leaf) {
            return $dir
        }
    }
    if (-not [string]::IsNullOrWhiteSpace($PSScriptRoot)) {
        return $PSScriptRoot
    }
    return (Get-Location).Path
}

function Find-WizardExecutable {
    param([Parameter(Mandatory = $true)][string]$KitRoot)
    $candidates = @(
        (Join-Path $KitRoot "store-port-wizard.exe"),
        (Join-Path (Join-Path $KitRoot "store-port-wizard") "store-port-wizard.exe")
    )
    if (-not [string]::IsNullOrWhiteSpace($PSScriptRoot)) {
        $candidates += (Join-Path $PSScriptRoot "store-port-wizard.exe")
    }
    foreach ($exe in $candidates) {
        if (Test-Path -LiteralPath $exe -PathType Leaf) {
            return (Resolve-Path -LiteralPath $exe).Path
        }
    }
    throw "No se encontro store-port-wizard.exe en la raiz del kit ('$KitRoot')."
}

function Find-InstalledPosDb {
    $regRoots = @(
        "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*"
    )
    $dbCandidates = New-Object System.Collections.Generic.List[string]
    foreach ($root in $regRoots) {
        $items = Get-ItemProperty -Path $root -ErrorAction SilentlyContinue
        foreach ($item in $items) {
            if ($null -eq $item) { continue }
            try {
                $displayName = if ($item.PSObject.Properties["DisplayName"]) { [string]$item.DisplayName } else { "" }
                if ($displayName -notmatch '(?i)POS Boutique') { continue }
                if ($item.PSObject.Properties["InstallLocation"] -and -not [string]::IsNullOrWhiteSpace([string]$item.InstallLocation)) {
                    $cleanLoc = ([string]$item.InstallLocation).Trim().Trim('"').Trim()
                    if (-not [string]::IsNullOrWhiteSpace($cleanLoc)) {
                        $dbCandidates.Add((Join-Path $cleanLoc "pos.db"))
                        $dbCandidates.Add((Join-Path (Join-Path $cleanLoc "data") "pos.db"))
                    }
                }
            } catch {
                continue
            }
        }
    }
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $posDataRoot = Join-Path $env:LOCALAPPDATA "POS Boutique"
        $dbCandidates.Add((Join-Path $posDataRoot "pos.db"))
        $dbCandidates.Add((Join-Path (Join-Path $posDataRoot "data") "pos.db"))
        $dbCandidates.Add((Join-Path (Join-Path $env:LOCALAPPDATA "com.fersal.pos") "pos.db"))
        $dbCandidates.Add((Join-Path (Join-Path $env:LOCALAPPDATA "com.pos.boutique") "pos.db"))
    }
    foreach ($dbPath in $dbCandidates) {
        if (Test-Path -LiteralPath $dbPath -PathType Leaf) {
            return (Resolve-Path -LiteralPath $dbPath).Path
        }
    }
    return ""
}

$kitRoot = Resolve-KitRoot
$effectiveWorkDir = if (-not [string]::IsNullOrWhiteSpace($WorkDir)) { $WorkDir } else { $kitRoot }
$profilePath = if (-not [string]::IsNullOrWhiteSpace($OutPath)) {
    $OutPath
} else {
    Join-Path $effectiveWorkDir "hardware-profile.json"
}

$result = [ordered]@{
    schema_version  = 1
    status          = "error"
    profile_path    = $profilePath
    pos_running     = $false
    pos_db_found    = $false
    pos_db_path     = ""
    instructions_es = ""
}

try {
    $wizardExe = Find-WizardExecutable -KitRoot $kitRoot
    $parentDir = Split-Path -Parent $profilePath
    if (-not [string]::IsNullOrWhiteSpace($parentDir) -and -not (Test-Path -LiteralPath $parentDir -PathType Container)) {
        New-Item -ItemType Directory -Path $parentDir -Force | Out-Null
    }

    $wizardArgs = @("--hardware-only", "--out", $profilePath)
    if ($Mock) {
        $wizardArgs += "--mock"
    }
    if ($NonInteractive) {
        $wizardArgs += "--non-interactive"
    }

    if (-not $StatusJson) {
        Write-Host "Iniciando asistente de hardware (solo perifericos, sin modificar tienda ni servidor)..." -ForegroundColor Cyan
    }
    & $wizardExe @wizardArgs
    if ($LASTEXITCODE -ne 0) {
        throw "store-port-wizard.exe termino con codigo $LASTEXITCODE."
    }
    if (-not (Test-Path -LiteralPath $profilePath -PathType Leaf)) {
        throw "No se genero el archivo esperado '$profilePath'."
    }

    $resolvedProfile = (Resolve-Path -LiteralPath $profilePath).Path
    $running = @(Get-Process -Name "pos-desktop" -ErrorAction SilentlyContinue)
    $posRunning = ($running.Count -gt 0)
    $posDbPath = Find-InstalledPosDb
    $posDbFound = (-not [string]::IsNullOrWhiteSpace($posDbPath))

    if ($posRunning) {
        $instructions = "POS Boutique esta abierto. No se cerro ni se modifico su base de datos. Abra Configuracion -> Importar perfil de hardware en POS Boutique y seleccione: $resolvedProfile"
    } elseif ($posDbFound) {
        $instructions = "Se detecto una instalacion de POS Boutique con base de datos local. Abra POS Boutique, vaya a Configuracion -> Importar perfil de hardware y seleccione: $resolvedProfile"
    } else {
        $instructions = "No se detecto una base de datos local de POS Boutique aun. Cuando termine la instalacion y el inicio de sesion, vaya a Configuracion -> Importar perfil de hardware y seleccione: $resolvedProfile"
    }

    $result.status = "ok"
    $result.profile_path = $resolvedProfile
    $result.pos_running = $posRunning
    $result.pos_db_found = $posDbFound
    $result.pos_db_path = $posDbPath
    $result.instructions_es = $instructions
    Write-HardwareResult -Result $result
    exit 0
} catch {
    $result.status = "error"
    $result.instructions_es = $_.Exception.Message
    Write-HardwareResult -Result $result
    exit 1
}
