<#
.SYNOPSIS
    Prepara, inspecciona, aprueba y aplica la migración de producción para 3 tiendas (master, store2, store3).
.DESCRIPTION
    Valida transferencias firmadas (transfer-manifest.json + store-profile.json), copia
    exportados Firebird a copias privadas escribibles, ejecuta fdb-migrator inspect/apply
    sin exponer DATABASE_URL en argumentos de línea de comandos ni transcripciones, verifica
    los 4 artefactos obligatorios de cada paquete USB y genera return-package-manifest.json.
    Compatible estrictamente con Windows PowerShell 5.1.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS",
    [ValidateSet("Interactive", "Inspect", "Apply")][string]$Mode = "Interactive",
    [string]$MasterFdb,
    [string]$Store2Fdb,
    [string]$Store3Fdb,
    [string]$PostgresUrl,
    [string]$ServerUrl,
    [string]$MigratorPath,
    [string]$InstallerPath,
    [string]$CodigosPath,
    [string]$KitRoot,
    [string]$TransferRoot,
    [string]$ApprovalPath,
    [string]$SessionId,
    [string]$BuildCommit,
    [string]$CutoffAt,
    [switch]$ConfirmNoPostFreezeSales,
    [switch]$NonInteractive,
    [switch]$DryRun,
    [switch]$SqliteOnly,
    [switch]$Apply
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false) } catch {}

$commonPath = Join-Path $PSScriptRoot "cutover-common.ps1"
$secretStorePath = Join-Path $PSScriptRoot "secret-store.ps1"
if (-not (Test-Path -LiteralPath $commonPath -PathType Leaf)) {
    throw "No se encontró el módulo requerido: '$commonPath'"
}
if (-not (Test-Path -LiteralPath $secretStorePath -PathType Leaf)) {
    throw "No se encontró el módulo requerido: '$secretStorePath'"
}
. $commonPath
. $secretStorePath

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

