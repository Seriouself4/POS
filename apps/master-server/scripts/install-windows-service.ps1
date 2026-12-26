<#
.SYNOPSIS
Installs master-server.exe as a Windows Service and schedules daily encrypted backups.
Requires an elevated Administrator PowerShell session.
#>
[CmdletBinding()]
param(
    [string]$ServiceName = "PosMasterServer",
    [Parameter(Mandatory = $true)][string]$BinaryPath,
    [string]$DatabaseUrl = "",
    [string]$DatabaseUrlSecretFile = "C:\POS\keys\master-db.dpapi",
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
$secretStoreScript = Join-Path $scriptDir "secret-store.ps1"

if (-not (Test-Path -LiteralPath $secretStoreScript -PathType Leaf)) {
    throw "Required helper script not found: $secretStoreScript"
}
. $secretStoreScript

function Grant-NtfsAccess {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$UserName,
        [Parameter(Mandatory = $true)][System.Security.AccessControl.FileSystemRights]$Rights,
        [switch]$IsDirectory
    )

    $trimmed = $UserName.Trim()
    if ([string]::IsNullOrWhiteSpace($trimmed)) { return }

    try {
        $account = New-Object System.Security.Principal.NTAccount($trimmed)
        $sid = $account.Translate([System.Security.Principal.SecurityIdentifier])
    } catch {
        throw "Could not resolve Windows account '$trimmed' while applying ACL on '$Path'."
    }

    $acl = Get-Acl -LiteralPath $Path
    if ($IsDirectory) {
        $inherit = [System.Security.AccessControl.InheritanceFlags]::ContainerInherit -bor [System.Security.AccessControl.InheritanceFlags]::ObjectInherit
        $prop = [System.Security.AccessControl.PropagationFlags]::None
        $rule = New-Object System.Security.AccessControl.FileSystemAccessRule(
            $sid,
            $Rights,
            $inherit,
            $prop,
            [System.Security.AccessControl.AccessControlType]::Allow
        )
    } else {
        $rule = New-Object System.Security.AccessControl.FileSystemAccessRule(
            $sid,
            $Rights,
            [System.Security.AccessControl.AccessControlType]::Allow
        )
    }
    $acl.AddAccessRule($rule)
    Set-Acl -LiteralPath $Path -AclObject $acl
}

$effectiveDatabaseUrl = $null
$serviceEnv = $null

