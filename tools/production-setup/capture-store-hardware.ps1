<#
.SYNOPSIS
    Captura el perfil de hardware (impresora ESC/POS y escáner) para una tienda de producción.
.DESCRIPTION
    Ejecuta store-port-wizard.exe para generar store-profile.json firmado con Ed25519
    (y store-credentials.json si aplica) y lo guarda en C:\POS\profiles\<store_code>\ y
    C:\POS\usb-bundles\<store_code>\.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS",
    [string]$StoreCode,
    [string]$StoreName,
    [ValidateSet("", "master", "satellite")][string]$StoreRole = "",
    [string]$MasterUrl,
    [string]$BearerToken,
    [string]$WizardPath,
    [string]$OutDir,
    [switch]$LocalOnly,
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

function Get-ProductionKitRoot {
    $parent = Split-Path -Parent $PSScriptRoot
    if ($parent -and ((Split-Path -Leaf $parent) -ieq "tools")) {
        return (Split-Path -Parent $parent)
    }
    return $PSScriptRoot
}

Write-Host "=== Captura de Hardware de Tienda (Producción) ===" -ForegroundColor Cyan

if ([string]::IsNullOrWhiteSpace($StoreCode)) {
    $StoreCode = Read-Host "Código de tienda (ej. master, store2, store3) [master]"
    if ([string]::IsNullOrWhiteSpace($StoreCode)) {
        $StoreCode = "master"
    }
}
$StoreCode = $StoreCode.Trim().ToLowerInvariant()

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $WorkDir ("profiles\" + $StoreCode)
}
$usbDir = Join-Path $WorkDir ("usb-bundles\" + $StoreCode)
New-Item -ItemType Directory -Force -Path $WorkDir, $OutDir, $usbDir | Out-Null

$kitRoot = Get-ProductionKitRoot
$candidates = @()
if (-not [string]::IsNullOrWhiteSpace($WizardPath)) {
    $candidates += $WizardPath
}
$candidates += (Join-Path $kitRoot "store-port-wizard.exe")
$candidates += (Join-Path $kitRoot "store-port-wizard\store-port-wizard.exe")
$candidates += (Join-Path $WorkDir "tools\store-port-wizard.exe")
$candidates += (Join-Path $WorkDir "store-port-wizard.exe")
$candidates += (Join-Path $PSScriptRoot "store-port-wizard.exe")
$candidates += (Join-Path $PSScriptRoot "..\store-port-wizard\store-port-wizard.exe")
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
    throw "No se encontró store-port-wizard.exe. Copie el binario en '$WorkDir\tools\store-port-wizard.exe' o pase -WizardPath."
}

$outProfile = Join-Path $OutDir "store-profile.json"
$wizardArgs = @("--out", $outProfile, "--store-code", $StoreCode)

if (-not [string]::IsNullOrWhiteSpace($StoreName)) {
    $wizardArgs += @("--store-name", $StoreName)
}
if (-not [string]::IsNullOrWhiteSpace($StoreRole)) {
    $wizardArgs += @("--store-role", $StoreRole)
}
if (-not [string]::IsNullOrWhiteSpace($MasterUrl)) {
    $wizardArgs += @("--master-url", $MasterUrl)
}
if (-not [string]::IsNullOrWhiteSpace($BearerToken)) {
    $wizardArgs += @("--bearer-token", $BearerToken)
}
if ($LocalOnly) {
    $wizardArgs += "--local-only"
}
if ($NonInteractive) {
    $wizardArgs += "--non-interactive"
}

Write-Host "Ejecutando store-port-wizard.exe para tienda '$StoreCode'..." -ForegroundColor Cyan
& $resolvedWizard @wizardArgs
if ($LASTEXITCODE -ne 0) {
    throw "store-port-wizard.exe falló con código de salida $LASTEXITCODE"
}

if (-not (Test-Path -LiteralPath $outProfile -PathType Leaf)) {
    throw "store-port-wizard.exe terminó pero no generó '$outProfile'."
}

Copy-Item -LiteralPath $outProfile -Destination (Join-Path $usbDir "store-profile.json") -Force
$credSrc = Join-Path $OutDir "store-credentials.json"
if (Test-Path -LiteralPath $credSrc -PathType Leaf) {
    Copy-Item -LiteralPath $credSrc -Destination (Join-Path $usbDir "store-credentials-$StoreCode.json") -Force
}

Write-Host ""
Write-Host "Perfil capturado correctamente:" -ForegroundColor Green
Write-Host "  - Perfil principal : $outProfile"
Write-Host "  - Copia en USB     : $(Join-Path $usbDir 'store-profile.json')"
