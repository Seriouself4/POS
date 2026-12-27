<#
.SYNOPSIS
Publishes a signed POS Boutique desktop update from a production kit directory or .zip
to the Master updater directory (C:\POS\updater) atomically and safely.
#>
[CmdletBinding()]
param(
    [string]$KitPath = "",
    [string]$UpdaterDir = "C:\POS\updater",
    [string]$MasterBaseUrl = "https://pos-master.ts.net",
    [string]$LocalProbeUrl = "http://127.0.0.1:8080",
    [string]$InstalledMasterExe = "C:\POS\master-server\master-server.exe",
    [switch]$SkipLiveProbe,
    [switch]$ResumeIfPaused,
    [switch]$NonInteractive,
    [switch]$StatusJson,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

function Get-PropValue {
    param(
        $Object,
        [Parameter(Mandatory = $true)][string]$Name,
        $Default = $null
    )
    if ($null -eq $Object) { return $Default }
    if ($Object -is [System.Collections.IDictionary]) {
        if ($Object.Contains($Name) -and $null -ne $Object[$Name]) {
            return $Object[$Name]
        }
        return $Default
    }
    $match = $Object.PSObject.Properties.Match($Name)
    if ($match.Count -gt 0 -and $null -ne $match[0].Value) {
        return $match[0].Value
    }
    return $Default
}

function Write-Result {
    param([Parameter(Mandatory = $true)]$Result)
    if ($StatusJson) {
        $Result | ConvertTo-Json -Depth 6 -Compress
    } else {
        Write-Host ("Estado          : {0}" -f $Result.status)
        if (-not [string]::IsNullOrWhiteSpace($Result.version)) {
            Write-Host ("Version         : {0}" -f $Result.version)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.file)) {
            Write-Host ("Archivo         : {0}" -f $Result.file)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.updater_dir)) {
            Write-Host ("Carpeta updater : {0}" -f $Result.updater_dir)
        }
        if ($Result.paused) {
            Write-Host "Distribucion    : PAUSADA (use Pausar-Distribucion-POS.bat -Action Resume para reanudar)." -ForegroundColor Yellow
        } elseif ($Result.resumed) {
            Write-Host "Distribucion    : REANUDADA (paused.json eliminado)." -ForegroundColor Green
        }
        if ($Result.master_upgrade_needed) {
            Write-Host ("Aviso Master    : {0}" -f $Result.master_warning) -ForegroundColor Yellow
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.message)) {
            Write-Host ("Detalle         : {0}" -f $Result.message)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.availability_note)) {
            Write-Host $Result.availability_note
        }
    }
}

function Write-Utf8NoBomAtomic {
    param(
        [Parameter(Mandatory = $true)][string]$TargetPath,
        [Parameter(Mandatory = $true)][string]$Content
    )
    $dir = Split-Path -Parent $TargetPath
    if (-not (Test-Path -LiteralPath $dir -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }
    $tmpName = ".{0}.{1}.{2}.tmp" -f (Split-Path -Leaf $TargetPath), $PID, ([Guid]::NewGuid().ToString("N"))
    $tmpPath = Join-Path -Path $dir -ChildPath $tmpName
    $enc = [System.Text.UTF8Encoding]::new($false)
    try {
        [System.IO.File]::WriteAllText($tmpPath, $Content, $enc)
        if (Test-Path -LiteralPath $TargetPath -PathType Leaf) {
            try {
                [System.IO.File]::Replace($tmpPath, $TargetPath, $null, $true)
            } catch {
                [System.IO.File]::Copy($tmpPath, $TargetPath, $true)
                Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
            }
        } else {
            [System.IO.File]::Move($tmpPath, $TargetPath)
        }
    } finally {
        if (Test-Path -LiteralPath $tmpPath -PathType Leaf) {
            Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        }
    }
}

function Get-FileSha256Lower {
    param([Parameter(Mandatory = $true)][string]$Path)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $hashBytes = $sha.ComputeHash($stream)
        return ([System.BitConverter]::ToString($hashBytes)).Replace("-", "").ToLowerInvariant()
    } finally {
        $stream.Dispose()
        $sha.Dispose()
    }
}

