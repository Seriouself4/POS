<#
.SYNOPSIS
    Configura el servidor Master en producción (elevación UAC sin secretos, dependencias,
    verificación segura de PostgreSQL, firewall, servicio Windows, respaldo y salud).
.DESCRIPTION
    Se auto-eleva como Administrador sin reenviar credenciales por línea de comandos;
    lee DATABASE_URL desde DPAPI (keys\master-db.dpapi) o lo solicita de forma oculta;
    verifica PostgreSQL, Tailscale, zstd y age; protege instalaciones y bases activas;
    crea reglas de Firewall para los puertos 8443 y 8080; invoca
    apps/master-server/scripts/install-windows-service.ps1 usando -DatabaseUrlSecretFile;
    verifica /health local y externo; ejecuta y verifica el primer respaldo cifrado;
    y registra la confirmación de custodia offline de la llave age sin leer ni imprimirla.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS",
    [string]$BinaryPath = "",
    [string]$DatabaseUrl = "",
    [string]$DatabaseUrlSecretFile = "",
    [string]$BindAddr = "0.0.0.0:8080",
    [string]$MasterUrl = "",
    [string]$AdminToken = "",
    [string]$UpdaterDir = "C:\POS\updater",
    [string]$BackupLocalDir = "C:\POS\backups",
    [string]$BackupGDriveDir = "",
    [string]$BackupAgeRecipient = "",
    [int]$BackupRetentionDays = 30,
    [string]$BackupTime = "02:30",
    [string]$BackupTaskUser = "",
    [string]$InstallServiceScriptPath = "",
    [string]$ServiceName = "PosMasterServer",
    [switch]$AllowReconfigure,
    [switch]$AllowOfflineCheck,
    [switch]$NonInteractive
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

