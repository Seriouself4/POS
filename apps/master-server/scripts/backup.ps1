<#
.SYNOPSIS
Runs encrypted PostgreSQL backup (pg_dump -> zstd -> age + SHA-256 + manifest.json)
with local + Google Drive copy, status file, and rotation.
#>
[CmdletBinding()]
param(
    [string]$DatabaseUrl = "",
    [string]$DatabaseUrlSecretFile = "",
    [string]$LocalDir = "",
    [string]$GDriveDir = "",
    [string]$AgeRecipient = "",
    [int]$RetentionDays = 0,
    [string]$Prefix = "",
    [string]$ConfigPath = ""
)

$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

$secretStoreScript = Join-Path $PSScriptRoot "secret-store.ps1"
$secretStoreLoaded = $false
if (Test-Path -LiteralPath $secretStoreScript -PathType Leaf) {
    . $secretStoreScript
    $secretStoreLoaded = $true
}

function Redact-BackupText {
    param(
        [AllowEmptyString()][string]$Text = "",
        [string[]]$SecretValues = @()
    )
    if ([string]::IsNullOrEmpty($Text)) { return "" }
    $result = $Text
    $result = [regex]::Replace($result, '(?i)postgres(?:ql)?://[^ \r\n"'']+', '[REDACTED_DB_URL]')
    $result = [regex]::Replace($result, '(?i)\bPGPASSWORD\s*=\s*("[^"]*"|''[^'']*''|[^\s;&]+)', 'PGPASSWORD=[REDACTED]')
    $result = [regex]::Replace($result, '(?i)\bADMIN_TOKEN\s*=\s*("[^"]*"|''[^'']*''|[^\s;&]+)', 'ADMIN_TOKEN=[REDACTED]')
    $result = [regex]::Replace($result, 'AGE-SECRET-KEY-[A-Z0-9]+', '[REDACTED_AGE_KEY]')
    foreach ($secret in $SecretValues) {
        if (-not [string]::IsNullOrWhiteSpace($secret) -and $secret.Length -ge 4) {
            $result = [regex]::Replace($result, [regex]::Escape($secret), '[REDACTED]')
        }
    }
    return $result
}

function Get-ConfigValue {
    param($Config, [string]$Name, $Default = $null)
    if ($null -eq $Config) { return $Default }
    $prop = $Config.PSObject.Properties[$Name]
    if ($null -ne $prop -and $null -ne $prop.Value) { return $prop.Value }
    return $Default
}

function Parse-PgUrlLocal {
    param([Parameter(Mandatory = $true)][string]$Url)
    $trimmed = $Url.Trim()
    if ($trimmed -notmatch '^(?i)postgres(?:ql)?://') {
        throw "Database URL must start with postgres:// or postgresql://."
    }
    try {
        $uri = New-Object System.Uri($trimmed)
    } catch {
        throw "Invalid PostgreSQL URL format."
    }
    $dbHost = $uri.Host
    if ([string]::IsNullOrWhiteSpace($dbHost)) {
        throw "PostgreSQL URL is missing host."
    }
    $port = if ($uri.Port -gt 0) { [int]$uri.Port } else { 5432 }
    $user = ""
    $password = ""
    if (-not [string]::IsNullOrEmpty($uri.UserInfo)) {
        $sepIndex = $uri.UserInfo.IndexOf(':')
        if ($sepIndex -ge 0) {
            $user = [System.Uri]::UnescapeDataString($uri.UserInfo.Substring(0, $sepIndex))
            $password = [System.Uri]::UnescapeDataString($uri.UserInfo.Substring($sepIndex + 1))
        } else {
            $user = [System.Uri]::UnescapeDataString($uri.UserInfo)
        }
    }
    $database = ""
    if (-not [string]::IsNullOrEmpty($uri.AbsolutePath)) {
        $database = [System.Uri]::UnescapeDataString($uri.AbsolutePath.TrimStart('/'))
    }
    $sslMode = ""
    if (-not [string]::IsNullOrEmpty($uri.Query)) {
        $query = $uri.Query.TrimStart('?')
        foreach ($pair in ($query -split '&')) {
            if ([string]::IsNullOrWhiteSpace($pair)) { continue }
            $kv = $pair -split '=', 2
            $k = [System.Uri]::UnescapeDataString($kv[0])
            if ($k -ieq "sslmode" -and $kv.Count -ge 2) {
                $sslMode = [System.Uri]::UnescapeDataString($kv[1])
                break
            }
        }
    }
    return @{
        Host     = $dbHost
        Port     = $port
        User     = $user
        Password = $password
        Database = $database
        SslMode  = $sslMode
    }
}

