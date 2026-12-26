<#
.SYNOPSIS
    Captura el perfil de hardware (impresora ESC/POS y escáner) para una tienda de producción.
.DESCRIPTION
    Ejecuta store-port-wizard.exe para generar store-profile.json firmado con Ed25519
    (y store-credentials.json si aplica), opcionalmente empaqueta la copia del exportado
    Firebird (.fdb/.fbk/.zip) en el mismo viaje USB y escribe transfer-manifest.json.
    Compatible estrictamente con Windows PowerShell 5.1.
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
    [string]$KitRoot,
    [string]$TransferDir,
    [string]$SessionId,
    [string]$ExportFdbPath,
    [string]$BuildCommit,
    [switch]$LocalOnly,
    [switch]$NonInteractive
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false) } catch {}

$commonPath = Join-Path $PSScriptRoot "cutover-common.ps1"
if (-not (Test-Path -LiteralPath $commonPath -PathType Leaf)) {
    throw "No se encontró el módulo requerido: '$commonPath'"
}
. $commonPath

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

function Select-ExplicitStoreCode {
    param(
        [string]$InputCode,
        [switch]$NoPrompt
    )

    if (-not [string]::IsNullOrWhiteSpace($InputCode)) {
        return (Get-StoreInfo -StoreCode $InputCode).code
    }

    if ($NoPrompt -or -not [Environment]::UserInteractive) {
        throw "Debe especificar -StoreCode (master, store2 o store3) en modo no interactivo."
    }

    while ($true) {
        Write-Host ""
        Write-Host "Seleccione explícitamente la tienda de esta computadora:" -ForegroundColor Cyan
        Write-Host "  [1] Blanco (master)"
        Write-Host "  [2] Gómez Palacio (store2)"
        Write-Host "  [3] Carranza (store3)"
        $choice = Read-Host "Opción (1/2/3)"
        if ($choice -eq "1") { return "master" }
        if ($choice -eq "2") { return "store2" }
        if ($choice -eq "3") { return "store3" }
        Write-Host "Selección inválida. Escriba 1, 2 o 3 (no hay valor predeterminado)." -ForegroundColor Yellow
    }
}

$secretValues = @()
if (-not [string]::IsNullOrWhiteSpace($BearerToken)) {
    $secretValues += $BearerToken
}

Write-Host "=== Captura de Hardware de Tienda (Producción) ===" -ForegroundColor Cyan

$selectedCode = Select-ExplicitStoreCode -InputCode $StoreCode -NoPrompt:$NonInteractive
$storeInfo = Get-StoreInfo -StoreCode $selectedCode
$StoreCode = $storeInfo.code

if (-not [string]::IsNullOrWhiteSpace($StoreRole) -and ($StoreRole.Trim().ToLowerInvariant() -ne $storeInfo.role)) {
    throw "El rol '$StoreRole' no coincide con la tienda '$StoreCode' (rol esperado: '$($storeInfo.role)')."
}
$StoreName = $storeInfo.name
$StoreRole = $storeInfo.role

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $profilesRoot = Join-Path $WorkDir "profiles"
    $OutDir = Join-Path $profilesRoot $StoreCode
}
$usbRoot = Join-Path $WorkDir "usb-bundles"
$usbDir = Join-Path $usbRoot $StoreCode
New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path $usbDir | Out-Null

# Protección contra sobrescritura accidental del perfil de otra tienda.
$outProfile = Join-Path $OutDir "store-profile.json"
if (Test-Path -LiteralPath $outProfile -PathType Leaf) {
    try {
        $existingProfile = Get-Content -LiteralPath $outProfile -Raw -Encoding UTF8 | ConvertFrom-Json
        $existingPayload = Get-ObjectPropertyValue -Object $existingProfile -Name "payload" -Default $null
        $existingCode = [string](Get-ObjectPropertyValue -Object $existingPayload -Name "store_code" -Default "")
        if (-not [string]::IsNullOrWhiteSpace($existingCode) -and ($existingCode.Trim().ToLowerInvariant() -ne $StoreCode)) {
            throw "Ya existe '$outProfile' pero pertenece a otra tienda ('$existingCode', esperado '$StoreCode'). Se aborta para evitar sobrescribir."
        }
    } catch {
        if ($_.Exception.Message -like "*pertenece a otra tienda*") {
            throw
        }
        throw "No se pudo validar el archivo existente '$outProfile': $($_.Exception.Message)"
    }
}

