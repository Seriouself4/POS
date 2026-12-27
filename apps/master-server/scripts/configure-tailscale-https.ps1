<#
.SYNOPSIS
Configures a private Tailscale HTTPS origin for the POS Master updater endpoint
and persists PUBLIC_BASE_URL in the PosMasterServer REG_MULTI_SZ Environment key.
#>
[CmdletBinding()]
param(
    [string]$ServiceName = "PosMasterServer",
    [ValidateRange(1, 65535)][int]$MasterPort = 8080,
    [ValidateRange(1, 65535)][int]$HttpsPort = 8443,
    [string]$TailscalePath = "",
    [switch]$DryRun,
    [switch]$VerifyOnly,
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
        Write-Host ("Estado         : {0}" -f $Result.status)
        if (-not [string]::IsNullOrWhiteSpace($Result.public_base_url)) {
            Write-Host ("PUBLIC_BASE_URL: {0}" -f $Result.public_base_url)
        }
        if (-not [string]::IsNullOrWhiteSpace($Result.message)) {
            Write-Host ("Detalle        : {0}" -f $Result.message)
        }
    }
}

function Resolve-TailscaleExe {
    param([string]$ExplicitPath)
    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            throw "No se encontro tailscale.exe en la ruta especificada."
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }
    $cmd = Get-Command tailscale.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $fallback = Join-Path $env:ProgramFiles "Tailscale\tailscale.exe"
    if (-not [string]::IsNullOrWhiteSpace($env:ProgramFiles) -and (Test-Path -LiteralPath $fallback -PathType Leaf)) {
        return $fallback
    }
    throw "Tailscale (tailscale.exe) no esta instalado. Instale Tailscale e inicie sesion antes de continuar."
}

function Get-TailscaleDnsName {
    param([Parameter(Mandatory = $true)][string]$ExePath)
    $rawJson = & $ExePath status --json 2>$null
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace(($rawJson | Out-String))) {
        throw "No se pudo consultar el estado de Tailscale (codigo $LASTEXITCODE). Verifique que Tailscale este conectado."
    }
    $status = ($rawJson | Out-String) | ConvertFrom-Json
    $dnsName = ""
    if ($null -ne $status) {
        $selfProp = $status.PSObject.Properties.Match("Self")
        if ($selfProp.Count -gt 0 -and $null -ne $selfProp[0].Value) {
            $selfObj = $selfProp[0].Value
            $dnsProp = $selfObj.PSObject.Properties.Match("DNSName")
            if ($dnsProp.Count -gt 0 -and $null -ne $dnsProp[0].Value) {
                $dnsName = ([string]$dnsProp[0].Value).Trim().TrimEnd(".")
            }
        }
    }
    if ([string]::IsNullOrWhiteSpace($dnsName) -or ($dnsName -notmatch '\.ts\.net$')) {
        throw "MagicDNS no devolvio un nombre *.ts.net valido. Active MagicDNS y certificados HTTPS en el panel de Tailscale."
    }
    return $dnsName
}

function Update-ServicePublicBaseUrl {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$PublicBaseUrl,
        [switch]$PreviewOnly
    )
    $regPath = "HKLM:\SYSTEM\CurrentControlSet\Services\$Name"
    if (-not (Test-Path -LiteralPath $regPath)) {
        throw "No existe la clave de registro del servicio '$Name'."
    }
    $props = Get-ItemProperty -LiteralPath $regPath -Name "Environment" -ErrorAction SilentlyContinue
    $existingEntries = @()
    if ($null -ne $props) {
        $envProp = $props.PSObject.Properties.Match("Environment")
        if ($envProp.Count -gt 0 -and $null -ne $envProp[0].Value) {
            $existingEntries = @($envProp[0].Value | ForEach-Object { [string]$_ })
        }
    }

    $updatedEntries = New-Object System.Collections.Generic.List[string]
    $found = $false
    $changed = $false
    $targetEntry = "PUBLIC_BASE_URL=$PublicBaseUrl"

    foreach ($entry in $existingEntries) {
        if ($entry -match '^(?i)PUBLIC_BASE_URL=') {
            if (-not $found) {
                $updatedEntries.Add($targetEntry)
                $found = $true
                if ($entry -cne $targetEntry) { $changed = $true }
            } else {
                $changed = $true
            }
        } else {
            $updatedEntries.Add($entry)
        }
    }
    if (-not $found) {
        $updatedEntries.Add($targetEntry)
        $changed = $true
    }

    if ($changed -and -not $PreviewOnly) {
        Set-ItemProperty -LiteralPath $regPath -Name "Environment" -Type MultiString -Value ([string[]]$updatedEntries.ToArray())
    }
    return [ordered]@{
        changed        = $changed
        preserved_keys = $existingEntries.Count
    }
}