function Copy-FileAtomic {
    param(
        [Parameter(Mandatory = $true)][string]$SourcePath,
        [Parameter(Mandatory = $true)][string]$TargetPath
    )
    $dir = Split-Path -Parent $TargetPath
    if (-not (Test-Path -LiteralPath $dir -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }
    $tmpName = ".{0}.{1}.{2}.tmp" -f (Split-Path -Leaf $TargetPath), $PID, ([Guid]::NewGuid().ToString("N"))
    $tmpPath = Join-Path -Path $dir -ChildPath $tmpName
    try {
        [System.IO.File]::Copy($SourcePath, $tmpPath, $true)
        if (Test-Path -LiteralPath $TargetPath -PathType Leaf) {
            try {
                [System.IO.File]::Replace($tmpPath, $TargetPath, $null, $true)
            } catch {
                [System.IO.File]::Copy($tmpPath, $TargetPath, $true)
                Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
            }
        } else {
            [System.IO.File]::Move($tmpPath, $TargetPath)
        }
    } finally {
        if (Test-Path -LiteralPath $tmpPath -PathType Leaf) {
            Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        }
    }
}

function Test-SafeFileName {
    param([string]$FileName)
    if ([string]::IsNullOrWhiteSpace($FileName)) { return $false }
    if ($FileName -eq "." -or $FileName -eq "..") { return $false }
    if ($FileName.Contains("..")) { return $false }
    return ($FileName -match '^[A-Za-z0-9][A-Za-z0-9._-]*$')
}

function Parse-SemVer {
    param([Parameter(Mandatory = $true)][string]$Version)
    $pattern = '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$'
    if ($Version -notmatch $pattern) {
        return $null
    }
    return [ordered]@{
        Major = [int64]$Matches[1]
        Minor = [int64]$Matches[2]
        Patch = [int64]$Matches[3]
        Pre   = if ($Matches.ContainsKey(4) -and $null -ne $Matches[4]) { [string]$Matches[4] } else { "" }
    }
}

function Compare-SemVer {
    param(
        [Parameter(Mandatory = $true)]$Left,
        [Parameter(Mandatory = $true)]$Right
    )
    foreach ($part in @("Major", "Minor", "Patch")) {
        if ($Left[$part] -lt $Right[$part]) { return -1 }
        if ($Left[$part] -gt $Right[$part]) { return 1 }
    }
    $lPre = [string]$Left.Pre
    $rPre = [string]$Right.Pre
    if ($lPre -eq $rPre) { return 0 }
    if ([string]::IsNullOrEmpty($lPre)) { return 1 }
    if ([string]::IsNullOrEmpty($rPre)) { return -1 }

    $lIds = $lPre.Split('.')
    $rIds = $rPre.Split('.')
    $count = [Math]::Min($lIds.Length, $rIds.Length)
    for ($i = 0; $i -lt $count; $i++) {
        $li = $lIds[$i]
        $ri = $rIds[$i]
        if ($li -eq $ri) { continue }
        $lNum = $li -match '^\d+$'
        $rNum = $ri -match '^\d+$'
        if ($lNum -and $rNum) {
            $ln = [int64]$li
            $rn = [int64]$ri
            if ($ln -lt $rn) { return -1 }
            return 1
        }
        if ($lNum -and -not $rNum) { return -1 }
        if (-not $lNum -and $rNum) { return 1 }
        $cmp = [string]::CompareOrdinal($li, $ri)
        if ($cmp -lt 0) { return -1 }
        return 1
    }
    if ($lIds.Length -lt $rIds.Length) { return -1 }
    if ($lIds.Length -gt $rIds.Length) { return 1 }
    return 0
}

function Expand-KitZipSafely {
    param(
        [Parameter(Mandatory = $true)][string]$ZipPath,
        [Parameter(Mandatory = $true)][string]$DestinationDir
    )
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    New-Item -ItemType Directory -Force -Path $DestinationDir | Out-Null
    $destFull = [System.IO.Path]::GetFullPath($DestinationDir)
    if (-not $destFull.EndsWith([System.IO.Path]::DirectorySeparatorChar.ToString())) {
        $destFull = $destFull + [System.IO.Path]::DirectorySeparatorChar
    }
    $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($entry in $archive.Entries) {
            if ([string]::IsNullOrEmpty($entry.FullName)) { continue }
            $normalized = $entry.FullName.Replace('/', [System.IO.Path]::DirectorySeparatorChar)
            $targetPath = [System.IO.Path]::GetFullPath((Join-Path -Path $destFull -ChildPath $normalized))
            if (-not $targetPath.StartsWith($destFull, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw "El archivo ZIP contiene una ruta insegura: '$($entry.FullName)'."
            }
            if ($entry.FullName.EndsWith("/") -or $entry.FullName.EndsWith("\")) {
                New-Item -ItemType Directory -Force -Path $targetPath | Out-Null
                continue
            }
            $parentDir = Split-Path -Parent $targetPath
            if (-not (Test-Path -LiteralPath $parentDir -PathType Container)) {
                New-Item -ItemType Directory -Force -Path $parentDir | Out-Null
            }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $targetPath, $true)
        }
    } finally {
        $archive.Dispose()
    }
}

function Resolve-KitRoot {
    param([Parameter(Mandatory = $true)][string]$Dir)
    if ((Test-Path -LiteralPath (Join-Path -Path $Dir -ChildPath "kit-metadata.json") -PathType Leaf) -or
        (Test-Path -LiteralPath (Join-Path -Path $Dir -ChildPath "updater") -PathType Container)) {
        return $Dir
    }
    $subDirs = @(Get-ChildItem -LiteralPath $Dir -Directory -ErrorAction SilentlyContinue)
    if ($subDirs.Count -eq 1) {
        $candidate = $subDirs[0].FullName
        if ((Test-Path -LiteralPath (Join-Path -Path $candidate -ChildPath "kit-metadata.json") -PathType Leaf) -or
            (Test-Path -LiteralPath (Join-Path -Path $candidate -ChildPath "updater") -PathType Container)) {
            return $candidate
        }
    }
    return $Dir
}

function Test-DiskSpaceForPayload {
    param(
        [Parameter(Mandatory = $true)][string]$TargetDir,
        [Parameter(Mandatory = $true)][int64]$PayloadBytes
    )
    $required = ($PayloadBytes * 3) + 52428800
    $probe = $TargetDir
    while (-not [string]::IsNullOrWhiteSpace($probe) -and -not (Test-Path -LiteralPath $probe)) {
        $parent = Split-Path -Parent $probe
        if ($parent -eq $probe) { break }
        $probe = $parent
    }
    if ([string]::IsNullOrWhiteSpace($probe)) { return }
    $root = [System.IO.Path]::GetPathRoot((Resolve-Path -LiteralPath $probe).Path)
    if ([string]::IsNullOrWhiteSpace($root)) { return }
    try {
        $drive = New-Object System.IO.DriveInfo($root)
        if ($drive.AvailableFreeSpace -lt $required) {
            $reqMb = [Math]::Ceiling($required / 1MB)
            $freeMb = [Math]::Floor($drive.AvailableFreeSpace / 1MB)
            throw "Espacio insuficiente en disco '$root': se requieren al menos ${reqMb} MB y hay ${freeMb} MB disponibles."
        }
    } catch {
        if ($_.Exception.Message -like "Espacio insuficiente*") { throw }
    }
}

function Read-JsonFile {
    param([Parameter(Mandatory = $true)][string]$Path)
    $text = [System.IO.File]::ReadAllText($Path, [System.Text.UTF8Encoding]::new($false))
    return ($text | ConvertFrom-Json)
}

function Invoke-LocalMasterProbe {
    param([Parameter(Mandatory = $true)][string]$BaseUrl)
    $trimmed = $BaseUrl.TrimEnd("/")
    $healthOk = $false
    $statusOk = $false
    $configured = $null
    $detail = ""
    try {
        $healthResp = Invoke-WebRequest -Uri "${trimmed}/health" -Method Get -UseBasicParsing -TimeoutSec 5 -ErrorAction Stop
        $healthOk = ($healthResp.StatusCode -eq 200)
    } catch {
        $detail = "health no accesible: $($_.Exception.Message)"
    }
    try {
        $statusResp = Invoke-WebRequest -Uri "${trimmed}/api/v1/updates/status" -Method Get -UseBasicParsing -TimeoutSec 5 -ErrorAction Stop
        if ($statusResp.StatusCode -eq 200) {
            $statusOk = $true
            $parsed = $statusResp.Content | ConvertFrom-Json
            $configured = [bool](Get-PropValue -Object $parsed -Name "configured" -Default $false)
        }
    } catch {
        if ([string]::IsNullOrEmpty($detail)) {
            $detail = "estado de updater no accesible: $($_.Exception.Message)"
        }
    }
    return [ordered]@{
        ok         = ($healthOk -and $statusOk)
        health_ok  = $healthOk
        status_ok  = $statusOk
        configured = $configured
        detail     = $detail
    }
}

function Get-KitMasterExePath {
    param([Parameter(Mandatory = $true)][string]$KitRoot)
    $candidates = @(
        (Join-Path -Path $KitRoot -ChildPath "master-server.exe"),
        (Join-Path -Path (Join-Path -Path $KitRoot -ChildPath "master") -ChildPath "master-server.exe"),
        (Join-Path -Path (Join-Path -Path $KitRoot -ChildPath "server") -ChildPath "master-server.exe")
    )
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c -PathType Leaf) { return $c }
    }
    return ""
}

