<#
.SYNOPSIS
    [OPCIONAL] Actualiza una sucursal satélite rezagada con un PDVDATA.FDB más reciente hacia el servidor Master en producción.
.DESCRIPTION
    Script OPCIONAL para despliegues escalonados. Use este asistente ÚNICAMENTE cuando el servidor Master
    ya está operando en vivo y necesita ponerse al día con una sucursal satélite (blanco, gomez o carranza)
    que envió un archivo PDVDATA.FDB más reciente después de la migración inicial.

    Flujo seguro:
      1. Descubre DATABASE_URL y PUBLIC_BASE_URL desde variables de entorno Machine o servicios Windows.
      2. Solicita seleccionar la sucursal satélite (rechaza 'master' salvo con -AllowMaster por CLI).
      3. Permite elegir el archivo PDVDATA.FDB más reciente (no modifica el archivo original).
      4. Ejecuta fdb-migrator.exe reconcile-store --dry-run primero y muestra el resumen.
      5. Solicita confirmación explícita S/N antes de escribir en PostgreSQL.
      6. Exporta pos-<sucursal>.db en <WorkDir>\usb-bundles\<sucursal>\ con instrucciones de copia.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS",
    [string]$StoreCode,
    [string]$FdbPath,
    [string]$PostgresUrl,
    [string]$ServerUrl,
    [string]$MigratorPath,
    [switch]$AllowMaster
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

function Hide-ConnectionCredentials {
    param([string]$Url)
    if ([string]::IsNullOrWhiteSpace($Url)) { return "" }
    return ($Url -replace '(://[^:/@\s]+:)[^@\s]+(@)', '$1****$2')
}

