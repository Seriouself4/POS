<#
.SYNOPSIS
    Configura impresora ESC/POS y escáner en modo local-only sin Master Server.
.DESCRIPTION
    Crea los directorios de prueba en C:\POS\local-test, localiza store-port-wizard.exe
    (con selector gráfico si falta) y ejecuta --local-only para generar store-profile.json.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS\local-test",
    [string]$WizardPath,
    [string]$OutProfile,
    [switch]$NonInteractive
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

if ([string]::IsNullOrWhiteSpace($OutProfile)) {
    $OutProfile = Join-Path $WorkDir "store-profile.json"
}

$kitRoot = Get-LocalKitRoot
$candidates = @()
if (-not [string]::IsNullOrWhiteSpace($WizardPath)) {
    $candidates += $WizardPath
}
$candidates += (Join-Path $kitRoot "store-port-wizard.exe")
$candidates += (Join-Path $kitRoot "store-port-wizard\store-port-wizard.exe")
$candidates += (Join-Path $WorkDir "store-port-wizard.exe")
$candidates += (Join-Path $PSScriptRoot "..\store-port-wizard.exe")
$candidates += (Join-Path $PSScriptRoot "..\store-port-wizard\store-port-wizard.exe")
$candidates += "C:\POS\tools\store-port-wizard.exe"
$candidates += ".\store-port-wizard.exe"
$candidates = $candidates | Select-Object -Unique

$resolvedWizard = $null
foreach ($c in $candidates) {
    if (Test-Path -LiteralPath $c -PathType Leaf) {
        $resolvedWizard = (Resolve-Path -LiteralPath $c).Path
        break
    }
}

if (-not $resolvedWizard) {
    Write-Host "[AVISO] No se encontró store-port-wizard.exe en las rutas predeterminadas." -ForegroundColor Yellow
    $selected = Select-FileViaDialog -Title "Seleccione store-port-wizard.exe" -Filter "store-port-wizard.exe|store-port-wizard.exe|Ejecutables (*.exe)|*.exe" -InitialDirectory $WorkDir
    if (-not [string]::IsNullOrWhiteSpace($selected) -and (Test-Path -LiteralPath $selected -PathType Leaf)) {
        $resolvedWizard = (Resolve-Path -LiteralPath $selected).Path
    } else {
        $prompted = Read-Host "Escriba la ruta completa a store-port-wizard.exe (o Enter para cancelar)"
        if (-not [string]::IsNullOrWhiteSpace($prompted) -and (Test-Path -LiteralPath $prompted -PathType Leaf)) {
            $resolvedWizard = (Resolve-Path -LiteralPath $prompted).Path
        }
    }
}

if (-not $resolvedWizard) {
    throw "No se encontró store-port-wizard.exe. Copie el ejecutable a '$WorkDir\store-port-wizard.exe' o pase -WizardPath."
}

$wizardArgs = @("--local-only", "--out", $OutProfile)
if ($NonInteractive) {
    $wizardArgs += "--non-interactive"
}

Write-Host "=== Configuración de Hardware Local ($WorkDir) ===" -ForegroundColor Cyan
Write-Host "Ejecutando: $resolvedWizard $($wizardArgs -join ' ')"
& $resolvedWizard @wizardArgs
if ($LASTEXITCODE -ne 0) {
    throw "store-port-wizard.exe falló con código de salida $LASTEXITCODE"
}

Write-Host ""
Write-Host "Perfil local guardado en: $OutProfile" -ForegroundColor Green
Write-Host "Al ejecutar 3-Iniciar-Prueba-Local.bat se aplicará automáticamente con POS_DESKTOP_AUTO_PROFILE." -ForegroundColor Cyan
