<#
.SYNOPSIS
Verifies SHA-256, manifest.json, age decryption, zstd integrity, and pg_restore TOC.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ArchivePath,
    [string]$AgeIdentityFile = ""
)

$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

function Redact-VerifyText {
    param([AllowEmptyString()][string]$Text = "")
    if ([string]::IsNullOrEmpty($Text)) { return "" }
    $result = $Text
    $result = [regex]::Replace($result, '(?i)postgres(?:ql)?://[^ \r\n"'']+', '[REDACTED_DB_URL]')
    $result = [regex]::Replace($result, '(?i)\bPGPASSWORD\s*=\s*("[^"]*"|''[^'']*''|[^\s;&]+)', 'PGPASSWORD=[REDACTED]')
    $result = [regex]::Replace($result, '(?i)\bADMIN_TOKEN\s*=\s*("[^"]*"|''[^'']*''|[^\s;&]+)', 'ADMIN_TOKEN=[REDACTED]')
    $result = [regex]::Replace($result, 'AGE-SECRET-KEY-[A-Z0-9]+', '[REDACTED_AGE_KEY]')
    return $result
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

$tmpZst = ""
$tmpDump = ""

try {
    if (-not (Test-Path -LiteralPath $ArchivePath)) { throw "Archive not found: $ArchivePath" }

    $actualSha = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()

    $shaPath = "${ArchivePath}.sha256"
    if (Test-Path -LiteralPath $shaPath) {
        $expectedSha = ((Get-Content -LiteralPath $shaPath -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
        if ($expectedSha -ne $actualSha) {
            throw "SHA-256 mismatch: expected $expectedSha, got $actualSha"
        }
        Write-Output "OK: .sha256 verified ($actualSha)"
    }

    $manifestPath = $ArchivePath -replace '\.dump\.zst\.age$', '.manifest.json'
    if (Test-Path -LiteralPath $manifestPath) {
        $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
        if ($null -eq $manifest.PSObject.Properties["sha256"] -or [string]::IsNullOrWhiteSpace([string]$manifest.sha256)) {
            throw "Manifest is missing sha256 in $manifestPath"
        }
        if (([string]$manifest.sha256).ToLowerInvariant() -ne $actualSha) {
            throw "Manifest SHA-256 mismatch in $manifestPath"
        }
        Write-Output "OK: manifest.json verified"
    }

    if (-not [string]::IsNullOrWhiteSpace($AgeIdentityFile)) {
        if (-not (Test-Path -LiteralPath $AgeIdentityFile)) { throw "Identity file not found: $AgeIdentityFile" }
        foreach ($cmd in @("age", "zstd", "pg_restore")) {
            if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
                throw "Required tool not found on PATH: $cmd"
            }
        }

        $id = [Guid]::NewGuid().ToString("N")
        $tmpZst = Join-Path ([System.IO.Path]::GetTempPath()) "pos_verify_${id}.dump.zst"
        $tmpDump = Join-Path ([System.IO.Path]::GetTempPath()) "pos_verify_${id}.dump"

        & age --decrypt -i $AgeIdentityFile -o $tmpZst $ArchivePath
        if ($LASTEXITCODE -ne 0) { throw "age decryption failed with exit code $LASTEXITCODE" }

        & zstd -t -q $tmpZst
        if ($LASTEXITCODE -ne 0) { throw "zstd integrity test failed with exit code $LASTEXITCODE" }

        & zstd -d -q -f $tmpZst -o $tmpDump
        if ($LASTEXITCODE -ne 0) { throw "zstd decompression failed with exit code $LASTEXITCODE" }

        & pg_restore --list $tmpDump | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "pg_restore --list failed with exit code $LASTEXITCODE" }

        Write-Output "OK: age decrypt + zstd integrity + pg_restore TOC verified"
    }
}
catch {
    throw (Redact-VerifyText -Text $_.Exception.Message)
}
finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $tmpZst, $tmpDump
}
