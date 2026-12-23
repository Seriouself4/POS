<#
.SYNOPSIS
    Prepara un entorno aislado de prueba local en C:\POS\local-test sin tocar Abarrotes PDV ni %APPDATA%.
.DESCRIPTION
    Crea automáticamente raw, plan, data, logs y fbembed en WorkDir; copia PDVDATA.FDB de solo lectura
    con verificación SHA-256; localiza o descarga DLLs de Firebird 2.5.9 Win32 Embedded; ejecuta
    fdb-migrator.exe inspect y opcionalmente (-Apply) exporta pos-master.db + punto limpio.
#>
[CmdletBinding()]
param(
    [string]$SourceFdb,
    [string]$WorkDir = "C:\POS\local-test",
    [string]$MigratorPath,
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

    if (-not [Environment]::UserInteractive) {
        return $null
    }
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
            $result = $dialog.ShowDialog($owner)
            if ($result -eq [System.Windows.Forms.DialogResult]::OK) {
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

function Ensure-WorkDirs {
    param([string]$BaseDir)
    $dirs = @("raw", "plan", "data", "reconcile-labels", "logs", "fbembed")
    foreach ($d in $dirs) {
        New-Item -ItemType Directory -Force -Path (Join-Path $BaseDir $d) | Out-Null
    }
}

function Get-LocalKitRoot {
    $parent = Split-Path -Parent $PSScriptRoot
    if ($parent -and ((Split-Path -Leaf $parent) -ieq "tools")) {
        return (Split-Path -Parent $parent)
    }
    return $PSScriptRoot
}

function Resolve-SourceFdb {
    param(
        [string]$ExplicitPath,
        [string]$BaseWorkDir
    )

    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "No se encontró el archivo indicado en -SourceFdb: '$ExplicitPath'"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }

    $scanDirs = @($BaseWorkDir)
    $kitRoot = Get-LocalKitRoot
    if ($kitRoot -and ($kitRoot -ne $BaseWorkDir)) {
        $scanDirs += $kitRoot
    }

    $foundBackups = @()
    foreach ($dir in ($scanDirs | Select-Object -Unique)) {
        if ([string]::IsNullOrWhiteSpace($dir) -or -not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        $items = Get-ChildItem -LiteralPath $dir -File -ErrorAction SilentlyContinue | Where-Object {
            $_.Extension -imatch '^\.(fdb|fbk|zip)$' -and
            $_.Name -notlike 'POS-LocalTest*.zip' -and
            $_.Name -notlike 'POS-Production-Kit*.zip' -and
            $_.Name -notlike 'Firebird-*.zip'
        }
        if ($items) {
            $foundBackups += $items
        }
    }
    $foundBackups = @($foundBackups | Sort-Object -Property FullName -Unique)

    if ($foundBackups.Count -eq 1) {
        $detected = $foundBackups[0].FullName
        Write-Host ""
        Write-Host "Se detectó un archivo exportado en la carpeta de trabajo: $detected" -ForegroundColor Cyan
        $useDetected = Read-Host "¿Desea usar este archivo? [S/n] (Enter = Sí)"
        if ([string]::IsNullOrWhiteSpace($useDetected) -or $useDetected -match '^[SsYy]$') {
            return $detected
        }
    }

    $candidates = @(
        "C:\AbarrotesPDV\PDVDATA.FDB",
        "C:\Program Files (x86)\AbarrotesPDV\PDVDATA.FDB",
        "C:\eleventa\PDVDATA.FDB",
        "C:\Program Files (x86)\eleventa\PDVDATA.FDB"
    )
    if ($env:ProgramData) {
        $candidates += (Join-Path $env:ProgramData "AbarrotesPDV\PDVDATA.FDB")
        $candidates += (Join-Path $env:ProgramData "eleventa\PDVDATA.FDB")
    }

    $installedMatch = $null
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $installedMatch = $candidate
            break
        }
    }

    if ($installedMatch) {
        Write-Host ""
        Write-Host "Se detectó una instalación local de Abarrotes PDV / eleventa en: $installedMatch" -ForegroundColor Yellow
        Write-Host "  [1] Elegir mi archivo exportado (.fdb / .fbk / .zip) con el selector de Windows"
        Write-Host "  [2] Usar la base instalada encontrada ($installedMatch)"
        $choice = Read-Host "Seleccione una opción [1/2]"
        if ($choice -eq "2") {
            return $installedMatch
        }
    } else {
        Write-Host ""
        Write-Host "Abriendo selector de archivo para elegir su base exportada (.fdb / .fbk / .zip)..." -ForegroundColor Cyan
    }

    $dialogInitialDir = if (Test-Path -LiteralPath $BaseWorkDir -PathType Container) { $BaseWorkDir } else { "C:\" }
    $selected = Select-FileViaDialog `
        -Title "Seleccione su archivo exportado (.fdb, .fbk o .zip)" `
        -Filter "Base de datos / Respaldo (*.fdb;*.fbk;*.zip)|*.fdb;*.fbk;*.zip|Todos (*.*)|*.*" `
        -InitialDirectory $dialogInitialDir
    if (-not [string]::IsNullOrWhiteSpace($selected) -and (Test-Path -LiteralPath $selected -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $selected).Path
    }

    $prompted = Read-Host "Escriba la ruta completa al archivo exportado (.fdb / .fbk / .zip) (o presione Enter para cancelar)"
    if ([string]::IsNullOrWhiteSpace($prompted) -or -not (Test-Path -LiteralPath $prompted -PathType Leaf)) {
        throw "No se proporcionó una ruta válida al archivo de base de datos. Use -SourceFdb `"C:\ruta\PDVDATA.FDB`"."
    }
    return (Resolve-Path -LiteralPath $prompted).Path
}

