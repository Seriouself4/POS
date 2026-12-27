<#
.SYNOPSIS
One-time Spanish launcher to perform an in-place NSIS upgrade of an existing
currentUser POS Boutique installation without invoking cutover, migration, or re-enrollment.
#>
[CmdletBinding()]
param(
    [string]$InstallerPath = "",
    [string]$ExpectedVersion = "",
    [switch]$DryRun,
    [switch]$NonInteractive,
    [switch]$StatusJson
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

function Write-Result {
    param([Parameter(Mandatory = $true)]$Result)
    if ($StatusJson) {
        $Result | ConvertTo-Json -Depth 5 -Compress
    } else {
        Write-Host ("Estado          : {0}" -f $Result.status)
        if (-not [string]::IsNullOrWhiteSpace($Result.current_user)) {
            Write-Host ("Usuario actual  : {0}" -f $Result.current_user)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.install_path)) {
            Write-Host ("Ruta instalada  : {0}" -f $Result.install_path)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.previous_version)) {
            Write-Host ("Version previa  : {0}" -f $Result.previous_version)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.new_version)) {
            Write-Host ("Version nueva   : {0}" -f $Result.new_version)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.message)) {
            Write-Host ("Detalle         : {0}" -f $Result.message)
        }
    }
}

function Find-CurrentUserPosInstall {
    $candidates = New-Object System.Collections.Generic.List[string]
    $regRoots = @(
        "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*"
    )
    foreach ($root in $regRoots) {
        $items = Get-ItemProperty -Path $root -ErrorAction SilentlyContinue
        foreach ($item in $items) {
            if ($null -eq $item) { continue }
            try {
                $displayName = if ($item.PSObject.Properties["DisplayName"]) { [string]$item.DisplayName } else { "" }
                if ($displayName -notmatch '(?i)POS Boutique') { continue }
                if ($item.PSObject.Properties["InstallLocation"] -and -not [string]::IsNullOrWhiteSpace([string]$item.InstallLocation)) {
                    $cleanLoc = ([string]$item.InstallLocation).Trim().Trim('"').Trim()
                    if ([string]::IsNullOrWhiteSpace($cleanLoc)) { continue }
                    $exe = Join-Path $cleanLoc "pos-desktop.exe"
                    if (Test-Path -LiteralPath $exe -PathType Leaf) {
                        return [ordered]@{
                            exe_path        = (Resolve-Path -LiteralPath $exe).Path
                            display_version = if ($item.PSObject.Properties["DisplayVersion"]) { ([string]$item.DisplayVersion).Trim() } else { "" }
                            source          = "hkcu_uninstall"
                        }
                    }
                }
            } catch {
                continue
            }
        }
    }

    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $candidates.Add((Join-Path (Join-Path $env:LOCALAPPDATA "POS Boutique") "pos-desktop.exe"))
        $candidates.Add((Join-Path (Join-Path $env:LOCALAPPDATA "Programs\POS Boutique") "pos-desktop.exe"))
    }
    foreach ($exe in $candidates) {
        if (Test-Path -LiteralPath $exe -PathType Leaf) {
            $fv = (Get-Item -LiteralPath $exe).VersionInfo.FileVersion
            return [ordered]@{
                exe_path        = (Resolve-Path -LiteralPath $exe).Path
                display_version = if ($null -ne $fv) { ([string]$fv).Trim() } else { "" }
                source          = "localappdata"
            }
        }
    }
    return $null
}

