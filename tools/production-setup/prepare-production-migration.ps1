<#
.SYNOPSIS
    Prepara, inspecciona, aprueba y aplica la migración de producción para 3 tiendas (master, store2, store3).
.DESCRIPTION
Importa tres exportaciones locales en copias privadas y verifica el comprobante de PostgreSQL.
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
    [string]$ApprovalPath,
    [string]$BuildCommit,
    [string]$CutoffAt,
    [switch]$ConfirmNoPostFreezeSales,
    [switch]$NonInteractive,
    [switch]$DryRun,
    [switch]$SqliteOnly,
    [switch]$ResetDbUrl,
    [switch]$Apply,
    [switch]$ElevatedRelaunch
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false) } catch {}
$launchArguments = $PSBoundParameters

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

    if (-not [Environment]::UserInteractive -or [Console]::IsInputRedirected -or $env:CI -eq 'true') { return $null }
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

    if (-not [Environment]::UserInteractive -or [Console]::IsInputRedirected -or $env:CI -eq 'true') { return $null }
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

function Test-SafeZipArchive {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ZipPath,
        [Parameter(Mandatory = $true)]
        [string]$CheckDriveDir,
        [string]$Context = "archivo ZIP"
    )

    Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction Stop
    $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        [long]$totalBytes = 0
        foreach ($entry in $archive.Entries) {
            if ($entry.FullName -match '(^[\\/]|:|(^|[\\/])\.\.([\\/]|$))') {
                throw "Ruta insegura dentro de ${Context}: '$($entry.FullName)'."
            }
            $totalBytes += [long]$entry.Length
        }
        $rootPath = [System.IO.Path]::GetPathRoot([System.IO.Path]::GetFullPath($CheckDriveDir))
        if (-not [string]::IsNullOrWhiteSpace($rootPath)) {
            $disk = New-Object System.IO.DriveInfo($rootPath)
            if ($totalBytes -gt ($disk.AvailableFreeSpace / 2)) {
                throw "Espacio insuficiente en disco para descomprimir ${Context}."
            }
        }
    } finally {
        $archive.Dispose()
    }
}

function Assert-ValidCodigosPath {
    param(
        [string]$Path,
        [string]$CheckDriveDir
    )

    if ([string]::IsNullOrWhiteSpace($Path)) {
        return
    }
    if (-not (Test-Path -LiteralPath $Path)) {
        throw "No se encontró la ruta de códigos indicada: '$Path'"
    }
    $resolved = (Resolve-Path -LiteralPath $Path).Path
    if (Test-Path -LiteralPath $resolved -PathType Leaf) {
        if ([System.IO.Path]::GetExtension($resolved) -ine ".zip") {
            throw "La ruta de códigos debe ser una carpeta o un archivo .zip: '$resolved'"
        }
        Test-SafeZipArchive -ZipPath $resolved -CheckDriveDir $CheckDriveDir -Context "ZIP de códigos '$resolved'"
    } elseif (-not (Test-Path -LiteralPath $resolved -PathType Container)) {
        throw "La ruta de códigos no es una carpeta ni un archivo .zip válido: '$resolved'"
    }
}