function Copy-FirebirdRuntimeFiles {
    param(
        [string]$SourceDir,
        [string]$TargetDir
    )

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
        $dstIntlDir = Join-Path $TargetDir "intl"
        New-Item -ItemType Directory -Force -Path $dstIntlDir | Out-Null
        Copy-Item -LiteralPath $srcIntl -Destination (Join-Path $dstIntlDir "fbintl.dll") -Force
    }
}

function Expand-FirebirdZip {
    param(
        [string]$ZipPath,
        [string]$FbembedDir,
        [string]$MigratorDir
    )

    Write-Host "Extrayendo '$ZipPath' en '$FbembedDir'..." -ForegroundColor Cyan
    Expand-Archive -LiteralPath $ZipPath -DestinationPath $FbembedDir -Force

    $foundDll = Get-ChildItem -LiteralPath $FbembedDir -Filter "fbembed.dll" -Recurse -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $foundDll) {
        throw "El archivo ZIP '$ZipPath' no contiene fbembed.dll."
    }
    $extractedRoot = $foundDll.DirectoryName
    if ($extractedRoot -ne $FbembedDir) {
        Copy-FirebirdRuntimeFiles -SourceDir $extractedRoot -TargetDir $FbembedDir
    }
    Copy-FirebirdRuntimeFiles -SourceDir $FbembedDir -TargetDir $MigratorDir
}

