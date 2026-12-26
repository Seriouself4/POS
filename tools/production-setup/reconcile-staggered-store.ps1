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
    [string]$MigratorPath,
    [switch]$NonInteractive,
    [switch]$ResetDbUrl,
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

function Request-ReconcileElevationIfNeeded {
    if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
        return
    }
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        return
    }
    if ($NonInteractive) {
        throw "Se requieren privilegios de Administrador para reconciliar una sucursal en modo no interactivo."
    }
    if ($ElevatedRelaunch) {
        throw "No se obtuvieron privilegios de Administrador tras la elevación. Ejecute PowerShell como Administrador e intente de nuevo."
    }
    Write-Host "Solicitando elevación UAC de Administrador..." -ForegroundColor Yellow
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ('"' + $PSCommandPath + '"'), "-ElevatedRelaunch")
    foreach ($kv in $launchArguments.GetEnumerator()) {
        if ($kv.Key -ieq "ElevatedRelaunch") { continue }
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

function Get-ProductionKitRoot {
    $parent = Split-Path -Parent $PSScriptRoot
    if ($parent -and ((Split-Path -Leaf $parent) -ieq "tools")) {
        return (Split-Path -Parent $parent)
    }
    return $PSScriptRoot
}

function Copy-FirebirdRuntimeFiles {
    param([string]$SourceDir, [string]$TargetDir)
    foreach ($rel in (Get-Firebird13Files)) {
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
    param([string]$MigratorDir, [string]$FbembedDir, [switch]$NoPrompt)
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
            if (@(Test-Firebird13FilesPresent -TargetDir $MigratorDir).Count -eq 0) {
                return
            }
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
    param([string]$ExplicitPath, [string]$BaseWorkDir, [switch]$NoPrompt)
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
    Ensure-FirebirdWin32Dlls -MigratorDir (Split-Path -Parent $resolved) -FbembedDir (Join-Path $BaseWorkDir "fbembed") -NoPrompt:$NoPrompt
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
            Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction Stop
            $archive = [System.IO.Compression.ZipFile]::OpenRead($SourcePath)
            try {
                $matchesDb = @($archive.Entries | Where-Object { $_.FullName -match '\.(fdb|fbk)$' })
                if ($matchesDb.Count -eq 0) {
                    throw "El archivo ZIP '$SourcePath' para '$StoreKey' no contiene ningún archivo .fdb ni .fbk."
                }
                if ($matchesDb.Count -gt 1) {
                    throw "Ambigüedad: el archivo ZIP '$SourcePath' para '$StoreKey' contiene múltiples archivos .fdb/.fbk."
                }
                $entry = $matchesDb[0]
                if ($entry.FullName -match '(^[\\/]|:|(^|[\\/])\.\.([\\/]|$))') {
                    throw "Ruta de archivo ZIP insegura: '$($entry.FullName)'."
                }
                $tempFull = [System.IO.Path]::GetFullPath($tempWorkDir)
                $tempPrefix = $tempFull.TrimEnd([System.IO.Path]::DirectorySeparatorChar, [System.IO.Path]::AltDirectorySeparatorChar) + [System.IO.Path]::DirectorySeparatorChar
                $rootPath = [System.IO.Path]::GetPathRoot($tempFull)
                if (-not [string]::IsNullOrWhiteSpace($rootPath)) {
                    $disk = New-Object System.IO.DriveInfo($rootPath)
                    if ([long]$entry.Length -gt ($disk.AvailableFreeSpace / 2)) {
                        throw "Espacio insuficiente para descomprimir la base de '$StoreKey'."
                    }
                }
                $destination = [System.IO.Path]::GetFullPath((Join-Path $tempFull ("source" + [System.IO.Path]::GetExtension($entry.Name))))
                if (-not $destination.StartsWith($tempPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                    throw "Ruta fuera de destino al extraer archivo ZIP de '$StoreKey'."
                }
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destination, $true)
                $inner = Get-Item -LiteralPath $destination
            } finally {
                $archive.Dispose()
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
        [string]$ExplicitCode,
        [switch]$NoPrompt
    )

    $candidate = $ExplicitCode
    if ([string]::IsNullOrWhiteSpace($candidate)) {
        if ($NoPrompt) {
            throw "Falta -StoreCode en modo no interactivo. Use 'store2' (Gómez Palacio) o 'store3' (Carranza)."
        }
        $candidate = Read-Host "Código de la sucursal que terminó de vender en el sistema anterior (store2/gomez o store3/carranza)"
    }
    $candidate = $candidate.Trim().ToLowerInvariant()
    switch ($candidate) {
        "gomez"    { return "store2" }
        "store2"   { return "store2" }
        "carranza" { return "store3" }
        "store3"   { return "store3" }
        "master"   { throw "La tienda 'master' (Blanco) no se reconcilia como sucursal rezagada. Use 'store2' o 'store3'." }
        default    { throw "Código de sucursal inválido: '$candidate'. Use 'store2' (Gómez Palacio/gomez) o 'store3' (Carranza/carranza)." }
    }
}

function Resolve-NewerFdbPath {
    param(
        [string]$ExplicitPath,
        [string]$SelectedStore,
        [string]$InitialDirectory,
        [switch]$NoPrompt
    )

    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "No se encontró el archivo indicado en -FdbPath: '$ExplicitPath'"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }

    if ($NoPrompt) {
        throw "Falta -FdbPath para '$SelectedStore' en modo no interactivo."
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

Request-ReconcileElevationIfNeeded
Add-PosCutoverToolPaths -WorkDir $WorkDir

Write-Host "Reconciliación final de sucursal. Cierre el último corte y detenga las ventas anteriores."
$keysDir = Join-Path $WorkDir "keys"
$secretFile = Join-Path $keysDir "master-db.dpapi"
$discovered = Discover-MasterEnvironment
$fallbackDbUrl = ""
if (-not $ResetDbUrl -and -not (Test-ProtectedMasterDbUrl -SecretFile $secretFile) -and -not [string]::IsNullOrWhiteSpace($discovered.DatabaseUrl)) {
    $fallbackDbUrl = $discovered.DatabaseUrl
}
$PostgresUrl = Resolve-PosDatabaseLogin -SecretFile $secretFile -ExplicitUrl $fallbackDbUrl -ResetDbUrl:$ResetDbUrl -NoPrompt:$NonInteractive

if ([string]::IsNullOrWhiteSpace($ServerUrl)) {
    if (-not [string]::IsNullOrWhiteSpace($discovered.PublicBaseUrl)) {
        $ServerUrl = $discovered.PublicBaseUrl
        Write-Host ("PUBLIC_BASE_URL detectada desde {0}: {1}" -f $discovered.PublicBaseSource, $ServerUrl) -ForegroundColor Green
    } elseif (-not $NonInteractive) {
        $promptServerUrl = Read-Host "PUBLIC_BASE_URL no detectada. Ingrese la URL del servidor Master (ej. https://pos.ejemplo.ts.net, Enter para omitir)"
        if (-not [string]::IsNullOrWhiteSpace($promptServerUrl)) {
            $ServerUrl = $promptServerUrl.Trim()
        }
    }
}


$resolvedStore = Resolve-SatelliteStoreCode -ExplicitCode $StoreCode -NoPrompt:$NonInteractive
$inbox = Join-Path $WorkDir ("inbox\" + $resolvedStore)
New-Item -ItemType Directory -Force -Path $inbox | Out-Null
$resolvedFdb = Resolve-NewerFdbPath -ExplicitPath $FdbPath -SelectedStore $resolvedStore -InitialDirectory $inbox -NoPrompt:$NonInteractive
if (-not $resolvedFdb.StartsWith(([IO.Path]::GetFullPath($inbox) + "\"), [StringComparison]::OrdinalIgnoreCase)) {
    throw "Reciba el archivo por Tailscale en $inbox antes de continuar."
}
$migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir -NoPrompt:$NonInteractive
$migratorDir = Split-Path -Parent $migratorExe
$env:POS_FB_WIN32_DIR = $migratorDir
$exportDir = Join-Path $WorkDir ("enrollment\" + $resolvedStore)
$privateDir = Join-Path $inbox ([Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $privateDir | Out-Null

function Invoke-Reconciliation {
    param([string[]]$Options)
    $savedEncoding = $OutputEncoding
    try {
        $OutputEncoding = New-Object System.Text.UTF8Encoding($false)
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
    if ($preview.source_sha256 -cne $sourceDigest) { throw "El envío cambió. Repita la revisión." }
    Write-Host "Verifique la sucursal contra la base anterior. SHA-256 inicial $($preview.baseline_sha256)"
    Write-Host "Último ticket anterior $($preview.previous_ticket) | corte anterior $($preview.previous_corte)"
    if ($NonInteractive) {
        throw "La confirmación final del corte de sucursal requiere revisión interactiva."
    }
    if ($null -eq $preview.previous_ticket -and $null -eq $preview.previous_corte) {
        $baseline = Read-Host "Sin historial de tickets o cortes. Compare el inventario inicial con el reporte de la sucursal y escriba el SHA-256 inicial verificado"
        if ($baseline -ine $preview.baseline_sha256) { throw "La sucursal requiere revisión." }
    }
    Write-Host "Compare con el reporte de la sucursal las fechas, importes, pagos y último corte. SHA-256 del envío $sourceDigest"
    $confirm = Read-Host "Confirme el fin de las ventas anteriores y la coincidencia del corte. Escriba la sucursal seguida del número de corte, separados por espacio"
    if ($confirm -cne "$resolvedStore $($preview.last_corte)") { throw "Revisión cancelada." }
    if ($sourceDigest -ne (Get-FileSha256Lower -Path $resolvedFdb)) { throw "El envío cambió. Repita la revisión." }
    $apply = $common + @("--approval", $preview.approval, "--export-sqlite-dir", $exportDir)
    if ($ServerUrl) { $apply += @("--server-url", $ServerUrl) }
    $result = Invoke-Reconciliation -Options $apply
    $gapProps = @()
    if ($null -ne $result.gap) {
        $gapProps = @($result.gap.PSObject.Properties)
    }
    [double]$centsTotal = 0
    [long]$tickets = 0
    foreach ($gp in $gapProps) {
        if ($null -ne $gp.Value) {
            $cVal = Get-ObjectPropertyValue -Object $gp.Value -Name "cents" -Default 0
            $tVal = Get-ObjectPropertyValue -Object $gp.Value -Name "tickets" -Default 0
            if ($null -ne $cVal) { $centsTotal += [double]$cVal }
            if ($null -ne $tVal) { $tickets += [long]$tVal }
        }
    }
    $pesos = $centsTotal / 100
    $days = @()
    if ($null -ne $result.daily) {
        $days = @($result.daily.PSObject.Properties | ForEach-Object { $_.Name } | Sort-Object)
    }
    $dateRange = if ($days.Count -gt 0) { "$($days[0]) a $($days[-1])" } else { "sin movimientos nuevos" }
    Write-Host ("{0} | {1} | {2} tickets nuevos | {3:N2} pesos | último corte {4} | revisión {5}" -f $resolvedStore, $dateRange, $tickets, $pesos, $result.last_corte, $result.archive_revision)
    Write-Host "Si se reanudan ventas anteriores, repita con la exportación final antes de inscribir la terminal."
} finally {
    $PostgresUrl = $null
    Clear-PgEnvVars
    if (-not [string]::IsNullOrWhiteSpace($privateDir) -and (Test-Path -LiteralPath $privateDir)) {
        Remove-Item -LiteralPath $privateDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
