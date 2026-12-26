<#
.SYNOPSIS
Decrypts, decompresses, and restores an encrypted POS backup into PostgreSQL.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ArchivePath,
    [Parameter(Mandatory = $true)][string]$AgeIdentityFile,
    [string]$TargetDatabaseUrl = "",
    [string]$TargetDatabaseUrlSecretFile = ""
)

$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

$secretStoreScript = Join-Path $PSScriptRoot "secret-store.ps1"
$secretStoreLoaded = $false
if (Test-Path -LiteralPath $secretStoreScript -PathType Leaf) {
    . $secretStoreScript
    $secretStoreLoaded = $true
}

function Redact-RestoreText {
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

function Parse-PgUrlLocal {
    param([Parameter(Mandatory = $true)][string]$Url)
    $trimmed = $Url.Trim()
    if ($trimmed -notmatch '^(?i)postgres(?:ql)?://') {
        throw "Target database URL must start with postgres:// or postgresql://."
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

function Read-SecureHostLine {
    param([Parameter(Mandatory = $true)][string]$Prompt)
    $sec = Read-Host -Prompt $Prompt -AsSecureString
    if ($null -eq $sec) { return "" }
    $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec)
    try {
        return [System.Runtime.InteropServices.Marshal]::PtrToStringAuto($bstr)
    } finally {
        if ($bstr -ne [IntPtr]::Zero) {
            [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
        }
    }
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

$effectiveTargetUrl = $null
$parsedDb = $null
$previousPgEnv = $null
$secretValues = @()
$tmpZst = ""
$tmpDump = ""

try {
    foreach ($cmd in @("age", "zstd", "pg_restore")) {
        if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
            throw "Required tool not found on PATH: $cmd"
        }
    }

    if (-not (Test-Path -LiteralPath $ArchivePath)) { throw "Archive not found: $ArchivePath" }
    if (-not (Test-Path -LiteralPath $AgeIdentityFile)) { throw "Identity file not found: $AgeIdentityFile" }

    if (-not [string]::IsNullOrWhiteSpace($TargetDatabaseUrl)) {
        $effectiveTargetUrl = $TargetDatabaseUrl.Trim()
    } elseif (-not [string]::IsNullOrWhiteSpace($TargetDatabaseUrlSecretFile)) {
        if (-not $secretStoreLoaded) {
            throw "secret-store.ps1 not found alongside restore.ps1; cannot read -TargetDatabaseUrlSecretFile."
        }
        $effectiveTargetUrl = Read-ProtectedMasterDbUrl -SecretFile $TargetDatabaseUrlSecretFile
    } elseif ([Console]::IsInputRedirected) {
        $line = [Console]::In.ReadLine()
        if ($null -ne $line) { $effectiveTargetUrl = $line.Trim() }
    } elseif ([Environment]::UserInteractive) {
        $effectiveTargetUrl = (Read-SecureHostLine -Prompt "Target PostgreSQL URL (hidden input)").Trim()
    }

    if ([string]::IsNullOrWhiteSpace($effectiveTargetUrl)) {
        throw "Target database credential is required (-TargetDatabaseUrlSecretFile, -TargetDatabaseUrl, or stdin)."
    }

    $parsedDb = Parse-PgUrlLocal -Url $effectiveTargetUrl
    if ([string]::IsNullOrWhiteSpace([string]$parsedDb.Database)) {
        throw "Target PostgreSQL URL is missing database name."
    }
    $secretValues = @($effectiveTargetUrl)
    if (-not [string]::IsNullOrWhiteSpace([string]$parsedDb.Password)) {
        $secretValues += [string]$parsedDb.Password
    }

    $shaPath = "${ArchivePath}.sha256"
    if (Test-Path -LiteralPath $shaPath) {
        $expectedSha = ((Get-Content -LiteralPath $shaPath -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
        $actualSha = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($expectedSha -ne $actualSha) {
            throw "SHA-256 mismatch: expected $expectedSha, got $actualSha"
        }
    }

    $id = [Guid]::NewGuid().ToString("N")
    $tmpZst = Join-Path ([System.IO.Path]::GetTempPath()) "pos_restore_${id}.dump.zst"
    $tmpDump = Join-Path ([System.IO.Path]::GetTempPath()) "pos_restore_${id}.dump"

    $previousPgEnv = Set-PgEnvLocal -Parsed $parsedDb

    & age --decrypt -i $AgeIdentityFile -o $tmpZst $ArchivePath
    if ($LASTEXITCODE -ne 0) { throw "age decryption failed with exit code $LASTEXITCODE" }

    & zstd -d -q -f $tmpZst -o $tmpDump
    if ($LASTEXITCODE -ne 0) { throw "zstd decompression failed with exit code $LASTEXITCODE" }

    # Pass only the database name; connection host/port/user/password/sslmode travel via process-scoped PG* env vars.
    & pg_restore --clean --if-exists --no-owner --no-privileges -d ([string]$parsedDb.Database) $tmpDump
    if ($LASTEXITCODE -ne 0) { throw "pg_restore failed with exit code $LASTEXITCODE" }

    Write-Output "Restore completed into target database '$($parsedDb.Database)' from $ArchivePath"
}
catch {
    $safeError = Redact-RestoreText -Text $_.Exception.Message -SecretValues $secretValues
    throw $safeError
}
finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $tmpZst, $tmpDump
    Clear-PgEnvLocal -Previous $previousPgEnv
    if ($null -ne $parsedDb) {
        $parsedDb.Password = $null
        $parsedDb = $null
    }
    $effectiveTargetUrl = $null
    $TargetDatabaseUrl = $null
}
