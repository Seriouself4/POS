<#
.SYNOPSIS
    Ejecuta pos-desktop.exe en modo completamente aislado contra C:\POS\local-test\data\pos-master.db.
.DESCRIPTION
    Establece POS_DESKTOP_DB_PATH para evitar tocar %APPDATA%\com.pos.boutique.desktop.
    Si existe store-profile.json en WorkDir (o -ProfilePath), establece POS_DESKTOP_AUTO_PROFILE.
    Con -ResetDb restaura primero pos-master.db desde pos-master.clean.db.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS\local-test",
    [string]$AppPath,
    [string]$ProfilePath,
    [switch]$ResetDb
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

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

function Get-LocalKitRoot {
    $parent = Split-Path -Parent $PSScriptRoot
    if ($parent -and ((Split-Path -Leaf $parent) -ieq "tools")) {
        return (Split-Path -Parent $parent)
    }
    return $PSScriptRoot
}

foreach ($d in @("raw", "plan", "data", "logs", "fbembed")) {
    New-Item -ItemType Directory -Force -Path (Join-Path $WorkDir $d) | Out-Null
}

$dataDir = Join-Path $WorkDir "data"
$dbPath = Join-Path $dataDir "pos-master.db"
$cleanPath = Join-Path $dataDir "pos-master.clean.db"

if ($ResetDb) {
    if (-not (Test-Path -LiteralPath $cleanPath -PathType Leaf)) {
        throw "No se encontró el punto de restauración '$cleanPath'. Ejecute primero 1-Preparar-Prueba-Local.bat / 4-Probar-Migracion-FDB.bat (-Apply)."
    }
    foreach ($sidecar in @("$dbPath-wal", "$dbPath-shm")) {
        if (Test-Path -LiteralPath $sidecar) {
            Remove-Item -LiteralPath $sidecar -Force
        }
    }
    Copy-Item -LiteralPath $cleanPath -Destination $dbPath -Force
    Write-Host "Base restaurada desde punto limpio: $cleanPath -> $dbPath" -ForegroundColor Green
}

if (-not (Test-Path -LiteralPath $dbPath -PathType Leaf)) {
    throw "No existe la base aislada '$dbPath'. Ejecute primero 4-Probar-Migracion-FDB.bat (prepare-local-test.ps1 -Apply)."
}

$kitRoot = Get-LocalKitRoot
$candidates = @()
if (-not [string]::IsNullOrWhiteSpace($AppPath)) {
    $candidates += $AppPath
}
$candidates += (Join-Path $kitRoot "pos-desktop.exe")
$candidates += (Join-Path $kitRoot "pos-desktop-portable\pos-desktop.exe")
$candidates += (Join-Path $WorkDir "pos-desktop.exe")
$candidates += (Join-Path $PSScriptRoot "..\pos-desktop-portable\pos-desktop.exe")
$candidates += "C:\POS\tools\pos-desktop.exe"
$candidates += ".\pos-desktop.exe"
$candidates = $candidates | Select-Object -Unique

$resolvedApp = $null
foreach ($candidate in $candidates) {
    if (Test-Path -LiteralPath $candidate -PathType Leaf) {
        $resolvedApp = (Resolve-Path -LiteralPath $candidate).Path
        break
    }
}

if (-not $resolvedApp) {
    Write-Host "[AVISO] No se encontró pos-desktop.exe portable en las rutas predeterminadas." -ForegroundColor Yellow
    $selected = Select-FileViaDialog -Title "Seleccione pos-desktop.exe" -Filter "pos-desktop.exe|pos-desktop.exe|Ejecutables (*.exe)|*.exe" -InitialDirectory $WorkDir
    if (-not [string]::IsNullOrWhiteSpace($selected) -and (Test-Path -LiteralPath $selected -PathType Leaf)) {
        $resolvedApp = (Resolve-Path -LiteralPath $selected).Path
    } else {
        $prompted = Read-Host "Escriba la ruta completa a pos-desktop.exe (o Enter para cancelar)"
        if (-not [string]::IsNullOrWhiteSpace($prompted) -and (Test-Path -LiteralPath $prompted -PathType Leaf)) {
            $resolvedApp = (Resolve-Path -LiteralPath $prompted).Path
        }
    }
}

if (-not $resolvedApp) {
    throw @"
No se encontró pos-desktop.exe portable.
Rutas buscadas:
  - $($candidates -join "`n  - ")
Copie pos-desktop.exe a '$WorkDir\pos-desktop.exe' o pase -AppPath `"C:\ruta\pos-desktop.exe`".
"@
}

$env:POS_DESKTOP_DB_PATH = $dbPath

$profileCandidates = @()
if (-not [string]::IsNullOrWhiteSpace($ProfilePath)) {
    $profileCandidates += $ProfilePath
}
$profileCandidates += (Join-Path $WorkDir "store-profile.json")
$profileCandidates += (Join-Path $dataDir "store-profile.json")
$profileCandidates += (Join-Path $kitRoot "store-profile.json")
$profileCandidates += (Join-Path $PSScriptRoot "store-profile.json")
$profileCandidates = $profileCandidates | Select-Object -Unique

$resolvedProfile = $null
foreach ($pc in $profileCandidates) {
    if (Test-Path -LiteralPath $pc -PathType Leaf) {
        $resolvedProfile = (Resolve-Path -LiteralPath $pc).Path
        break
    }
}

if ($resolvedProfile) {
    $env:POS_DESKTOP_AUTO_PROFILE = $resolvedProfile
} else {
    Remove-Item Env:POS_DESKTOP_AUTO_PROFILE -ErrorAction SilentlyContinue
}

Write-Host "Iniciando POS Boutique en modo prueba aislada..." -ForegroundColor Cyan
Write-Host "  POS_DESKTOP_DB_PATH      = $env:POS_DESKTOP_DB_PATH"
if ($resolvedProfile) {
    Write-Host "  POS_DESKTOP_AUTO_PROFILE = $env:POS_DESKTOP_AUTO_PROFILE"
} else {
    Write-Host "  POS_DESKTOP_AUTO_PROFILE = (sin store-profile.json; ejecutando en modo MOCK)"
}
Write-Host "  Ejecutable               = $resolvedApp"
Write-Host "  %APPDATA% y Abarrotes PDV permanecen intactos." -ForegroundColor Green

$proc = Start-Process -FilePath $resolvedApp -WorkingDirectory (Split-Path -Parent $resolvedApp) -PassThru
Write-Host "pos-desktop.exe iniciado (PID $($proc.Id))."