function Find-OtherProfilePosInstalls {
    $found = New-Object System.Collections.Generic.List[string]
    $usersRoot = Split-Path -Parent $env:USERPROFILE
    if ([string]::IsNullOrWhiteSpace($usersRoot) -or -not (Test-Path -LiteralPath $usersRoot -PathType Container -ErrorAction SilentlyContinue)) {
        return @()
    }
    $currentProfile = $env:USERPROFILE.TrimEnd("\")
    $profiles = @(Get-ChildItem -LiteralPath $usersRoot -Directory -ErrorAction SilentlyContinue)
    foreach ($profile in $profiles) {
        try {
            if ($profile.FullName.TrimEnd("\") -ieq $currentProfile) { continue }
            $relPaths = @(
                "AppData\Local\POS Boutique\pos-desktop.exe",
                "AppData\Local\Programs\POS Boutique\pos-desktop.exe"
            )
            foreach ($rel in $relPaths) {
                try {
                    $candidate = Join-Path $profile.FullName $rel
                    if (Test-Path -LiteralPath $candidate -PathType Leaf -ErrorAction SilentlyContinue) {
                        $found.Add($profile.Name)
                        break
                    }
                } catch {
                    continue
                }
            }
        } catch {
            continue
        }
    }
    return $found.ToArray()
}

function Resolve-InstallerPath {
    param([string]$ExplicitPath)
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "No se encontro el instalador en '$ExplicitPath'."
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }
    $searchDirs = @()
    if (-not [string]::IsNullOrWhiteSpace($PSScriptRoot)) {
        $searchDirs += $PSScriptRoot
    }
    foreach ($dir in $searchDirs) {
        $match = Get-ChildItem -LiteralPath $dir -Filter "*POS*Boutique*setup*.exe" -File -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending |
            Select-Object -First 1
        if ($match) { return $match.FullName }
    }
    throw "No se encontro el instalador NSIS de POS Boutique. Indique -InstallerPath con la ruta al archivo aprobado."
}

function Get-ExeFileVersion {
    param([Parameter(Mandatory = $true)][string]$ExePath)
    $raw = (Get-Item -LiteralPath $ExePath).VersionInfo.FileVersion
    if ($null -eq $raw) { return "" }
    $clean = ([string]$raw).Trim()
    if ($clean -match '^(\d+\.\d+\.\d+)\.0$') { return $Matches[1] }
    return $clean
}

$currentUser = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$result = [ordered]@{
    schema_version   = 1
    status           = "error"
    current_user     = $currentUser
    install_path     = ""
    previous_version = ""
    new_version      = ""
    expected_version = $ExpectedVersion
    installer_path   = ""
    dry_run          = [bool]$DryRun
    message          = ""
}

try {
    $resolvedInstaller = Resolve-InstallerPath -ExplicitPath $InstallerPath
    $result.installer_path = $resolvedInstaller

    $existing = Find-CurrentUserPosInstall
    if ($null -eq $existing) {
        $otherProfiles = @(Find-OtherProfilePosInstalls)
        if ($otherProfiles.Count -gt 0) {
            $profilesText = $otherProfiles -join ", "
            $result.status = "wrong_user"
            $result.message = "POS Boutique esta instalado en otro usuario de Windows ($profilesText), no en '$currentUser'. Cierre sesion e inicie con la cuenta original que usa POS."
            Write-Result -Result $result
            exit 3
        }
        $result.status = "not_installed"
        $result.message = "No se encontro una instalacion existente de POS Boutique para '$currentUser'. Este lanzador es solo para actualizar equipos ya instalados y no ejecuta migracion ni alta de tienda."
        Write-Result -Result $result
        exit 2
    }

    $result.install_path = $existing.exe_path
    $prevVersion = if (-not [string]::IsNullOrWhiteSpace($existing.display_version)) {
        $existing.display_version
    } else {
        Get-ExeFileVersion -ExePath $existing.exe_path
    }
    $result.previous_version = $prevVersion

    $running = @(Get-Process -Name "pos-desktop" -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        if ($NonInteractive -or $DryRun) {
            $result.status = "pos_running"
            $result.message = "POS Boutique esta abierto en este equipo. Cierre la ventana de POS antes de actualizar (no se cerrara a la fuerza)."
            Write-Result -Result $result
            exit 4
        }
        Write-Host "POS Boutique esta abierto. Cierre el programa de caja antes de continuar." -ForegroundColor Yellow
        $answer = Read-Host "Presione Enter cuando ya haya cerrado POS (o escriba 'cancelar')"
        if ($answer -match '^(?i)cancelar$') {
            $result.status = "cancelled"
            $result.message = "Actualizacion cancelada por el usuario."
            Write-Result -Result $result
            exit 5
        }
        $running = @(Get-Process -Name "pos-desktop" -ErrorAction SilentlyContinue)
        if ($running.Count -gt 0) {
            $result.status = "pos_running"
            $result.message = "POS Boutique sigue abierto. Cierrelo por completo e intente de nuevo."
            Write-Result -Result $result
            exit 4
        }
    }

    if ($DryRun) {
        $result.status = "dry_run"
        $result.message = "Simulacion completada: se actualizaria '$($existing.exe_path)' ($prevVersion) en el usuario '$currentUser' usando '$resolvedInstaller', preservando base de datos, configuracion y credenciales."
        Write-Result -Result $result
        exit 0
    }

    if (-not $NonInteractive) {
        Write-Host "Se actualizara POS Boutique en su lugar (sin perder datos, configuracion ni credenciales)." -ForegroundColor Cyan
        Write-Host ("  Usuario Windows : {0}" -f $currentUser)
        Write-Host ("  Version actual  : {0}" -f $prevVersion)
        Write-Host ("  Instalador      : {0}" -f $resolvedInstaller)
    }

    $proc = Start-Process -FilePath $resolvedInstaller -ArgumentList "/S" -Wait -PassThru
    if ($proc.ExitCode -ne 0) {
        throw "El instalador termino con codigo $($proc.ExitCode). No se modifico el registro de tienda ni las credenciales."
    }

    if (-not (Test-Path -LiteralPath $existing.exe_path -PathType Leaf)) {
        throw "Despues de instalar, no se encontro '$($existing.exe_path)'."
    }

    $newVersion = Get-ExeFileVersion -ExePath $existing.exe_path
    $result.new_version = $newVersion

    if (-not [string]::IsNullOrWhiteSpace($ExpectedVersion) -and ($newVersion -ne $ExpectedVersion)) {
        $result.status = "version_mismatch"
        $result.message = "La version instalada ($newVersion) no coincide con la esperada ($ExpectedVersion)."
        Write-Result -Result $result
        exit 6
    }

    $result.status = "ok"
    $result.message = "Actualizacion completada correctamente para '$currentUser'. Base de datos, configuracion, credenciales y accesos directos preservados."
    Write-Result -Result $result
    exit 0
} catch {
    $result.status = "error"
    $result.message = $_.Exception.Message
    Write-Result -Result $result
    exit 1
}