function Ensure-FirebirdWin32Dlls {
    param(
        [string]$MigratorDir,
        [string]$FbembedDir
    )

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

    $kitRoot = Get-LocalKitRoot
    $dllDirs = @(
        $FbembedDir,
        (Join-Path $kitRoot "fbembed"),
        (Join-Path $kitRoot "fdb-migrator-win32"),
        (Join-Path $PSScriptRoot "..\fbembed"),
        (Join-Path $PSScriptRoot "..\fdb-migrator-win32"),
        "C:\POS\fbembed",
        "C:\POS\local-test\fbembed"
    ) | Select-Object -Unique
    foreach ($dir in $dllDirs) {
        $candidateDll = Join-Path $dir "fbembed.dll"
        if (Test-Path -LiteralPath $candidateDll -PathType Leaf) {
            Write-Host "Copiando DLLs de Firebird 2.5.9 Win32 desde '$dir' hacia '$MigratorDir'..." -ForegroundColor Cyan
            Copy-FirebirdRuntimeFiles -SourceDir $dir -TargetDir $FbembedDir
            Copy-FirebirdRuntimeFiles -SourceDir $dir -TargetDir $MigratorDir
            return
        }
    }

    $zipSearchDirs = @(
        $FbembedDir,
        (Split-Path -Parent $FbembedDir),
        $kitRoot,
        $PSScriptRoot,
        (Split-Path -Parent $PSScriptRoot),
        "C:\POS\fbembed"
    )
    if ($env:USERPROFILE) {
        $zipSearchDirs += (Join-Path $env:USERPROFILE "Downloads")
    }
    foreach ($dir in ($zipSearchDirs | Select-Object -Unique)) {
        if (-not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        $zip = Get-ChildItem -LiteralPath $dir -Filter "Firebird-2.5.9*Win32*embed*.zip" -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($zip) {
            Expand-FirebirdZip -ZipPath $zip.FullName -FbembedDir $FbembedDir -MigratorDir $MigratorDir
            return
        }
    }

    Write-Host ""
    Write-Host "[AVISO] Falta fbembed.dll (Firebird 2.5.9 Win32 Embedded) en '$MigratorDir'." -ForegroundColor Yellow
    Write-Host "Archivo esperado: Firebird-2.5.9.27139-0_Win32_embed.zip"
    Write-Host "  [D] Descargar automáticamente Firebird-2.5.9.27139-0_Win32_embed.zip desde GitHub oficial"
    Write-Host "  [B] Buscar archivo ZIP o fbembed.dll en este equipo"
    Write-Host "  [C] Cancelar"
    $choice = Read-Host "Seleccione una opción (D/B/C)"

    if ($choice -match '^[Dd]$') {
        $url = "https://github.com/FirebirdSQL/firebird/releases/download/R2_5_9/Firebird-2.5.9.27139-0_Win32_embed.zip"
        $zipDest = Join-Path $FbembedDir "Firebird-2.5.9.27139-0_Win32_embed.zip"
        Write-Host "Descargando $url ..." -ForegroundColor Cyan
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri $url -OutFile $zipDest -UseBasicParsing
        Expand-FirebirdZip -ZipPath $zipDest -FbembedDir $FbembedDir -MigratorDir $MigratorDir
        return
    }

    if ($choice -match '^[Bb]$') {
        $picked = Select-FileViaDialog -Title "Seleccione Firebird-2.5.9.27139-0_Win32_embed.zip o fbembed.dll" -Filter "ZIP o fbembed.dll|*.zip;fbembed.dll|Todos los archivos (*.*)|*.*" -InitialDirectory "C:\"
        if ([string]::IsNullOrWhiteSpace($picked)) {
            $picked = Read-Host "Escriba la ruta completa al ZIP o a fbembed.dll"
        }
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

    throw @"
Falta fbembed.dll junto a fdb-migrator.exe en: $MigratorDir
Descargue Firebird-2.5.9.27139-0_Win32_embed.zip y extraiga fbembed.dll, fbclient.dll, gbak.exe, isql.exe, icudt30.dll, icuin30.dll, icuuc30.dll, ib_util.dll, firebird.msg, msvcr80.dll, msvcp80.dll, Microsoft.VC80.CRT.manifest y intl\fbintl.dll en '$FbembedDir'.
"@
}

function Resolve-Migrator {
    param([string]$ExplicitPath, [string]$BaseWorkDir)

    $kitRoot = Get-LocalKitRoot
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        $candidates += $ExplicitPath
    }
    $candidates += (Join-Path $kitRoot "fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $kitRoot "fdb-migrator.exe")
    $candidates += (Join-Path $PSScriptRoot "..\fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $BaseWorkDir "fdb-migrator-win32\fdb-migrator.exe")
    $candidates += (Join-Path $BaseWorkDir "fdb-migrator.exe")
    $candidates += "C:\POS\tools\fdb-migrator.exe"
    $candidates += ".\fdb-migrator.exe"
    $candidates = $candidates | Select-Object -Unique

    $resolved = $null
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $resolved = (Resolve-Path -LiteralPath $candidate).Path
            break
        }
    }

    if (-not $resolved) {
        Write-Host "[AVISO] No se encontró fdb-migrator.exe en las rutas predeterminadas." -ForegroundColor Yellow
        $selected = Select-FileViaDialog -Title "Seleccione fdb-migrator.exe (Win32 x86)" -Filter "fdb-migrator.exe|fdb-migrator.exe|Ejecutables (*.exe)|*.exe" -InitialDirectory $BaseWorkDir
        if (-not [string]::IsNullOrWhiteSpace($selected) -and (Test-Path -LiteralPath $selected -PathType Leaf)) {
            $resolved = (Resolve-Path -LiteralPath $selected).Path
        } else {
            $prompted = Read-Host "Escriba la ruta completa a fdb-migrator.exe (o presione Enter para cancelar)"
            if (-not [string]::IsNullOrWhiteSpace($prompted) -and (Test-Path -LiteralPath $prompted -PathType Leaf)) {
                $resolved = (Resolve-Path -LiteralPath $prompted).Path
            }
        }
    }

    if (-not $resolved) {
        throw @"
No se encontró fdb-migrator.exe (Win32 x86).
Rutas buscadas:
  - $($candidates -join "`n  - ")
Copie fdb-migrator.exe en '$BaseWorkDir\fdb-migrator-win32\' o pase -MigratorPath.
"@
    }

    $migratorDir = Split-Path -Parent $resolved
    $fbembedDir = Join-Path $BaseWorkDir "fbembed"
    Ensure-FirebirdWin32Dlls -MigratorDir $migratorDir -FbembedDir $fbembedDir

    $recommended = @("fbclient.dll", "gbak.exe", "isql.exe", "icudt30.dll", "icuin30.dll", "icuuc30.dll", "ib_util.dll", "firebird.msg", "msvcr80.dll", "msvcp80.dll", "Microsoft.VC80.CRT.manifest", "intl\fbintl.dll")
    $missingOptional = @()
    foreach ($rel in $recommended) {
        if (-not (Test-Path -LiteralPath (Join-Path $migratorDir $rel))) {
            $missingOptional += $rel
        }
    }
    if ($missingOptional.Count -gt 0) {
        Write-Warning "Algunos archivos recomendados de Firebird Win32 no están en '$migratorDir': $($missingOptional -join ', ')"
    }

    return $resolved
}

function Test-LegacyProcesses {
    param([string]$FdbPath)

    $procNames = @("AbarrotesPDV", "eleventa", "pdv", "fbserver", "fb_inet_server", "fbguard")
    $running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
        $name = $_.ProcessName
        $procNames | Where-Object { $name -like "*$_*" }
    })

    if ($running.Count -gt 0) {
        $list = ($running | ForEach-Object { "$($_.ProcessName) (PID $($_.Id))" }) -join ", "
        Write-Warning "Procesos activos detectados: $list"
        Write-Host "Para una copia 100% consistente, cierre brevemente Abarrotes PDV / eleventa durante la copia (~5 segundos)." -ForegroundColor Yellow
    }

    try {
        $fs = [System.IO.File]::Open($FdbPath, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        $fs.Close()
    } catch {
        throw "El archivo '$FdbPath' está bloqueado por otro proceso (probablemente Abarrotes PDV o Firebird). Cierre Abarrotes PDV brevemente durante la copia y vuelva a intentar."
    }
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
        [string]$SourcePath,
        [string]$RawCopyPath,
        [string]$MigratorDir
    )

    $ext = [System.IO.Path]::GetExtension($SourcePath).ToLowerInvariant()
    $tempWorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("pos-import-" + [Guid]::NewGuid().ToString("N"))

    try {
        $fdbToCopy = $null

        if ($ext -eq ".zip") {
            New-Item -ItemType Directory -Force -Path $tempWorkDir | Out-Null
            Write-Host "Extrayendo archivo ZIP '$SourcePath'..." -ForegroundColor Cyan
            Expand-Archive -LiteralPath $SourcePath -DestinationPath $tempWorkDir -Force
            $inner = Get-ChildItem -LiteralPath $tempWorkDir -Recurse -File -ErrorAction SilentlyContinue |
                Where-Object { $_.Extension -imatch '^\.(fdb|fbk)$' } |
                Select-Object -First 1
            if (-not $inner) {
                throw "El archivo ZIP '$SourcePath' no contiene ningún archivo .fdb ni .fbk."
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
            Test-LegacyProcesses -FdbPath $SourcePath
            $fdbToCopy = $SourcePath
        } else {
            throw "Formato de archivo no soportado '$SourcePath'. Use .fdb, .fbk o .zip."
        }

        if (Test-Path -LiteralPath $RawCopyPath -PathType Leaf) {
            Set-ItemProperty -LiteralPath $RawCopyPath -Name IsReadOnly -Value $false
        }

        Write-Host "Copiando base de datos a '$RawCopyPath'..."
        Copy-Item -LiteralPath $fdbToCopy -Destination $RawCopyPath -Force

        $srcHash = (Get-FileHash -LiteralPath $fdbToCopy -Algorithm SHA256).Hash
        $dstHash = (Get-FileHash -LiteralPath $RawCopyPath -Algorithm SHA256).Hash
        if ($srcHash -ne $dstHash) {
            throw "Fallo la verificación SHA-256 tras copiar! Origen=$srcHash Copia=$dstHash"
        }

        if (-not (Test-Path -LiteralPath $RawCopyPath -PathType Leaf)) {
            throw "No se pudo marcar como solo lectura (+R): no existe $RawCopyPath"
        }
        Set-ItemProperty -LiteralPath $RawCopyPath -Name IsReadOnly -Value $true
        Write-Host "SHA-256 verificado: $dstHash (copia marcada +R; originales intactos)." -ForegroundColor Green
    } finally {
        if (Test-Path -LiteralPath $tempWorkDir) {
            Remove-Item -LiteralPath $tempWorkDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

Ensure-WorkDirs -BaseDir $WorkDir
$rawDir = Join-Path $WorkDir "raw"
$planDir = Join-Path $WorkDir "plan"
$dataDir = Join-Path $WorkDir "data"
$logsDir = Join-Path $WorkDir "logs"

$logFile = Join-Path $logsDir "prepare-local-test.log"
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
    Write-Host "=== Preparación de Prueba Local Aislada ($WorkDir) ===" -ForegroundColor Cyan

    $migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir
    $migratorDir = Split-Path -Parent $migratorExe
    $env:POS_FB_WIN32_DIR = $migratorDir

    $resolvedSource = Resolve-SourceFdb -ExplicitPath $SourceFdb -BaseWorkDir $WorkDir
    Write-Host "Origen legado (solo lectura, NO se modificará): $resolvedSource"

    $rawCopy = Join-Path $rawDir "master-PDVDATA.FDB"
    Import-ExportedDbToRaw -SourcePath $resolvedSource -RawCopyPath $rawCopy -MigratorDir $migratorDir

    Write-Host "Ejecutando fdb-migrator inspect..." -ForegroundColor Cyan
    & $migratorExe inspect --store "master:$rawCopy" --out "$planDir"
    if ($LASTEXITCODE -ne 0) {
        throw "fdb-migrator inspect falló con código de salida $LASTEXITCODE"
    }

    $summaryPath = Join-Path $planDir "audit-summary.json"
    if (Test-Path -LiteralPath $summaryPath) {
        $summary = Get-Content -LiteralPath $summaryPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $store0 = $summary.stores[0]
        $lay = $summary.overall_layaway_summary

        Write-Host ""
        Write-Host "--- Resumen de Inspección (audit-summary.json) ---" -ForegroundColor Green
        Write-Host ("  Productos legados      : {0} (canónicos: {1})" -f $store0.product_count, $summary.canonical_product_count)
        Write-Host ("  Departamentos          : {0}" -f $store0.department_count)
        Write-Host ("  Tickets de venta       : {0}" -f $store0.sales_ticket_count)
        Write-Host ("  Cortes / Movimientos   : {0} / {1}" -f $store0.corte_count, $store0.cash_movement_count)
        Write-Host ("  Clientes totales       : {0} (saldo cero podados: {1})" -f $lay.total_legacy_clients, $lay.pruned_zero_balance)
        Write-Host ("  Apartados activos (>0) : {0}" -f $lay.active_positive_balance)
        Write-Host ("    <=60d                : {0}" -f $lay.bucket_le_60d)
        Write-Host ("    61-365d              : {0}" -f $lay.bucket_61_365d)
        Write-Host ("    >365d                : {0}" -f $lay.bucket_gt_365d)
        Write-Host ("    sin ticket abierto   : {0}" -f $lay.bucket_no_open_ticket)
    }

    Write-Host ""
    Write-Host "Archivos generados para revisión en '$planDir':" -ForegroundColor Yellow
    Write-Host "  cleanup-review.csv: limpieza de catalogo y bajas v5. Se conservan existencias e historial."
    Write-Host "  Se omiten cuentas cuyo ultimo ticket abierto supera un anio. No se usan las acciones de layaway-review.csv ni product-merges.csv."

    if ($Apply) {
        Write-Host ""
        Write-Host "Ejecutando fdb-migrator apply (--sqlite-only)..." -ForegroundColor Cyan
        & $migratorExe apply --catalog-cleanup --plan "$planDir" --sqlite-only --export-sqlite-dir "$dataDir"
        if ($LASTEXITCODE -ne 0) {
            throw "fdb-migrator apply falló con código de salida $LASTEXITCODE"
        }

        $dbPath = Join-Path $dataDir "pos-master.db"
        if (-not (Test-Path -LiteralPath $dbPath -PathType Leaf)) {
            throw "apply terminó pero no se encontró '$dbPath'."
        }

        $reconcileDir = Join-Path $WorkDir "reconcile-labels"
        $snapshotZip = Join-Path $reconcileDir "codigos-snapshot.zip"
        $codigosSource = Resolve-CodigosZip -ExplicitPath $CodigosPath -SnapshotZipPath $snapshotZip -InitialDirectory $WorkDir
        if ($codigosSource) {
            try {
                Write-Host ""
                Write-Host "Reconciliando carpeta de códigos (original intacta): $($codigosSource.SourcePath)" -ForegroundColor Cyan
                & $migratorExe reconcile-labels `
                    --zip "$($codigosSource.ZipPath)" `
                    --sqlite "$dbPath" `
                    --out-dir "$reconcileDir" `
                    --apply
                if ($LASTEXITCODE -ne 0) {
                    throw "fdb-migrator reconcile-labels falló con código de salida $LASTEXITCODE"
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
            } finally {
                if ($codigosSource.IsTemp -and (Test-Path -LiteralPath $codigosSource.ZipPath)) {
                    Remove-Item -LiteralPath $codigosSource.ZipPath -Force -ErrorAction SilentlyContinue
                }
            }
        } else {
            Write-Host "Reconciliación de carpeta 'codigos' omitida." -ForegroundColor Yellow
        }

        $cleanPath = Join-Path $dataDir "pos-master.clean.db"
        Copy-Item -LiteralPath $dbPath -Destination $cleanPath -Force
        Write-Host "Base SQLite aislada lista: $dbPath" -ForegroundColor Green
        Write-Host "Punto de restauración limpio guardado: $cleanPath" -ForegroundColor Green
        Write-Host "Siguiente paso: ejecute 2-Configurar-Hardware-Local.bat o 3-Iniciar-Prueba-Local.bat" -ForegroundColor Cyan
    } else {
        Write-Host ""
        Write-Host "Cuando termine de revisar los CSV en '$planDir', ejecute 4-Probar-Migracion-FDB.bat (o prepare-local-test.ps1 -Apply) para generar pos-master.db." -ForegroundColor Cyan
    }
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