function Select-FolderViaDialog {
    param(
        [string]$Description,
        [string]$InitialDirectory = "C:\"
    )

    if (-not [Environment]::UserInteractive) { return $null }
    try {
        Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop
        $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
        $dialog.Description = $Description
        $dialog.ShowNewFolderButton = $false
        if (-not [string]::IsNullOrWhiteSpace($InitialDirectory) -and (Test-Path -LiteralPath $InitialDirectory)) {
            $dialog.SelectedPath = $InitialDirectory
        }
        $owner = New-Object System.Windows.Forms.Form
        $owner.TopMost = $true
        $owner.StartPosition = [System.Windows.Forms.FormStartPosition]::Manual
        $owner.Location = New-Object System.Drawing.Point(-32000, -32000)
        $owner.Show() | Out-Null
        $owner.Hide()
        try {
            if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
                return $dialog.SelectedPath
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

function ConvertFrom-SecureStringPlain {
    param(
        [Parameter(Mandatory = $true)]
        [System.Security.SecureString]$SecureValue
    )

    $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($SecureValue)
    try {
        return [System.Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
    } finally {
        [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
    }
}

function Read-JsonFile {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "No se encontró el archivo JSON requerido: '$Path'"
    }
    $raw = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
    if ([string]::IsNullOrWhiteSpace($raw)) {
        throw "El archivo JSON está vacío: '$Path'"
    }
    return ($raw | ConvertFrom-Json)
}

function Assert-StoreProfileFile {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ProfilePath,
        [Parameter(Mandatory = $true)]
        $StoreInfo
    )

    $profile = Read-JsonFile -Path $ProfilePath
    $payload = Get-ObjectPropertyValue -Object $profile -Name "payload" -Default $null
    if ($null -eq $payload) {
        throw "El perfil '$ProfilePath' no contiene el objeto 'payload'."
    }
    $profileCode = [string](Get-ObjectPropertyValue -Object $payload -Name "store_code" -Default "")
    $profileRole = [string](Get-ObjectPropertyValue -Object $payload -Name "store_role" -Default "")
    if ($profileCode.Trim().ToLowerInvariant() -ne $StoreInfo.code) {
        throw "Perfil intercambiado en '$ProfilePath': store_code='$profileCode', esperado '$($StoreInfo.code)'."
    }
    if (-not [string]::IsNullOrWhiteSpace($profileRole) -and ($profileRole.Trim().ToLowerInvariant() -ne $StoreInfo.role)) {
        throw "Rol inválido en perfil '$ProfilePath': store_role='$profileRole', esperado '$($StoreInfo.role)'."
    }
    return $profile
}

function Resolve-EffectiveTransferRoot {
    param(
        [string]$ExplicitTransferRoot,
        [string]$BaseWorkDir,
        [string]$ResolvedKitRoot
    )

    if (-not [string]::IsNullOrWhiteSpace($ExplicitTransferRoot)) {
        if (-not (Test-Path -LiteralPath $ExplicitTransferRoot -PathType Container)) {
            throw "No se encontró la carpeta -TransferRoot indicada: '$ExplicitTransferRoot'"
        }
        return (Resolve-Path -LiteralPath $ExplicitTransferRoot).Path
    }

    $autoCandidates = @(
        (Join-Path $BaseWorkDir "transfer"),
        (Join-Path $ResolvedKitRoot "transfer")
    ) | Select-Object -Unique
    foreach ($dir in $autoCandidates) {
        if (-not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        $manifests = @(Get-ChildItem -LiteralPath $dir -Filter "transfer-manifest.json" -Recurse -File -ErrorAction SilentlyContinue)
        if ($manifests.Count -gt 0) {
            return (Resolve-Path -LiteralPath $dir).Path
        }
    }
    return ""
}

function Validate-TransferBundle {
    param(
        [Parameter(Mandatory = $true)]
        [string]$RootDir,
        [string]$ExpectedSessionId = ""
    )

    $allStores = Get-AllStores
    $allManifests = @(Get-ChildItem -LiteralPath $RootDir -Filter "transfer-manifest.json" -Recurse -File -ErrorAction SilentlyContinue)
    if ($allManifests.Count -eq 0) {
        throw "No se encontró ningún transfer-manifest.json dentro de '$RootDir'."
    }

    $byCode = @{}
    foreach ($mf in $allManifests) {
        $mObj = Read-JsonFile -Path $mf.FullName
        $mCode = [string](Get-ObjectPropertyValue -Object $mObj -Name "store_code" -Default "")
        $mCodeNorm = $mCode.Trim().ToLowerInvariant()
        if ([string]::IsNullOrWhiteSpace($mCodeNorm)) {
            throw "transfer-manifest.json sin store_code: '$($mf.FullName)'"
        }
        if (-not $byCode.ContainsKey($mCodeNorm)) {
            $byCode[$mCodeNorm] = @()
        }
        $byCode[$mCodeNorm] += [PSCustomObject]@{
            ManifestPath = $mf.FullName
            ManifestDir  = $mf.DirectoryName
            Manifest     = $mObj
        }
    }

    $validated = @{}
    $seenExportHashes = @{}
    $seenSessionIds = @()
    $parsedTimestamps = @()

    foreach ($st in $allStores) {
        $storeDir = Join-Path $RootDir $st.code
        if (-not (Test-Path -LiteralPath $storeDir -PathType Container)) {
            throw "Falta la carpeta de transferencia para '$($st.name)' ($($st.code)): '$storeDir'."
        }

        $folderManifests = @(Get-ChildItem -LiteralPath $storeDir -Filter "transfer-manifest.json" -Recurse -File -ErrorAction SilentlyContinue)
        if ($folderManifests.Count -eq 0) {
            throw "Falta transfer-manifest.json para '$($st.name)' ($($st.code)) en '$storeDir'."
        }
        if ($folderManifests.Count -gt 1) {
            throw "Ambigüedad: se encontraron múltiples transfer-manifest.json para '$($st.name)' ($($st.code)) en '$storeDir'."
        }

        if ($byCode.ContainsKey($st.code) -and $byCode[$st.code].Count -gt 1) {
            throw "Ambigüedad: existen múltiples transfer-manifest.json con store_code='$($st.code)' en '$RootDir'."
        }

        $manifestPath = $folderManifests[0].FullName
        $manifestDir = $folderManifests[0].DirectoryName
        $manifest = Read-JsonFile -Path $manifestPath

        $mCode = ([string](Get-ObjectPropertyValue -Object $manifest -Name "store_code" -Default "")).Trim().ToLowerInvariant()
        $mRole = ([string](Get-ObjectPropertyValue -Object $manifest -Name "store_role" -Default "")).Trim().ToLowerInvariant()
        if ($mCode -ne $st.code) {
            throw "Tienda intercambiada en '$manifestPath': store_code='$mCode', carpeta esperada '$($st.code)'."
        }
        if ($mRole -ne $st.role) {
            throw "Rol inválido en '$manifestPath': store_role='$mRole', esperado '$($st.role)'."
        }

        $profilePath = Join-Path $manifestDir "store-profile.json"
        $null = Assert-StoreProfileFile -ProfilePath $profilePath -StoreInfo $st
        $expectedProfileSha = ([string](Get-ObjectPropertyValue -Object $manifest -Name "profile_sha256" -Default "")).Trim().ToLowerInvariant()
        if ([string]::IsNullOrWhiteSpace($expectedProfileSha)) {
            throw "Falta profile_sha256 en '$manifestPath'."
        }
        $actualProfileSha = Get-FileSha256Lower -Path $profilePath
        if ($actualProfileSha -ne $expectedProfileSha) {
            throw "SHA-256 inválido para store-profile.json de '$($st.code)' (esperado $expectedProfileSha, real $actualProfileSha)."
        }

        $mSessionId = ([string](Get-ObjectPropertyValue -Object $manifest -Name "session_id" -Default "")).Trim()
        if (-not [string]::IsNullOrWhiteSpace($ExpectedSessionId) -and ($mSessionId -ne $ExpectedSessionId.Trim())) {
            throw "session_id obsoleto o distinto para '$($st.code)': '$mSessionId' (esperado '$($ExpectedSessionId.Trim())')."
        }
        if (-not [string]::IsNullOrWhiteSpace($mSessionId)) {
            $seenSessionIds += $mSessionId
        }

        $capturedAtStr = ([string](Get-ObjectPropertyValue -Object $manifest -Name "captured_at" -Default "")).Trim()
        $capturedDto = [DateTimeOffset]::MinValue
        if ([string]::IsNullOrWhiteSpace($capturedAtStr) -or -not [DateTimeOffset]::TryParse($capturedAtStr, [ref]$capturedDto)) {
            throw "captured_at faltante o inválido en '$manifestPath': '$capturedAtStr'."
        }

        $exportFile = ([string](Get-ObjectPropertyValue -Object $manifest -Name "export_file" -Default "")).Trim()
        $exportShaExpected = ([string](Get-ObjectPropertyValue -Object $manifest -Name "export_sha256" -Default "")).Trim().ToLowerInvariant()
        $exportCapturedAtStr = ([string](Get-ObjectPropertyValue -Object $manifest -Name "export_captured_at" -Default "")).Trim()
        if ([string]::IsNullOrWhiteSpace($exportFile) -or [string]::IsNullOrWhiteSpace($exportShaExpected)) {
            throw "Falta export_file o export_sha256 en '$manifestPath' para '$($st.name)' ($($st.code))."
        }

        $exportPath = Join-Path $manifestDir $exportFile
        if (-not (Test-Path -LiteralPath $exportPath -PathType Leaf)) {
            throw "No se encontró el exportado declarado '$exportFile' para '$($st.code)' en '$manifestDir'."
        }
        $extraExports = @(Get-ChildItem -LiteralPath $manifestDir -File -ErrorAction SilentlyContinue | Where-Object {
            $_.Extension -imatch '^\.(fdb|fbk|zip)$' -and $_.Name -ine $exportFile
        })
        if ($extraExports.Count -gt 0) {
            throw "Ambigüedad: hay múltiples archivos exportados en '$manifestDir' para '$($st.code)'."
        }

        $actualExportSha = Get-FileSha256Lower -Path $exportPath
        if ($actualExportSha -ne $exportShaExpected) {
            throw "SHA-256 inválido para el exportado '$exportFile' de '$($st.code)' (esperado $exportShaExpected, real $actualExportSha)."
        }
        if ($seenExportHashes.ContainsKey($actualExportSha)) {
            throw "Exportado duplicado: '$($st.code)' tiene el mismo SHA-256 que '$($seenExportHashes[$actualExportSha])'."
        }
        $seenExportHashes[$actualExportSha] = $st.code

        $exportDto = $capturedDto
        if (-not [string]::IsNullOrWhiteSpace($exportCapturedAtStr)) {
            if (-not [DateTimeOffset]::TryParse($exportCapturedAtStr, [ref]$exportDto)) {
                throw "export_captured_at inválido en '$manifestPath': '$exportCapturedAtStr'."
            }
        }
        $parsedTimestamps += $exportDto

        $validated[$st.code] = [PSCustomObject]@{
            StoreCode        = $st.code
            StoreName        = $st.name
            StoreRole        = $st.role
            ManifestPath     = $manifestPath
            ProfilePath      = $profilePath
            ExportPath       = $exportPath
            ExportSha256     = $actualExportSha
            ProfileSha256    = $actualProfileSha
            SessionId        = $mSessionId
            CapturedAt       = $capturedAtStr
            ExportCapturedAt = if (-not [string]::IsNullOrWhiteSpace($exportCapturedAtStr)) { $exportCapturedAtStr } else { $capturedAtStr }
            MasterUrl        = ([string](Get-ObjectPropertyValue -Object $manifest -Name "master_url" -Default "")).Trim()
            BuildCommitSha   = ([string](Get-ObjectPropertyValue -Object $manifest -Name "build_commit_sha" -Default "")).Trim()
        }
    }

    $uniqueSessions = @($seenSessionIds | Select-Object -Unique)
    if ($uniqueSessions.Count -gt 1) {
        throw "Las 3 tiendas tienen session_id incompatibles: $($uniqueSessions -join ', ')."
    }

    if ($parsedTimestamps.Count -eq 3) {
        $minTs = ($parsedTimestamps | Sort-Object)[0]
        $maxTs = ($parsedTimestamps | Sort-Object)[2]
        if (($maxTs - $minTs).TotalHours -gt 24) {
            throw "Las marcas de captura de las 3 tiendas difieren por más de 24 horas ($($minTs.ToString('o')) vs $($maxTs.ToString('o')))."
        }
    }

    return $validated
}

function Resolve-CodigosZip {
    param(
        [string]$ExplicitPath,
        [string]$SnapshotZipPath,
        [string]$InitialDirectory = "C:\",
        [switch]$NoPrompt
    )

    $selected = $null
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath)) {
            throw "No se encontró la ruta de códigos indicada: '$ExplicitPath'"
        }
        $selected = (Resolve-Path -LiteralPath $ExplicitPath).Path
    } elseif (-not $NoPrompt -and [Environment]::UserInteractive) {
        $selected = Select-FolderViaDialog `
            -Description "Opcional: Seleccione la carpeta 'codigos' para reconciliar etiquetas (Cancelar para omitir). La carpeta original NO se modificará." `
            -InitialDirectory $InitialDirectory
    }

    if ([string]::IsNullOrWhiteSpace($selected)) {
        return $null
    }

    if (Test-Path -LiteralPath $selected -PathType Leaf) {
        if ([System.IO.Path]::GetExtension($selected) -ine ".zip") {
            throw "La ruta de códigos debe ser una carpeta o un archivo .zip: '$selected'"
        }
        return [PSCustomObject]@{ ZipPath = $selected; SourcePath = $selected; IsTemp = $false }
    }

    Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction Stop
    $snapDir = Split-Path -Parent $SnapshotZipPath
    if (-not [string]::IsNullOrWhiteSpace($snapDir)) {
        New-Item -ItemType Directory -Force -Path $snapDir | Out-Null
    }
    if (Test-Path -LiteralPath $SnapshotZipPath) {
        Remove-Item -LiteralPath $SnapshotZipPath -Force
    }
    Write-Host "Creando copia temporal (solo lectura) de la carpeta de códigos: $selected" -ForegroundColor Cyan
    [System.IO.Compression.ZipFile]::CreateFromDirectory($selected, $SnapshotZipPath)
    return [PSCustomObject]@{ ZipPath = $SnapshotZipPath; SourcePath = $selected; IsTemp = $true }
}

function Resolve-StoreFdb {
    param(
        [string]$StoreKey,
        [string]$StoreLabel,
        [string]$ExplicitPath,
        [string]$ResolvedKitRoot,
        [switch]$NoPrompt
    )

    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "No se encontró el archivo indicado para '$StoreLabel': '$ExplicitPath'"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }

    $patternsByStore = @{
        master = @("master*.fdb", "master*.fbk", "master*.zip", "tienda1*.fdb", "tienda1*.fbk", "tienda1*.zip", "principal*.fdb", "principal*.fbk")
        store2 = @("store2*.fdb", "store2*.fbk", "store2*.zip", "tienda2*.fdb", "tienda2*.fbk", "tienda2*.zip", "sucursal2*.fdb", "sucursal2*.fbk")
        store3 = @("store3*.fdb", "store3*.fbk", "store3*.zip", "tienda3*.fdb", "tienda3*.fbk", "tienda3*.zip", "sucursal3*.fdb", "sucursal3*.fbk")
    }

    if (-not [string]::IsNullOrWhiteSpace($ResolvedKitRoot) -and (Test-Path -LiteralPath $ResolvedKitRoot -PathType Container)) {
        $patterns = $patternsByStore[$StoreKey]
        $matches = @()
        if ($patterns) {
            foreach ($pat in $patterns) {
                $hits = Get-ChildItem -LiteralPath $ResolvedKitRoot -Filter $pat -File -ErrorAction SilentlyContinue | Where-Object {
                    $_.Name -notlike 'POS-Production-Kit*.zip' -and
                    $_.Name -notlike 'POS-LocalTest*.zip' -and
                    $_.Name -notlike 'Firebird-*.zip'
                }
                if ($hits) { $matches += $hits }
            }
        }
        $matches = @($matches | Sort-Object -Property FullName -Unique)
        if ($matches.Count -gt 1) {
            throw "Ambigüedad: se encontraron múltiples archivos candidatos para '$StoreLabel' en '$ResolvedKitRoot'."
        }
        if ($matches.Count -eq 1) {
            $detected = $matches[0].FullName
            if ($NoPrompt) {
                return $detected
            }
            Write-Host ""
            Write-Host "[$StoreLabel] Archivo detectado en '$ResolvedKitRoot': $detected" -ForegroundColor Cyan
            $useDetected = Read-Host "¿Usar este archivo para ${StoreLabel}? [S/n] (Enter = Sí)"
            if ([string]::IsNullOrWhiteSpace($useDetected) -or $useDetected -match '^[SsYy]$') {
                return $detected
            }
        }
    }

    if ($NoPrompt) {
        throw "No se proporcionó el archivo exportado para '$StoreLabel' en modo no interactivo."
    }

    Write-Host ""
    Write-Host "Seleccione el archivo exportado (.fdb / .fbk / .zip) para: $StoreLabel" -ForegroundColor Cyan
    $initialDir = if (-not [string]::IsNullOrWhiteSpace($ResolvedKitRoot) -and (Test-Path -LiteralPath $ResolvedKitRoot -PathType Container)) { $ResolvedKitRoot } else { "C:\" }
    $selected = Select-FileViaDialog `
        -Title "Seleccione base exportada (.fdb, .fbk o .zip) para $StoreLabel" `
        -Filter "Base de datos / Respaldo (*.fdb;*.fbk;*.zip)|*.fdb;*.fbk;*.zip|Todos (*.*)|*.*" `
        -InitialDirectory $initialDir
    if (-not [string]::IsNullOrWhiteSpace($selected) -and (Test-Path -LiteralPath $selected -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $selected).Path
    }

    $prompted = Read-Host "Escriba la ruta completa al archivo exportado (.fdb / .fbk / .zip) de '$StoreLabel' (o Enter para cancelar)"
    if ([string]::IsNullOrWhiteSpace($prompted) -or -not (Test-Path -LiteralPath $prompted -PathType Leaf)) {
        throw "No se proporcionó un archivo válido para '$StoreLabel'."
    }
    return (Resolve-Path -LiteralPath $prompted).Path
}

function Copy-FirebirdRuntimeFiles {
    param([string]$SourceDir, [string]$TargetDir)
    $files = Get-Firebird13Files
    foreach ($rel in $files) {
        $src = Join-Path $SourceDir $rel
        if (Test-Path -LiteralPath $src -PathType Leaf) {
            $dst = Join-Path $TargetDir $rel
            $dstDir = Split-Path -Parent $dst
            if (-not [string]::IsNullOrWhiteSpace($dstDir) -and -not (Test-Path -LiteralPath $dstDir -PathType Container)) {
                New-Item -ItemType Directory -Force -Path $dstDir | Out-Null
            }
            Copy-Item -LiteralPath $src -Destination $dst -Force
        }
    }
    $targetFbembed = Join-Path $TargetDir "fbembed.dll"
    $targetFbclient = Join-Path $TargetDir "fbclient.dll"
    if ((Test-Path -LiteralPath $targetFbembed -PathType Leaf) -and (-not (Test-Path -LiteralPath $targetFbclient -PathType Leaf))) {
        Copy-Item -LiteralPath $targetFbembed -Destination $targetFbclient -Force
    }
}

function Expand-FirebirdZip {
    param([string]$ZipPath, [string]$FbembedDir, [string]$MigratorDir)
    Write-Host "Extrayendo '$ZipPath' en '$FbembedDir'..." -ForegroundColor Cyan
    Expand-Archive -LiteralPath $ZipPath -DestinationPath $FbembedDir -Force
    $foundDll = Get-ChildItem -LiteralPath $FbembedDir -Filter "fbembed.dll" -Recurse -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $foundDll) {
        throw "El archivo ZIP '$ZipPath' no contiene fbembed.dll."
    }
    if ($foundDll.DirectoryName -ne $FbembedDir) {
        Copy-FirebirdRuntimeFiles -SourceDir $foundDll.DirectoryName -TargetDir $FbembedDir
    }
    Copy-FirebirdRuntimeFiles -SourceDir $FbembedDir -TargetDir $MigratorDir
}

function Ensure-FirebirdWin32Dlls {
    param([string]$MigratorDir, [string]$FbembedDir, [string]$ResolvedKitRoot, [switch]$NoPrompt)
    $fbembedInMigrator = Join-Path $MigratorDir "fbembed.dll"
    $fbclientInMigrator = Join-Path $MigratorDir "fbclient.dll"
    if (Test-Path -LiteralPath $fbembedInMigrator -PathType Leaf) {
        if (-not (Test-Path -LiteralPath $fbclientInMigrator -PathType Leaf)) {
            Copy-Item -LiteralPath $fbembedInMigrator -Destination $fbclientInMigrator -Force
        }
        if ((-not (Test-Path -LiteralPath (Join-Path $FbembedDir "fbembed.dll") -PathType Leaf)) -or (-not (Test-Path -LiteralPath (Join-Path $FbembedDir "fbclient.dll") -PathType Leaf))) {
            Copy-FirebirdRuntimeFiles -SourceDir $MigratorDir -TargetDir $FbembedDir
        }
        return
    }
    $dllDirs = @(
        $FbembedDir,
        (Join-Path $ResolvedKitRoot "fbembed"),
        (Join-Path $ResolvedKitRoot "fdb-migrator-win32"),
        (Join-Path $PSScriptRoot "..\fbembed"),
        (Join-Path $PSScriptRoot "..\fdb-migrator-win32"),
        (Join-Path $PSScriptRoot "..\local-test\fbembed"),
        "C:\POS\local-test\fbembed"
    ) | Select-Object -Unique
    foreach ($dir in $dllDirs) {
        if (Test-Path -LiteralPath (Join-Path $dir "fbembed.dll") -PathType Leaf) {
            Copy-FirebirdRuntimeFiles -SourceDir $dir -TargetDir $FbembedDir
            Copy-FirebirdRuntimeFiles -SourceDir $dir -TargetDir $MigratorDir
            return
        }
    }
    $zipDirs = @($FbembedDir, $WorkDir, $ResolvedKitRoot, $PSScriptRoot)
    if ($env:USERPROFILE) { $zipDirs += (Join-Path $env:USERPROFILE "Downloads") }
    foreach ($dir in ($zipDirs | Select-Object -Unique)) {
        if (-not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        $zip = Get-ChildItem -LiteralPath $dir -Filter "Firebird-2.5.9*Win32*embed*.zip" -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($zip) {
            Expand-FirebirdZip -ZipPath $zip.FullName -FbembedDir $FbembedDir -MigratorDir $MigratorDir
            return
        }
    }
    if (-not $NoPrompt) {
        Write-Host "[AVISO] Falta fbembed.dll (Firebird 2.5.9 Win32 Embedded) en '$MigratorDir'." -ForegroundColor Yellow
        Write-Host "  [D] Descargar Firebird-2.5.9.27139-0_Win32_embed.zip desde GitHub oficial"
        Write-Host "  [B] Seleccionar ZIP o fbembed.dll manualmente"
        Write-Host "  [C] Cancelar"
        $choice = Read-Host "Seleccione una opción (D/B/C)"
        if ($choice -match '^[Dd]$') {
            $url = "https://github.com/FirebirdSQL/firebird/releases/download/R2_5_9/Firebird-2.5.9.27139-0_Win32_embed.zip"
            $zipDest = Join-Path $FbembedDir "Firebird-2.5.9.27139-0_Win32_embed.zip"
            [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
            Invoke-WebRequest -Uri $url -OutFile $zipDest -UseBasicParsing
            Expand-FirebirdZip -ZipPath $zipDest -FbembedDir $FbembedDir -MigratorDir $MigratorDir
            return
        }
        if ($choice -match '^[Bb]$') {
            $picked = Select-FileViaDialog -Title "Seleccione Firebird-2.5.9.27139-0_Win32_embed.zip o fbembed.dll" -Filter "ZIP o fbembed.dll|*.zip;fbembed.dll|Todos (*.*)|*.*" -InitialDirectory "C:\"
            if ([string]::IsNullOrWhiteSpace($picked)) { $picked = Read-Host "Ruta al ZIP o a fbembed.dll" }
            if (-not [string]::IsNullOrWhiteSpace($picked) -and (Test-Path -LiteralPath $picked -PathType Leaf)) {
                if ($picked -match '\.zip$') {
                    Expand-FirebirdZip -ZipPath $picked -FbembedDir $FbembedDir -MigratorDir $MigratorDir
                    return
                } elseif ((Split-Path -Leaf $picked) -ieq "fbembed.dll") {
                    $srcDir = Split-Path -Parent $picked
                    Copy-FirebirdRuntimeFiles -SourceDir $srcDir -TargetDir $FbembedDir
                    Copy-FirebirdRuntimeFiles -SourceDir $srcDir -TargetDir $MigratorDir
                    return
                }
            }
        }
    }
    throw "Falta fbembed.dll (Firebird 2.5.9 Win32 Embedded) para fdb-migrator.exe en '$MigratorDir'."
}

function Resolve-Migrator {
    param([string]$ExplicitPath, [string]$BaseWorkDir, [string]$ResolvedKitRoot, [switch]$NoPrompt)
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) { $candidates += $ExplicitPath }
    $candidates += (Join-Path $ResolvedKitRoot "fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $ResolvedKitRoot "fdb-migrator.exe")
    $candidates += (Join-Path $BaseWorkDir "tools\fdb-migrator.exe")
    $candidates += (Join-Path $BaseWorkDir "fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $PSScriptRoot "..\fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $PSScriptRoot "fdb-migrator.exe")
    $candidates += ".\fdb-migrator.exe"
    $candidates = @($candidates | Select-Object -Unique)

    $resolved = $null
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c -PathType Leaf) {
            $resolved = (Resolve-Path -LiteralPath $c).Path
            break
        }
    }
    if (-not $resolved -and -not $NoPrompt) {
        $selected = Select-FileViaDialog -Title "Seleccione fdb-migrator.exe (Win32 x86)" -Filter "fdb-migrator.exe|fdb-migrator.exe|Ejecutables (*.exe)|*.exe" -InitialDirectory $BaseWorkDir
        if (-not [string]::IsNullOrWhiteSpace($selected) -and (Test-Path -LiteralPath $selected -PathType Leaf)) {
            $resolved = (Resolve-Path -LiteralPath $selected).Path
        } else {
            $prompted = Read-Host "Escriba la ruta completa a fdb-migrator.exe (o Enter para cancelar)"
            if (-not [string]::IsNullOrWhiteSpace($prompted) -and (Test-Path -LiteralPath $prompted -PathType Leaf)) {
                $resolved = (Resolve-Path -LiteralPath $prompted).Path
            }
        }
    }
    if (-not $resolved) {
        throw "No se encontró fdb-migrator.exe. Pase -MigratorPath o cópielo en '$BaseWorkDir\tools\fdb-migrator.exe'."
    }
    Ensure-FirebirdWin32Dlls -MigratorDir (Split-Path -Parent $resolved) -FbembedDir (Join-Path $BaseWorkDir "fbembed") -ResolvedKitRoot $ResolvedKitRoot -NoPrompt:$NoPrompt
    return $resolved
}

function Resolve-DesktopInstaller {
    param([string]$ExplicitPath, [string]$BaseWorkDir, [string]$ResolvedKitRoot, [switch]$NoPrompt)
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (Test-Path -LiteralPath $ExplicitPath -PathType Leaf) {
            $ext = [System.IO.Path]::GetExtension($ExplicitPath).ToLowerInvariant()
            if ($ext -ne ".exe" -and $ext -ne ".msi") {
                throw "El instalador indicado debe ser .exe o .msi: '$ExplicitPath'"
            }
            return (Resolve-Path -LiteralPath $ExplicitPath).Path
        }
        throw "No se encontró el instalador indicado en -InstallerPath: '$ExplicitPath'"
    }
    $searchDirs = @(
        (Join-Path $ResolvedKitRoot "installer"),
        (Join-Path $ResolvedKitRoot "installers"),
        $ResolvedKitRoot,
        (Join-Path $BaseWorkDir "installer"),
        (Join-Path $BaseWorkDir "installers"),
        (Join-Path $BaseWorkDir "tools"),
        $BaseWorkDir,
        $PSScriptRoot
    ) | Select-Object -Unique
    foreach ($dir in $searchDirs) {
        if (-not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        $match = Get-ChildItem -LiteralPath $dir -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^(pos-desktop|POS.*Boutique).*\.(msi|exe)$' } |
            Sort-Object Name -Descending |
            Select-Object -First 1
        if ($match) {
            return $match.FullName
        }
    }
    if (-not $NoPrompt) {
        Write-Host "[AVISO] No se detectó automáticamente el instalador de pos-desktop (.msi/.exe)." -ForegroundColor Yellow
        $picked = Select-FileViaDialog -Title "Seleccione el instalador de pos-desktop (.msi/.exe)" -Filter "Instaladores (*.msi;*.exe)|*.msi;*.exe|Todos (*.*)|*.*" -InitialDirectory $BaseWorkDir
        if (-not [string]::IsNullOrWhiteSpace($picked) -and (Test-Path -LiteralPath $picked -PathType Leaf)) {
            return (Resolve-Path -LiteralPath $picked).Path
        }
    }
    return $null
}

function Restore-FbkToTempFdb {
    param(
        [string]$FbkPath,
        [string]$MigratorDir,
        [string]$TempDir
    )

    $gbakExe = Join-Path $MigratorDir "gbak.exe"
    if (-not (Test-Path -LiteralPath $gbakExe -PathType Leaf)) {
        throw "Se requiere gbak.exe en '$MigratorDir' para restaurar archivos .fbk."
    }

    $restoredFdb = Join-Path $TempDir "restored-PDVDATA.FDB"
    Write-Host "Restaurando respaldo .fbk con gbak.exe..." -ForegroundColor Cyan
    $prevFirebird = $env:FIREBIRD
    try {
        $env:FIREBIRD = $MigratorDir
        & $gbakExe -c -user SYSDBA -password masterkey "$FbkPath" "$restoredFdb"
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $restoredFdb -PathType Leaf)) {
            throw "gbak.exe falló al restaurar '$FbkPath' (código de salida: $LASTEXITCODE)."
        }
    } finally {
        $env:FIREBIRD = $prevFirebird
    }
    return $restoredFdb
}

function Import-ExportedDbToRaw {
    param(
        [string]$StoreKey,
        [string]$SourcePath,
        [string]$RawCopyPath,
        [string]$MigratorDir
    )

    $ext = [System.IO.Path]::GetExtension($SourcePath).ToLowerInvariant()
    $tempWorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("pos-import-" + $StoreKey + "-" + [Guid]::NewGuid().ToString("N"))

    try {
        $fdbToCopy = $null

        if ($ext -eq ".zip") {
            New-Item -ItemType Directory -Force -Path $tempWorkDir | Out-Null
            Write-Host "[$StoreKey] Extrayendo archivo ZIP '$SourcePath'..." -ForegroundColor Cyan
            Expand-Archive -LiteralPath $SourcePath -DestinationPath $tempWorkDir -Force
            $innerMatches = @(Get-ChildItem -LiteralPath $tempWorkDir -Recurse -File -ErrorAction SilentlyContinue |
                Where-Object { $_.Extension -imatch '^\.(fdb|fbk)$' })
            if ($innerMatches.Count -eq 0) {
                throw "El archivo ZIP '$SourcePath' para '$StoreKey' no contiene ningún archivo .fdb ni .fbk."
            }
            if ($innerMatches.Count -gt 1) {
                throw "Ambigüedad: el archivo ZIP '$SourcePath' para '$StoreKey' contiene múltiples archivos .fdb/.fbk."
            }
            $inner = $innerMatches[0]
            if ($inner.Extension -ieq ".fbk") {
                $fdbToCopy = Restore-FbkToTempFdb -FbkPath $inner.FullName -MigratorDir $MigratorDir -TempDir $tempWorkDir
            } else {
                $fdbToCopy = $inner.FullName
            }
        } elseif ($ext -eq ".fbk") {
            New-Item -ItemType Directory -Force -Path $tempWorkDir | Out-Null
            $fdbToCopy = Restore-FbkToTempFdb -FbkPath $SourcePath -MigratorDir $MigratorDir -TempDir $tempWorkDir
        } elseif ($ext -eq ".fdb") {
            $fdbToCopy = $SourcePath
        } else {
            throw "Formato de archivo no soportado '$SourcePath' para '$StoreKey'. Use .fdb, .fbk o .zip."
        }

        if (Test-Path -LiteralPath $RawCopyPath -PathType Leaf) {
            Set-ItemProperty -LiteralPath $RawCopyPath -Name IsReadOnly -Value $false
        }

        Write-Host "Copiando [$StoreKey] -> copia privada escribible '$RawCopyPath'..."
        Copy-Item -LiteralPath $fdbToCopy -Destination $RawCopyPath -Force
        Set-ItemProperty -LiteralPath $RawCopyPath -Name IsReadOnly -Value $false
        $h1 = Get-FileSha256Lower -Path $fdbToCopy
        $h2 = Get-FileSha256Lower -Path $RawCopyPath
        if ($h1 -ne $h2) {
            throw "Fallo la verificación SHA-256 para '$StoreKey': Origen=$h1 Copia=$h2"
        }
        Write-Host "  [$StoreKey] SHA-256 verificado ($h2)." -ForegroundColor Green
        return $h2
    } finally {
        if (Test-Path -LiteralPath $tempWorkDir) {
            Remove-Item -LiteralPath $tempWorkDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

function Get-CleanupCsvStats {
    param([string]$PlanDir)

    $stats = @{
        merges     = 0
        exclusions = 0
        missing    = 0
    }
    $cleanupCsv = Join-Path $PlanDir "cleanup-review.csv"
    if (Test-Path -LiteralPath $cleanupCsv -PathType Leaf) {
        $rows = @(Import-Csv -LiteralPath $cleanupCsv -Encoding UTF8)
        foreach ($r in $rows) {
            $action = ([string](Get-ObjectPropertyValue -Object $r -Name "action" -Default "")).Trim().ToLowerInvariant()
            $decision = ([string](Get-ObjectPropertyValue -Object $r -Name "decision" -Default "")).Trim().ToLowerInvariant()
            $status = $action
            if ([string]::IsNullOrWhiteSpace($status)) { $status = $decision }
            if ($status -like "*merge*") {
                $stats.merges += 1
            } elseif ($status -like "*exclud*" -or $status -like "*retir*" -or $status -like "*drop*" -or $status -like "*remov*") {
                $stats.exclusions += 1
            }
        }
    }
    $mergesCsv = Join-Path $PlanDir "product-merges.csv"
    if ($stats.merges -eq 0 -and (Test-Path -LiteralPath $mergesCsv -PathType Leaf)) {
        $stats.merges = @(Import-Csv -LiteralPath $mergesCsv -Encoding UTF8).Count
    }
    return $stats
}

function Show-InspectionSummaryTable {
    param(
        [Parameter(Mandatory = $true)]
        $PlanManifest,
        [Parameter(Mandatory = $true)]
        $AuditSummary,
        [Parameter(Mandatory = $true)]
        [string]$PlanDir,
        [hashtable]$CaptureTimesByStore,
        [string]$LabelStatus
    )

    $proposed = Get-ObjectPropertyValue -Object $PlanManifest -Name "proposed_totals" -Default $null
    $proposedStores = @()
    if ($null -ne $proposed) {
        $proposedStores = @(Get-ObjectPropertyValue -Object $proposed -Name "stores" -Default @())
    }
    $auditStores = @(Get-ObjectPropertyValue -Object $AuditSummary -Name "stores" -Default @())
    $csvStats = Get-CleanupCsvStats -PlanDir $PlanDir

    Write-Host ""
    Write-Host "=== Resumen de Inspección (3 Tiendas) ===" -ForegroundColor Green
    Write-Host ("  build_commit : {0}" -f (Get-ObjectPropertyValue -Object $PlanManifest -Name "build_commit" -Default ""))
    Write-Host ("  cleanup_mode : {0}" -f (Get-ObjectPropertyValue -Object $PlanManifest -Name "cleanup_mode" -Default ""))
    Write-Host ("  cutoff_at    : {0}" -f (Get-ObjectPropertyValue -Object $PlanManifest -Name "cutoff_at" -Default ""))
    Write-Host ("  fusiones CSV : {0} | exclusiones/bajas CSV: {1}" -f $csvStats.merges, $csvStats.exclusions)
    Write-Host ("  etiquetas    : {0}" -f $LabelStatus)
    Write-Host ""

    foreach ($stInfo in (Get-AllStores)) {
        $aStore = $auditStores | Where-Object { ([string]$_.store_code).Trim().ToLowerInvariant() -eq $stInfo.code } | Select-Object -First 1
        $pStore = $proposedStores | Where-Object { ([string]$_.store_code).Trim().ToLowerInvariant() -eq $stInfo.code } | Select-Object -First 1

        $captureTime = "n/d"
        if ($null -ne $CaptureTimesByStore -and $CaptureTimesByStore.ContainsKey($stInfo.code) -and -not [string]::IsNullOrWhiteSpace($CaptureTimesByStore[$stInfo.code])) {
            $captureTime = $CaptureTimesByStore[$stInfo.code]
        }

        $missingParts = @()
        if ($null -eq $aStore) { $missingParts += "audit" }
        if ($null -eq $pStore) { $missingParts += "plan" }
        $missingText = if ($missingParts.Count -eq 0) { "ninguno" } else { $missingParts -join "," }

        $stockUnits = if ($null -ne $pStore) { [string](Get-ObjectPropertyValue -Object $pStore -Name "stock_units" -Default 0) } else { "n/d" }
        $prodCount = if ($null -ne $pStore) { [string](Get-ObjectPropertyValue -Object $pStore -Name "product_count" -Default 0) } else { "n/d" }
        $layImported = if ($null -ne $pStore) { [string](Get-ObjectPropertyValue -Object $pStore -Name "layaways_imported" -Default 0) } else { "n/d" }
        $layWrittenOff = if ($null -ne $pStore) { [string](Get-ObjectPropertyValue -Object $pStore -Name "layaways_written_off" -Default 0) } else { "n/d" }

        $layBalance = "n/d"
        if ($null -ne $aStore) {
            $laySum = Get-ObjectPropertyValue -Object $aStore -Name "layaway_summary" -Default $null
            if ($null -ne $laySum) {
                $balCents = Get-ObjectPropertyValue -Object $laySum -Name "total_active_balance_cents" -Default $null
                if ($null -eq $balCents) {
                    $balCents = Get-ObjectPropertyValue -Object $laySum -Name "active_balance_cents" -Default $null
                }
                if ($null -ne $balCents) {
                    $layBalance = ("${0:N2}" -f ([double]$balCents / 100.0))
                } else {
                    $activeCnt = Get-ObjectPropertyValue -Object $laySum -Name "active_positive_balance" -Default 0
                    $layBalance = "activos=$activeCnt"
                }
            }
        }

        Write-Host ("  [{0}] Captura: {1} | Faltantes: {2} | Prod: {3} | Stock: {4} | Fusiones: {5} | Bajas: {6} | Apartados: {7} (baja: {8}, saldo: {9})" -f `
            $stInfo.name, $captureTime, $missingText, $prodCount, $stockUnits, $csvStats.merges, $csvStats.exclusions, $layImported, $layWrittenOff, $layBalance)
    }
    Write-Host ""
}

