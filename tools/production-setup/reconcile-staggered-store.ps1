<#
.SYNOPSIS
    Verifica el corte final de una sucursal y prepara su base privada de inscripción.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS",
    [string]$StoreCode,
    [string]$FdbPath,
    [string]$ServerUrl,
    [string]$MigratorPath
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

function Copy-FirebirdRuntimeFiles {
    param([string]$SourceDir, [string]$TargetDir)
    $rootFiles = @("fbembed.dll", "fbclient.dll", "gbak.exe", "isql.exe", "icudt30.dll", "icuin30.dll", "icuuc30.dll", "ib_util.dll", "firebird.msg", "msvcr80.dll", "msvcp80.dll", "Microsoft.VC80.CRT.manifest")
    foreach ($f in $rootFiles) {
        $src = Join-Path $SourceDir $f
        if (Test-Path -LiteralPath $src -PathType Leaf) {
            Copy-Item -LiteralPath $src -Destination (Join-Path $TargetDir $f) -Force
        }
    }
    $targetFbembed = Join-Path $TargetDir "fbembed.dll"
    $targetFbclient = Join-Path $TargetDir "fbclient.dll"
    if ((Test-Path -LiteralPath $targetFbembed -PathType Leaf) -and (-not (Test-Path -LiteralPath $targetFbclient -PathType Leaf))) {
        Copy-Item -LiteralPath $targetFbembed -Destination $targetFbclient -Force
    }
    $srcIntl = Join-Path $SourceDir "intl\fbintl.dll"
    if (Test-Path -LiteralPath $srcIntl -PathType Leaf) {
        $dstIntl = Join-Path $TargetDir "intl"
        New-Item -ItemType Directory -Force -Path $dstIntl | Out-Null
        Copy-Item -LiteralPath $srcIntl -Destination (Join-Path $dstIntl "fbintl.dll") -Force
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
    param([string]$MigratorDir, [string]$FbembedDir)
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
    $kitRoot = Get-ProductionKitRoot
    $dllDirs = @(
        $FbembedDir,
        (Join-Path $kitRoot "fbembed"),
        (Join-Path $kitRoot "fdb-migrator-win32"),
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
    $zipDirs = @($FbembedDir, $WorkDir, $kitRoot, $PSScriptRoot)
    if ($env:USERPROFILE) { $zipDirs += (Join-Path $env:USERPROFILE "Downloads") }
    foreach ($dir in ($zipDirs | Select-Object -Unique)) {
        if (-not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        $zip = Get-ChildItem -LiteralPath $dir -Filter "Firebird-2.5.9*Win32*embed*.zip" -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($zip) {
            Expand-FirebirdZip -ZipPath $zip.FullName -FbembedDir $FbembedDir -MigratorDir $MigratorDir
            return
        }
    }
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
    throw "Falta fbembed.dll (Firebird 2.5.9 Win32 Embedded) para fdb-migrator.exe en '$MigratorDir'."
}

function Resolve-Migrator {
    param([string]$ExplicitPath, [string]$BaseWorkDir)
    $kitRoot = Get-ProductionKitRoot
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) { $candidates += $ExplicitPath }
    $candidates += (Join-Path $kitRoot "fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $kitRoot "fdb-migrator.exe")
    $candidates += (Join-Path $BaseWorkDir "tools\fdb-migrator.exe")
    $candidates += (Join-Path $BaseWorkDir "fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $PSScriptRoot "..\fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $PSScriptRoot "fdb-migrator.exe")
    $candidates += ".\fdb-migrator.exe"
    $candidates = $candidates | Select-Object -Unique

    $resolved = $null
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c -PathType Leaf) {
            $resolved = (Resolve-Path -LiteralPath $c).Path
            break
        }
    }
    if (-not $resolved) {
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
    Ensure-FirebirdWin32Dlls -MigratorDir (Split-Path -Parent $resolved) -FbembedDir (Join-Path $BaseWorkDir "fbembed")
    return $resolved
}

function Get-ServiceEnvironmentMap {
    param([string]$RegistryPath)
    $map = @{}
    try {
        $prop = Get-ItemProperty -LiteralPath $RegistryPath -Name "Environment" -ErrorAction Stop
        $entries = $prop.Environment
        if ($null -eq $entries) { return $map }
        foreach ($entry in $entries) {
            if ([string]::IsNullOrWhiteSpace($entry)) { continue }
            $idx = $entry.IndexOf('=')
            if ($idx -gt 0) {
                $key = $entry.Substring(0, $idx).Trim()
                $val = $entry.Substring($idx + 1)
                if (-not [string]::IsNullOrWhiteSpace($key)) {
                    $map[$key] = $val
                }
            }
        }
    } catch {
        return @{}
    }
    return $map
}

function Discover-MasterEnvironment {
    $result = @{
        DatabaseUrl       = $null
        DatabaseUrlSource = $null
        PublicBaseUrl     = $null
        PublicBaseSource  = $null
    }

    $machineDbUrl = [Environment]::GetEnvironmentVariable("DATABASE_URL", "Machine")
    if (-not [string]::IsNullOrWhiteSpace($machineDbUrl)) {
        $result.DatabaseUrl = $machineDbUrl.Trim()
        $result.DatabaseUrlSource = "Variable de entorno Machine (DATABASE_URL)"
    }
    $machinePublicUrl = [Environment]::GetEnvironmentVariable("PUBLIC_BASE_URL", "Machine")
    if (-not [string]::IsNullOrWhiteSpace($machinePublicUrl)) {
        $result.PublicBaseUrl = $machinePublicUrl.Trim()
        $result.PublicBaseSource = "Variable de entorno Machine (PUBLIC_BASE_URL)"
    }

    if ((-not [string]::IsNullOrWhiteSpace($result.DatabaseUrl)) -and (-not [string]::IsNullOrWhiteSpace($result.PublicBaseUrl))) {
        return $result
    }

    $servicesRoot = "HKLM:\SYSTEM\CurrentControlSet\Services"
    if (-not (Test-Path -LiteralPath $servicesRoot)) {
        return $result
    }

    $preferredNames = @("PosMasterServer", "POS-Master-Server", "master-server")
    $orderedPaths = @()
    foreach ($name in $preferredNames) {
        $candidate = Join-Path $servicesRoot $name
        if (Test-Path -LiteralPath $candidate) {
            $orderedPaths += $candidate
        }
    }

    $allServices = Get-ChildItem -LiteralPath $servicesRoot -ErrorAction SilentlyContinue
    if ($allServices) {
        foreach ($svc in $allServices) {
            if ($orderedPaths -notcontains $svc.PSPath) {
                $orderedPaths += $svc.PSPath
            }
        }
    }

    foreach ($svcPath in $orderedPaths) {
        $envMap = Get-ServiceEnvironmentMap -RegistryPath $svcPath
        if ($envMap.Count -eq 0) { continue }
        $svcName = Split-Path -Leaf $svcPath
        if ([string]::IsNullOrWhiteSpace($result.DatabaseUrl) -and $envMap.ContainsKey("DATABASE_URL") -and (-not [string]::IsNullOrWhiteSpace($envMap["DATABASE_URL"]))) {
            $result.DatabaseUrl = $envMap["DATABASE_URL"].Trim()
            $result.DatabaseUrlSource = "Servicio Windows '$svcName' (Environment)"
        }
        if ([string]::IsNullOrWhiteSpace($result.PublicBaseUrl) -and $envMap.ContainsKey("PUBLIC_BASE_URL") -and (-not [string]::IsNullOrWhiteSpace($envMap["PUBLIC_BASE_URL"]))) {
            $result.PublicBaseUrl = $envMap["PUBLIC_BASE_URL"].Trim()
            $result.PublicBaseSource = "Servicio Windows '$svcName' (Environment)"
        }
        if ((-not [string]::IsNullOrWhiteSpace($result.DatabaseUrl)) -and (-not [string]::IsNullOrWhiteSpace($result.PublicBaseUrl))) {
            break
        }
    }

    return $result
}

function Get-FileSha256Lower {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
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

function Resolve-SatelliteStoreCode {
    param(
        [string]$ExplicitCode
    )

    $allowedSatellites = @("gomez", "carranza")
    $candidate = $ExplicitCode
    if ([string]::IsNullOrWhiteSpace($candidate)) {
        $candidate = Read-Host "Código de la sucursal que terminó de vender en el sistema anterior"
    }
    $candidate = $candidate.Trim().ToLowerInvariant()
    if ($candidate -notmatch '^[a-z0-9_-]+$') { throw "Código de sucursal inválido." }
    return $candidate
}

function Resolve-NewerFdbPath {
    param(
        [string]$ExplicitPath,
        [string]$SelectedStore,
        [string]$InitialDirectory
    )

    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "No se encontró el archivo indicado en -FdbPath: '$ExplicitPath'"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }

    Write-Host ""
    Write-Host "Seleccione el archivo final FDB, FBK o ZIP de la sucursal '$SelectedStore'." -ForegroundColor Cyan
    Write-Host "  Nota: El archivo original NO será modificado." -ForegroundColor DarkGray

    $picked = Select-FileViaDialog `
        -Title "Seleccione final FDB, FBK o ZIP para '$SelectedStore'" `
        -Filter "Base de datos Firebird (*.FDB, *.FBK, *.ZIP)|*.FDB;*.FBK;*.ZIP|Todos los archivos (*.*)|*.*" `
        -InitialDirectory $InitialDirectory

    if (-not [string]::IsNullOrWhiteSpace($picked) -and (Test-Path -LiteralPath $picked -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $picked).Path
    }

    $manual = Read-Host "Escriba la ruta completa al archivo PDVDATA.FDB (o Enter para cancelar)"
    if ([string]::IsNullOrWhiteSpace($manual) -or -not (Test-Path -LiteralPath $manual -PathType Leaf)) {
        throw "No se proporcionó un archivo PDVDATA.FDB válido para '$SelectedStore'."
    }
    return (Resolve-Path -LiteralPath $manual).Path
}

Write-Host "Reconciliación final de sucursal. Cierre el último corte y detenga las ventas anteriores."
$discovered = Discover-MasterEnvironment
$PostgresUrl = $discovered.DatabaseUrl
if ([string]::IsNullOrWhiteSpace($PostgresUrl)) {
        $securePg = Read-Host "No se detectó DATABASE_URL. Ingrese POSTGRES_URL (ej. postgres://pos:PASSWORD@127.0.0.1:5432/pos_master)" -AsSecureString
        $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($securePg)
        try {
            $PostgresUrl = [System.Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
        } finally {
            [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
        }
}
if ([string]::IsNullOrWhiteSpace($PostgresUrl)) { throw "Falta DATABASE_URL." }

if ([string]::IsNullOrWhiteSpace($ServerUrl)) {
    if (-not [string]::IsNullOrWhiteSpace($discovered.PublicBaseUrl)) {
        $ServerUrl = $discovered.PublicBaseUrl
        Write-Host ("PUBLIC_BASE_URL detectada desde {0}: {1}" -f $discovered.PublicBaseSource, $ServerUrl) -ForegroundColor Green
    } else {
        $promptServerUrl = Read-Host "PUBLIC_BASE_URL no detectada. Ingrese la URL del servidor Master (ej. https://pos.ejemplo.ts.net, Enter para omitir)"
        if (-not [string]::IsNullOrWhiteSpace($promptServerUrl)) {
            $ServerUrl = $promptServerUrl.Trim()
        }
    }
}


$resolvedStore = Resolve-SatelliteStoreCode -ExplicitCode $StoreCode
$inbox = Join-Path $WorkDir ("inbox\" + $resolvedStore)
New-Item -ItemType Directory -Force -Path $inbox | Out-Null
$resolvedFdb = Resolve-NewerFdbPath -ExplicitPath $FdbPath -SelectedStore $resolvedStore -InitialDirectory $inbox
if (-not $resolvedFdb.StartsWith(([IO.Path]::GetFullPath($inbox) + "\"), [StringComparison]::OrdinalIgnoreCase)) {
    throw "Reciba el archivo por Tailscale en $inbox antes de continuar."
}
$migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir
$migratorDir = Split-Path -Parent $migratorExe
$env:POS_FB_WIN32_DIR = $migratorDir
$exportDir = Join-Path $WorkDir ("enrollment\" + $resolvedStore)
$privateDir = Join-Path $inbox ([Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $privateDir | Out-Null

function Invoke-Reconciliation {
    param([string[]]$Options)
    $savedEncoding = $OutputEncoding
    try {
        $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
        $json = $PostgresUrl | & $migratorExe @Options
    } finally {
        $OutputEncoding = $savedEncoding
    }
    if ($LASTEXITCODE -ne 0) {
        throw "Falló la reconciliación. Revise la causa y vuelva a usar el mismo archivo para reanudar."
    }
    return ($json | ConvertFrom-Json)
}

try {
    $raw = Join-Path $privateDir "final.fdb"
    $sourceDigest = Get-FileSha256Lower -Path $resolvedFdb
    Import-ExportedDbToRaw -StoreKey $resolvedStore -SourcePath $resolvedFdb -RawCopyPath $raw -MigratorDir $migratorDir | Out-Host
    if ($sourceDigest -ne (Get-FileSha256Lower -Path $resolvedFdb)) { throw "El archivo cambió durante la copia." }
    $common = @("reconcile-store", "--source-file", $resolvedFdb, "--store-code", $resolvedStore, "--fdb", $raw, "--postgres-url-stdin")
    $preview = Invoke-Reconciliation -Options ($common + @("--dry-run"))
    $preview | ConvertTo-Json -Depth 8 | Out-Host
    Write-Host "Compare con el reporte de la sucursal las fechas, importes, pagos y último corte. SHA-256 del envío $sourceDigest"
    $confirm = Read-Host "Confirme el fin de las ventas anteriores y la coincidencia del corte. Escriba la sucursal seguida del número de corte, separados por espacio"
    if ($confirm -cne "$resolvedStore $($preview.last_corte)") { throw "Revisión cancelada." }
    if ($sourceDigest -ne (Get-FileSha256Lower -Path $resolvedFdb)) { throw "El envío cambió. Repita la revisión." }
    $apply = $common + @("--approval", $preview.approval, "--export-sqlite-dir", $exportDir)
    if ($ServerUrl) { $apply += @("--server-url", $ServerUrl) }
    $result = Invoke-Reconciliation -Options $apply
    $pesos = ($result.gap.PSObject.Properties | ForEach-Object { $_.Value.cents } | Measure-Object -Sum).Sum / 100
    $days = @($result.daily.PSObject.Properties.Name | Sort-Object)
    Write-Host ("{0} | {1} a {2} | {3} tickets nuevos | {4:N2} pesos | último corte {5} | revisión {6}" -f $resolvedStore, $days[0], $days[-1], $result.sales_tickets_inserted, $pesos, $result.last_corte, $result.archive_revision)
    Write-Host "Si se reanudan ventas anteriores, repita con la exportación final antes de inscribir la terminal."
} finally {
    Remove-Item -LiteralPath $privateDir -Recurse -Force
}
