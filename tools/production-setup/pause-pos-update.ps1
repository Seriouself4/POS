<#
.SYNOPSIS
Pauses, resumes, or checks the status of POS Boutique desktop update distribution
by atomically managing C:\POS\updater\paused.json.
#>
[CmdletBinding()]
param(
    [ValidateSet("", "Pause", "Resume", "Status")][string]$Action = "",
    [string]$Reason = "",
    [string]$UpdaterDir = "C:\POS\updater",
    [switch]$NonInteractive,
    [switch]$StatusJson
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
    $match = $Object.PSObject.Properties.Match($Name)
    if ($match.Count -gt 0 -and $null -ne $match[0].Value) {
        return $match[0].Value
    }
    return $Default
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

function Read-PausedState {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return [ordered]@{
            paused     = $false
            reason     = ""
            updated_at = ""
        }
    }
    $text = [System.IO.File]::ReadAllText($Path, [System.Text.UTF8Encoding]::new($false))
    $doc = $text | ConvertFrom-Json
    return [ordered]@{
        paused     = [bool](Get-PropValue -Object $doc -Name "paused" -Default $false)
        reason     = [string](Get-PropValue -Object $doc -Name "reason" -Default "")
        updated_at = [string](Get-PropValue -Object $doc -Name "updated_at" -Default "")
    }
}

function Write-Result {
    param([Parameter(Mandatory = $true)]$Result)
    if ($StatusJson) {
        $Result | ConvertTo-Json -Depth 4 -Compress
    } else {
        $label = if ($Result.paused) { "PAUSADA" } else { "ACTIVA" }
        Write-Host ("Estado          : {0}" -f $Result.status)
        Write-Host ("Distribucion    : {0}" -f $label)
        Write-Host ("Carpeta updater : {0}" -f $Result.updater_dir)
        if (-not [string]::IsNullOrWhiteSpace($Result.reason)) {
            Write-Host ("Motivo          : {0}" -f $Result.reason)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.updated_at)) {
            Write-Host ("Actualizado     : {0}" -f $Result.updated_at)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.message)) {
            Write-Host ("Detalle         : {0}" -f $Result.message)
        }
    }
}

$pausedPath = Join-Path -Path $UpdaterDir -ChildPath "paused.json"
$result = [ordered]@{
    schema_version = 1
    status         = "error"
    action         = $Action
    updater_dir    = $UpdaterDir
    paused         = $false
    reason         = ""
    updated_at     = ""
    message        = ""
}

try {
    $current = Read-PausedState -Path $pausedPath
    $effectiveAction = $Action
    if ([string]::IsNullOrWhiteSpace($effectiveAction)) {
        if ($NonInteractive) {
            $effectiveAction = "Pause"
        } elseif ($current.paused) {
            $answer = Read-Host "La distribucion esta PAUSADA. Desea reanudarla? (S/N)"
            $effectiveAction = if ($answer -match '^(?i)s') { "Resume" } else { "Status" }
        } else {
            $effectiveAction = "Pause"
        }
    }
    $result.action = $effectiveAction

    if ($effectiveAction -eq "Status") {
        $result.status = "ok"
        $result.paused = [bool]$current.paused
        $result.reason = [string]$current.reason
        $result.updated_at = [string]$current.updated_at
        $result.message = if ($current.paused) {
            "La distribucion de actualizaciones esta pausada."
        } else {
            "La distribucion de actualizaciones esta activa."
        }
        Write-Result -Result $result
        exit 0
    }

    if ($effectiveAction -eq "Pause") {
        $nowUtc = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
        $payload = [ordered]@{
            paused     = $true
            reason     = $Reason
            updated_at = $nowUtc
        }
        $json = $payload | ConvertTo-Json -Depth 4
        Write-Utf8NoBomAtomic -TargetPath $pausedPath -Content $json

        $result.status = "ok"
        $result.paused = $true
        $result.reason = $Reason
        $result.updated_at = $nowUtc
        $result.message = "Distribucion pausada correctamente. Las cajas no recibiran nuevas actualizaciones hasta reanudar."
        Write-Result -Result $result
        exit 0
    }

    if ($effectiveAction -eq "Resume") {
        if (Test-Path -LiteralPath $pausedPath -PathType Leaf) {
            Remove-Item -LiteralPath $pausedPath -Force -ErrorAction Stop
        }
        $result.status = "ok"
        $result.paused = $false
        $result.reason = ""
        $result.updated_at = ""
        $result.message = "Distribucion reanudada correctamente. Las cajas podran detectar la ultima version publicada."
        Write-Result -Result $result
        exit 0
    }

    throw "Accion desconocida: '$effectiveAction'."
} catch {
    $result.status = "error"
    $result.message = $_.Exception.Message
    Write-Result -Result $result
    exit 1
}
