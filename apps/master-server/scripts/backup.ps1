<#
.SYNOPSIS
Runs encrypted PostgreSQL backup (pg_dump -> zstd -> age + SHA-256 + manifest.json)
with local + Google Drive copy and 30-day rotation.
#>
[CmdletBinding()]
param(
    [string]$DatabaseUrl = $env:DATABASE_URL,
    [string]$LocalDir = $env:BACKUP_LOCAL_DIR,
    [string]$GDriveDir = $env:BACKUP_GDRIVE_DIR,
    [string]$AgeRecipient = $env:BACKUP_AGE_RECIPIENT,
    [int]$RetentionDays = $(if ($env:BACKUP_RETENTION_DAYS) { [int]$env:BACKUP_RETENTION_DAYS } else { 30 }),
    [string]$Prefix = $(if ($env:BACKUP_PREFIX) { $env:BACKUP_PREFIX } else { "pos_master" })
)

$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

function Add-PosToolPaths {
    $candidates = @(
        "C:\POS\tools",
        (Join-Path $PSScriptRoot "..\tools")
    )
    foreach ($pgRoot in @("C:\Program Files\PostgreSQL", "C:\Program Files (x86)\PostgreSQL")) {
        if (Test-Path -LiteralPath $pgRoot) {
            Get-ChildItem -LiteralPath $pgRoot -Directory -ErrorAction SilentlyContinue |
                Sort-Object Name -Descending |
                ForEach-Object { $candidates += (Join-Path $_.FullName "bin") }
        }
    }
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

Add-PosToolPaths

if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) { throw "DatabaseUrl / DATABASE_URL is required." }
if ([string]::IsNullOrWhiteSpace($LocalDir)) { throw "LocalDir / BACKUP_LOCAL_DIR is required." }
if ([string]::IsNullOrWhiteSpace($AgeRecipient)) { throw "AgeRecipient / BACKUP_AGE_RECIPIENT is required." }

foreach ($cmd in @("pg_dump", "zstd", "age")) {
    if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
        throw "Required tool not found on PATH: $cmd"
    }
}

New-Item -ItemType Directory -Force -Path $LocalDir | Out-Null
if (-not [string]::IsNullOrWhiteSpace($GDriveDir)) {
    New-Item -ItemType Directory -Force -Path $GDriveDir | Out-Null
}

$now = [DateTime]::UtcNow
$stamp = $now.ToString("yyyyMMddTHHmmssZ")
$createdAt = $now.ToString("yyyy-MM-ddTHH:mm:ssZ")
$baseName = "${Prefix}_${stamp}"
$archiveFilename = "${baseName}.dump.zst.age"
$shaFilename = "${archiveFilename}.sha256"
$manifestFilename = "${baseName}.manifest.json"

$archivePath = Join-Path $LocalDir $archiveFilename
$tmpDump = Join-Path ([System.IO.Path]::GetTempPath()) "${baseName}.dump"
$tmpZst = Join-Path ([System.IO.Path]::GetTempPath()) "${baseName}.dump.zst"
$tmpAge = Join-Path $LocalDir ".${archiveFilename}.tmp"
$shaPath = Join-Path $LocalDir $shaFilename
$manifestPath = Join-Path $LocalDir $manifestFilename

try {
    & pg_dump --format=custom --no-owner --no-privileges --file $tmpDump $DatabaseUrl
    if ($LASTEXITCODE -ne 0) { throw "pg_dump failed with exit code $LASTEXITCODE" }

    & zstd -q -T0 -f $tmpDump -o $tmpZst
    if ($LASTEXITCODE -ne 0) { throw "zstd failed with exit code $LASTEXITCODE" }

    & age -r $AgeRecipient -o $tmpAge $tmpZst
    if ($LASTEXITCODE -ne 0) { throw "age encryption failed with exit code $LASTEXITCODE" }

    Move-Item -Force $tmpAge $archivePath
}
finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $tmpDump, $tmpZst, $tmpAge
}

$sha256 = (Get-FileHash -Path $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
$sizeBytes = (Get-Item $archivePath).Length

Set-Content -Path $shaPath -Value "$sha256  $archiveFilename" -Encoding ASCII

$manifest = [ordered]@{
    archive_filename = $archiveFilename
    sha256           = $sha256
    size_bytes       = $sizeBytes
    created_at       = $createdAt
    encrypted        = $true
    compression      = "zstd"
    format           = "pg_dump_custom"
} | ConvertTo-Json -Depth 4
Set-Content -Path $manifestPath -Value $manifest -Encoding UTF8

if (-not [string]::IsNullOrWhiteSpace($GDriveDir)) {
    Copy-Item -Force $archivePath (Join-Path $GDriveDir $archiveFilename)
    Copy-Item -Force $shaPath (Join-Path $GDriveDir $shaFilename)
    Copy-Item -Force $manifestPath (Join-Path $GDriveDir $manifestFilename)
}

function Rotate-BackupDir {
    param([string]$DirPath, [string]$FilePrefix, [int]$Days)
    if (-not (Test-Path $DirPath)) { return }
    $cutoff = [DateTime]::UtcNow.AddDays(-$Days)
    Get-ChildItem -Path $DirPath -File | Where-Object {
        $_.Name.StartsWith("${FilePrefix}_") -and (
            $_.Name.EndsWith(".dump.zst.age") -or
            $_.Name.EndsWith(".dump.zst.age.sha256") -or
            $_.Name.EndsWith(".manifest.json")
        ) -and $_.LastWriteTimeUtc -lt $cutoff
    } | Remove-Item -Force
}

Rotate-BackupDir -DirPath $LocalDir -FilePrefix $Prefix -Days $RetentionDays
if (-not [string]::IsNullOrWhiteSpace($GDriveDir)) {
    Rotate-BackupDir -DirPath $GDriveDir -FilePrefix $Prefix -Days $RetentionDays
}

Write-Output "Backup created: $archivePath (sha256=$sha256, size=$sizeBytes)"