$resolvedKitRoot = Resolve-ProductionKitRoot -ScriptDir $PSScriptRoot -ExplicitKitRoot $KitRoot
$kitIdentity = Get-KitIdentity -KitRoot $resolvedKitRoot
$effectiveBuildCommit = ""
if (-not [string]::IsNullOrWhiteSpace($BuildCommit)) {
    $effectiveBuildCommit = $BuildCommit.Trim()
} elseif (-not [string]::IsNullOrWhiteSpace($kitIdentity.kit_commit_sha)) {
    $effectiveBuildCommit = $kitIdentity.kit_commit_sha
}

$candidates = @()
if (-not [string]::IsNullOrWhiteSpace($WizardPath)) {
    $candidates += $WizardPath
}
$candidates += (Join-Path $resolvedKitRoot "store-port-wizard.exe")
$candidates += (Join-Path $resolvedKitRoot "store-port-wizard\store-port-wizard.exe")
$candidates += (Join-Path $WorkDir "tools\store-port-wizard.exe")
$candidates += (Join-Path $WorkDir "store-port-wizard.exe")
$candidates += (Join-Path $PSScriptRoot "store-port-wizard.exe")
$candidates += (Join-Path $PSScriptRoot "..\store-port-wizard\store-port-wizard.exe")
$candidates += ".\store-port-wizard.exe"
$candidates = @($candidates | Select-Object -Unique)

$resolvedWizard = $null
foreach ($c in $candidates) {
    if (Test-Path -LiteralPath $c -PathType Leaf) {
        $resolvedWizard = (Resolve-Path -LiteralPath $c).Path
        break
    }
}