function Assert-PostgresTargetSafeEmpty {
    param(
        [Parameter(Mandatory = $true)]
        [string]$DatabaseUrl,
        [Parameter(Mandatory = $true)]
        [string]$BaseWorkDir
    )

    Add-PosCutoverToolPaths -WorkDir $BaseWorkDir
    $psqlCmd = Get-Command psql -ErrorAction SilentlyContinue
    if ($null -eq $psqlCmd) {
        throw "No se encontró 'psql' en PATH para verificar que PostgreSQL pos_master esté vacío."
    }

    $parsed = Parse-PostgresUrl -Url $DatabaseUrl
    $prevEnv = $null
    try {
        $prevEnv = Set-PgEnvVars -Parsed $parsed
        $sql = "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public' AND table_name IN ('stores','products','inventory','sales_tickets','layaways','cortes','sync_events');"
        $output = & $psqlCmd.Source -X -A -t -v ON_ERROR_STOP=1 -c $sql 2>&1
        if ($LASTEXITCODE -ne 0) {
            $safeErr = Redact-SecretText -Text (($output | Out-String).Trim()) -SecretValues @($DatabaseUrl, $parsed.Password)
            throw "No se pudo verificar el estado de PostgreSQL con psql: $safeErr"
        }
        $countText = (($output | Out-String).Trim())
        $tableCount = 0
        if (-not [int]::TryParse($countText, [ref]$tableCount)) {
            throw "Respuesta inesperada de psql al verificar tablas existentes: '$countText'"
        }
        if ($tableCount -gt 0) {
            throw "La base de datos PostgreSQL destino ya contiene $tableCount tabla(s) POS vivas. Se bloquea apply para evitar sobrescritura."
        }
    } finally {
        Clear-PgEnvVars -Previous $prevEnv
    }
}