function Resolve-SatelliteStoreCode {
    param(
        [string]$ExplicitCode,
        [bool]$AllowMasterOverride
    )

    $allowedSatellites = @("blanco", "gomez", "carranza")
    $candidate = $ExplicitCode

    if ([string]::IsNullOrWhiteSpace($candidate)) {
        Write-Host ""
        Write-Host "Seleccione la sucursal satélite rezagada que desea actualizar:" -ForegroundColor Cyan
        Write-Host "  [1] blanco"
        Write-Host "  [2] gomez"
        Write-Host "  [3] carranza"
        Write-Host "  (Nota: 'master' está bloqueado por seguridad salvo usando -AllowMaster por CLI)" -ForegroundColor DarkGray
        $rawChoice = Read-Host "Opción (1/2/3 o nombre de sucursal)"
        if ([string]::IsNullOrWhiteSpace($rawChoice)) {
            throw "No se seleccionó ninguna sucursal."
        }
        $trimmed = $rawChoice.Trim().ToLowerInvariant()
        if ($trimmed -eq "1") { $candidate = "blanco" }
        elseif ($trimmed -eq "2") { $candidate = "gomez" }
        elseif ($trimmed -eq "3") { $candidate = "carranza" }
        else { $candidate = $trimmed }
    } else {
        $candidate = $candidate.Trim().ToLowerInvariant()
    }

    if ($candidate -eq "master") {
        if (-not $AllowMasterOverride) {
            throw "La sucursal 'master' está rechazada por seguridad. Este script es solo para sucursales satélite (blanco, gomez, carranza). Si realmente necesita forzar 'master', ejecute el script por CLI con -AllowMaster."
        }
        Write-Host "[AVISO] Se permitió 'master' explícitamente mediante -AllowMaster." -ForegroundColor Yellow
        return "master"
    }

    if ($allowedSatellites -notcontains $candidate) {
        throw "Código de sucursal inválido: '$candidate'. Valores permitidos: blanco, gomez, carranza."
    }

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
    Write-Host "Seleccione el archivo PDVDATA.FDB más reciente de la sucursal '$SelectedStore'." -ForegroundColor Cyan
    Write-Host "  Nota: El archivo original NO será modificado." -ForegroundColor DarkGray
    Write-Host "  Si solo cuenta con un respaldo .FBK, restáurelo primero a un archivo .FDB antes de continuar." -ForegroundColor DarkGray

    $picked = Select-FileViaDialog `
        -Title "Seleccione PDVDATA.FDB más reciente para '$SelectedStore'" `
        -Filter "Base de datos Firebird (*.FDB)|*.FDB|Todos los archivos (*.*)|*.*" `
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

Write-Host "=======================================================================" -ForegroundColor Cyan
Write-Host "  [OPCIONAL] Actualización de Sucursal Satélite Rezagada (Staggered)   " -ForegroundColor Cyan
Write-Host "=======================================================================" -ForegroundColor Cyan
Write-Host "  Este asistente es OPCIONAL. Úselo únicamente si el servidor Master" -ForegroundColor Yellow
Write-Host "  ya está en operación y necesita integrar un PDVDATA.FDB más reciente" -ForegroundColor Yellow
Write-Host "  de una sucursal satélite (blanco, gomez o carranza)." -ForegroundColor Yellow
Write-Host "  Primero ejecutará una simulación (--dry-run) sin modificar la base." -ForegroundColor Yellow
Write-Host ""

$discovered = Discover-MasterEnvironment

if ([string]::IsNullOrWhiteSpace($PostgresUrl)) {
    if (-not [string]::IsNullOrWhiteSpace($discovered.DatabaseUrl)) {
        $PostgresUrl = $discovered.DatabaseUrl
        Write-Host ("DATABASE_URL detectada desde {0}: {1}" -f $discovered.DatabaseUrlSource, (Hide-ConnectionCredentials -Url $PostgresUrl)) -ForegroundColor Green
    } else {
        $securePg = Read-Host "No se detectó DATABASE_URL. Ingrese POSTGRES_URL (ej. postgres://pos:PASSWORD@127.0.0.1:5432/pos_master)" -AsSecureString
        $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($securePg)
        try {
            $PostgresUrl = [System.Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
        } finally {
            [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
        }
    }
}
if ([string]::IsNullOrWhiteSpace($PostgresUrl)) {
    throw "DATABASE_URL / -PostgresUrl es obligatorio para ejecutar reconcile-store."
}

if ([string]::IsNullOrWhiteSpace($ServerUrl)) {
    if (-not [string]::IsNullOrWhiteSpace($discovered.PublicBaseUrl)) {
        $ServerUrl = $discovered.PublicBaseUrl
        Write-Host ("PUBLIC_BASE_URL detectada desde {0}: {1}" -f $discovered.PublicBaseSource, $ServerUrl) -ForegroundColor Green
    } else {
        $promptServerUrl = Read-Host "PUBLIC_BASE_URL no detectada. Ingrese la URL del servidor Master (ej. http://100.64.0.1:8080, Enter para omitir)"
        if (-not [string]::IsNullOrWhiteSpace($promptServerUrl)) {
            $ServerUrl = $promptServerUrl.Trim()
        }
    }
}

$resolvedStore = Resolve-SatelliteStoreCode -ExplicitCode $StoreCode -AllowMasterOverride $AllowMaster.IsPresent
$initialFdbDir = if (Test-Path -LiteralPath $WorkDir) { $WorkDir } else { "C:\" }
$resolvedFdb = Resolve-NewerFdbPath -ExplicitPath $FdbPath -SelectedStore $resolvedStore -InitialDirectory $initialFdbDir
$migratorExe = Resolve-Migrator -ExplicitPath $MigratorPath -BaseWorkDir $WorkDir
$migratorDir = Split-Path -Parent $migratorExe
$env:POS_FB_WIN32_DIR = $migratorDir

$exportDir = Join-Path $WorkDir ("usb-bundles\" + $resolvedStore)

Write-Host ""
Write-Host "Parámetros de simulación:" -ForegroundColor Cyan
Write-Host "  Sucursal     : $resolvedStore"
Write-Host "  Archivo FDB  : $resolvedFdb"
Write-Host "  Migrador     : $migratorExe"
Write-Host ("  PostgreSQL   : {0}" -f (Hide-ConnectionCredentials -Url $PostgresUrl))
if (-not [string]::IsNullOrWhiteSpace($ServerUrl)) {
    Write-Host "  Server URL   : $ServerUrl"
} else {
    Write-Host "  Server URL   : (no especificado)"
}
Write-Host "  Carpeta USB  : $exportDir"

Write-Host ""
Write-Host "=======================================================================" -ForegroundColor Cyan
Write-Host "  PASO 1/2: Simulación (--dry-run) - NO se escribirán cambios aún      " -ForegroundColor Cyan
Write-Host "=======================================================================" -ForegroundColor Cyan

$dryRunArgs = @(
    "reconcile-store",
    "--store-code", $resolvedStore,
    "--fdb", $resolvedFdb,
    "--postgres-url", $PostgresUrl,
    "--dry-run"
)

& $migratorExe @dryRunArgs
if ($LASTEXITCODE -ne 0) {
    throw "La simulación (reconcile-store --dry-run) falló con código de salida $LASTEXITCODE. No se realizaron cambios en PostgreSQL."
}

Write-Host ""
Write-Host "-----------------------------------------------------------------------" -ForegroundColor Yellow
Write-Host "  Resumen de simulación completado para '$resolvedStore'." -ForegroundColor Yellow
Write-Host "  Revise los datos mostrados arriba antes de aplicar cambios reales." -ForegroundColor Yellow
Write-Host "-----------------------------------------------------------------------" -ForegroundColor Yellow
$confirm = Read-Host "¿Desea aplicar estos cambios en PostgreSQL y exportar pos-$resolvedStore.db? (S/N)"
if ($confirm -notmatch '^[SsYy]$') {
    Write-Host ""
    Write-Host "Operación cancelada por el operador. No se realizaron cambios en PostgreSQL." -ForegroundColor Cyan
    exit 0
}

New-Item -ItemType Directory -Force -Path $exportDir | Out-Null

Write-Host ""
Write-Host "=======================================================================" -ForegroundColor Green
Write-Host "  PASO 2/2: Aplicando reconciliación y exportando paquete SQLite       " -ForegroundColor Green
Write-Host "=======================================================================" -ForegroundColor Green

$applyArgs = @(
    "reconcile-store",
    "--store-code", $resolvedStore,
    "--fdb", $resolvedFdb,
    "--postgres-url", $PostgresUrl,
    "--export-sqlite-dir", $exportDir
)
if (-not [string]::IsNullOrWhiteSpace($ServerUrl)) {
    $applyArgs += "--server-url"
    $applyArgs += $ServerUrl
}

& $migratorExe @applyArgs
if ($LASTEXITCODE -ne 0) {
    throw "fdb-migrator reconcile-store falló con código de salida $LASTEXITCODE."
}

$exportedDb = Join-Path $exportDir ("pos-" + $resolvedStore + ".db")
Write-Host ""
Write-Host "=======================================================================" -ForegroundColor Green
Write-Host "  Actualización de sucursal '$resolvedStore' completada exitosamente   " -ForegroundColor Green
Write-Host "=======================================================================" -ForegroundColor Green
if (Test-Path -LiteralPath $exportedDb -PathType Leaf) {
    $dbInfo = Get-Item -LiteralPath $exportedDb
    Write-Host ("  Base SQLite exportada: {0} ({1:N0} bytes)" -f $dbInfo.FullName, $dbInfo.Length) -ForegroundColor Cyan
} else {
    Write-Host "  Carpeta de exportación: $exportDir" -ForegroundColor Yellow
}
Write-Host ""
Write-Host "Instrucciones para la PC satélite ('$resolvedStore'):" -ForegroundColor Yellow
Write-Host "  1. Cierre la aplicación POS en la PC de '$resolvedStore' si está abierta."
Write-Host "  2. Copie el archivo 'pos-$resolvedStore.db' desde:"
Write-Host "       $exportedDb"
Write-Host "     hacia una memoria USB o carpeta compartida."
Write-Host "  3. En la PC satélite de '$resolvedStore', reemplace el archivo de base de datos local"
Write-Host "     (respaldando primero cualquier copia anterior) e inicie POS para sincronizar con Master."
Write-Host ""