if (-not $resolvedWizard -and -not $NonInteractive -and [Environment]::UserInteractive) {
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

$wizardArgs = @("--out", $outProfile, "--store-code", $StoreCode, "--store-name", $StoreName, "--store-role", $StoreRole)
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

Write-Host "Ejecutando store-port-wizard.exe para tienda '$StoreName' ($StoreCode, rol: $StoreRole)..." -ForegroundColor Cyan
Write-RedactedLog -WorkDir $WorkDir -Message "Iniciando captura hardware para $StoreCode ($StoreName, $StoreRole)." -SecretValues $secretValues | Out-Null

& $resolvedWizard @wizardArgs
if ($LASTEXITCODE -ne 0) {
    Write-RedactedLog -WorkDir $WorkDir -Level "ERROR" -Message "store-port-wizard.exe falló para $StoreCode con código $LASTEXITCODE." -SecretValues $secretValues | Out-Null
    throw "store-port-wizard.exe falló con código de salida $LASTEXITCODE"
}

if (-not (Test-Path -LiteralPath $outProfile -PathType Leaf)) {
    throw "store-port-wizard.exe terminó pero no generó '$outProfile'."
}

$profileObj = Get-Content -LiteralPath $outProfile -Raw -Encoding UTF8 | ConvertFrom-Json
$payloadObj = Get-ObjectPropertyValue -Object $profileObj -Name "payload" -Default $null
if ($null -eq $payloadObj) {
    throw "El perfil generado '$outProfile' no contiene el objeto 'payload'."
}
$generatedCode = [string](Get-ObjectPropertyValue -Object $payloadObj -Name "store_code" -Default "")
if ($generatedCode.Trim().ToLowerInvariant() -ne $StoreCode) {
    throw "El perfil generado contiene store_code='$generatedCode', pero se esperaba '$StoreCode'."
}
$storeId = [string](Get-ObjectPropertyValue -Object $payloadObj -Name "store_id" -Default "")
$profileMasterUrl = [string](Get-ObjectPropertyValue -Object $payloadObj -Name "master_api_url" -Default "")
$effectiveMasterUrl = if (-not [string]::IsNullOrWhiteSpace($profileMasterUrl)) { $profileMasterUrl } elseif (-not [string]::IsNullOrWhiteSpace($MasterUrl)) { $MasterUrl.Trim() } else { "" }

$profileSha256 = Get-FileSha256Lower -Path $outProfile
$capturedAt = Get-CutoverUtcNowIso
$effectiveSessionId = if (-not [string]::IsNullOrWhiteSpace($SessionId)) { $SessionId.Trim() } else { "" }

Copy-Item -LiteralPath $outProfile -Destination (Join-Path $usbDir "store-profile.json") -Force
$credSrc = Join-Path $OutDir "store-credentials.json"
if (Test-Path -LiteralPath $credSrc -PathType Leaf) {
    Copy-Item -LiteralPath $credSrc -Destination (Join-Path $usbDir ("store-credentials-" + $StoreCode + ".json")) -Force
}

$exportFileName = ""
$exportSha256 = ""
$exportCapturedAt = ""
$outExportCopy = ""

if (-not [string]::IsNullOrWhiteSpace($ExportFdbPath)) {
    if (-not (Test-Path -LiteralPath $ExportFdbPath -PathType Leaf)) {
        throw "No se encontró el archivo exportado indicado en -ExportFdbPath: '$ExportFdbPath'"
    }
    $resolvedExportSrc = (Resolve-Path -LiteralPath $ExportFdbPath).Path
    $srcLeaf = Split-Path -Leaf $resolvedExportSrc
    if ($srcLeaf -imatch ('^' + [regex]::Escape($StoreCode) + '[-_]')) {
        $exportFileName = $srcLeaf
    } else {
        $exportFileName = $StoreCode + "-" + $srcLeaf
    }

    $srcSha256 = Get-FileSha256Lower -Path $resolvedExportSrc
    $outExportCopy = Join-Path $OutDir $exportFileName
    if (Test-Path -LiteralPath $outExportCopy -PathType Leaf) {
        Set-ItemProperty -LiteralPath $outExportCopy -Name IsReadOnly -Value $false
    }
    Copy-Item -LiteralPath $resolvedExportSrc -Destination $outExportCopy -Force
    Set-ItemProperty -LiteralPath $outExportCopy -Name IsReadOnly -Value $false
    $copySha256 = Get-FileSha256Lower -Path $outExportCopy
    if ($copySha256 -ne $srcSha256) {
        throw "Fallo la verificación SHA-256 al copiar el exportado de '$StoreCode'."
    }
    $exportSha256 = $copySha256
    $exportCapturedAt = Get-CutoverUtcNowIso
}

$manifest = [ordered]@{
    schema_version   = 1
    store_code       = $storeInfo.code
    store_name       = $storeInfo.name
    store_role       = $storeInfo.role
    store_id         = $storeId
    master_url       = $effectiveMasterUrl
    build_commit_sha = $effectiveBuildCommit
    session_id       = $effectiveSessionId
    captured_at      = $capturedAt
    profile_sha256   = $profileSha256
}
if (-not [string]::IsNullOrWhiteSpace($exportFileName)) {
    $manifest.export_file = $exportFileName
    $manifest.export_sha256 = $exportSha256
    $manifest.export_captured_at = $exportCapturedAt
}

$manifestJson = $manifest | ConvertTo-Json -Depth 6
$outManifestPath = Join-Path $OutDir "transfer-manifest.json"
Write-AtomicUtf8File -Path $outManifestPath -Content $manifestJson -Context "transfer-manifest.json" -SecretValues $secretValues

$transferTarget = ""
if (-not [string]::IsNullOrWhiteSpace($TransferDir)) {
    $trimmedTransfer = $TransferDir.Trim().TrimEnd('\', '/')
    if ((Split-Path -Leaf $trimmedTransfer) -ieq $StoreCode) {
        $transferTarget = $trimmedTransfer
    } else {
        $transferTarget = Join-Path $trimmedTransfer $StoreCode
    }
    New-Item -ItemType Directory -Force -Path $transferTarget | Out-Null

    $transferProfile = Join-Path $transferTarget "store-profile.json"
    if (Test-Path -LiteralPath $transferProfile -PathType Leaf) {
        $existingTp = Get-Content -LiteralPath $transferProfile -Raw -Encoding UTF8 | ConvertFrom-Json
        $existingTpPayload = Get-ObjectPropertyValue -Object $existingTp -Name "payload" -Default $null
        $existingTpCode = [string](Get-ObjectPropertyValue -Object $existingTpPayload -Name "store_code" -Default "")
        if (-not [string]::IsNullOrWhiteSpace($existingTpCode) -and ($existingTpCode.Trim().ToLowerInvariant() -ne $StoreCode)) {
            throw "La carpeta de transferencia '$transferTarget' ya contiene un perfil de otra tienda ('$existingTpCode')."
        }
    }
    Copy-Item -LiteralPath $outProfile -Destination $transferProfile -Force
    if (-not [string]::IsNullOrWhiteSpace($outExportCopy)) {
        $transferExport = Join-Path $transferTarget $exportFileName
        if (Test-Path -LiteralPath $transferExport -PathType Leaf) {
            Set-ItemProperty -LiteralPath $transferExport -Name IsReadOnly -Value $false
        }
        Copy-Item -LiteralPath $outExportCopy -Destination $transferExport -Force
        Set-ItemProperty -LiteralPath $transferExport -Name IsReadOnly -Value $false
    }
    Write-AtomicUtf8File -Path (Join-Path $transferTarget "transfer-manifest.json") -Content $manifestJson -Context "transfer-manifest.json" -SecretValues $secretValues
}

$state = Read-CutoverState -WorkDir $WorkDir
$state.store_code = $storeInfo.code
$state.store_name = $storeInfo.name
$state.store_role = $storeInfo.role
if (-not [string]::IsNullOrWhiteSpace($effectiveBuildCommit)) {
    $state.kit_commit_sha = $effectiveBuildCommit
}
if (-not [string]::IsNullOrWhiteSpace($kitIdentity.kit_tag)) {
    $state.kit_tag = $kitIdentity.kit_tag
}
if (-not [string]::IsNullOrWhiteSpace($kitIdentity.kit_sha256)) {
    $state.kit_sha256 = $kitIdentity.kit_sha256
}
if (-not [string]::IsNullOrWhiteSpace($effectiveMasterUrl)) {
    $state.master_url = $effectiveMasterUrl
}
$state.stage = "hardware_captured"
$state.last_verified_at = $capturedAt
$state.last_verified_summary = "Perfil firmado capturado para $($storeInfo.name) ($($storeInfo.code))."
Write-CutoverState -WorkDir $WorkDir -State $state -SecretValues $secretValues | Out-Null

Write-RedactedLog -WorkDir $WorkDir -Message "Captura completada para $StoreCode. profile_sha256=$profileSha256" -SecretValues $secretValues | Out-Null

Write-Host ""
Write-Host "Perfil capturado correctamente:" -ForegroundColor Green
Write-Host "  - Tienda           : $StoreName ($StoreCode, rol: $StoreRole)"
Write-Host "  - Perfil principal : $outProfile"
Write-Host "  - Manifiesto       : $outManifestPath"
Write-Host "  - Copia en USB     : $(Join-Path $usbDir 'store-profile.json')"
if (-not [string]::IsNullOrWhiteSpace($outExportCopy)) {
    Write-Host "  - Exportado copiado: $outExportCopy"
}
if (-not [string]::IsNullOrWhiteSpace($transferTarget)) {
    Write-Host "  - Carpeta transfer : $transferTarget"
}