# UAC relaunch: NEVER forward DatabaseUrl or AdminToken on the command line.
$currentPrincipal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $currentPrincipal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "Solicitando elevación UAC de Administrador..." -ForegroundColor Yellow
    if ($PSBoundParameters.ContainsKey("DatabaseUrl") -or $PSBoundParameters.ContainsKey("AdminToken")) {
        Write-Warning "Por seguridad, -DatabaseUrl y -AdminToken NO se reenvían en la elevación UAC. Se leerá la credencial protegida (master-db.dpapi) o se solicitará en la sesión elevada."
    }
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"")
    foreach ($kv in $PSBoundParameters.GetEnumerator()) {
        if ($kv.Key -ieq "DatabaseUrl" -or $kv.Key -ieq "AdminToken") {
            continue
        }
        if ($kv.Value -is [switch]) {
            if ($kv.Value.IsPresent) { $argList += "-$($kv.Key)" }
        } else {
            $escaped = ($kv.Value.ToString()).Replace('"', '\"')
            $argList += "-$($kv.Key)"
            $argList += "`"$escaped`""
        }
    }
    $elevated = Start-Process -FilePath "powershell.exe" -ArgumentList $argList -Verb RunAs -Wait -PassThru
    exit $elevated.ExitCode
}

$cutoverCommonPath = Join-Path $PSScriptRoot "cutover-common.ps1"
$secretStorePath = Join-Path $PSScriptRoot "secret-store.ps1"
if (-not (Test-Path -LiteralPath $cutoverCommonPath -PathType Leaf)) {
    throw "No se encontró el módulo requerido: $cutoverCommonPath"
}
if (-not (Test-Path -LiteralPath $secretStorePath -PathType Leaf)) {
    throw "No se encontró el módulo requerido: $secretStorePath"
}
. $cutoverCommonPath
. $secretStorePath

function Read-HiddenString {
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

function Confirm-YesNo {
    param(
        [Parameter(Mandatory = $true)][string]$Prompt,
        [bool]$DefaultYes = $false
    )
    $suffix = if ($DefaultYes) { "[S/n]" } else { "[s/N]" }
    $reply = Read-Host "$Prompt $suffix"
    if ([string]::IsNullOrWhiteSpace($reply)) {
        return $DefaultYes
    }
    $normalized = $reply.Trim().ToLowerInvariant()
    return ($normalized -eq "s" -or $normalized -eq "si" -or $normalized -eq "sí" -or $normalized -eq "y" -or $normalized -eq "yes")
}

function Test-TcpEndpoint {
    param(
        [Parameter(Mandatory = $true)][string]$HostName,
        [Parameter(Mandatory = $true)][int]$Port,
        [int]$TimeoutMs = 3000
    )
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        $async = $client.BeginConnect($HostName, $Port, $null, $null)
        if (-not $async.AsyncWaitHandle.WaitOne($TimeoutMs, $false)) {
            return $false
        }
        $client.EndConnect($async)
        return $true
    } catch {
        return $false
    } finally {
        try { $client.Close() } catch {}
    }
}

function Wait-HealthEndpoint {
    param(
        [Parameter(Mandatory = $true)][string]$Url,
        [int]$MaxAttempts = 15,
        [int]$DelaySeconds = 1
    )
    $lastError = ""
    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        try {
            $resp = Invoke-WebRequest -Uri $Url -Method Get -TimeoutSec 5 -UseBasicParsing
            if ($resp.StatusCode -ge 200 -and $resp.StatusCode -lt 300) {
                return $true
            }
            $lastError = "HTTP $($resp.StatusCode)"
        } catch {
            $lastError = $_.Exception.Message
        }
        if ($attempt -lt $MaxAttempts) {
            Start-Sleep -Seconds $DelaySeconds
        }
    }
    throw "Health check falló en '$Url' después de $MaxAttempts intentos: $lastError"
}

function Select-FileViaDialog {
    param(
        [string]$Title,
        [string]$Filter,
        [string]$InitialDirectory = "C:\"
    )

    if ($NonInteractive -or -not [Environment]::UserInteractive) { return $null }
    try {
        Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop
        $dialog = New-Object System.Windows.Forms.OpenFileDialog
        $dialog.Title = $Title
        $dialog.Filter = $Filter
        if (-not [string]::IsNullOrWhiteSpace($InitialDirectory) -and (Test-Path -LiteralPath $InitialDirectory)) {
            $dialog.InitialDirectory = $InitialDirectory
        }
        $owner = New-Object System.Windows.Forms.Form
        $owner.TopMost = $true
        $owner.StartPosition = [System.Windows.Forms.FormStartPosition]::Manual
        $owner.Location = New-Object System.Drawing.Point(-32000, -32000)
        $owner.Show() | Out-Null
        $owner.Hide()
        try {
            if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
                return $dialog.FileName
            }
        } finally {
            $owner.Dispose()
            $dialog.Dispose()
        }
    } catch {
        return $null
    }
    return $null
}

function Resolve-BinaryOrPrompt {
    param(
        [string]$ExplicitPath,
        [string]$Title,
        [string]$Filter,
        [string[]]$Candidates
    )
    $all = @()
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) { $all += $ExplicitPath }
    $all += $Candidates
    foreach ($c in $all) {
        if (-not [string]::IsNullOrWhiteSpace($c) -and (Test-Path -LiteralPath $c -PathType Leaf)) {
            return (Resolve-Path -LiteralPath $c).Path
        }
    }
    if ($NonInteractive) {
        throw "No se encontró el archivo requerido: $Title"
    }
    $picked = Select-FileViaDialog -Title $Title -Filter $Filter -InitialDirectory $WorkDir
    if (-not [string]::IsNullOrWhiteSpace($picked) -and (Test-Path -LiteralPath $picked -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $picked).Path
    }
    $manual = Read-Host "Escriba la ruta completa ($Title)"
    if (-not [string]::IsNullOrWhiteSpace($manual) -and (Test-Path -LiteralPath $manual -PathType Leaf)) {
        return (Resolve-Path -LiteralPath $manual).Path
    }
    throw "No se encontró el archivo requerido: $Title"
}

function Set-MasterFirewallRules {
    param([int[]]$Ports)
    $uniquePorts = @($Ports | Select-Object -Unique)
    foreach ($port in $uniquePorts) {
        $ruleName = "POS Master Server ($port)"
        if (Get-Command New-NetFirewallRule -ErrorAction SilentlyContinue) {
            Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule -ErrorAction SilentlyContinue
            New-NetFirewallRule `
                -DisplayName $ruleName `
                -Direction Inbound `
                -Action Allow `
                -Protocol TCP `
                -LocalPort $port `
                -Profile Any `
                -Description "Permite tráfico HTTP/HTTPS de POS Master Server en puerto $port (Tailscale/LAN)." | Out-Null
        } else {
            & netsh advfirewall firewall delete rule name="$ruleName" | Out-Null
            & netsh advfirewall firewall add rule name="$ruleName" dir=in action=allow protocol=TCP localport=$port | Out-Null
        }
        Write-Host "  Regla de Firewall configurada: $ruleName (TCP $port)" -ForegroundColor Green
    }
}

