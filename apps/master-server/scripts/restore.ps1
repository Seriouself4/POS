<#
.SYNOPSIS
Decrypts, decompresses, and restores an encrypted POS backup into PostgreSQL.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ArchivePath,
    [Parameter(Mandatory = $true)][string]$AgeIdentityFile,
    [Parameter(Mandatory = $true)][string]$TargetDatabaseUrl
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

foreach ($cmd in @("age", "zstd", "pg_restore")) {
    if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
        throw "Required tool not found on PATH: $cmd"
    }
}

if (-not (Test-Path $ArchivePath)) { throw "Archive not found: $ArchivePath" }
if (-not (Test-Path $AgeIdentityFile)) { throw "Identity file not found: $AgeIdentityFile" }

$shaPath = "${ArchivePath}.sha256"
if (Test-Path $shaPath) {
    $expectedSha = ((Get-Content -Path $shaPath -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
    $actualSha = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expectedSha -ne $actualSha) {
        throw "SHA-256 mismatch: expected $expectedSha, got $actualSha"
    }
}

$id = [Guid]::NewGuid().ToString("N")
$tmpZst = Join-Path ([System.IO.Path]::GetTempPath()) "pos_restore_${id}.dump.zst"
$tmpDump = Join-Path ([System.IO.Path]::GetTempPath()) "pos_restore_${id}.dump"

try {
    & age --decrypt -i $AgeIdentityFile -o $tmpZst $ArchivePath
    if ($LASTEXITCODE -ne 0) { throw "age decryption failed with exit code $LASTEXITCODE" }

    & zstd -d -q -f $tmpZst -o $tmpDump
    if ($LASTEXITCODE -ne 0) { throw "zstd decompression failed with exit code $LASTEXITCODE" }

    & pg_restore --clean --if-exists --no-owner --no-privileges -d $TargetDatabaseUrl $tmpDump
    if ($LASTEXITCODE -ne 0) { throw "pg_restore failed with exit code $LASTEXITCODE" }
}
finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $tmpZst, $tmpDump
}

Write-Output "Restore completed into target database from $ArchivePath"