function Resolve-ProtectedPostgresUrl {
    param(
        [Parameter(Mandatory = $true)]
        [string]$SecretFile,
        [string]$ExplicitUrl = "",
        [switch]$NoPrompt
    )

    if (-not [string]::IsNullOrWhiteSpace($ExplicitUrl)) {
        $trimmed = $ExplicitUrl.Trim()
        if ($trimmed -notmatch '^(?i)postgres(?:ql)?://') {
            throw "La URL de PostgreSQL debe iniciar con postgres:// o postgresql://."
        }
        return $trimmed
    }

    if (Test-ProtectedMasterDbUrl -SecretFile $SecretFile) {
        return (Read-ProtectedMasterDbUrl -SecretFile $SecretFile)
    }

    if ($NoPrompt) {
        throw "Falta la credencial protegida '$SecretFile' y no se proporcionó -PostgresUrl en modo no interactivo."
    }

    $securePg = Read-Host "Ingrese DATABASE_URL de pos_master (se guardará cifrada con DPAPI)" -AsSecureString
    $plain = ConvertFrom-SecureStringPlain -SecureValue $securePg
    if ([string]::IsNullOrWhiteSpace($plain)) {
        throw "DATABASE_URL es obligatoria para ejecutar apply."
    }
    Save-ProtectedMasterDbUrl -SecretFile $SecretFile -DatabaseUrl $plain | Out-Null
    return $plain.Trim()
}