$global:LASTEXITCODE = 0
$effectiveDatabaseUrl = $null
$parsedDb = $null
$previousPgEnv = $null
$previousDatabaseUrl = $null
$secretValues = @()
$keysDir = Join-Path $WorkDir "keys"
$resolvedSecretFile = if (-not [string]::IsNullOrWhiteSpace($DatabaseUrlSecretFile)) {
    $DatabaseUrlSecretFile
} else {
    Join-Path $keysDir "master-db.dpapi"
}

try {
    Write-Host "=== Instalación de Servidor Master en Producción ===" -ForegroundColor Cyan

    New-Item -ItemType Directory -Force -Path $WorkDir, $UpdaterDir, $BackupLocalDir, $keysDir | Out-Null
    Add-PosCutoverToolPaths -WorkDir $WorkDir

    $cutoverState = Read-CutoverState -WorkDir $WorkDir

    Write-Host ""
    Write-Host "Verificando herramientas en el equipo..." -ForegroundColor Cyan
    $pgBin = Get-Command psql.exe -ErrorAction SilentlyContinue
    $pgDump = Get-Command pg_dump.exe -ErrorAction SilentlyContinue
    $pgService = Get-Service -Name "postgresql*" -ErrorAction SilentlyContinue | Select-Object -First 1
    $tailscaleCmd = Get-Command tailscale.exe -ErrorAction SilentlyContinue
    $zstdCmd = Get-Command zstd.exe -ErrorAction SilentlyContinue
    $ageCmd = Get-Command age.exe -ErrorAction SilentlyContinue
    $ageKeygenCmd = Get-Command age-keygen.exe -ErrorAction SilentlyContinue

    Write-Host ("  PostgreSQL 16 : {0}" -f $(if ($pgBin) { Split-Path -Parent $pgBin.Source } elseif ($pgDump) { Split-Path -Parent $pgDump.Source } else { "NO DETECTADO" }))
    if ($pgService) {
        Write-Host ("    Servicio    : {0} ({1})" -f $pgService.Name, $pgService.Status)
    }
    $tailscaleIp = ""
    if ($tailscaleCmd) {
        try {
            $tsOut = & $tailscaleCmd.Source ip -4 2>$null | Select-Object -First 1
            if ($null -ne $tsOut) {
                $tailscaleIp = ([string]$tsOut).Trim()
            }
        } catch {}
    }
    Write-Host ("  Tailscale     : {0}" -f $(if ($tailscaleCmd) { "$($tailscaleCmd.Source) (IP: $tailscaleIp)" } else { "NO DETECTADO" }))
    Write-Host ("  zstd          : {0}" -f $(if ($zstdCmd) { $zstdCmd.Source } else { "NO DETECTADO" }))
    Write-Host ("  age           : {0}" -f $(if ($ageCmd) { $ageCmd.Source } else { "NO DETECTADO" }))

    $missingTools = @()
    if (-not $pgBin) { $missingTools += "psql (PostgreSQL 16)" }
    if (-not $pgDump) { $missingTools += "pg_dump (PostgreSQL 16)" }
    if (-not $zstdCmd) { $missingTools += "zstd" }
    if (-not $ageCmd) { $missingTools += "age" }
    if ($missingTools.Count -gt 0) {
        throw "Faltan herramientas requeridas para operación y respaldos: $($missingTools -join ', '). Instálelas (ej. winget) antes de continuar."
    }

    if (-not $tailscaleCmd) {
        if ($AllowOfflineCheck) {
            Write-Warning "Tailscale no detectado (-AllowOfflineCheck activo): se omite bloqueo de red."
        } else {
            throw "Tailscale (tailscale.exe) no está instalado. Es obligatorio para el corte de producción. Instale Tailscale o use -AllowOfflineCheck solo para pruebas offline."
        }
    }

    # Existing installation guard BEFORE overwriting binaries or replacing service
    $binDir = Join-Path $WorkDir "bin"
    $persistentBinary = Join-Path $binDir "master-server.exe"
    $existingSvc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
    $existingBin = Test-Path -LiteralPath $persistentBinary -PathType Leaf
    if (($null -ne $existingSvc -or $existingBin) -and -not $AllowReconfigure) {
        $svcLabel = if ($null -ne $existingSvc) { "servicio '$ServiceName' ($($existingSvc.Status))" } else { "servicio ausente" }
        $binLabel = if ($existingBin) { "binario '$persistentBinary'" } else { "binario ausente" }
        if ($NonInteractive) {
            throw "Instalación existente detectada ($svcLabel, $binLabel). Use -AllowReconfigure para autorizar el reemplazo."
        }
        Write-Warning "Se detectó una instalación existente: $svcLabel, $binLabel."
        if (-not (Confirm-YesNo -Prompt "¿Confirma reemplazar el binario y reconfigurar el servicio existente?" -DefaultYes $false)) {
            Write-Host "Operación cancelada por el usuario. No se modificó la instalación existente." -ForegroundColor Yellow
            exit 0
        }
    }

    $kitRoot = Resolve-ProductionKitRoot -ScriptDir $PSScriptRoot

    $resolvedBinary = Resolve-BinaryOrPrompt `
        -ExplicitPath $BinaryPath `
        -Title "Seleccione master-server.exe" `
        -Filter "master-server.exe|master-server.exe|Ejecutables (*.exe)|*.exe" `
        -Candidates @(
            (Join-Path $kitRoot "master-server.exe"),
            (Join-Path (Join-Path $WorkDir "master-server") "master-server.exe"),
            (Join-Path $binDir "master-server.exe"),
            (Join-Path (Join-Path $WorkDir "tools") "master-server.exe"),
            (Join-Path (Join-Path (Join-Path (Join-Path $kitRoot "apps") "master-server") "target") "release\master-server.exe"),
            ".\master-server.exe"
        )

    $resolvedInstallScript = Resolve-BinaryOrPrompt `
        -ExplicitPath $InstallServiceScriptPath `
        -Title "Seleccione install-windows-service.ps1" `
        -Filter "install-windows-service.ps1|install-windows-service.ps1|PowerShell (*.ps1)|*.ps1" `
        -Candidates @(
            (Join-Path (Join-Path $kitRoot "scripts") "install-windows-service.ps1"),
            (Join-Path (Join-Path (Join-Path (Join-Path $kitRoot "apps") "master-server") "scripts") "install-windows-service.ps1"),
            (Join-Path (Join-Path $WorkDir "scripts") "install-windows-service.ps1"),
            (Join-Path $PSScriptRoot "install-windows-service.ps1")
        )

    $targetScriptsDir = Join-Path $WorkDir "scripts"
    New-Item -ItemType Directory -Force -Path $targetScriptsDir | Out-Null
    $sourceScriptsDir = Split-Path -Parent $resolvedInstallScript
    $normSourceScriptsDir = [System.IO.Path]::GetFullPath($sourceScriptsDir).TrimEnd('\', '/')
    $normTargetScriptsDir = [System.IO.Path]::GetFullPath($targetScriptsDir).TrimEnd('\', '/')
    if ($normSourceScriptsDir -ine $normTargetScriptsDir) {
        if ((Split-Path -Leaf $normSourceScriptsDir) -ieq "scripts") {
            Copy-Item -Path (Join-Path $sourceScriptsDir "*") -Destination $targetScriptsDir -Recurse -Force
        } else {
            Copy-Item -LiteralPath $resolvedInstallScript -Destination $targetScriptsDir -Force
            foreach ($helperScript in @("backup.ps1", "restore.ps1", "verify-backup.ps1", "secret-store.ps1")) {
                $helperPath = Join-Path $sourceScriptsDir $helperScript
                if (Test-Path -LiteralPath $helperPath -PathType Leaf) {
                    Copy-Item -LiteralPath $helperPath -Destination $targetScriptsDir -Force
                }
            }
        }
        $resolvedInstallScript = Join-Path $targetScriptsDir (Split-Path -Leaf $resolvedInstallScript)
        Write-Host "Scripts de servicio y respaldo copiados a '$targetScriptsDir'." -ForegroundColor Cyan
    }
    $targetSecretStore = Join-Path $targetScriptsDir "secret-store.ps1"
    if (-not (Test-Path -LiteralPath $targetSecretStore -PathType Leaf)) {
        Copy-Item -LiteralPath $secretStorePath -Destination $targetSecretStore -Force
    }

    # Resolve DATABASE_URL via DPAPI secret store or secure hidden prompt (never logged or echoed)
    if (Test-ProtectedMasterDbUrl -SecretFile $resolvedSecretFile) {
        $effectiveDatabaseUrl = Read-ProtectedMasterDbUrl -SecretFile $resolvedSecretFile
        Write-Host "Credencial de base de datos cargada desde almacén protegido DPAPI." -ForegroundColor Green
    } elseif (-not [string]::IsNullOrWhiteSpace($DatabaseUrl)) {
        $effectiveDatabaseUrl = $DatabaseUrl.Trim()
        Save-ProtectedMasterDbUrl -SecretFile $resolvedSecretFile -DatabaseUrl $effectiveDatabaseUrl | Out-Null
        Write-Host "Credencial de base de datos protegida en '$resolvedSecretFile'." -ForegroundColor Green
    } elseif ($NonInteractive) {
        throw "No existe '$resolvedSecretFile' y el modo -NonInteractive no permite solicitar credenciales."
    } else {
        $effectiveDatabaseUrl = (Read-HiddenString -Prompt "Ingrese DATABASE_URL (entrada oculta, ej. postgres://pos:CLAVE@127.0.0.1:5432/pos_master)").Trim()
        if ([string]::IsNullOrWhiteSpace($effectiveDatabaseUrl)) {
            throw "DATABASE_URL es obligatorio."
        }
        Save-ProtectedMasterDbUrl -SecretFile $resolvedSecretFile -DatabaseUrl $effectiveDatabaseUrl | Out-Null
        Write-Host "Credencial de base de datos protegida en '$resolvedSecretFile'." -ForegroundColor Green
    }

    $parsedDb = Parse-PostgresUrl -Url $effectiveDatabaseUrl
    $targetDbName = [string]$parsedDb.Database
    if ([string]::IsNullOrWhiteSpace($targetDbName)) {
        throw "DATABASE_URL debe especificar el nombre de la base de datos."
    }
    $secretValues = @($effectiveDatabaseUrl)
    if (-not [string]::IsNullOrWhiteSpace([string]$parsedDb.Password)) {
        $secretValues += [string]$parsedDb.Password
    }

    # Local PostgreSQL connectivity + safe provisioning check via PG* env vars
    Write-Host ""
    Write-Host "Verificando PostgreSQL en $($parsedDb.Host):$($parsedDb.Port)..." -ForegroundColor Cyan
    if (-not (Test-TcpEndpoint -HostName ([string]$parsedDb.Host) -Port ([int]$parsedDb.Port) -TimeoutMs 3000)) {
        throw "No hay conexión TCP con PostgreSQL en $($parsedDb.Host):$($parsedDb.Port). Verifique que el servicio postgresql esté iniciado."
    }

    $maintDb = [ordered]@{
        Host     = $parsedDb.Host
        Port     = $parsedDb.Port
        User     = $parsedDb.User
        Password = $parsedDb.Password
        Database = "postgres"
        SslMode  = $parsedDb.SslMode
    }
    $previousPgEnv = Set-PgEnvVars -Parsed $maintDb
    try {
        $dbExistsQuery = "SELECT 1 FROM pg_database WHERE datname = :'dbname';"
        $dbExistsOut = $dbExistsQuery | & $pgBin.Source -X -q -t -A -v "dbname=$targetDbName" 2>$null
        $dbExistsExit = $LASTEXITCODE
        if ($dbExistsExit -ne 0) {
            throw "No se pudo consultar PostgreSQL (código $dbExistsExit). Verifique usuario/contraseña en la credencial protegida."
        }
        $dbExists = ($null -ne $dbExistsOut -and ([string]($dbExistsOut | Select-Object -First 1)).Trim() -eq "1")

        if (-not $dbExists) {
            if ($NonInteractive) {
                throw "La base de datos '$targetDbName' no existe. Créela previamente o ejecute en modo interactivo."
            }
            if (-not (Confirm-YesNo -Prompt "La base de datos '$targetDbName' no existe. ¿Desea crearla ahora?" -DefaultYes $true)) {
                throw "Instalación cancelada: la base de datos '$targetDbName' no existe."
            }
            $escapedDbIdent = $targetDbName.Replace('"', '""')
            $createSql = "CREATE DATABASE `"$escapedDbIdent`";"
            $createSql | & $pgBin.Source -X -q -v ON_ERROR_STOP=1 | Out-Null
            if ($LASTEXITCODE -ne 0) {
                throw "No se pudo crear la base de datos '$targetDbName' (código $LASTEXITCODE)."
            }
            Write-Host "  Base de datos '$targetDbName' creada." -ForegroundColor Green
        } else {
            # Check for live POS tables when checkpoint apply_state is not completed
            [Environment]::SetEnvironmentVariable("PGDATABASE", $targetDbName, "Process")
            $liveTablesQuery = "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'public' AND table_name IN ('products','sales','stores','devices','sync_events','users','layaways');"
            $liveCountOut = $liveTablesQuery | & $pgBin.Source -X -q -t -A 2>$null
            $liveExit = $LASTEXITCODE
            if ($liveExit -ne 0) {
                throw "No se pudo inspeccionar la base de datos '$targetDbName' (código $liveExit)."
            }
            $liveCount = 0
            $firstCountLine = ($liveCountOut | Select-Object -First 1)
            if ($null -ne $firstCountLine) {
                [void][int]::TryParse(([string]$firstCountLine).Trim(), [ref]$liveCount)
            }
            if ($liveCount -gt 0 -and [string]$cutoverState.apply_state -ne "completed" -and -not $AllowReconfigure) {
                throw "EXISTING_LIVE_DB: La base de datos '$targetDbName' contiene tablas POS activas ($liveCount) y apply_state='$($cutoverState.apply_state)'. Se bloquea para proteger datos existentes. Use -AllowReconfigure solo con autorización explícita."
            }
            Write-Host "  Base de datos '$targetDbName' verificada (tablas POS detectadas: $liveCount)." -ForegroundColor Green
        }
    } finally {
        Clear-PgEnvVars -Previous $previousPgEnv
        $previousPgEnv = $null
    }

    # Generate AdminToken without ever printing it to stdout
    if ([string]::IsNullOrWhiteSpace($AdminToken)) {
        $bytes = New-Object byte[] 24
        $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
        try {
            $rng.GetBytes($bytes)
        } finally {
            $rng.Dispose()
        }
        $AdminToken = ([BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
        Write-Host "AdminToken generado automáticamente y almacenado únicamente en el registro protegido del servicio." -ForegroundColor Yellow
    }
    $secretValues += $AdminToken

    if ([string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
        foreach ($gdCandidate in @("G:\My Drive\POS-Backups", "G:\Mi unidad\POS-Backups")) {
            $gdParent = Split-Path -Parent $gdCandidate
            if (Test-Path -LiteralPath $gdParent -PathType Container) {
                $BackupGDriveDir = $gdCandidate
                break
            }
        }
        if ([string]::IsNullOrWhiteSpace($BackupGDriveDir) -and -not $NonInteractive) {
            $gdInput = Read-Host "Carpeta de respaldo Google Drive (ej. G:\My Drive\POS-Backups, Enter para omitir)"
            if (-not [string]::IsNullOrWhiteSpace($gdInput)) {
                $BackupGDriveDir = $gdInput.Trim()
            }
        }
    }

    if (-not [string]::IsNullOrWhiteSpace($BackupGDriveDir) -and ($BackupGDriveDir -match '^[A-Za-z]:\\' -and $BackupGDriveDir -notmatch '^C:\\')) {
        if ([string]::IsNullOrWhiteSpace($BackupTaskUser)) {
            $defaultUser = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
            if ([string]::IsNullOrWhiteSpace($defaultUser)) {
                $defaultUser = "$env:COMPUTERNAME\$env:USERNAME"
            }
            if ($NonInteractive) {
                $BackupTaskUser = $defaultUser
            } else {
                $userInput = Read-Host "Usuario Windows para tarea de respaldo con acceso a '$BackupGDriveDir' [$defaultUser]"
                $BackupTaskUser = if ([string]::IsNullOrWhiteSpace($userInput)) { $defaultUser } else { $userInput.Trim() }
            }
        }
    }

    $keyFile = Join-Path $keysDir "backup-age-key.txt"
    if ([string]::IsNullOrWhiteSpace($BackupAgeRecipient)) {
        if (Test-Path -LiteralPath $keyFile -PathType Leaf) {
            foreach ($line in [System.IO.File]::ReadLines($keyFile)) {
                if ($line -match '^# public key:\s*(age1\S+)') {
                    $BackupAgeRecipient = $Matches[1]
                    Write-Host "Llave pública age detectada en '$keyFile': $BackupAgeRecipient" -ForegroundColor Green
                    break
                }
            }
        }
        if ([string]::IsNullOrWhiteSpace($BackupAgeRecipient)) {
            $ageInput = ""
            if (-not $NonInteractive) {
                $ageInput = Read-Host "Llave pública age1... para respaldos (o Enter para generar par de llaves en '$keyFile')"
            }
            if (-not [string]::IsNullOrWhiteSpace($ageInput)) {
                $BackupAgeRecipient = $ageInput.Trim()
            } elseif ($ageKeygenCmd) {
                & $ageKeygenCmd.Source -o $keyFile
                if ($LASTEXITCODE -ne 0) {
                    throw "No se pudo generar el par de llaves age (código $LASTEXITCODE)."
                }
                foreach ($line in [System.IO.File]::ReadLines($keyFile)) {
                    if ($line -match '^# public key:\s*(age1\S+)') {
                        $BackupAgeRecipient = $Matches[1]
                        break
                    }
                }
                Write-Host "Llave age generada en '$keyFile'. Respalde la llave privada fuera de este equipo!" -ForegroundColor Yellow
            }
        }
    }
    if ([string]::IsNullOrWhiteSpace($BackupAgeRecipient)) {
        throw "BackupAgeRecipient (age1...) es obligatorio."
    }

    $portsToOpen = @(8080, 8443)
    $portPart = "8080"
    if ($BindAddr -match ':(\d+)$') {
        $portPart = $Matches[1]
        $portsToOpen += [int]$portPart
    }
    Write-Host ""
    Write-Host "Configurando Firewall de Windows..." -ForegroundColor Cyan
    Set-MasterFirewallRules -Ports $portsToOpen

    New-Item -ItemType Directory -Force -Path $binDir | Out-Null
    if ([System.IO.Path]::GetFullPath($resolvedBinary) -ine [System.IO.Path]::GetFullPath($persistentBinary)) {
        $svcToStop = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
        if ($null -ne $svcToStop -and $svcToStop.Status -ne "Stopped") {
            Stop-Service -Name $ServiceName -Force
        }
        Copy-Item -LiteralPath $resolvedBinary -Destination $persistentBinary -Force
        $resolvedBinary = $persistentBinary
    }

    # Bootstrap admin with DATABASE_URL scoped strictly to the child process invocation
    $previousDatabaseUrl = [Environment]::GetEnvironmentVariable("DATABASE_URL", "Process")
    try {
        [Environment]::SetEnvironmentVariable("DATABASE_URL", $effectiveDatabaseUrl, "Process")
        & $resolvedBinary --bootstrap-admin
        if ($LASTEXITCODE -ne 0) { throw "No se pudo configurar la cuenta inicial (--bootstrap-admin)." }
    } finally {
        [Environment]::SetEnvironmentVariable("DATABASE_URL", $previousDatabaseUrl, "Process")
        $previousDatabaseUrl = $null
    }

    $installParams = @{
        ServiceName           = $ServiceName
        BinaryPath            = $resolvedBinary
        DatabaseUrlSecretFile = $resolvedSecretFile
        BindAddr              = $BindAddr
        AdminToken            = $AdminToken
        UpdaterDir            = $UpdaterDir
        BackupLocalDir        = $BackupLocalDir
        BackupAgeRecipient    = $BackupAgeRecipient
        BackupRetentionDays   = $BackupRetentionDays
        BackupTime            = $BackupTime
    }
    if (-not [string]::IsNullOrWhiteSpace($BackupGDriveDir)) {
        $installParams.BackupGDriveDir = $BackupGDriveDir
    }
    if (-not [string]::IsNullOrWhiteSpace($BackupTaskUser)) {
        $installParams.BackupTaskUser = $BackupTaskUser
    }

    Write-Host ""
    Write-Host "Instalando servicio Windows '$ServiceName' y tarea programada de respaldo..." -ForegroundColor Cyan
    $global:LASTEXITCODE = 0
    & $resolvedInstallScript @installParams
    if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {
        throw "install-windows-service.ps1 falló con código de salida $LASTEXITCODE"
    }

    # Verify local AND MasterUrl /health endpoints
    $localHealthUrl = "http://127.0.0.1:$portPart/health"
    $effectiveMasterUrl = if (-not [string]::IsNullOrWhiteSpace($MasterUrl)) {
        $MasterUrl.Trim().TrimEnd('/')
    } elseif (-not [string]::IsNullOrWhiteSpace([string]$cutoverState.master_url)) {
        ([string]$cutoverState.master_url).Trim().TrimEnd('/')
    } elseif (-not [string]::IsNullOrWhiteSpace($tailscaleIp)) {
        "http://${tailscaleIp}:${portPart}"
    } else {
        "http://127.0.0.1:$portPart"
    }

    Write-Host ""
    Write-Host "Verificando salud del servidor..." -ForegroundColor Cyan
    Wait-HealthEndpoint -Url $localHealthUrl -MaxAttempts 15 -DelaySeconds 1 | Out-Null
    Write-Host "  OK local: $localHealthUrl" -ForegroundColor Green

    $externalHealthUrl = "$effectiveMasterUrl/health"
    if ($externalHealthUrl -ine $localHealthUrl) {
        try {
            Wait-HealthEndpoint -Url $externalHealthUrl -MaxAttempts 10 -DelaySeconds 1 | Out-Null
            Write-Host "  OK remoto: $externalHealthUrl" -ForegroundColor Green
        } catch {
            if ($AllowOfflineCheck) {
                Write-Warning "Verificación remota omitida (-AllowOfflineCheck): $externalHealthUrl"
            } else {
                throw
            }
        }
    }

    # Run initial backup, confirm Google Drive delivery (if configured), and verify archive
    $backupScriptPath = Join-Path $targetScriptsDir "backup.ps1"
    $verifyBackupScriptPath = Join-Path $targetScriptsDir "verify-backup.ps1"
    Write-Host ""
    Write-Host "Ejecutando y verificando respaldo cifrado inicial..." -ForegroundColor Cyan
    $global:LASTEXITCODE = 0
    & $backupScriptPath
    if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {
        throw "backup.ps1 falló con código de salida $LASTEXITCODE"
    }

    $statusFilePath = Join-Path $BackupLocalDir "last-backup-status.json"
    if (-not (Test-Path -LiteralPath $statusFilePath -PathType Leaf)) {
        throw "No se generó '$statusFilePath' después de ejecutar backup.ps1."
    }
    $backupStatus = Get-Content -LiteralPath $statusFilePath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ([string]$backupStatus.status -ne "ok") {
        $bErr = Redact-SecretText -Text ([string]$backupStatus.error) -SecretValues $secretValues
        throw "El respaldo inicial reportó estado '$($backupStatus.status)': $bErr"
    }
    if ([bool]$backupStatus.gdrive_required -and -not [bool]$backupStatus.gdrive_delivered) {
        throw "El respaldo local terminó, pero no se confirmó la entrega a Google Drive."
    }
    $newArchiveName = [string]$backupStatus.archive_name
    if ([string]::IsNullOrWhiteSpace($newArchiveName)) {
        throw "last-backup-status.json no incluye archive_name."
    }
    $newArchivePath = Join-Path $BackupLocalDir $newArchiveName
    if (-not (Test-Path -LiteralPath $newArchivePath -PathType Leaf)) {
        throw "No se encontró el archivo de respaldo recién creado: $newArchivePath"
    }

    $verifyParams = @{ ArchivePath = $newArchivePath }
    if (Test-Path -LiteralPath $keyFile -PathType Leaf) {
        $verifyParams.AgeIdentityFile = $keyFile
    }
    $global:LASTEXITCODE = 0
    & $verifyBackupScriptPath @verifyParams
    if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {
        throw "verify-backup.ps1 falló con código de salida $LASTEXITCODE"
    }
    Write-Host "  Respaldo inicial verificado: $newArchiveName" -ForegroundColor Green

    # Record offline key custody confirmation without EVER reading or printing the private key
    if ((Test-Path -LiteralPath $keyFile -PathType Leaf) -and -not [bool]$cutoverState.offline_key_custody_confirmed) {
        if (-not $NonInteractive) {
            Write-Host ""
            Write-Host "CUSTODIA DE LLAVE DE RESPALDO:" -ForegroundColor Yellow
            Write-Host "  Copie '$keyFile' a un medio fuera de línea (USB cifrado / caja fuerte) y guarde una copia impresa." -ForegroundColor Yellow
            if (Confirm-YesNo -Prompt "¿Confirma el dueño que la llave privada está resguardada fuera de este equipo?" -DefaultYes $false) {
                $cutoverState.offline_key_custody_confirmed = $true
                $cutoverState.offline_key_custody_confirmed_at = (Get-CutoverUtcNowIso)
                Write-CutoverState -WorkDir $WorkDir -State $cutoverState -SecretValues $secretValues | Out-Null
                Write-Host "  Confirmación de custodia registrada en cutover-state.json." -ForegroundColor Green
            } else {
                Write-Warning "Custodia offline de '$keyFile' pendiente de confirmación."
            }
        }
    }

    Write-RedactedLog -WorkDir $WorkDir -Message "Master server installed and verified ($ServiceName, health OK, backup=$newArchiveName)" -SecretValues $secretValues | Out-Null

    Write-Host ""
    Write-Host "Servidor Master instalado, respaldado y verificado." -ForegroundColor Green
    if ($tailscaleIp) {
        Write-Host "  URL Tailscale : http://${tailscaleIp}:${portPart}" -ForegroundColor Cyan
    }
    Write-Host "  Salud local   : $localHealthUrl" -ForegroundColor Cyan
}
catch {
    $safeError = Redact-SecretText -Text $_.Exception.Message -SecretValues $secretValues
    try { Write-RedactedLog -WorkDir $WorkDir -Level "ERROR" -Message "setup-master-production failed: $safeError" -SecretValues $secretValues | Out-Null } catch {}
    throw $safeError
}
finally {
    Clear-PgEnvVars -Previous $previousPgEnv
    if ($null -ne $parsedDb) {
        $parsedDb.Password = $null
        $parsedDb = $null
    }
    $effectiveDatabaseUrl = $null
    $DatabaseUrl = $null
    $AdminToken = $null
    $secretValues = @()
}