function Select-KitPathInteractive {
    $prompt = "Arrastre aqui la carpeta o archivo ZIP del kit POS-Production-Kit y presione Enter"
    $inputPath = Read-Host -Prompt $prompt
    if ($null -eq $inputPath) { return "" }
    return $inputPath.Trim().Trim('"')
}

$result = [ordered]@{
    schema_version        = 1
    status                = "error"
    version               = ""
    file                  = ""
    sha256                = ""
    size                  = 0
    updater_dir           = $UpdaterDir
    master_base_url       = $MasterBaseUrl
    idempotent            = $false
    paused                = $false
    resumed               = $false
    master_upgrade_needed = $false
    master_warning        = ""
    probe_ok              = $false
    probe_detail          = ""
    dry_run               = [bool]$DryRun
    message               = ""
    availability_note     = ""
}

$tempExtractDir = ""
$lockStream = $null
$lockPath = ""

try {
    if ([string]::IsNullOrWhiteSpace($KitPath)) {
        if ($NonInteractive) {
            $result.status = "missing_kit"
            $result.message = "Debe indicar -KitPath con la ruta de la carpeta o ZIP del kit firmado."
            Write-Result -Result $result
            exit 2
        }
        $KitPath = Select-KitPathInteractive
        if ([string]::IsNullOrWhiteSpace($KitPath)) {
            $result.status = "missing_kit"
            $result.message = "No se indico ninguna ruta del kit."
            Write-Result -Result $result
            exit 2
        }
    }

    if (-not (Test-Path -LiteralPath $KitPath)) {
        $result.status = "kit_not_found"
        $result.message = "No se encontro el kit en '$KitPath'."
        Write-Result -Result $result
        exit 2
    }

    $resolvedKitInput = (Resolve-Path -LiteralPath $KitPath).Path
    if (Test-Path -LiteralPath $resolvedKitInput -PathType Leaf) {
        if ([System.IO.Path]::GetExtension($resolvedKitInput) -ine ".zip") {
            throw "El archivo '$resolvedKitInput' no es un paquete .zip ni una carpeta de kit."
        }
        $tempExtractDir = Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath ("pos-publish-kit-" + [Guid]::NewGuid().ToString("N"))
        Expand-KitZipSafely -ZipPath $resolvedKitInput -DestinationDir $tempExtractDir
        $kitRoot = Resolve-KitRoot -Dir $tempExtractDir
    } else {
        $kitRoot = Resolve-KitRoot -Dir $resolvedKitInput
    }

    $kitMetadataPath = Join-Path -Path $kitRoot -ChildPath "kit-metadata.json"
    $kitMetadata = $null
    if (Test-Path -LiteralPath $kitMetadataPath -PathType Leaf) {
        $kitMetadata = Read-JsonFile -Path $kitMetadataPath
        $signedProp = $kitMetadata.PSObject.Properties.Match("updater_signed")
        if ($signedProp.Count -gt 0 -and (-not [bool]$signedProp[0].Value)) {
            $result.status = "unsigned_kit"
            $result.message = "Kit no firmado rechazado (updater_signed es false). Descargue un POS-Production-Kit firmado desde la release oficial y vuelva a intentarlo."
            Write-Result -Result $result
            exit 3
        }
    }

    $manifestPath = Join-Path -Path (Join-Path -Path $kitRoot -ChildPath "updater") -ChildPath "updater-manifest.json"
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
        $result.status = "unsigned_kit"
        $result.message = "Kit no firmado o incompleto: falta updater/updater-manifest.json. Descargue un POS-Production-Kit firmado antes de publicar."
        Write-Result -Result $result
        exit 3
    }

    $manifest = Read-JsonFile -Path $manifestPath
    $target = [string](Get-PropValue -Object $manifest -Name "target" -Default "")
    if ([string]::IsNullOrWhiteSpace($target) -or $target -cne "windows-x86_64") {
        throw "Destino de actualizacion invalido o no compatible en updater-manifest.json: '$target'."
    }

    $version = ([string](Get-PropValue -Object $manifest -Name "version" -Default "")).Trim()
    $parsedNewVer = Parse-SemVer -Version $version
    if ($null -eq $parsedNewVer) {
        throw "Version SemVer invalida en updater-manifest.json: '$version'."
    }

    $fileName = ([string](Get-PropValue -Object $manifest -Name "file" -Default "")).Trim()
    if (-not (Test-SafeFileName -FileName $fileName)) {
        throw "Nombre de archivo inseguro en updater-manifest.json: '$fileName'."
    }

    $signature = ([string](Get-PropValue -Object $manifest -Name "signature" -Default "")).Trim()
    if ([string]::IsNullOrWhiteSpace($signature)) {
        $result.status = "unsigned_kit"
        $result.message = "Firma minisign vacia en updater-manifest.json. No se publican paquetes sin firma."
        Write-Result -Result $result
        exit 3
    }

    $expectedSha = ([string](Get-PropValue -Object $manifest -Name "sha256" -Default "")).Trim()
    if ($expectedSha -notmatch '^[0-9a-f]{64}$') {
        throw "SHA-256 invalido en updater-manifest.json (se esperan 64 caracteres hexadecimales en minusculas)."
    }

    $expectedSizeRaw = Get-PropValue -Object $manifest -Name "size" -Default 0
    $expectedSize = [int64]$expectedSizeRaw
    if ($expectedSize -le 0) {
        throw "Tamano invalido en updater-manifest.json: $expectedSize."
    }

    $pubDate = ([string](Get-PropValue -Object $manifest -Name "pub_date" -Default "")).Trim()
    if ([string]::IsNullOrWhiteSpace($pubDate)) {
        $pubDate = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
    }
    $notes = [string](Get-PropValue -Object $manifest -Name "notes" -Default "")
    $manifestMasterSha = ([string](Get-PropValue -Object $manifest -Name "master_sha256" -Default "")).Trim().ToLowerInvariant()

    $payloadSource = Join-Path -Path (Join-Path -Path $kitRoot -ChildPath "updater") -ChildPath $fileName
    if (-not (Test-Path -LiteralPath $payloadSource -PathType Leaf)) {
        $altSource = Join-Path -Path $kitRoot -ChildPath $fileName
        if (Test-Path -LiteralPath $altSource -PathType Leaf) {
            $payloadSource = $altSource
        } else {
            throw "No se encontro el instalador '$fileName' dentro del kit."
        }
    }

    $sigSidecar = $payloadSource + ".sig"
    if (Test-Path -LiteralPath $sigSidecar -PathType Leaf) {
        $sidecarText = ([System.IO.File]::ReadAllText($sigSidecar, [System.Text.UTF8Encoding]::new($false))).Trim()
        if ([string]::IsNullOrWhiteSpace($sidecarText)) {
            $result.status = "unsigned_kit"
            $result.message = "El archivo de firma '$sigSidecar' esta vacio."
            Write-Result -Result $result
            exit 3
        }
        if ($sidecarText -cne $signature) {
            throw "La firma de '$fileName.sig' no coincide con updater-manifest.json."
        }
    }

    $actualSize = (Get-Item -LiteralPath $payloadSource).Length
    if ($actualSize -ne $expectedSize) {
        throw "El tamano de '$fileName' ($actualSize bytes) no coincide con el manifiesto ($expectedSize bytes)."
    }

    $actualSha = Get-FileSha256Lower -Path $payloadSource
    if ($actualSha -cne $expectedSha) {
        throw "El SHA-256 de '$fileName' ($actualSha) no coincide con el manifiesto ($expectedSha)."
    }

    $result.version = $version
    $result.file = $fileName
    $result.sha256 = $actualSha
    $result.size = $actualSize

    Test-DiskSpaceForPayload -TargetDir $UpdaterDir -PayloadBytes $actualSize

    if (-not $DryRun) {
        if (-not (Test-Path -LiteralPath $UpdaterDir -PathType Container)) {
            New-Item -ItemType Directory -Force -Path $UpdaterDir | Out-Null
        }
        $lockPath = Join-Path -Path $UpdaterDir -ChildPath ".publish.lock"
        try {
            $lockStream = [System.IO.File]::Open($lockPath, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
            $lockBytes = [System.Text.UTF8Encoding]::new($false).GetBytes(("pid={0} utc={1}" -f $PID, [DateTime]::UtcNow.ToString("o")))
            $lockStream.Write($lockBytes, 0, $lockBytes.Length)
            $lockStream.Flush()
        } catch {
            throw "Otra publicacion esta en curso (bloqueo en '$lockPath'). Espere a que termine o verifique que no haya otra ventana abierta."
        }
    }

    $releasesPath = Join-Path -Path $UpdaterDir -ChildPath "releases.json"
    if (Test-Path -LiteralPath $releasesPath -PathType Leaf) {
        $existingRelease = Read-JsonFile -Path $releasesPath
        $existingVer = ([string](Get-PropValue -Object $existingRelease -Name "version" -Default "")).Trim()
        $parsedExisting = if (-not [string]::IsNullOrWhiteSpace($existingVer)) { Parse-SemVer -Version $existingVer } else { $null }
        if ($null -ne $parsedExisting) {
            $cmp = Compare-SemVer -Left $parsedNewVer -Right $parsedExisting
            if ($cmp -lt 0) {
                $result.status = "downgrade_rejected"
                $result.message = "Rechazado downgrade: la version publicada actual es $existingVer y el kit tiene $version."
                Write-Result -Result $result
                exit 4
            }
            if ($cmp -eq 0) {
                $existingPlatforms = Get-PropValue -Object $existingRelease -Name "platforms" -Default $null
                $existingWin = Get-PropValue -Object $existingPlatforms -Name "windows-x86_64" -Default $null
                $existingSha = ([string](Get-PropValue -Object $existingWin -Name "sha256" -Default "")).Trim().ToLowerInvariant()
                if (-not [string]::IsNullOrWhiteSpace($existingSha) -and $existingSha -cne $actualSha) {
                    $result.status = "version_conflict"
                    $result.message = "Conflicto de version: $version ya esta publicada con otro SHA-256 ($existingSha vs $actualSha). Publique una version nueva."
                    Write-Result -Result $result
                    exit 5
                }
                $result.idempotent = $true
            }
        }
    }

    if (-not $SkipLiveProbe) {
        $probe = Invoke-LocalMasterProbe -BaseUrl $LocalProbeUrl
        $result.probe_ok = [bool]$probe.ok
        $result.probe_detail = [string]$probe.detail
    }

    # Check whether Master binary also differs from installed binary (never restart Master here!)
    $expectedMasterSha = $manifestMasterSha
    if ([string]::IsNullOrWhiteSpace($expectedMasterSha)) {
        $kitMasterExe = Get-KitMasterExePath -KitRoot $kitRoot
        if (-not [string]::IsNullOrWhiteSpace($kitMasterExe)) {
            $expectedMasterSha = Get-FileSha256Lower -Path $kitMasterExe
        }
    }
    if (-not [string]::IsNullOrWhiteSpace($expectedMasterSha) -and (Test-Path -LiteralPath $InstalledMasterExe -PathType Leaf)) {
        $installedMasterSha = Get-FileSha256Lower -Path $InstalledMasterExe
        if ($installedMasterSha -cne $expectedMasterSha) {
            $result.master_upgrade_needed = $true
            $result.master_warning = "El binario master-server.exe del kit es distinto al instalado. Ejecute por separado como Administrador 'Actualizar-Servidor-Master.bat' (este paso no reinicia PosMasterServer)."
        }
    }

    $pausedPath = Join-Path -Path $UpdaterDir -ChildPath "paused.json"
    $currentlyPaused = $false
    if (Test-Path -LiteralPath $pausedPath -PathType Leaf) {
        try {
            $pausedDoc = Read-JsonFile -Path $pausedPath
            $currentlyPaused = [bool](Get-PropValue -Object $pausedDoc -Name "paused" -Default $false)
        } catch {
            $currentlyPaused = $true
        }
    }

    $payloadDest = Join-Path -Path $UpdaterDir -ChildPath $fileName

    if ($DryRun) {
        $result.paused = $currentlyPaused
        $result.status = "dry_run"
        $result.message = "Simulacion completada: se publicaria $fileName ($version) en '$UpdaterDir' sin modificar archivos."
        $result.availability_note = "Nota: modo simulacion; no se cambio releases.json ni el estado de pausa."
        Write-Result -Result $result
        exit 0
    }

    # Stage immutable versioned payload file first (never overwrite conflicting existing file)
    if (Test-Path -LiteralPath $payloadDest -PathType Leaf) {
        $destSha = Get-FileSha256Lower -Path $payloadDest
        if ($destSha -cne $actualSha) {
            $result.status = "artifact_conflict"
            $result.message = "Ya existe '$payloadDest' con un SHA-256 distinto ($destSha). No se sobrescribira un artefacto inmutable."
            Write-Result -Result $result
            exit 5
        }
    } else {
        Copy-FileAtomic -SourcePath $payloadSource -TargetPath $payloadDest
        $stagedSha = Get-FileSha256Lower -Path $payloadDest
        if ($stagedSha -cne $actualSha) {
            Remove-Item -LiteralPath $payloadDest -Force -ErrorAction SilentlyContinue
            throw "Fallo la verificacion SHA-256 despues de copiar '$fileName' a '$UpdaterDir'."
        }
    }

    # Build and atomically replace releases.json LAST (UTF-8 without BOM)
    $releaseObj = [ordered]@{
        version   = $version
        notes     = $notes
        pub_date  = $pubDate
        platforms = [ordered]@{
            "windows-x86_64" = [ordered]@{
                file      = $fileName
                filename  = $fileName
                signature = $signature
                sha256    = $actualSha
                size      = $actualSize
            }
        }
    }
    $releaseJson = $releaseObj | ConvertTo-Json -Depth 6
    Write-Utf8NoBomAtomic -TargetPath $releasesPath -Content $releaseJson

    if ($currentlyPaused -and $ResumeIfPaused) {
        Remove-Item -LiteralPath $pausedPath -Force -ErrorAction Stop
        $result.paused = $false
        $result.resumed = $true
    } else {
        $result.paused = $currentlyPaused
    }

    $result.status = "ok"
    $result.message = "Versi$([char]0x00F3)n $version disponible para las 3 cajas"
    if ($result.idempotent) {
        $result.message = $result.message + " (reintento idempotente verificado)"
    }
    $result.availability_note = "Nota: esto confirma disponibilidad en el servidor, no que cada caja ya haya instalado la versi$([char]0x00F3)n."
    Write-Result -Result $result
    exit 0
} catch {
    $result.status = "error"
    $result.message = $_.Exception.Message
    Write-Result -Result $result
    exit 1
} finally {
    if ($null -ne $lockStream) {
        try { $lockStream.Dispose() } catch {}
    }
    if (-not [string]::IsNullOrWhiteSpace($lockPath) -and (Test-Path -LiteralPath $lockPath -PathType Leaf)) {
        Remove-Item -LiteralPath $lockPath -Force -ErrorAction SilentlyContinue
    }
    if (-not [string]::IsNullOrWhiteSpace($tempExtractDir) -and (Test-Path -LiteralPath $tempExtractDir -PathType Container)) {
        Remove-Item -LiteralPath $tempExtractDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