function Get-OptionalApprovalCsvSha {
    param([string]$PlanDir)
    $approvedCsv = Join-Path $PlanDir "cleanup-approved.csv"
    if (Test-Path -LiteralPath $approvedCsv -PathType Leaf) {
        return (Get-FileSha256Lower -Path $approvedCsv)
    }
    return $null
}

$effectiveMode = $Mode
if ($Apply.IsPresent -and $Mode -eq "Interactive") {
    $effectiveMode = "Apply"
}

$migRoot = Join-Path $WorkDir "migration"
$rawDir = Join-Path $migRoot "raw"
$planDir = Join-Path $migRoot "plan"
$sqliteDir = Join-Path $migRoot "sqlite"
$reconcileDir = Join-Path $migRoot "reconcile-labels"
$logsDir = Join-Path $migRoot "logs"
$fbembedDir = Join-Path $WorkDir "fbembed"
$bundlesRoot = Join-Path $WorkDir "usb-bundles"
$profilesRoot = Join-Path $WorkDir "profiles"
$keysDir = Join-Path $WorkDir "keys"
$secretFile = Join-Path $keysDir "master-db.dpapi"
$allStores = Get-AllStores
$storeCodes = @("master", "store2", "store3")

$resolvedApprovalPath = if (-not [string]::IsNullOrWhiteSpace($ApprovalPath)) { $ApprovalPath } else { Join-Path $planDir "approval-manifest.json" }
$resolvedKitRoot = Resolve-ProductionKitRoot -ScriptDir $PSScriptRoot -ExplicitKitRoot $KitRoot
$kitIdentity = Get-KitIdentity -KitRoot $resolvedKitRoot
$effectiveBuildCommit = ""
if (-not [string]::IsNullOrWhiteSpace($BuildCommit)) {
    $effectiveBuildCommit = $BuildCommit.Trim()
} elseif (-not [string]::IsNullOrWhiteSpace($kitIdentity.kit_commit_sha)) {
    $effectiveBuildCommit = $kitIdentity.kit_commit_sha
} else {
    $effectiveBuildCommit = "unknown"
}
$effectiveCutoffAt = if (-not [string]::IsNullOrWhiteSpace($CutoffAt)) { $CutoffAt.Trim() } else { Get-CutoverUtcNowIso }
$effectiveSessionId = if (-not [string]::IsNullOrWhiteSpace($SessionId)) { $SessionId.Trim() } else { "" }