function Set-PgEnvLocal {
    param([Parameter(Mandatory = $true)][hashtable]$Parsed)
    $names = @("PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGDATABASE", "PGSSLMODE")
    $previous = @{}
    foreach ($name in $names) {
        $previous[$name] = [Environment]::GetEnvironmentVariable($name, "Process")
    }
    [Environment]::SetEnvironmentVariable("PGHOST", [string]$Parsed.Host, "Process")
    [Environment]::SetEnvironmentVariable("PGPORT", [string]$Parsed.Port, "Process")
    [Environment]::SetEnvironmentVariable("PGUSER", $(if (-not [string]::IsNullOrEmpty([string]$Parsed.User)) { [string]$Parsed.User } else { $null }), "Process")
    [Environment]::SetEnvironmentVariable("PGPASSWORD", $(if (-not [string]::IsNullOrEmpty([string]$Parsed.Password)) { [string]$Parsed.Password } else { $null }), "Process")
    [Environment]::SetEnvironmentVariable("PGDATABASE", $(if (-not [string]::IsNullOrEmpty([string]$Parsed.Database)) { [string]$Parsed.Database } else { $null }), "Process")
    [Environment]::SetEnvironmentVariable("PGSSLMODE", $(if (-not [string]::IsNullOrEmpty([string]$Parsed.SslMode)) { [string]$Parsed.SslMode } else { $null }), "Process")
    return $previous
}

function Clear-PgEnvLocal {
    param([hashtable]$Previous = $null)
    $names = @("PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGDATABASE", "PGSSLMODE")
    foreach ($name in $names) {
        if ($null -ne $Previous -and $Previous.ContainsKey($name)) {
            [Environment]::SetEnvironmentVariable($name, $Previous[$name], "Process")
        } else {
            [Environment]::SetEnvironmentVariable($name, $null, "Process")
        }
    }
}

function Write-BackupStatusFile {
    param(
        [Parameter(Mandatory = $true)][string]$DirPath,
        [Parameter(Mandatory = $true)][string]$Status,
        [string]$ArchiveName = "",
        [string]$ArchiveSha256 = "",
        [bool]$GDriveRequired = $false,
        [bool]$GDriveDelivered = $false,
        [string]$GDriveTargetDir = "",
        [string]$ErrorText = "",
        [string[]]$SecretValues = @()
    )
    if ([string]::IsNullOrWhiteSpace($DirPath)) { return }
    try {
        if (-not (Test-Path -LiteralPath $DirPath -PathType Container)) {
            New-Item -ItemType Directory -Force -Path $DirPath | Out-Null
        }
        $statusPath = Join-Path $DirPath "last-backup-status.json"
        $payload = [ordered]@{
            schema_version   = 1
            timestamp        = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
            status           = $Status
            archive_name     = $ArchiveName
            archive_sha256   = $ArchiveSha256
            gdrive_required  = $GDriveRequired
            gdrive_delivered = $GDriveDelivered
            gdrive_dir       = $GDriveTargetDir
            error            = (Redact-BackupText -Text $ErrorText -SecretValues $SecretValues)
        }
        $json = $payload | ConvertTo-Json -Depth 4
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        $tmpStatusPath = "$statusPath.tmp"
        [System.IO.File]::WriteAllText($tmpStatusPath, $json, $utf8NoBom)
        if (Test-Path -LiteralPath $statusPath -PathType Leaf) {
            try {
                [System.IO.File]::Replace($tmpStatusPath, $statusPath, $null)
            } catch {
                [System.IO.File]::Copy($tmpStatusPath, $statusPath, $true)
                Remove-Item -LiteralPath $tmpStatusPath -Force -ErrorAction SilentlyContinue
            }
        } else {
            [System.IO.File]::Move($tmpStatusPath, $statusPath)
        }
    } catch {}
}