try {
    if (-not [string]::IsNullOrWhiteSpace($DatabaseUrl)) {
        if (-not (Test-Path -LiteralPath $DatabaseUrlSecretFile -PathType Leaf) -or -not (Test-ProtectedMasterDbUrl -SecretFile $DatabaseUrlSecretFile)) {
            Save-ProtectedMasterDbUrl -SecretFile $DatabaseUrlSecretFile -DatabaseUrl $DatabaseUrl | Out-Null
        }
        $effectiveDatabaseUrl = $DatabaseUrl.Trim()
    } else {
        if (-not (Test-Path -LiteralPath $DatabaseUrlSecretFile -PathType Leaf)) {
            throw "Protected database secret file not found: $DatabaseUrlSecretFile. Provide -DatabaseUrlSecretFile or -DatabaseUrl."
        }
        $effectiveDatabaseUrl = Read-ProtectedMasterDbUrl -SecretFile $DatabaseUrlSecretFile
    }

    $resolvedSecretFile = (Resolve-Path -LiteralPath $DatabaseUrlSecretFile).Path

    New-Item -ItemType Directory -Force -Path $UpdaterDir, $BackupLocalDir | Out-Null
    if (-not [string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
        try {
            New-Item -ItemType Directory -Force -Path $BackupGDriveDir | Out-Null
        } catch {
            Write-Warning "Could not create or access BackupGDriveDir '$BackupGDriveDir' from elevated context. The backup task running as '$BackupTaskUser' will verify access."
        }
    }

    # Write non-secret backup configuration alongside backup.ps1
    $backupConfigPath = Join-Path $scriptDir "backup-config.json"
    $backupConfig = [ordered]@{
        schema_version   = 1
        local_dir        = $BackupLocalDir
        gdrive_dir       = $BackupGDriveDir
        age_recipient    = $BackupAgeRecipient
        retention_days   = $BackupRetentionDays
        db_secret_file   = $resolvedSecretFile
        backup_task_user = $BackupTaskUser
        service_name     = $ServiceName
    }
    $backupConfigJson = $backupConfig | ConvertTo-Json -Depth 4
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    $tmpConfigPath = "$backupConfigPath.tmp"
    [System.IO.File]::WriteAllText($tmpConfigPath, $backupConfigJson, $utf8NoBom)
    if (Test-Path -LiteralPath $backupConfigPath -PathType Leaf) {
        try {
            [System.IO.File]::Replace($tmpConfigPath, $backupConfigPath, $null)
        } catch {
            [System.IO.File]::Copy($tmpConfigPath, $backupConfigPath, $true)
            Remove-Item -LiteralPath $tmpConfigPath -Force -ErrorAction SilentlyContinue
        }
    } else {
        [System.IO.File]::Move($tmpConfigPath, $backupConfigPath)
    }

    # Apply strict least-privilege ACLs for the backup task account when specified
    if (-not [string]::IsNullOrWhiteSpace($BackupTaskUser)) {
        Grant-ProtectedMasterDbUrlAccess -SecretFile $resolvedSecretFile -GrantUsers @($BackupTaskUser)
        Grant-NtfsAccess -Path $backupConfigPath -UserName $BackupTaskUser -Rights ([System.Security.AccessControl.FileSystemRights]::Read)
        Grant-NtfsAccess -Path $BackupLocalDir -UserName $BackupTaskUser -Rights ([System.Security.AccessControl.FileSystemRights]::Modify) -IsDirectory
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

    # Store environment (including secrets) strictly in the service REG_MULTI_SZ Environment key.
    # Never write DATABASE_URL or ADMIN_TOKEN to global Machine environment variables.
    $serviceEnv = @(
        "DATABASE_URL=$effectiveDatabaseUrl",
        "BIND_ADDR=$BindAddr",
        "PAIRING_BIND_ADDR=127.0.0.1:8091",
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
    $effectivePublicBaseUrl = $PublicBaseUrl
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

    $dailyTrigger = New-ScheduledTaskTrigger -Daily -At $BackupTime
    $triggers = @($dailyTrigger)

    if (-not [string]::IsNullOrWhiteSpace($BackupTaskUser)) {
        $logonTrigger = New-ScheduledTaskTrigger -AtLogOn -User $BackupTaskUser
        $triggers = @($dailyTrigger, $logonTrigger)
        $principal = New-ScheduledTaskPrincipal -UserId $BackupTaskUser -LogonType Interactive -RunLevel Highest
    } else {
        if ($BackupGDriveDir -match '^[A-Za-z]:\\' -and $BackupGDriveDir -notmatch '^C:\\') {
            Write-Warning "BackupGDriveDir '$BackupGDriveDir' uses a mapped/virtual drive letter; pass -BackupTaskUser so Task Scheduler can access Google Drive for Desktop."
        }
        $principal = New-ScheduledTaskPrincipal -UserId "SYSTEM" -LogonType ServiceAccount -RunLevel Highest
    }

    $settings = New-ScheduledTaskSettingsSet `
        -StartWhenAvailable `
        -AllowStartIfOnBatteries `
        -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit (New-TimeSpan -Hours 2)

    Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $triggers -Settings $settings -Principal $principal -Force | Out-Null

    $taskAccount = if ([string]::IsNullOrWhiteSpace($BackupTaskUser)) { "SYSTEM" } else { $BackupTaskUser }
    Write-Output "Installed service '$ServiceName' (--service), wrote '$backupConfigPath', and scheduled backup task '$taskName' at $BackupTime (account: $taskAccount)."
}
finally {
    $effectiveDatabaseUrl = $null
    $DatabaseUrl = $null
    $AdminToken = $null
    if ($null -ne $serviceEnv) {
        for ($i = 0; $i -lt $serviceEnv.Length; $i++) {
            $serviceEnv[$i] = $null
        }
        $serviceEnv = $null
    }
}