foreach ($d in @($WorkDir, $migRoot, $rawDir, $planDir, $sqliteDir, $reconcileDir, $logsDir, $fbembedDir, $bundlesRoot, $profilesRoot, $keysDir)) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}
foreach ($s in $storeCodes) {
    New-Item -ItemType Directory -Force -Path (Join-Path $bundlesRoot $s) | Out-Null
}

$secretValues = @()
$prevPosFbWin32Dir = $env:POS_FB_WIN32_DIR
$hasPrevPosFbWin32Dir = Test-Path Env:POS_FB_WIN32_DIR
$pgUrlPlain = ""
$pgParsedForCleanup = $null

try {
    Write-Host "=== Preparación de Migración de Producción (3 Tiendas, modo: $effectiveMode) ===" -ForegroundColor Cyan
    Write-RedactedLog -WorkDir $WorkDir -Message "Iniciando prepare-production-migration.ps1 (modo=$effectiveMode, dry_run=$($DryRun.IsPresent))." | Out-Null

    $effectiveTransferRoot = Resolve-EffectiveTransferRoot -ExplicitTransferRoot $TransferRoot -BaseWorkDir $WorkDir -ResolvedKitRoot $resolvedKitRoot
    $captureTimesByStore = @{}
    $transferBundle = $null

    if ($effectiveMode -eq "Inspect" -or $effectiveMode -eq "Interactive") {
        $migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir -ResolvedKitRoot $resolvedKitRoot -NoPrompt:$NonInteractive
        $migratorDir = Split-Path -Parent $migratorExe
        $env:POS_FB_WIN32_DIR = $migratorDir

        $rawPaths = @{}
        $rawHashes = @{}

        if (-not [string]::IsNullOrWhiteSpace($effectiveTransferRoot)) {
            Write-Host "Validando transferencias en '$effectiveTransferRoot'..." -ForegroundColor Cyan
            $transferBundle = Validate-TransferBundle -RootDir $effectiveTransferRoot -ExpectedSessionId $effectiveSessionId
            foreach ($st in $allStores) {
                $entry = $transferBundle[$st.code]
                $captureTimesByStore[$st.code] = $entry.ExportCapturedAt
                if ([string]::IsNullOrWhiteSpace($effectiveSessionId) -and -not [string]::IsNullOrWhiteSpace($entry.SessionId)) {
                    $effectiveSessionId = $entry.SessionId
                }
                if ($effectiveBuildCommit -eq "unknown" -and -not [string]::IsNullOrWhiteSpace($entry.BuildCommitSha)) {
                    $effectiveBuildCommit = $entry.BuildCommitSha
                }

                $dstProfileDir = Join-Path $profilesRoot $st.code
                New-Item -ItemType Directory -Force -Path $dstProfileDir | Out-Null
                $dstProfile = Join-Path $dstProfileDir "store-profile.json"
                if (Test-Path -LiteralPath $dstProfile -PathType Leaf) {
                    $null = Assert-StoreProfileFile -ProfilePath $dstProfile -StoreInfo $st
                }
                Copy-Item -LiteralPath $entry.ProfilePath -Destination $dstProfile -Force

                $rawDst = Join-Path $rawDir ($st.code + "-PDVDATA.FDB")
                $rawHash = Import-ExportedDbToRaw -StoreKey $st.code -SourcePath $entry.ExportPath -RawCopyPath $rawDst -MigratorDir $migratorDir
                $rawPaths[$st.code] = $rawDst
                $rawHashes[$st.code] = $rawHash
            }
        } else {
            $fdbSources = @{
                master = Resolve-StoreFdb -StoreKey "master" -StoreLabel "Blanco (master)" -ExplicitPath $MasterFdb -ResolvedKitRoot $resolvedKitRoot -NoPrompt:$NonInteractive
                store2 = Resolve-StoreFdb -StoreKey "store2" -StoreLabel "Gómez Palacio (store2)" -ExplicitPath $Store2Fdb -ResolvedKitRoot $resolvedKitRoot -NoPrompt:$NonInteractive
                store3 = Resolve-StoreFdb -StoreKey "store3" -StoreLabel "Carranza (store3)" -ExplicitPath $Store3Fdb -ResolvedKitRoot $resolvedKitRoot -NoPrompt:$NonInteractive
            }

            $seenSourceHashes = @{}
            foreach ($st in $allStores) {
                $src = $fdbSources[$st.code]
                $srcSha = Get-FileSha256Lower -Path $src
                if ($seenSourceHashes.ContainsKey($srcSha)) {
                    throw "Archivo duplicado: '$($st.code)' tiene el mismo SHA-256 que '$($seenSourceHashes[$srcSha])'."
                }
                $seenSourceHashes[$srcSha] = $st.code
                $captureTimesByStore[$st.code] = (Get-Item -LiteralPath $src).LastWriteTimeUtc.ToString("yyyy-MM-ddTHH:mm:ssZ")

                $rawDst = Join-Path $rawDir ($st.code + "-PDVDATA.FDB")
                $rawHash = Import-ExportedDbToRaw -StoreKey $st.code -SourcePath $src -RawCopyPath $rawDst -MigratorDir $migratorDir
                $rawPaths[$st.code] = $rawDst
                $rawHashes[$st.code] = $rawHash
            }
        }

        Write-Host ""
        Write-Host "Ejecutando fdb-migrator inspect --catalog-cleanup para las 3 tiendas..." -ForegroundColor Cyan
        & $migratorExe inspect `
            --catalog-cleanup `
            --cutoff-at $effectiveCutoffAt `
            --build-commit $effectiveBuildCommit `
            --store ("master:" + $rawPaths["master"]) `
            --store ("store2:" + $rawPaths["store2"]) `
            --store ("store3:" + $rawPaths["store3"]) `
            --out "$planDir"
        if ($LASTEXITCODE -ne 0) {
            throw "fdb-migrator inspect falló con código de salida $LASTEXITCODE"
        }

        $planManifestPath = Join-Path $planDir "plan-manifest.json"
        $auditSummaryPath = Join-Path $planDir "audit-summary.json"
        $planManifest = Read-JsonFile -Path $planManifestPath
        $auditSummary = Read-JsonFile -Path $auditSummaryPath

        $labelStatus = "no especificada (opcional)"
        if (-not [string]::IsNullOrWhiteSpace($CodigosPath)) {
            if (Test-Path -LiteralPath $CodigosPath) {
                $labelStatus = "pendiente de reconciliar ($CodigosPath)"
            } else {
                $labelStatus = "ruta no encontrada ($CodigosPath)"
            }
        }

        Show-InspectionSummaryTable `
            -PlanManifest $planManifest `
            -AuditSummary $auditSummary `
            -PlanDir $planDir `
            -CaptureTimesByStore $captureTimesByStore `
            -LabelStatus $labelStatus

        $noPostFreezeConfirmed = $ConfirmNoPostFreezeSales.IsPresent
        if (-not $noPostFreezeConfirmed) {
            if ($NonInteractive) {
                Write-Host "Falta confirmación -ConfirmNoPostFreezeSales; se detiene antes de aprobar." -ForegroundColor Yellow
                return
            }
            $freezeAns = Read-Host "¿Confirma que NO ocurrieron ventas después del cierre/freeze en las 3 tiendas? (S/N)"
            if ($freezeAns -match '^[SsYy]$') {
                $noPostFreezeConfirmed = $true
            } else {
                Write-Host "Sin confirmación de cierre sin ventas posteriores. Saliendo sin escribir cambios." -ForegroundColor Yellow
                return
            }
        }

        $ownerApproved = $false
        if ($NonInteractive) {
            $ownerApproved = $ConfirmNoPostFreezeSales.IsPresent
        } else {
            $ans = Read-Host "¿El propietario aprueba este plan de migración para generar approval-manifest.json? (S/N)"
            if ($ans -match '^[SsYy]$') {
                $ownerApproved = $true
            }
        }

        if (-not $ownerApproved) {
            Write-Host "Plan rechazado por el operador. Saliendo sin escribir en DB, SQLite ni bundles." -ForegroundColor Cyan
            Write-RedactedLog -WorkDir $WorkDir -Message "Plan de inspección rechazado; cero escrituras." | Out-Null
            return
        }

        $cleanupApprovedSha = Get-OptionalApprovalCsvSha -PlanDir $planDir
        $approvalObj = [ordered]@{
            schema_version                 = 1
            build_commit                   = [string](Get-ObjectPropertyValue -Object $planManifest -Name "build_commit" -Default $effectiveBuildCommit)
            cleanup_mode                   = [string](Get-ObjectPropertyValue -Object $planManifest -Name "cleanup_mode" -Default "catalog_cleanup")
            policy_version                 = [string](Get-ObjectPropertyValue -Object $planManifest -Name "policy_version" -Default "")
            cutoff_at                      = [string](Get-ObjectPropertyValue -Object $planManifest -Name "cutoff_at" -Default $effectiveCutoffAt)
            input_hashes                   = Get-ObjectPropertyValue -Object $planManifest -Name "input_hashes" -Default @()
            plan_snapshot_sha256           = [string](Get-ObjectPropertyValue -Object $planManifest -Name "plan_snapshot_sha256" -Default "")
            cleanup_review_sha256          = [string](Get-ObjectPropertyValue -Object $planManifest -Name "cleanup_review_sha256" -Default "")
            cleanup_approved_sha256        = $cleanupApprovedSha
            no_post_freeze_sales_confirmed = $true
            approved_at                    = Get-CutoverUtcNowIso
        }
        $approvalJson = $approvalObj | ConvertTo-Json -Depth 8
        Write-AtomicUtf8File -Path $resolvedApprovalPath -Content $approvalJson -Context "approval-manifest.json"
        $approvalSha = Get-FileSha256Lower -Path $resolvedApprovalPath

        $state = Read-CutoverState -WorkDir $WorkDir
        $state.stage = "plan_approved"
        $state.approval_manifest_sha256 = $approvalSha
        if (-not [string]::IsNullOrWhiteSpace($effectiveBuildCommit) -and $effectiveBuildCommit -ne "unknown") {
            $state.kit_commit_sha = $effectiveBuildCommit
        }
        Write-CutoverState -WorkDir $WorkDir -State $state | Out-Null
        Write-RedactedLog -WorkDir $WorkDir -Message "approval-manifest.json generado (sha256=$approvalSha)." | Out-Null
        Write-Host "Aprobación guardada en '$resolvedApprovalPath'." -ForegroundColor Green

        if ($effectiveMode -eq "Inspect") {
            Write-Host "Modo Inspect finalizado limpiamente." -ForegroundColor Green
            return
        }
    }

    # --- APPLY (reutilizando exactamente el plan inspeccionado y aprobado) ---
    $currentState = Read-CutoverState -WorkDir $WorkDir
    if ($currentState.apply_state -eq "started") {
        throw "APPLY_INTERRUPTED: cutover-state.json indica apply_state='started' (iniciado: $($currentState.apply_started_at)). Detenga y reconcilie antes de reintentar."
    }

    $planManifestPath = Join-Path $planDir "plan-manifest.json"
    $planSnapshotPath = Join-Path $planDir "plan-snapshot.json"
    if (-not (Test-Path -LiteralPath $planManifestPath -PathType Leaf) -or -not (Test-Path -LiteralPath $planSnapshotPath -PathType Leaf)) {
        throw "No se encontró un plan inspeccionado válido en '$planDir'. Ejecute primero -Mode Inspect."
    }
    if (-not (Test-Path -LiteralPath $resolvedApprovalPath -PathType Leaf)) {
        throw "Falta approval-manifest.json en '$resolvedApprovalPath'. No se puede ejecutar apply sin aprobación."
    }

    $approvalManifest = Read-JsonFile -Path $resolvedApprovalPath
    $freezeFlag = [bool](Get-ObjectPropertyValue -Object $approvalManifest -Name "no_post_freeze_sales_confirmed" -Default $false)
    if (-not $freezeFlag) {
        throw "approval-manifest.json no confirma no_post_freeze_sales_confirmed=true."
    }
    $planManifest = Read-JsonFile -Path $planManifestPath
    $effectiveBuildCommit = [string](Get-ObjectPropertyValue -Object $planManifest -Name "build_commit" -Default $effectiveBuildCommit)

    if (-not [string]::IsNullOrWhiteSpace($effectiveTransferRoot) -and $null -eq $transferBundle) {
        $transferBundle = Validate-TransferBundle -RootDir $effectiveTransferRoot -ExpectedSessionId $effectiveSessionId
        foreach ($st in $allStores) {
            $entry = $transferBundle[$st.code]
            if ([string]::IsNullOrWhiteSpace($effectiveSessionId) -and -not [string]::IsNullOrWhiteSpace($entry.SessionId)) {
                $effectiveSessionId = $entry.SessionId
            }
            $dstProfileDir = Join-Path $profilesRoot $st.code
            New-Item -ItemType Directory -Force -Path $dstProfileDir | Out-Null
            $dstProfile = Join-Path $dstProfileDir "store-profile.json"
            if (Test-Path -LiteralPath $dstProfile -PathType Leaf) {
                $null = Assert-StoreProfileFile -ProfilePath $dstProfile -StoreInfo $st
            }
            Copy-Item -LiteralPath $entry.ProfilePath -Destination $dstProfile -Force
        }
    }

    $migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir -ResolvedKitRoot $resolvedKitRoot -NoPrompt:$NonInteractive
    $migratorDir = Split-Path -Parent $migratorExe
    $env:POS_FB_WIN32_DIR = $migratorDir

    $effectiveServerUrl = ""
    if (-not [string]::IsNullOrWhiteSpace($ServerUrl)) {
        $effectiveServerUrl = $ServerUrl.Trim()
    } elseif (-not [string]::IsNullOrWhiteSpace($currentState.master_url)) {
        $effectiveServerUrl = $currentState.master_url
    } elseif (-not $NonInteractive) {
        $effectiveServerUrl = Read-Host "Ingrese Server URL del Master por Tailscale (ej. http://100.64.0.1:8080)"
    }
    if (-not $SqliteOnly -and [string]::IsNullOrWhiteSpace($effectiveServerUrl)) {
        throw "ServerUrl es obligatorio para exportar credenciales y URL de sincronización."
    }

    $resolvedInstaller = Resolve-DesktopInstaller -ExplicitPath $InstallerPath -BaseWorkDir $WorkDir -ResolvedKitRoot $resolvedKitRoot -NoPrompt:$NonInteractive
    if (-not $resolvedInstaller) {
        throw "Falta el instalador aprobado de pos-desktop (.exe/.msi). Pase -InstallerPath o colóquelo en '$resolvedKitRoot\installer\'."
    }

    if ($DryRun) {
        Write-Host "[DRY-RUN] Plan, aprobación e instalador verificados. No se escribieron cambios." -ForegroundColor Yellow
        return
    }

    if (-not $SqliteOnly) {
        $pgUrlPlain = Resolve-ProtectedPostgresUrl -SecretFile $secretFile -ExplicitUrl $PostgresUrl -NoPrompt:$NonInteractive
        $secretValues += $pgUrlPlain
        $pgParsedForCleanup = Parse-PostgresUrl -Url $pgUrlPlain
        if (-not [string]::IsNullOrEmpty($pgParsedForCleanup.Password)) {
            $secretValues += $pgParsedForCleanup.Password
        }

        Write-Host "Verificando que PostgreSQL destino esté seguro/vacío..." -ForegroundColor Cyan
        Assert-PostgresTargetSafeEmpty -DatabaseUrl $pgUrlPlain -BaseWorkDir $WorkDir
    }

    $approvalSha = Get-FileSha256Lower -Path $resolvedApprovalPath
    $currentState.apply_state = "started"
    $currentState.apply_started_at = Get-CutoverUtcNowIso
    $currentState.approval_manifest_sha256 = $approvalSha
    $currentState.stage = "apply_started"
    if (-not [string]::IsNullOrWhiteSpace($effectiveServerUrl)) {
        $currentState.master_url = $effectiveServerUrl
    }
    Write-CutoverState -WorkDir $WorkDir -State $currentState -SecretValues $secretValues | Out-Null
    Write-RedactedLog -WorkDir $WorkDir -Message "apply_state=started para plan '$planDir'." -SecretValues $secretValues | Out-Null

    if ($SqliteOnly) {
        Write-Host "Ejecutando fdb-migrator apply --sqlite-only --catalog-cleanup..." -ForegroundColor Cyan
        & $migratorExe apply `
            --catalog-cleanup `
            --sqlite-only `
            --plan "$planDir" `
            --approval-manifest "$resolvedApprovalPath" `
            --server-url "$effectiveServerUrl" `
            --export-sqlite-dir "$sqliteDir"
        if ($LASTEXITCODE -ne 0) {
            throw "fdb-migrator apply --sqlite-only falló con código de salida $LASTEXITCODE"
        }
    } else {
        Write-Host "Ejecutando fdb-migrator apply hacia PostgreSQL (URL por stdin) y SQLite..." -ForegroundColor Cyan
        $pgUrlPlain | & $migratorExe apply `
            --catalog-cleanup `
            --plan "$planDir" `
            --approval-manifest "$resolvedApprovalPath" `
            --postgres-url-stdin `
            --server-url "$effectiveServerUrl" `
            --export-sqlite-dir "$sqliteDir"
        if ($LASTEXITCODE -ne 0) {
            throw "fdb-migrator apply falló con código de salida $LASTEXITCODE"
        }
    }

    $snapshotZip = Join-Path $reconcileDir "codigos-snapshot.zip"
    $codigosSource = Resolve-CodigosZip -ExplicitPath $CodigosPath -SnapshotZipPath $snapshotZip -InitialDirectory $WorkDir -NoPrompt:$NonInteractive
    if ($codigosSource) {
        try {
            Write-Host ""
            Write-Host "Reconciliando carpeta de códigos (original intacta): $($codigosSource.SourcePath)" -ForegroundColor Cyan
            if (-not $SqliteOnly) {
                $pgUrlPlain | & $migratorExe reconcile-labels `
                    --zip "$($codigosSource.ZipPath)" `
                    --postgres-url-stdin `
                    --out-dir "$reconcileDir" `
                    --apply
                if ($LASTEXITCODE -ne 0) {
                    throw "fdb-migrator reconcile-labels (PostgreSQL) falló con código de salida $LASTEXITCODE"
                }

                $matchedCsv = Join-Path $reconcileDir "reconcile-matched.csv"
                if (Test-Path -LiteralPath $matchedCsv -PathType Leaf) {
                    foreach ($s in $storeCodes) {
                        $dbToUpdate = Join-Path $sqliteDir "pos-$s.db"
                        if (Test-Path -LiteralPath $dbToUpdate -PathType Leaf) {
                            $storeOutDir = Join-Path $reconcileDir $s
                            New-Item -ItemType Directory -Force -Path $storeOutDir | Out-Null
                            & $migratorExe reconcile-labels `
                                --from-csv "$matchedCsv" `
                                --sqlite "$dbToUpdate" `
                                --out-dir "$storeOutDir" `
                                --apply
                            if ($LASTEXITCODE -ne 0) {
                                throw "fdb-migrator reconcile-labels (SQLite '$s') falló con código de salida $LASTEXITCODE"
                            }
                        }
                    }
                }
            }
        } finally {
            if ($codigosSource.IsTemp -and (Test-Path -LiteralPath $codigosSource.ZipPath)) {
                Remove-Item -LiteralPath $codigosSource.ZipPath -Force -ErrorAction SilentlyContinue
            }
        }
    }

    Write-Host ""
    Write-Host "Empaquetando y verificando bundles USB (4 artefactos obligatorios por tienda)..." -ForegroundColor Cyan
    $installerLeaf = Split-Path -Leaf $resolvedInstaller

    foreach ($st in $allStores) {
        $s = $st.code
        $bundleDir = Join-Path $bundlesRoot $s
        New-Item -ItemType Directory -Force -Path $bundleDir | Out-Null

        # 1) store-profile.json coincidiendo en store_code y store_role
        $profileCandidates = @(
            (Join-Path (Join-Path $profilesRoot $s) "store-profile.json"),
            (Join-Path $bundleDir "store-profile.json")
        )
        $profileSrc = $profileCandidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        if (-not $profileSrc) {
            throw "Falta store-profile.json para '$($st.name)' ($s). Bundle incompleto."
        }
        $null = Assert-StoreProfileFile -ProfilePath $profileSrc -StoreInfo $st
        $bundleProfile = Join-Path $bundleDir "store-profile.json"
        if ($profileSrc -ne $bundleProfile) {
            Copy-Item -LiteralPath $profileSrc -Destination $bundleProfile -Force
        }
        $null = Assert-StoreProfileFile -ProfilePath $bundleProfile -StoreInfo $st

        # 2) pos-<store>.db
        $dbSrc = Join-Path $sqliteDir $st.sqlite_file
        if (-not (Test-Path -LiteralPath $dbSrc -PathType Leaf)) {
            throw "Falta '$dbSrc' para '$($st.name)' ($s). Bundle incompleto."
        }
        if ((Get-Item -LiteralPath $dbSrc).Length -le 0) {
            throw "El archivo '$dbSrc' está vacío. Bundle incompleto."
        }
        $bundleDb = Join-Path $bundleDir $st.sqlite_file
        Copy-Item -LiteralPath $dbSrc -Destination $bundleDb -Force

        # 3) store-credentials-<store>.json coincidiendo en store_code
        $credSrc = Join-Path $sqliteDir $st.credentials_file
        if (-not (Test-Path -LiteralPath $credSrc -PathType Leaf)) {
            throw "Falta '$credSrc' para '$($st.name)' ($s). Bundle incompleto."
        }
        $credObj = Read-JsonFile -Path $credSrc
        $credCode = ([string](Get-ObjectPropertyValue -Object $credObj -Name "store_code" -Default "")).Trim().ToLowerInvariant()
        if ($credCode -ne $s) {
            throw "Credencial intercambiada en '$credSrc': store_code='$credCode', esperado '$s'."
        }
        $bundleCred = Join-Path $bundleDir $st.credentials_file
        Copy-Item -LiteralPath $credSrc -Destination $bundleCred -Force

        # 4) Instalador aprobado (.exe/.msi) en installer\
        $bundleInstallerDir = Join-Path $bundleDir "installer"
        New-Item -ItemType Directory -Force -Path $bundleInstallerDir | Out-Null
        $bundleInstaller = Join-Path $bundleInstallerDir $installerLeaf
        Copy-Item -LiteralPath $resolvedInstaller -Destination $bundleInstaller -Force

        $filesMap = [ordered]@{}
        $filesMap["store-profile.json"] = Get-FileSha256Lower -Path $bundleProfile
        $filesMap[$st.sqlite_file] = Get-FileSha256Lower -Path $bundleDb
        $filesMap[$st.credentials_file] = Get-FileSha256Lower -Path $bundleCred
        $filesMap[("installer/" + $installerLeaf)] = Get-FileSha256Lower -Path $bundleInstaller

        $returnManifest = [ordered]@{
            schema_version   = 1
            store_code       = $st.code
            store_name       = $st.name
            store_role       = $st.role
            master_url       = $effectiveServerUrl
            build_commit_sha = $effectiveBuildCommit
            session_id       = $effectiveSessionId
            created_at       = Get-CutoverUtcNowIso
            files            = $filesMap
        }
        $returnManifestJson = $returnManifest | ConvertTo-Json -Depth 6
        Write-AtomicUtf8File -Path (Join-Path $bundleDir "return-package-manifest.json") -Content $returnManifestJson -Context "return-package-manifest.json" -SecretValues $secretValues

        Write-Host "  Bundle verificado: $bundleDir" -ForegroundColor Green
    }

    $currentState.apply_state = "completed"
    $currentState.stage = "bundles_ready"
    $currentState.last_verified_at = Get-CutoverUtcNowIso
    $currentState.last_verified_summary = "Migración aplicada y 3 bundles verificados."
    Write-CutoverState -WorkDir $WorkDir -State $currentState -SecretValues $secretValues | Out-Null
    Write-RedactedLog -WorkDir $WorkDir -Message "apply_state=completed y 3 return-package-manifest.json verificados." -SecretValues $secretValues | Out-Null

    Write-Host ""
    Write-Host "Migración de 3 tiendas y paquetes USB verificados correctamente." -ForegroundColor Green
} finally {
    $pgUrlPlain = $null
    Clear-PgEnvVars
    if ($hasPrevPosFbWin32Dir) {
        $env:POS_FB_WIN32_DIR = $prevPosFbWin32Dir
    } else {
        Remove-Item Env:POS_FB_WIN32_DIR -ErrorAction SilentlyContinue
    }
}