function Add-PosToolPaths {
    $candidates = @(
        "C:\POS\tools\bin",
        "C:\POS\tools",
        (Join-Path $PSScriptRoot "..\tools"),
        "C:\Program Files\PostgreSQL\18\bin"
    )
    $pgDirs = @()
    foreach ($pgRoot in @("C:\Program Files\PostgreSQL", "C:\Program Files (x86)\PostgreSQL")) {
        if (Test-Path -LiteralPath $pgRoot) {
            $pgDirs += @(Get-ChildItem -LiteralPath $pgRoot -Directory -ErrorAction SilentlyContinue)
        }
    }
    $pgDirs |
        Sort-Object -Property @(
            @{ Expression = { if ($_.Name -match '^(\d+)') { [int]$Matches[1] } else { -1 } }; Descending = $true },
            @{ Expression = { $_.Name }; Descending = $true }
        ) |
        ForEach-Object { $candidates += (Join-Path $_.FullName "bin") }
    $wingetRoots = @()
    if ($env:LOCALAPPDATA) {
        $wingetRoots += (Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Links")
        $wingetRoots += (Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages")
    }
    if ($env:ProgramData) {
        $wingetRoots += (Join-Path $env:ProgramData "Microsoft\WinGet\Packages")
    }
    if (Test-Path -LiteralPath "C:\Users") {
        Get-ChildItem -LiteralPath "C:\Users" -Directory -ErrorAction SilentlyContinue | ForEach-Object {
            $wingetRoots += (Join-Path $_.FullName "AppData\Local\Microsoft\WinGet\Links")
            $wingetRoots += (Join-Path $_.FullName "AppData\Local\Microsoft\WinGet\Packages")
        }
    }
    foreach ($root in $wingetRoots) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        if ($root -like "*\Links") {
            $candidates += $root
        } else {
            Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue | ForEach-Object {
                $candidates += $_.FullName
                Get-ChildItem -LiteralPath $_.FullName -Directory -ErrorAction SilentlyContinue | ForEach-Object {
                    $candidates += $_.FullName
                }
            }
        }
    }
    $existing = @($env:PATH -split ';' | Where-Object { $_ })
    $toPrepend = @()
    foreach ($dir in ($candidates | Select-Object -Unique)) {
        if ((Test-Path -LiteralPath $dir -PathType Container) -and ($existing -notcontains $dir)) {
            $toPrepend += $dir
        }
    }
    if ($toPrepend.Count -gt 0) {
        $env:PATH = (($toPrepend + $existing) -join ';')
    }
}

function Rotate-BackupDir {
    param([string]$DirPath, [string]$FilePrefix, [int]$Days)
    if (-not (Test-Path -LiteralPath $DirPath)) { return }
    $cutoff = [DateTime]::UtcNow.AddDays(-$Days)
    Get-ChildItem -LiteralPath $DirPath -File | Where-Object {
        $_.Name.StartsWith("${FilePrefix}_") -and (
            $_.Name.EndsWith(".dump.zst.age") -or
            $_.Name.EndsWith(".dump.zst.age.sha256") -or
            $_.Name.EndsWith(".manifest.json")
        ) -and $_.LastWriteTimeUtc -lt $cutoff
    } | Remove-Item -Force
}

Add-PosToolPaths

$effectiveConfigPath = if (-not [string]::IsNullOrWhiteSpace($ConfigPath)) {
    $ConfigPath
} else {
    Join-Path $PSScriptRoot "backup-config.json"
}

$backupConfig = $null
if (Test-Path -LiteralPath $effectiveConfigPath -PathType Leaf) {
    $backupConfig = Get-Content -LiteralPath $effectiveConfigPath -Raw -Encoding UTF8 | ConvertFrom-Json
}

$effectiveLocalDir = if ($PSBoundParameters.ContainsKey("LocalDir") -and -not [string]::IsNullOrWhiteSpace($LocalDir)) {
    $LocalDir
} elseif (-not [string]::IsNullOrWhiteSpace([string](Get-ConfigValue -Config $backupConfig -Name "local_dir" -Default ""))) {
    [string](Get-ConfigValue -Config $backupConfig -Name "local_dir" -Default "")
} else {
    $env:BACKUP_LOCAL_DIR
}

$effectiveGDriveDir = if ($PSBoundParameters.ContainsKey("GDriveDir")) {
    $GDriveDir
} elseif ($null -ne $backupConfig -and $null -ne $backupConfig.PSObject.Properties["gdrive_dir"]) {
    [string](Get-ConfigValue -Config $backupConfig -Name "gdrive_dir" -Default "")
} else {
    $env:BACKUP_GDRIVE_DIR
}

$effectiveAgeRecipient = if ($PSBoundParameters.ContainsKey("AgeRecipient") -and -not [string]::IsNullOrWhiteSpace($AgeRecipient)) {
    $AgeRecipient
} elseif (-not [string]::IsNullOrWhiteSpace([string](Get-ConfigValue -Config $backupConfig -Name "age_recipient" -Default ""))) {
    [string](Get-ConfigValue -Config $backupConfig -Name "age_recipient" -Default "")
} else {
    $env:BACKUP_AGE_RECIPIENT
}

$effectiveRetentionDays = if ($PSBoundParameters.ContainsKey("RetentionDays") -and $RetentionDays -gt 0) {
    $RetentionDays
} elseif ([int](Get-ConfigValue -Config $backupConfig -Name "retention_days" -Default 0) -gt 0) {
    [int](Get-ConfigValue -Config $backupConfig -Name "retention_days" -Default 30)
} elseif ($env:BACKUP_RETENTION_DAYS) {
    [int]$env:BACKUP_RETENTION_DAYS
} else {
    30
}

$effectivePrefix = if ($PSBoundParameters.ContainsKey("Prefix") -and -not [string]::IsNullOrWhiteSpace($Prefix)) {
    $Prefix
} elseif (-not [string]::IsNullOrWhiteSpace($env:BACKUP_PREFIX)) {
    $env:BACKUP_PREFIX
} else {
    "pos_master"
}

$effectiveSecretFile = if ($PSBoundParameters.ContainsKey("DatabaseUrlSecretFile") -and -not [string]::IsNullOrWhiteSpace($DatabaseUrlSecretFile)) {
    $DatabaseUrlSecretFile
} else {
    [string](Get-ConfigValue -Config $backupConfig -Name "db_secret_file" -Default "")
}

$gdriveRequired = (-not [string]::IsNullOrWhiteSpace($effectiveGDriveDir))
$archiveFilename = ""
$sha256 = ""
$gdriveDelivered = $false
$statusWritten = $false
$effectiveDbUrl = $null
$parsedDb = $null
$previousPgEnv = $null
$secretValues = @()
$tmpDump = ""
$tmpZst = ""
$tmpAge = ""

try {
    if (-not [string]::IsNullOrWhiteSpace($DatabaseUrl)) {
        $effectiveDbUrl = $DatabaseUrl.Trim()
    } elseif (-not [string]::IsNullOrWhiteSpace($effectiveSecretFile) -and (Test-Path -LiteralPath $effectiveSecretFile -PathType Leaf) -and $secretStoreLoaded) {
        $effectiveDbUrl = Read-ProtectedMasterDbUrl -SecretFile $effectiveSecretFile
    } elseif (-not [string]::IsNullOrWhiteSpace($env:DATABASE_URL)) {
        $effectiveDbUrl = $env:DATABASE_URL.Trim()
    }

    if ([string]::IsNullOrWhiteSpace($effectiveDbUrl)) {
        throw "Database credential is required (db_secret_file in backup-config.json, -DatabaseUrlSecretFile, -DatabaseUrl, or DATABASE_URL)."
    }
    if ([string]::IsNullOrWhiteSpace($effectiveLocalDir)) { throw "LocalDir / local_dir is required." }
    if ([string]::IsNullOrWhiteSpace($effectiveAgeRecipient)) { throw "AgeRecipient / age_recipient is required." }

    $parsedDb = Parse-PgUrlLocal -Url $effectiveDbUrl
    if ([string]::IsNullOrWhiteSpace([string]$parsedDb.Database)) {
        throw "PostgreSQL URL is missing database name."
    }
    $secretValues = @($effectiveDbUrl)
    if (-not [string]::IsNullOrWhiteSpace([string]$parsedDb.Password)) {
        $secretValues += [string]$parsedDb.Password
    }

    foreach ($cmd in @("pg_dump", "zstd", "age")) {
        if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
            throw "Required tool not found on PATH: $cmd"
        }
    }

    New-Item -ItemType Directory -Force -Path $effectiveLocalDir | Out-Null

    $now = [DateTime]::UtcNow
    $stamp = $now.ToString("yyyyMMddTHHmmssZ")
    $createdAt = $now.ToString("yyyy-MM-ddTHH:mm:ssZ")
    $baseName = "${effectivePrefix}_${stamp}"
    $archiveFilename = "${baseName}.dump.zst.age"
    $shaFilename = "${archiveFilename}.sha256"
    $manifestFilename = "${baseName}.manifest.json"

    $archivePath = Join-Path $effectiveLocalDir $archiveFilename
    $tmpDump = Join-Path ([System.IO.Path]::GetTempPath()) "${baseName}.dump"
    $tmpZst = Join-Path ([System.IO.Path]::GetTempPath()) "${baseName}.dump.zst"
    $tmpAge = Join-Path $effectiveLocalDir ".${archiveFilename}.tmp"
    $shaPath = Join-Path $effectiveLocalDir $shaFilename
    $manifestPath = Join-Path $effectiveLocalDir $manifestFilename

    # Pass connection parameters exclusively via process-scoped PG* env vars (never CLI args).
    $previousPgEnv = Set-PgEnvLocal -Parsed $parsedDb

    try {
        & pg_dump --format=custom --no-owner --no-privileges --file $tmpDump
        if ($LASTEXITCODE -ne 0) { throw "pg_dump failed with exit code $LASTEXITCODE" }

        & zstd -q -T0 -f $tmpDump -o $tmpZst
        if ($LASTEXITCODE -ne 0) { throw "zstd failed with exit code $LASTEXITCODE" }

        & age -r $effectiveAgeRecipient -o $tmpAge $tmpZst
        if ($LASTEXITCODE -ne 0) { throw "age encryption failed with exit code $LASTEXITCODE" }

        Move-Item -Force $tmpAge $archivePath
    }
    finally {
        Remove-Item -Force -ErrorAction SilentlyContinue $tmpDump, $tmpZst, $tmpAge
    }

    $sha256 = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    $sizeBytes = (Get-Item -LiteralPath $archivePath).Length

    Set-Content -LiteralPath $shaPath -Value "$sha256  $archiveFilename" -Encoding ASCII

    $manifest = [ordered]@{
        archive_filename = $archiveFilename
        sha256           = $sha256
        size_bytes       = $sizeBytes
        created_at       = $createdAt
        encrypted        = $true
        compression      = "zstd"
        format           = "pg_dump_custom"
    } | ConvertTo-Json -Depth 4
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($manifestPath, $manifest, $utf8NoBom)

    Rotate-BackupDir -DirPath $effectiveLocalDir -FilePrefix $effectivePrefix -Days $effectiveRetentionDays

    if ($gdriveRequired) {
        try {
            $driveRoot = [System.IO.Path]::GetPathRoot($effectiveGDriveDir)
            if (-not [string]::IsNullOrWhiteSpace($driveRoot) -and -not (Test-Path -LiteralPath $driveRoot)) {
                throw "Google Drive root '$driveRoot' is unreachable."
            }
            New-Item -ItemType Directory -Force -Path $effectiveGDriveDir | Out-Null

            $gdArchive = Join-Path $effectiveGDriveDir $archiveFilename
            $gdSha = Join-Path $effectiveGDriveDir $shaFilename
            $gdManifest = Join-Path $effectiveGDriveDir $manifestFilename

            Copy-Item -LiteralPath $archivePath -Destination $gdArchive -Force
            Copy-Item -LiteralPath $shaPath -Destination $gdSha -Force
            Copy-Item -LiteralPath $manifestPath -Destination $gdManifest -Force

            if (-not (Test-Path -LiteralPath $gdArchive -PathType Leaf)) {
                throw "Copied archive not found at '$gdArchive'."
            }
            $gdSize = (Get-Item -LiteralPath $gdArchive).Length
            if ($gdSize -ne $sizeBytes) {
                throw "Copied archive size mismatch at '$gdArchive' (expected $sizeBytes, got $gdSize)."
            }

            $gdriveDelivered = $true
            Rotate-BackupDir -DirPath $effectiveGDriveDir -FilePrefix $effectivePrefix -Days $effectiveRetentionDays
        } catch {
            $gdriveError = Redact-BackupText -Text $_.Exception.Message -SecretValues $secretValues
            Write-BackupStatusFile `
                -DirPath $effectiveLocalDir `
                -Status "failed" `
                -ArchiveName $archiveFilename `
                -ArchiveSha256 $sha256 `
                -GDriveRequired $true `
                -GDriveDelivered $false `
                -GDriveTargetDir $effectiveGDriveDir `
                -ErrorText "Local backup succeeded, but Google Drive delivery failed: $gdriveError" `
                -SecretValues $secretValues
            $statusWritten = $true
            throw "Local backup succeeded ($archivePath), but Google Drive delivery failed: $gdriveError"
        }
    }

    Write-BackupStatusFile `
        -DirPath $effectiveLocalDir `
        -Status "ok" `
        -ArchiveName $archiveFilename `
        -ArchiveSha256 $sha256 `
        -GDriveRequired $gdriveRequired `
        -GDriveDelivered $gdriveDelivered `
        -GDriveTargetDir $effectiveGDriveDir `
        -ErrorText "" `
        -SecretValues $secretValues
    $statusWritten = $true

    Write-Output "Backup created: $archivePath (sha256=$sha256, size=$sizeBytes, gdrive_delivered=$gdriveDelivered)"
}
catch {
    $safeError = Redact-BackupText -Text $_.Exception.Message -SecretValues $secretValues
    if (-not [string]::IsNullOrWhiteSpace($effectiveLocalDir) -and (-not $statusWritten)) {
        Write-BackupStatusFile `
            -DirPath $effectiveLocalDir `
            -Status "failed" `
            -ArchiveName $archiveFilename `
            -ArchiveSha256 $sha256 `
            -GDriveRequired $gdriveRequired `
            -GDriveDelivered $gdriveDelivered `
            -GDriveTargetDir $effectiveGDriveDir `
            -ErrorText $safeError `
            -SecretValues $secretValues
    }
    throw $safeError
}
finally {
    Clear-PgEnvLocal -Previous $previousPgEnv
    if ($null -ne $parsedDb) {
        $parsedDb.Password = $null
        $parsedDb = $null
    }
    $effectiveDbUrl = $null
    $DatabaseUrl = $null
}
