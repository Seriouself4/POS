<#
.SYNOPSIS
    Prepara la migración de producción para 3 tiendas (master, store2, store3) y arma los paquetes USB.
.DESCRIPTION
    Crea C:\POS\migration\{raw,plan,sqlite,logs}, C:\POS\fbembed y C:\POS\usb-bundles\{master,store2,store3}\.
    Solicita los 3 PDVDATA.FDB (con selector gráfico OpenFileDialog si no se pasan por CLI), los copia
    con verificación SHA-256 en modo solo lectura (+R), ejecuta fdb-migrator inspect, pausa para
    revisión de CSVs (o procede directo con -Apply), ejecuta fdb-migrator apply contra PostgreSQL y
    empaqueta pos-<store>.db, store-credentials-<store>.json, store-profile.json y el instalador en cada USB.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS",
    [string]$MasterFdb,
    [string]$Store2Fdb,
    [string]$Store3Fdb,
    [string]$PostgresUrl,
    [string]$ServerUrl,
    [string]$MigratorPath,
    [string]$InstallerPath,
    [string]$CodigosPath,
    [switch]$Apply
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

function Resolve-CodigosZip {
    param(
        [string]$ExplicitPath,
        [string]$SnapshotZipPath,
        [string]$InitialDirectory = "C:\"
    )

    $selected = $null
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath)) {
            throw "No se encontró la ruta de códigos indicada: '$ExplicitPath'"
        }
        $selected = (Resolve-Path -LiteralPath $ExplicitPath).Path
    } elseif ([Environment]::UserInteractive) {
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

function Get-ProductionKitRoot {
    $parent = Split-Path -Parent $PSScriptRoot
    if ($parent -and ((Split-Path -Leaf $parent) -ieq "tools")) {
        return (Split-Path -Parent $parent)
    }
    return $PSScriptRoot
}

function Resolve-StoreFdb {
    param(
        [string]$StoreKey,
        [string]$StoreLabel,
        [string]$ExplicitPath,
        [string]$KitRoot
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

    if (-not [string]::IsNullOrWhiteSpace($KitRoot) -and (Test-Path -LiteralPath $KitRoot -PathType Container)) {
        $patterns = $patternsByStore[$StoreKey]
        $matches = @()
        if ($patterns) {
            foreach ($pat in $patterns) {
                $hits = Get-ChildItem -LiteralPath $KitRoot -Filter $pat -File -ErrorAction SilentlyContinue | Where-Object {
                    $_.Name -notlike 'POS-Production-Kit*.zip' -and
                    $_.Name -notlike 'POS-LocalTest*.zip' -and
                    $_.Name -notlike 'Firebird-*.zip'
                }
                if ($hits) { $matches += $hits }
            }
        }
        $matches = @($matches | Sort-Object -Property FullName -Unique)
        if ($matches.Count -ge 1) {
            $detected = $matches[0].FullName
            Write-Host ""
            Write-Host "[$StoreLabel] Archivo detectado en '$KitRoot': $detected" -ForegroundColor Cyan
            $useDetected = Read-Host "¿Usar este archivo para $StoreLabel? [S/n] (Enter = Sí)"
            if ([string]::IsNullOrWhiteSpace($useDetected) -or $useDetected -match '^[SsYy]$') {
                return $detected
            }
        }
    }

    Write-Host ""
    Write-Host "Seleccione el archivo exportado (.fdb / .fbk / .zip) para: $StoreLabel" -ForegroundColor Cyan
    $initialDir = if (-not [string]::IsNullOrWhiteSpace($KitRoot) -and (Test-Path -LiteralPath $KitRoot -PathType Container)) { $KitRoot } else { "C:\" }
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

function Resolve-DesktopInstaller {
    param([string]$ExplicitPath, [string]$BaseWorkDir)
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (Test-Path -LiteralPath $ExplicitPath -PathType Leaf) {
            return (Resolve-Path -LiteralPath $ExplicitPath).Path
        }
        Write-Warning "No se encontró el instalador indicado en -InstallerPath: '$ExplicitPath'"
    }
    $kitRoot = Get-ProductionKitRoot
    $searchDirs = @(
        (Join-Path $kitRoot "installer"),
        (Join-Path $kitRoot "installers"),
        $kitRoot,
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
            Select-Object -First 1
        if ($match) {
            return $match.FullName
        }
    }
    Write-Host "[AVISO] No se detectó automáticamente el instalador de pos-desktop (.msi/.exe)." -ForegroundColor Yellow
    $picked = Select-FileViaDialog -Title "Seleccione el instalador de pos-desktop (.msi/.exe) o Cancelar para omitir" -Filter "Instaladores (*.msi;*.exe)|*.msi;*.exe|Todos (*.*)|*.*" -InitialDirectory $BaseWorkDir
    if (-not [string]::IsNullOrWhiteSpace($picked) -and (Test-Path -LiteralPath $picked -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $picked).Path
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
            $inner = Get-ChildItem -LiteralPath $tempWorkDir -Recurse -File -ErrorAction SilentlyContinue |
                Where-Object { $_.Extension -imatch '^\.(fdb|fbk)$' } |
                Select-Object -First 1
            if (-not $inner) {
                throw "El archivo ZIP '$SourcePath' para '$StoreKey' no contiene ningún archivo .fdb ni .fbk."
            }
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

        Write-Host "Copiando [$StoreKey] '$fdbToCopy' -> '$RawCopyPath'..."
        Copy-Item -LiteralPath $fdbToCopy -Destination $RawCopyPath -Force
        $h1 = (Get-FileHash -LiteralPath $fdbToCopy -Algorithm SHA256).Hash
        $h2 = (Get-FileHash -LiteralPath $RawCopyPath -Algorithm SHA256).Hash
        if ($h1 -ne $h2) {
            throw "Fallo la verificación SHA-256 para '$StoreKey': Origen=$h1 Copia=$h2"
        }
        if (-not (Test-Path -LiteralPath $RawCopyPath -PathType Leaf)) {
            throw "No se pudo marcar como solo lectura (+R): no existe $RawCopyPath"
        }
        Set-ItemProperty -LiteralPath $RawCopyPath -Name IsReadOnly -Value $true
        Write-Host "  [$StoreKey] SHA-256 verificado ($h2)." -ForegroundColor Green
    } finally {
        if (Test-Path -LiteralPath $tempWorkDir) {
            Remove-Item -LiteralPath $tempWorkDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

$migRoot = Join-Path $WorkDir "migration"
$rawDir = Join-Path $migRoot "raw"
$planDir = Join-Path $migRoot "plan"
$sqliteDir = Join-Path $migRoot "sqlite"
$reconcileDir = Join-Path $migRoot "reconcile-labels"
$logsDir = Join-Path $migRoot "logs"
$fbembedDir = Join-Path $WorkDir "fbembed"
$bundlesRoot = Join-Path $WorkDir "usb-bundles"
$stores = @("master", "store2", "store3")

foreach ($d in @($WorkDir, $migRoot, $rawDir, $planDir, $sqliteDir, $reconcileDir, $logsDir, $fbembedDir, $bundlesRoot)) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}
foreach ($s in $stores) {
    New-Item -ItemType Directory -Force -Path (Join-Path $bundlesRoot $s) | Out-Null
}

$logFile = Join-Path $logsDir "prepare-production-migration.log"
$transcriptStarted = $false
if ([Environment]::UserInteractive -and -not [Console]::IsOutputRedirected) {
    try {
        Start-Transcript -Path $logFile -Append | Out-Null
        $transcriptStarted = $true
    } catch {
        $transcriptStarted = $false
    }
}

$prevPosFbWin32Dir = $env:POS_FB_WIN32_DIR
$hasPrevPosFbWin32Dir = Test-Path Env:POS_FB_WIN32_DIR
try {
    Write-Host "=== Preparación de Migración de Producción (3 Tiendas) ===" -ForegroundColor Cyan

    $migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir
    $migratorDir = Split-Path -Parent $migratorExe
    $env:POS_FB_WIN32_DIR = $migratorDir
    $kitRoot = Get-ProductionKitRoot

    $fdbSources = @{
        master = Resolve-StoreFdb -StoreKey "master" -StoreLabel "Blanco (master)" -ExplicitPath $MasterFdb -KitRoot $kitRoot
        store2 = Resolve-StoreFdb -StoreKey "store2" -StoreLabel "Gomez Palacio (store2)" -ExplicitPath $Store2Fdb -KitRoot $kitRoot
        store3 = Resolve-StoreFdb -StoreKey "store3" -StoreLabel "Carranza (store3)" -ExplicitPath $Store3Fdb -KitRoot $kitRoot
    }

    $rawPaths = @{}
    foreach ($s in $stores) {
        $src = $fdbSources[$s]
        $dst = Join-Path $rawDir "$s-PDVDATA.FDB"
        Import-ExportedDbToRaw -StoreKey $s -SourcePath $src -RawCopyPath $dst -MigratorDir $migratorDir
        $rawPaths[$s] = $dst
    }

    Write-Host ""
    Write-Host "Ejecutando fdb-migrator inspect para las 3 tiendas..." -ForegroundColor Cyan
    & $migratorExe inspect `
        --store "master:$($rawPaths['master'])" `
        --store "store2:$($rawPaths['store2'])" `
        --store "store3:$($rawPaths['store3'])" `
        --out "$planDir"
    if ($LASTEXITCODE -ne 0) {
        throw "fdb-migrator inspect falló con código de salida $LASTEXITCODE"
    }

    $summaryPath = Join-Path $planDir "audit-summary.json"
    if (Test-Path -LiteralPath $summaryPath -PathType Leaf) {
        $summary = Get-Content -LiteralPath $summaryPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $lay = $summary.overall_layaway_summary
        Write-Host ""
        Write-Host "--- Resumen de Inspección (3 Tiendas) ---" -ForegroundColor Green
        Write-Host ("  Productos canónicos : {0}" -f $summary.canonical_product_count)
        foreach ($st in $summary.stores) {
            Write-Host ("  [{0}] Productos: {1} | Tickets: {2} | Cortes: {3}" -f $st.store_code, $st.product_count, $st.sales_ticket_count, $st.corte_count)
        }
        Write-Host ("  Apartados activos   : {0} (saldo cero podados: {1})" -f $lay.active_positive_balance, $lay.pruned_zero_balance)
    }

    Write-Host ""
    Write-Host "Revise los CSV generados en '$planDir':" -ForegroundColor Yellow
    Write-Host "  cleanup-review.csv: limpieza de catalogo y bajas v5. Se conservan existencias e historial."
    Write-Host "  Se omiten cuentas cuyo ultimo ticket abierto supera un anio. No se usan las acciones de layaway-review.csv ni product-merges.csv."

    $doApply = $Apply.IsPresent
    if (-not $doApply) {
        Write-Host ""
        $ans = Read-Host "Revise los CSV ahora. ¿Desea continuar con fdb-migrator apply? (S/N)"
        if ($ans -match '^[SsYy]$') {
            $doApply = $true
        } else {
            Write-Host "Pausa completada sin aplicar cambios. Cuando termine de revisar los CSV, ejecute nuevamente con -Apply." -ForegroundColor Cyan
            return
        }
    }

    if ([string]::IsNullOrWhiteSpace($PostgresUrl)) {
        $securePg = Read-Host "Ingrese POSTGRES_URL (ej. postgres://pos:PASSWORD@127.0.0.1:5432/pos_master)" -AsSecureString
        $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($securePg)
        try {
            $PostgresUrl = [System.Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
        } finally {
            [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
        }
    }
    if ([string]::IsNullOrWhiteSpace($PostgresUrl)) {
        throw "PostgresUrl es obligatorio para ejecutar fdb-migrator apply."
    }

    if ([string]::IsNullOrWhiteSpace($ServerUrl)) {
        $ServerUrl = Read-Host "Ingrese Server URL del Master por Tailscale (ej. http://100.64.0.1:8080)"
    }
    if ([string]::IsNullOrWhiteSpace($ServerUrl)) {
        throw "ServerUrl es obligatorio para exportar credenciales y URL de sincronización."
    }

    Write-Host ""
    Write-Host "Ejecutando fdb-migrator apply hacia PostgreSQL y SQLite..." -ForegroundColor Cyan
    & $migratorExe apply --catalog-cleanup `
        --plan "$planDir" `
        --postgres-url "$PostgresUrl" `
        --server-url "$ServerUrl" `
        --export-sqlite-dir "$sqliteDir"
    if ($LASTEXITCODE -ne 0) {
        throw "fdb-migrator apply falló con código de salida $LASTEXITCODE"
    }

    $snapshotZip = Join-Path $reconcileDir "codigos-snapshot.zip"
    $codigosSource = Resolve-CodigosZip -ExplicitPath $CodigosPath -SnapshotZipPath $snapshotZip -InitialDirectory $WorkDir
    if ($codigosSource) {
        try {
            Write-Host ""
            Write-Host "Reconciliando carpeta de códigos (original intacta): $($codigosSource.SourcePath)" -ForegroundColor Cyan
            & $migratorExe reconcile-labels `
                --zip "$($codigosSource.ZipPath)" `
                --postgres-url "$PostgresUrl" `
                --out-dir "$reconcileDir" `
                --apply
            if ($LASTEXITCODE -ne 0) {
                throw "fdb-migrator reconcile-labels (PostgreSQL) falló con código de salida $LASTEXITCODE"
            }

            $reconcileSummaryPath = Join-Path $reconcileDir "reconcile-summary.json"
            if (Test-Path -LiteralPath $reconcileSummaryPath) {
                $rsum = Get-Content -LiteralPath $reconcileSummaryPath -Raw -Encoding UTF8 | ConvertFrom-Json
                Write-Host ""
                Write-Host "--- Resumen de Reconciliación de Etiquetas (reconcile-summary.json) ---" -ForegroundColor Green
                Write-Host ("  Imágenes procesadas    : {0}" -f $rsum.total_images)
                Write-Host ("  Exactas / Normalizadas : {0} / {1}" -f $rsum.matched_exact, $rsum.matched_normalized)
                Write-Host ("  Ambiguas / Ilegibles   : {0} / {1}" -f $rsum.ambiguous, $rsum.unreadable)
                Write-Host ("  Códigos sin producto   : {0}" -f $rsum.dead_code)
                Write-Host ("  Etiquetas actualizadas : {0} (OCR: {1})" -f $rsum.updated_rows, $rsum.ocr_backend)
                Write-Host ("  UPC-E restaurados      : {0}" -f $rsum.restored_upce)
                Write-Host "  Reportes guardados en  : $reconcileDir" -ForegroundColor Yellow
            }

            $matchedCsv = Join-Path $reconcileDir "reconcile-matched.csv"
            if (Test-Path -LiteralPath $matchedCsv -PathType Leaf) {
                foreach ($s in $stores) {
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
                Write-Host "  Etiquetas aplicadas a pos-master.db, pos-store2.db y pos-store3.db." -ForegroundColor Green
            }
        } finally {
            if ($codigosSource.IsTemp -and (Test-Path -LiteralPath $codigosSource.ZipPath)) {
                Remove-Item -LiteralPath $codigosSource.ZipPath -Force -ErrorAction SilentlyContinue
            }
        }
    } else {
        Write-Host ""
        Write-Host "Reconciliación de carpeta 'codigos' omitida (puede ejecutarse después con fdb-migrator reconcile-labels)." -ForegroundColor Yellow
    }

    $resolvedInstaller = Resolve-DesktopInstaller -ExplicitPath $InstallerPath -BaseWorkDir $WorkDir

    Write-Host ""
    Write-Host "Empaquetando bundles USB en '$bundlesRoot'..." -ForegroundColor Cyan
    foreach ($s in $stores) {
        $bundleDir = Join-Path $bundlesRoot $s
        $dbSrc = Join-Path $sqliteDir "pos-$s.db"
        if (-not (Test-Path -LiteralPath $dbSrc -PathType Leaf)) {
            throw "apply terminó pero falta '$dbSrc'."
        }
        Copy-Item -LiteralPath $dbSrc -Destination (Join-Path $bundleDir "pos-$s.db") -Force

        $credSrc = Join-Path $sqliteDir "store-credentials-$s.json"
        if (Test-Path -LiteralPath $credSrc -PathType Leaf) {
            Copy-Item -LiteralPath $credSrc -Destination (Join-Path $bundleDir "store-credentials-$s.json") -Force
        } else {
            Write-Warning "No se generó store-credentials-$s.json en '$sqliteDir'."
        }

        $profileCandidates = @(
            (Join-Path $WorkDir "profiles\$s\store-profile.json"),
            (Join-Path $bundleDir "store-profile.json")
        )
        $profileSrc = $profileCandidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        if ($profileSrc) {
            Copy-Item -LiteralPath $profileSrc -Destination (Join-Path $bundleDir "store-profile.json") -Force
        } else {
            Write-Warning "Falta store-profile.json para '$s'. Ejecute 1-Capturar-Hardware-Tienda.bat en la PC de '$s' o cópielo a '$bundleDir'."
        }

        if ($resolvedInstaller) {
            Copy-Item -LiteralPath $resolvedInstaller -Destination (Join-Path $bundleDir (Split-Path -Leaf $resolvedInstaller)) -Force
        }

        Write-Host "  Bundle listo: $bundleDir" -ForegroundColor Green
    }

    Write-Host ""
    Write-Host "Migración de 3 tiendas y paquetes USB completados." -ForegroundColor Green
} finally {
    if ($hasPrevPosFbWin32Dir) {
        $env:POS_FB_WIN32_DIR = $prevPosFbWin32Dir
    } else {
        Remove-Item Env:POS_FB_WIN32_DIR -ErrorAction SilentlyContinue
    }
    if ($transcriptStarted) {
        try { Stop-Transcript | Out-Null } catch {}
    }
}
