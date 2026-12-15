<#
.SYNOPSIS
Installs master-server.exe as a Windows Service and schedules daily encrypted backups.
Requires an elevated Administrator PowerShell session.
#>
[CmdletBinding()]
param(
    [string]$ServiceName = "PosMasterServer",
    [Parameter(Mandatory = $true)][string]$BinaryPath,
    [Parameter(Mandatory = $true)][string]$DatabaseUrl,
    [string]$BindAddr = "0.0.0.0:8080",
    [string]$AdminToken = "",
    [string]$UpdaterDir = "C:\POS\updater",
    [string]$BackupLocalDir = "C:\POS\backups",
    [string]$BackupGDriveDir = "",
    [Parameter(Mandatory = $true)][string]$BackupAgeRecipient,
    [int]$BackupRetentionDays = 30,
    [string]$BackupTime = "02:30",
    [string]$BackupTaskUser = "",
    [string]$PublicBaseUrl = ""
)

$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

$currentPrincipal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $currentPrincipal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "install-windows-service.ps1 requires Administrator privileges. Run PowerShell as Administrator."
}

if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
    throw "master-server binary not found at $BinaryPath"
}

$resolvedBinary = (Resolve-Path -LiteralPath $BinaryPath).Path
$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$backupScript = Join-Path $scriptDir "backup.ps1"

New-Item -ItemType Directory -Force -Path $UpdaterDir, $BackupLocalDir | Out-Null
if (-not [string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
    New-Item -ItemType Directory -Force -Path $BackupGDriveDir | Out-Null
}

# Persist environment variables at Machine scope for the Windows Service and scheduled backup task
[Environment]::SetEnvironmentVariable("DATABASE_URL", $DatabaseUrl, "Machine")
[Environment]::SetEnvironmentVariable("BIND_ADDR", $BindAddr, "Machine")
[Environment]::SetEnvironmentVariable("UPDATER_DIR", $UpdaterDir, "Machine")
[Environment]::SetEnvironmentVariable("BACKUP_LOCAL_DIR", $BackupLocalDir, "Machine")
[Environment]::SetEnvironmentVariable("BACKUP_AGE_RECIPIENT", $BackupAgeRecipient, "Machine")
[Environment]::SetEnvironmentVariable("BACKUP_RETENTION_DAYS", "$BackupRetentionDays", "Machine")
if (-not [string]::IsNullOrWhiteSpace($AdminToken)) {
    [Environment]::SetEnvironmentVariable("ADMIN_TOKEN", $AdminToken, "Machine")
}
if (-not [string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
    [Environment]::SetEnvironmentVariable("BACKUP_GDRIVE_DIR", $BackupGDriveDir, "Machine")
}
if (-not [string]::IsNullOrWhiteSpace($PublicBaseUrl)) {
    [Environment]::SetEnvironmentVariable("PUBLIC_BASE_URL", $PublicBaseUrl, "Machine")
}

$existing = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
if ($existing) {
    if ($existing.Status -ne "Stopped") {
        Stop-Service -Name $ServiceName -Force
    }
    & sc.exe delete $ServiceName | Out-Null
    foreach ($poll in 1..10) {
        Start-Sleep -Seconds 1
        if ($null -eq (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue)) {
            break
        }
    }
}

$binPathArg = "`"$resolvedBinary`" --service"
New-Service `
    -Name $ServiceName `
    -BinaryPathName $binPathArg `
    -DisplayName "POS Master Server" `
    -Description "Authoritative multi-store POS sync server, Tauri updater host, and backup runner." `
    -StartupType Automatic | Out-Null

$serviceEnv = @(
    "DATABASE_URL=$DatabaseUrl",
    "BIND_ADDR=$BindAddr",
    "UPDATER_DIR=$UpdaterDir",
    "BACKUP_LOCAL_DIR=$BackupLocalDir",
    "BACKUP_AGE_RECIPIENT=$BackupAgeRecipient",
    "BACKUP_RETENTION_DAYS=$BackupRetentionDays"
)
if (-not [string]::IsNullOrWhiteSpace($AdminToken)) {
    $serviceEnv += "ADMIN_TOKEN=$AdminToken"
}
if (-not [string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
    $serviceEnv += "BACKUP_GDRIVE_DIR=$BackupGDriveDir"
}
$effectivePublicBaseUrl = if (-not [string]::IsNullOrWhiteSpace($PublicBaseUrl)) {
    $PublicBaseUrl
} else {
    [Environment]::GetEnvironmentVariable("PUBLIC_BASE_URL", "Machine")
}
if (-not [string]::IsNullOrWhiteSpace($effectivePublicBaseUrl)) {
    $serviceEnv += "PUBLIC_BASE_URL=$effectivePublicBaseUrl"
}
New-ItemProperty `
    -Path "HKLM:\SYSTEM\CurrentControlSet\Services\$ServiceName" `
    -Name "Environment" `
    -PropertyType MultiString `
    -Value ([string[]]$serviceEnv) `
    -Force | Out-Null

# Configure automatic restart on failure
& sc.exe failure $ServiceName reset= 86400 actions= restart/5000/restart/15000/restart/30000 | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "sc.exe failure failed with exit code $LASTEXITCODE"
}
Start-Service -Name $ServiceName

# Register daily backup task using backup.ps1
$taskName = "${ServiceName}-DailyBackup"
$action = New-ScheduledTaskAction `
    -Execute "powershell.exe" `
    -Argument "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$backupScript`""
$trigger = New-ScheduledTaskTrigger -Daily -At $BackupTime

if (-not [string]::IsNullOrWhiteSpace($BackupTaskUser)) {
    $principal = New-ScheduledTaskPrincipal -UserId $BackupTaskUser -LogonType Interactive -RunLevel Highest
} else {
    if ($BackupGDriveDir -match '^[A-Za-z]:\\' -and $BackupGDriveDir -notmatch '^C:\\') {
        Write-Warning "BackupGDriveDir '$BackupGDriveDir' uses a mapped/virtual drive letter; pass -BackupTaskUser so Task Scheduler can access Google Drive for Desktop."
    }
    $principal = New-ScheduledTaskPrincipal -UserId "SYSTEM" -LogonType ServiceAccount -RunLevel Highest
}

Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $trigger -Principal $principal -Force | Out-Null

$taskAccount = if ([string]::IsNullOrWhiteSpace($BackupTaskUser)) { "SYSTEM" } else { $BackupTaskUser }
Write-Output "Installed service '$ServiceName' (--service) and scheduled daily backup task '$taskName' at $BackupTime (account: $taskAccount)."