function Request-MigrationElevationIfNeeded {
    if ($DryRun -or [Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
        return
    }
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        return
    }
    if ($NonInteractive) {
        throw "Se requieren privilegios de Administrador para ejecutar la migración en modo no interactivo."
    }
    if ($ElevatedRelaunch) {
        throw "No se obtuvieron privilegios de Administrador tras la elevación. Ejecute PowerShell como Administrador e intente de nuevo."
    }
    Write-Host "Solicitando elevación UAC de Administrador..." -ForegroundColor Yellow
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ('"' + $PSCommandPath + '"'), "-ElevatedRelaunch")
    foreach ($kv in $launchArguments.GetEnumerator()) {
        if ($kv.Key -ieq "PostgresUrl" -or $kv.Key -ieq "ElevatedRelaunch") { continue }
        if ($kv.Value -is [switch]) {
            if ($kv.Value.IsPresent) { $argList += "-$($kv.Key)" }
        } else {
            $escaped = ($kv.Value.ToString()).Replace('"', '\"')
            $argList += "-$($kv.Key)"
            $argList += "`"$escaped`""
        }
    }
    try {
        $elevated = Start-Process -FilePath "powershell.exe" -ArgumentList $argList -Verb RunAs -Wait -PassThru
    } catch {
        Write-Host "Elevación UAC cancelada o rechazada. Haga clic derecho en el lanzador y seleccione 'Ejecutar como administrador'." -ForegroundColor Red
        exit 1
    }
    exit $elevated.ExitCode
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
        Assert-ValidCodigosPath -Path $ExplicitPath -CheckDriveDir (Split-Path -Parent $SnapshotZipPath)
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
        Assert-ValidCodigosPath -Path $selected -CheckDriveDir (Split-Path -Parent $SnapshotZipPath)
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

function Test-Firebird13FilesPresent {
    param([string]$TargetDir)
    $missing = @()
    foreach ($rel in (Get-Firebird13Files)) {
        $p = Join-Path $TargetDir $rel
        if (-not (Test-Path -LiteralPath $p -PathType Leaf)) {
            $missing += $rel
        }
    }
    return $missing
}

function Assert-Firebird13FilesPresent {
    param([string]$TargetDir)
    $missing = @(Test-Firebird13FilesPresent -TargetDir $TargetDir)
    if ($missing.Count -gt 0) {
        throw ("Faltan archivos requeridos del runtime Firebird 2.5.9 Win32 en '$TargetDir': " + ($missing -join ", "))
    }
}

function Expand-FirebirdZip {
    param([string]$ZipPath, [string]$FbembedDir, [string]$MigratorDir)
    Write-Host "Extrayendo '$ZipPath' en '$FbembedDir'..." -ForegroundColor Cyan
    New-Item -ItemType Directory -Force -Path $FbembedDir | Out-Null
    Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction Stop
    $destFull = [System.IO.Path]::GetFullPath($FbembedDir)
    $destPrefix = $destFull.TrimEnd([System.IO.Path]::DirectorySeparatorChar, [System.IO.Path]::AltDirectorySeparatorChar) + [System.IO.Path]::DirectorySeparatorChar
    $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        [long]$totalBytes = 0
        foreach ($entry in $archive.Entries) {
            if ($entry.FullName -match '(^[\\/]|:|(^|[\\/])\.\.([\\/]|$))') {
                throw "Ruta insegura dentro del ZIP de Firebird: '$($entry.FullName)'."
            }
            $candidatePath = [System.IO.Path]::GetFullPath((Join-Path $destFull $entry.FullName))
            if (-not $candidatePath.StartsWith($destPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                throw "Ruta fuera de destino dentro del ZIP de Firebird: '$($entry.FullName)'."
            }
            $totalBytes += [long]$entry.Length
        }
        $rootPath = [System.IO.Path]::GetPathRoot($destFull)
        if (-not [string]::IsNullOrWhiteSpace($rootPath)) {
            $disk = New-Object System.IO.DriveInfo($rootPath)
            if ($totalBytes -gt ($disk.AvailableFreeSpace / 2)) {
                throw "Espacio insuficiente para extraer '$ZipPath' en '$FbembedDir'."
            }
        }
        foreach ($entry in $archive.Entries) {
            $targetPath = [System.IO.Path]::GetFullPath((Join-Path $destFull $entry.FullName))
            if ($entry.FullName.EndsWith("/") -or $entry.FullName.EndsWith("\")) {
                New-Item -ItemType Directory -Force -Path $targetPath | Out-Null
                continue
            }
            $parentDir = Split-Path -Parent $targetPath
            if (-not [string]::IsNullOrWhiteSpace($parentDir) -and -not (Test-Path -LiteralPath $parentDir -PathType Container)) {
                New-Item -ItemType Directory -Force -Path $parentDir | Out-Null
            }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $targetPath, $true)
        }
    } finally {
        $archive.Dispose()
    }
    $foundDll = Get-ChildItem -LiteralPath $FbembedDir -Filter "fbembed.dll" -Recurse -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $foundDll) {
        throw "El archivo ZIP '$ZipPath' no contiene fbembed.dll."
    }
    if ($foundDll.DirectoryName -ne $FbembedDir) {
        Copy-FirebirdRuntimeFiles -SourceDir $foundDll.DirectoryName -TargetDir $FbembedDir
    }
    Copy-FirebirdRuntimeFiles -SourceDir $FbembedDir -TargetDir $MigratorDir
    Assert-Firebird13FilesPresent -TargetDir $MigratorDir
}

function Ensure-FirebirdWin32Dlls {
    param([string]$MigratorDir, [string]$FbembedDir, [string]$ResolvedKitRoot, [switch]$NoPrompt)
    $fbembedInMigrator = Join-Path $MigratorDir "fbembed.dll"
    $fbclientInMigrator = Join-Path $MigratorDir "fbclient.dll"
    if (Test-Path -LiteralPath $fbembedInMigrator -PathType Leaf) {
        if (-not (Test-Path -LiteralPath $fbclientInMigrator -PathType Leaf)) {
            Copy-Item -LiteralPath $fbembedInMigrator -Destination $fbclientInMigrator -Force
        }
        if (@(Test-Firebird13FilesPresent -TargetDir $MigratorDir).Count -eq 0) {
            if (@(Test-Firebird13FilesPresent -TargetDir $FbembedDir).Count -gt 0) {
                Copy-FirebirdRuntimeFiles -SourceDir $MigratorDir -TargetDir $FbembedDir
            }
            return
        }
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
            if (@(Test-Firebird13FilesPresent -TargetDir $MigratorDir).Count -eq 0) {
                return
            }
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
        Write-Host "[AVISO] Falta el paquete completo de Firebird 2.5.9 Win32 Embedded (13 archivos) en '$MigratorDir'." -ForegroundColor Yellow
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
                    Assert-Firebird13FilesPresent -TargetDir $MigratorDir
                    return
                }
            }
        }
    }
    Assert-Firebird13FilesPresent -TargetDir $MigratorDir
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
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($SourcePath)
try {
    $matchesDb = @($archive.Entries | Where-Object { $_.FullName -match '\.(fdb|fbk)$' })
    if ($matchesDb.Count -ne 1) { throw "El ZIP debe contener una sola base .fdb o .fbk." }
    $entry = $matchesDb[0]
    if ($entry.FullName -match '(^[\\/]|:|(^|[\\/])\.\.([\\/]|$))') { throw "Ruta de archivo ZIP insegura." }
    $disk = New-Object IO.DriveInfo([IO.Path]::GetPathRoot($tempWorkDir))
    if ($entry.Length -gt $disk.AvailableFreeSpace / 2) { throw "Espacio insuficiente para descomprimir la base." }
    $destination = Join-Path $tempWorkDir ("source" + [IO.Path]::GetExtension($entry.Name))
    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destination)
    $inner = Get-Item -LiteralPath $destination
} finally { $archive.Dispose() }
            if ($inner.Extension -eq ".fbk") {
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
        $output = & $psqlCmd.Source -w -X -A -t -v ON_ERROR_STOP=1 -c $sql 2>&1
        if ($LASTEXITCODE -ne 0) {
            throw "DB_PROBE: No se pudo verificar la base destino. Revise el servicio y los permisos."
        }
        $countText = (($output | Out-String).Trim())
        $tableCount = 0
        if (-not [int]::TryParse($countText, [ref]$tableCount)) {
            throw "Respuesta inesperada de psql al verificar tablas existentes."
        }
        if ($tableCount -gt 0) {
            throw "La base de datos PostgreSQL destino ya contiene $tableCount tabla(s) POS vivas. Se bloquea apply para evitar sobrescritura."
        }
    } finally {
        Clear-PgEnvVars -Previous $prevEnv
    }
}

function Get-OptionalApprovalCsvSha {
    param([string]$PlanDir)
    $approvedCsv = Join-Path $PlanDir "cleanup-approved.csv"
    if (Test-Path -LiteralPath $approvedCsv -PathType Leaf) {
        return (Get-FileSha256Lower -Path $approvedCsv)
    }
    return $null
}

function Assert-ApplyStateIdle {
    param($State)
    if ($State.apply_state -eq "idle") {
        return
    }
    if ($State.apply_state -eq "completed") {
        throw "APPLY_INTERRUPTED: La migración inicial ya fue completada y verificada en Blanco (apply_state='completed'). Nunca reinicie una base con datos ni repita la migración inicial; consulte el diagnóstico o continúe con el paso pendiente."
    }
    if ($State.apply_state -eq "started") {
        throw "APPLY_INTERRUPTED: cutover-state.json indica apply_state='started' (iniciado: $($State.apply_started_at)). Detenga y reconcilie antes de reintentar."
    }
    throw "APPLY_INTERRUPTED: cutover-state.json indica apply_state='$($State.apply_state)'. Consulte el diagnóstico de Blanco sin repetir la importación."
}

function Assert-ApprovedInputs {
    if (-not [string]::IsNullOrWhiteSpace($initial.store_code) -and $initial.store_code -ne "master") {
        throw "Este registro pertenece a otra tienda ('$($initial.store_code)'), no a Blanco (master)."
    }
    if (-not (Test-Path -LiteralPath $resolvedApprovalPath -PathType Leaf)) {
        throw "No se encontró el archivo de aprobación '$resolvedApprovalPath'."
    }
    if ($initial.stage -ne "plan_approved" -or -not $initial.approval_manifest_sha256 -or
        (Get-FileSha256Lower -Path $resolvedApprovalPath) -ne $initial.approval_manifest_sha256) {
        throw "Falta la aprobación registrada para esta instalación."
    }
    $approved = Read-JsonFile -Path $resolvedApprovalPath
    $manifest = Join-Path $planDir "plan-manifest.json"
    $snapshot = Join-Path $planDir "plan-snapshot.json"
    $reviewCsv = Join-Path $planDir "cleanup-review.csv"
    foreach ($reqFile in @($manifest, $snapshot, $reviewCsv)) {
        if (-not (Test-Path -LiteralPath $reqFile -PathType Leaf)) {
            throw "Falta un archivo requerido del plan aprobado: '$reqFile'."
        }
    }
    if ((Get-FileSha256Lower -Path $manifest) -ne $approved.plan_manifest_sha256 -or
        (Get-FileSha256Lower -Path $snapshot) -ne $approved.plan_snapshot_sha256 -or
        (Get-FileSha256Lower -Path $reviewCsv) -ne $approved.cleanup_review_sha256 -or
        (Get-OptionalApprovalCsvSha -PlanDir $planDir) -ne $approved.cleanup_approved_sha256 -or
        $approved.no_post_freeze_sales_confirmed -ne $true -or $approved.cleanup_mode -ne "catalog_cleanup" -or
        $approved.build_commit -ne $effectiveBuildCommit -or @($approved.input_hashes).Count -ne 3) {
        throw "El plan o las decisiones de limpieza cambiaron. Repita la inspección."
    }
    foreach ($code in $storeCodes) {
        $source = @($approved.input_hashes | Where-Object { $_.store_code -eq $code })
        $copy = Join-Path $rawDir ($code + "-PDVDATA.FDB")
        if (-not (Test-Path -LiteralPath $copy -PathType Leaf)) {
            throw "Falta la copia privada de la base de ${code}: '$copy'. Repita la inspección."
        }
        if ($source.Count -ne 1 -or $source[0].path -ne $copy -or (Get-FileSha256Lower -Path $copy) -ne $source[0].sha256) {
            throw "Cambió la base de $code. Repita la inspección."
        }
    }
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

Request-MigrationElevationIfNeeded
Add-PosCutoverToolPaths -WorkDir $WorkDir
$migrationWriter = Enter-CutoverWriter -WorkDir $WorkDir
try {
$initial = Read-CutoverState -WorkDir $WorkDir
Assert-ApplyStateIdle -State $initial
foreach ($d in @($WorkDir, $migRoot, $rawDir, $planDir, $sqliteDir, $reconcileDir, $logsDir, $fbembedDir, $keysDir)) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}
$prevPosFbWin32Dir = $env:POS_FB_WIN32_DIR
$hasPrevPosFbWin32Dir = Test-Path Env:POS_FB_WIN32_DIR
$pgUrlPlain = ""
$pgParsedForCleanup = $null
$secretValues = @()

try {
    Write-Host "=== Preparación de Migración de Producción (3 Tiendas, modo: $effectiveMode) ===" -ForegroundColor Cyan
    Write-RedactedLog -WorkDir $WorkDir -Message "Iniciando prepare-production-migration.ps1 (modo=$effectiveMode, dry_run=$($DryRun.IsPresent))." | Out-Null

$captureTimesByStore = @{}
$resume = $false
if ($effectiveMode -eq "Interactive" -and -not $NonInteractive -and $initial.stage -eq "plan_approved" -and $initial.apply_state -eq "idle") {
    try {
        Assert-ApprovedInputs
        Write-Host -NoNewline "Continuar con la migración aprobada (S/N): "
        $resume = (Read-Host) -match '^[SsYy]$'
    } catch {
        Write-Warning ("La aprobación ya no coincide con los archivos o el plan (" + $_.Exception.Message + "). Inspeccione las tres exportaciones otra vez.")
    }
    if ($resume) { $effectiveMode = "Apply" }
}

    if ($effectiveMode -eq "Inspect" -or $effectiveMode -eq "Interactive") {
        $migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir -ResolvedKitRoot $resolvedKitRoot -NoPrompt:$NonInteractive
        $migratorDir = Split-Path -Parent $migratorExe
        $env:POS_FB_WIN32_DIR = $migratorDir

        $rawPaths = @{}
Write-Host "Seleccione una exportación por tienda. Confirme la asignación antes de aplicar."
        $rawHashes = @{}

            $fdbSources = [ordered]@{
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
if ($src.StartsWith($migRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw "Seleccione originales fuera de la carpeta de migración."
}
$disk = New-Object IO.DriveInfo([IO.Path]::GetPathRoot($rawDir))
if ($disk.AvailableFreeSpace -lt 3 * (Get-Item -LiteralPath $src).Length) { throw "Espacio insuficiente para migrar $($st.name)." }
Write-Host "$($st.name) -> $src ($srcSha)"

                $rawDst = Join-Path $rawDir ($st.code + "-PDVDATA.FDB")
                $rawHash = Import-ExportedDbToRaw -StoreKey $st.code -SourcePath $src -RawCopyPath $rawDst -MigratorDir $migratorDir
                $rawPaths[$st.code] = $rawDst
                $rawHashes[$st.code] = $rawHash
}
if (@($rawHashes.Values | Select-Object -Unique).Count -ne 3) {
    throw "Dos copias privadas contienen la misma base."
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
            $freezeAns = Read-Host "¿Confirma que NO ocurrieron ventas después del cierre/freeze en Blanco? (S/N)"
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
            Write-Host "Plan rechazado por el operador. Saliendo sin escribir en DB, SQLite ni credenciales." -ForegroundColor Cyan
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
plan_manifest_sha256           = Get-FileSha256Lower -Path $planManifestPath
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
$initial = $state
        Write-RedactedLog -WorkDir $WorkDir -Message "approval-manifest.json generado (sha256=$approvalSha)." | Out-Null
        Write-Host "Aprobación guardada en '$resolvedApprovalPath'." -ForegroundColor Green

        if ($effectiveMode -eq "Inspect") {
            Write-Host "Modo Inspect finalizado limpiamente." -ForegroundColor Green
            return
        }
    }

    # --- APPLY (reutilizando exactamente el plan inspeccionado y aprobado) ---
    $currentState = Read-CutoverState -WorkDir $WorkDir
    Assert-ApplyStateIdle -State $currentState
    if (-not [string]::IsNullOrWhiteSpace($CodigosPath)) {
        Assert-ValidCodigosPath -Path $CodigosPath -CheckDriveDir $reconcileDir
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
    

    Assert-ApprovedInputs
    $migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir -ResolvedKitRoot $resolvedKitRoot -NoPrompt:$NonInteractive
    $migratorDir = Split-Path -Parent $migratorExe
    $env:POS_FB_WIN32_DIR = $migratorDir

    $effectiveServerUrl = ""
    if (-not [string]::IsNullOrWhiteSpace($ServerUrl)) {
        $effectiveServerUrl = $ServerUrl.Trim()
    } elseif (-not [string]::IsNullOrWhiteSpace($currentState.master_url)) {
        $effectiveServerUrl = $currentState.master_url
    } elseif (-not $NonInteractive) {
$address = & tailscale.exe ip -4 | Select-Object -First 1
if ($LASTEXITCODE -ne 0 -or $address -notmatch '^100\.\d+\.\d+\.\d+$') { throw "Inicie sesión en Tailscale." }
$effectiveServerUrl = "http://"+$address+":8080"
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
        Add-PosCutoverToolPaths -WorkDir $WorkDir
        $pgUrlPlain = Resolve-PosDatabaseLogin -SecretFile $secretFile -ExplicitUrl $PostgresUrl -NoPrompt:$NonInteractive -ResetDbUrl:$ResetDbUrl
        $secretValues += $pgUrlPlain
        $pgParsedForCleanup = Parse-PostgresUrl -Url $pgUrlPlain
        if (-not [string]::IsNullOrEmpty($pgParsedForCleanup.Password)) {
            $secretValues += $pgParsedForCleanup.Password
        }

        Write-Host "Verificando que PostgreSQL destino esté seguro/vacío..." -ForegroundColor Cyan
        Assert-PostgresTargetSafeEmpty -DatabaseUrl $pgUrlPlain -BaseWorkDir $WorkDir
    }

    $approvalSha = Get-FileSha256Lower -Path $resolvedApprovalPath
    if ($currentState.approval_manifest_sha256 -and $currentState.approval_manifest_sha256 -ne $approvalSha) {
        throw "La aprobación cambió después de la inspección."
    }
    if (-not $SqliteOnly) {
        if ($effectiveServerUrl -notmatch '^https?://[a-zA-Z0-9.-]+(:[0-9]+)?/?$') { throw "URL de sincronización inválida." }
        if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
            $acl = Get-Acl -LiteralPath $sqliteDir
            $acl.SetAccessRuleProtection($true, $false)
            foreach ($rule in @($acl.Access)) { $acl.RemoveAccessRuleSpecific($rule) }
            foreach ($sid in @("S-1-5-18", "S-1-5-32-544")) {
                $identity = New-Object Security.Principal.SecurityIdentifier($sid)
                $rule = New-Object Security.AccessControl.FileSystemAccessRule($identity,"FullControl","ContainerInherit,ObjectInherit","None","Allow")
                $acl.AddAccessRule($rule)
            }
            Set-Acl -LiteralPath $sqliteDir -AclObject $acl
        }
    }
    $snapshotZip = Join-Path $reconcileDir "codigos-snapshot.zip"
    $codigosSource = Resolve-CodigosZip -ExplicitPath $CodigosPath -SnapshotZipPath $snapshotZip -InitialDirectory $WorkDir -NoPrompt:$NonInteractive
    $labelsReconciled = $false

    try {
        if ($currentState.store_code -and $currentState.store_code -ne "master") {
            throw "Este registro pertenece a otra tienda."
        }
        $currentState.store_code = "master"
        $currentState.store_role = "master"
        $currentState.store_name = (Get-StoreInfo -StoreCode "master").name
        if ($SqliteOnly) {
            $currentState.stage = "sqlite_only"
        } else {
            $currentState.apply_state = "started"
        }
        $currentState.apply_started_at = Get-CutoverUtcNowIso
        $currentState.approval_manifest_sha256 = $approvalSha
        if (-not $SqliteOnly) { $currentState.stage = "apply_started" }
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

            if ($codigosSource) {
                Write-Host ""
                Write-Host "Reconciliando carpeta de códigos (original intacta): $($codigosSource.SourcePath)" -ForegroundColor Cyan
                $exportedDbs = @(Get-ChildItem -LiteralPath $sqliteDir -Filter "pos-*.db" -File | Sort-Object Name)
                if ($exportedDbs.Count -eq 0) {
                    throw "No se encontraron bases SQLite exportadas (pos-*.db) en '$sqliteDir' para reconciliar etiquetas."
                }
                foreach ($dbFile in $exportedDbs) {
                    Write-Host "Reconciliando etiquetas en SQLite: $($dbFile.FullName)" -ForegroundColor Cyan
                    & $migratorExe reconcile-labels `
                        --zip "$($codigosSource.ZipPath)" `
                        --sqlite "$($dbFile.FullName)" `
                        --out-dir "$reconcileDir" `
                        --apply
                    if ($LASTEXITCODE -ne 0) {
                        throw "fdb-migrator reconcile-labels (SQLite '$($dbFile.Name)') falló con código de salida $LASTEXITCODE"
                    }
                }
            }
        } else {
            Write-Host "Ejecutando fdb-migrator apply --skip-export hacia PostgreSQL (URL por stdin)..." -ForegroundColor Cyan
            $savedOutputEncoding = $OutputEncoding
            try {
                $OutputEncoding = New-Object System.Text.UTF8Encoding($false)
                $pgUrlPlain | & $migratorExe apply `
                    --skip-export `
                    --export-sqlite-dir "$sqliteDir" `
                    --catalog-cleanup `
                    --plan "$planDir" `
                    --approval-manifest "$resolvedApprovalPath" `
                    --postgres-url-stdin `
                    --server-url "$effectiveServerUrl"
            } finally {
                $OutputEncoding = $savedOutputEncoding
            }
            if ($LASTEXITCODE -ne 0) {
                throw "fdb-migrator apply --skip-export falló con código de salida $LASTEXITCODE"
            }

            if ($codigosSource) {
                Write-Host ""
                Write-Host "Reconciliando carpeta de códigos (original intacta): $($codigosSource.SourcePath)" -ForegroundColor Cyan
                $savedOutputEncoding = $OutputEncoding
                try {
                    $OutputEncoding = New-Object System.Text.UTF8Encoding($false)
                    $pgUrlPlain | & $migratorExe reconcile-labels `
                        --zip "$($codigosSource.ZipPath)" `
                        --postgres-url-stdin `
                        --out-dir "$reconcileDir" `
                        --apply
                } finally {
                    $OutputEncoding = $savedOutputEncoding
                }
                if ($LASTEXITCODE -ne 0) {
                    throw "fdb-migrator reconcile-labels (PostgreSQL) falló con código de salida $LASTEXITCODE"
                }
                $labelsReconciled = $true
            }

            Write-Host "Exportando semillas SQLite desde PostgreSQL reconciliado..." -ForegroundColor Cyan
            $savedOutputEncoding = $OutputEncoding
            try {
                $OutputEncoding = New-Object System.Text.UTF8Encoding($false)
                $pgUrlPlain | & $migratorExe export-sqlite `
                    --plan "$planDir" `
                    --postgres-url-stdin `
                    --export-sqlite-dir "$sqliteDir" `
                    --server-url "$effectiveServerUrl" `
                    --catalog-cleanup `
                    --approval-manifest "$resolvedApprovalPath"
            } finally {
                $OutputEncoding = $savedOutputEncoding
            }
            if ($LASTEXITCODE -ne 0) {
                throw "fdb-migrator export-sqlite falló con código de salida $LASTEXITCODE"
            }

            $proof = Get-ImportEvidence -WorkDir $WorkDir -State $currentState -Migrator $migratorExe
            if ($labelsReconciled) {
                $currentState.journal.labels = "verified"
            }
            Save-ImportCheckpoint -WorkDir $WorkDir -State $currentState -Evidence $proof
            Write-Host "Blanco verificado. Gómez Palacio y Carranza pendientes de corte final." -ForegroundColor Green
        }
    } finally {
        if ($codigosSource -and $codigosSource.IsTemp -and (Test-Path -LiteralPath $codigosSource.ZipPath)) {
            Remove-Item -LiteralPath $codigosSource.ZipPath -Force -ErrorAction SilentlyContinue
        }
    }
} finally {
    $pgUrlPlain = $null
    Clear-PgEnvVars
    if ($hasPrevPosFbWin32Dir) {
        $env:POS_FB_WIN32_DIR = $prevPosFbWin32Dir
    } else {
        Remove-Item Env:POS_FB_WIN32_DIR -ErrorAction SilentlyContinue
    }
}
} finally {
    $migrationWriter.Dispose()
}