function Test-HttpsHealth {
    param([Parameter(Mandatory = $true)][string]$Url)
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        $response = Invoke-WebRequest -Uri $Url -Method Get -UseBasicParsing -TimeoutSec 15 -ErrorAction Stop
        return ($response.StatusCode -eq 200)
    } catch {
        return $false
    }
}

$result = [ordered]@{
    schema_version  = 1
    status          = "error"
    service_name    = $ServiceName
    https_port      = $HttpsPort
    master_port     = $MasterPort
    public_base_url = ""
    env_changed     = $false
    restarted       = $false
    tls_verified    = $false
    dry_run         = [bool]$DryRun
    verify_only     = [bool]$VerifyOnly
    message         = ""
}

try {
    if (-not $DryRun -and -not $VerifyOnly) {
        $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
        if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw "Se requieren privilegios de Administrador para configurar Tailscale Serve y actualizar el servicio '$ServiceName'."
        }
    }

    $tailscaleExe = Resolve-TailscaleExe -ExplicitPath $TailscalePath
    $fqdn = Get-TailscaleDnsName -ExePath $tailscaleExe
    $publicBaseUrl = "https://${fqdn}:${HttpsPort}"
    $result.public_base_url = $publicBaseUrl
    $healthUrl = "${publicBaseUrl}/health"

    if ($VerifyOnly) {
        $ok = Test-HttpsHealth -Url $healthUrl
        $result.tls_verified = $ok
        if ($ok) {
            $result.status = "ok"
            $result.message = "Origen HTTPS verificado correctamente con certificado TLS valido."
            Write-Result -Result $result
            exit 0
        }
        $result.status = "failed"
        $result.message = "No se pudo verificar '$healthUrl' con validacion TLS real."
        Write-Result -Result $result
        exit 2
    }

    if ($DryRun) {
        $envCheck = [ordered]@{ changed = $true; preserved_keys = 0 }
        $regPath = "HKLM:\SYSTEM\CurrentControlSet\Services\$ServiceName"
        if (Test-Path -LiteralPath $regPath) {
            $envCheck = Update-ServicePublicBaseUrl -Name $ServiceName -PublicBaseUrl $publicBaseUrl -PreviewOnly
        }
        $result.status = "dry_run"
        $result.env_changed = [bool]$envCheck.changed
        $result.message = "Simulacion completada: se configuraria 'tailscale serve --bg --https=$HttpsPort http://127.0.0.1:$MasterPort' y PUBLIC_BASE_URL (claves preservadas: $($envCheck.preserved_keys))."
        Write-Result -Result $result
        exit 0
    }

    & $tailscaleExe serve --bg "--https=$HttpsPort" "http://127.0.0.1:$MasterPort" | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "tailscale serve fallo (codigo $LASTEXITCODE). Confirme que HTTPS Certificates este habilitado en su tailnet."
    }

    $envUpdate = Update-ServicePublicBaseUrl -Name $ServiceName -PublicBaseUrl $publicBaseUrl
    $result.env_changed = [bool]$envUpdate.changed

    $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
    if ($envUpdate.changed -and $null -ne $svc -and $svc.Status -eq "Running") {
        Restart-Service -Name $ServiceName -Force
        Start-Sleep -Seconds 2
        $result.restarted = $true
    }

    $tlsOk = Test-HttpsHealth -Url $healthUrl
    $result.tls_verified = $tlsOk
    if (-not $tlsOk) {
        $result.status = "tls_unverified"
        $result.message = "Se configuro Tailscale Serve y PUBLIC_BASE_URL, pero '$healthUrl' no respondio 200 con TLS valido. Las ventas locales siguen operando."
        Write-Result -Result $result
        exit 3
    }

    $result.status = "ok"
    $result.message = "Origen HTTPS privado configurado y verificado (claves previas preservadas: $($envUpdate.preserved_keys))."
    Write-Result -Result $result
    exit 0
} catch {
    $result.status = "error"
    $result.message = $_.Exception.Message
    Write-Result -Result $result
    exit 1
}
