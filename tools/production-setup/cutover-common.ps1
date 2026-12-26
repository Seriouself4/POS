<#
.SYNOPSIS
    Utilidades compartidas para el asistente de arranque y corte de producción (3 tiendas).
.DESCRIPTION
    Provee registro de tiendas, estado atómico sin secretos, redacción y verificación
    anti-fuga de secretos, identidad del kit, parsing de DATABASE_URL, registro con
    redacción y catálogo de instaladores offline aprobados.
    Compatible estrictamente con Windows PowerShell 5.1.
#>

Set-StrictMode -Version Latest

function Get-AllStores {
    return @(
        [PSCustomObject][ordered]@{
            code             = "master"
            name             = "Blanco"
            role             = "master"
            sqlite_file      = "pos-master.db"
            credentials_file = "store-credentials-master.json"
        },
        [PSCustomObject][ordered]@{
            code             = "store2"
            name             = "Gómez Palacio"
            role             = "satellite"
            sqlite_file      = "pos-store2.db"
            credentials_file = "store-credentials-store2.json"
        },
        [PSCustomObject][ordered]@{
            code             = "store3"
            name             = "Carranza"
            role             = "satellite"
            sqlite_file      = "pos-store3.db"
            credentials_file = "store-credentials-store3.json"
        }
    )
}

function Get-StoreInfo {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$StoreCode
    )

    $normalized = $StoreCode.Trim().ToLowerInvariant()
    foreach ($store in (Get-AllStores)) {
        if ($store.code -eq $normalized) {
            return $store
        }
    }
    throw "Código de tienda inválido: '$StoreCode'. Valores válidos: master, store2, store3."
}

function Get-ObjectPropertyValue {
    param(
        $Object,
        [Parameter(Mandatory = $true)]
        [string]$Name,
        $Default = $null
    )

    if ($null -eq $Object) {
        return $Default
    }
    if ($Object -is [System.Collections.IDictionary]) {
        if ($Object.Contains($Name)) {
            return $Object[$Name]
        }
        return $Default
    }
    $prop = $Object.PSObject.Properties[$Name]
    if ($null -ne $prop) {
        return $prop.Value
    }
    return $Default
}

function Get-CutoverUtcNowIso {
    return [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
}

function Get-DefaultCutoverState {
    [CmdletBinding()]
    param(
        [string]$StoreCode = ""
    )

    $storeName = ""
    $storeRole = ""
    $code = ""
    if (-not [string]::IsNullOrWhiteSpace($StoreCode)) {
        $info = Get-StoreInfo -StoreCode $StoreCode
        $code = $info.code
        $storeName = $info.name
        $storeRole = $info.role
    }

    return [ordered]@{
        schema_version                   = 3
        store_code                       = $code
        store_name                       = $storeName
        store_role                       = $storeRole
        kit_commit_sha                   = ""
        kit_tag                          = ""
        kit_sha256                       = ""
        master_url                       = ""
        stage                            = "select_store"
        apply_state                      = "idle"
        journal                          = [ordered]@{
            database = "pending"
            migration_id = ""
            plan_snapshot_sha256 = ""
            exports = [ordered]@{}
            labels = "pending"
            service = "pending"
            backup = "pending"
            enrollment = "pending"
        }
        apply_started_at                 = ""
        approval_manifest_sha256         = ""
        last_verified_at                 = ""
        last_verified_summary            = ""
        hardware_checks                  = [ordered]@{
            scanner = "pending"
            receipt = "pending"
            drawer  = "pending"
        }
        offline_key_custody_confirmed    = $false
        offline_key_custody_confirmed_at = ""
        owner_open_sales_authorized      = $false
        revision                         = ""
        updated_at                       = ""
    }
}

function Get-CutoverStatePath {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$WorkDir
    )

    $stateDir = Join-Path $WorkDir "state"
    return (Join-Path $stateDir "cutover-state.json")
}

function ConvertTo-NormalizedCutoverState {
    param($Raw)

    $default = Get-DefaultCutoverState
    if ($null -eq $Raw) {
        return $default
    }

    $applyState = [string](Get-ObjectPropertyValue -Object $Raw -Name "apply_state" -Default "idle")
    if (@("idle", "started", "completed", "interrupted") -notcontains $applyState) {
        throw "Estado de migración desconocido. Conserve el archivo para soporte."
    }

    $hwRaw = Get-ObjectPropertyValue -Object $Raw -Name "hardware_checks" -Default $null
    $scanner = [string](Get-ObjectPropertyValue -Object $hwRaw -Name "scanner" -Default "pending")
    $receipt = [string](Get-ObjectPropertyValue -Object $hwRaw -Name "receipt" -Default "pending")
    $drawer = [string](Get-ObjectPropertyValue -Object $hwRaw -Name "drawer" -Default "pending")
    if ([string]::IsNullOrWhiteSpace($scanner)) { $scanner = "pending" }
    if ([string]::IsNullOrWhiteSpace($receipt)) { $receipt = "pending" }
    if ([string]::IsNullOrWhiteSpace($drawer)) { $drawer = "pending" }

    $storeCode = [string](Get-ObjectPropertyValue -Object $Raw -Name "store_code" -Default "")
    $storeName = [string](Get-ObjectPropertyValue -Object $Raw -Name "store_name" -Default "")
    $storeRole = [string](Get-ObjectPropertyValue -Object $Raw -Name "store_role" -Default "")
    if (-not [string]::IsNullOrWhiteSpace($storeCode)) {
        try {
            $info = Get-StoreInfo -StoreCode $storeCode
            $storeCode = $info.code
            if ([string]::IsNullOrWhiteSpace($storeName)) { $storeName = $info.name }
            if ([string]::IsNullOrWhiteSpace($storeRole)) { $storeRole = $info.role }
        } catch {}
}
$stage = [string](Get-ObjectPropertyValue -Object $Raw -Name "stage" -Default "select_store")
if ($stage -in @("waiting_for_transfer","waiting_for_return","bundles_ready","capture_hardware","return_package_ready")) {
    $stage = if ($applyState -eq "completed") { "verify_existing_enrollment" } else { "select_store" }
}

    return [ordered]@{
        schema_version                   = 3
        store_code                       = $storeCode
        store_name                       = $storeName
        store_role                       = $storeRole
        kit_commit_sha                   = [string](Get-ObjectPropertyValue -Object $Raw -Name "kit_commit_sha" -Default "")
        kit_tag                          = [string](Get-ObjectPropertyValue -Object $Raw -Name "kit_tag" -Default "")
        kit_sha256                       = [string](Get-ObjectPropertyValue -Object $Raw -Name "kit_sha256" -Default "")
        master_url                       = [string](Get-ObjectPropertyValue -Object $Raw -Name "master_url" -Default "")
        stage = $stage
        apply_state                      = $applyState
        journal                          = Get-ObjectPropertyValue -Object $Raw -Name "journal" -Default $default.journal
        apply_started_at                 = [string](Get-ObjectPropertyValue -Object $Raw -Name "apply_started_at" -Default "")
        approval_manifest_sha256         = [string](Get-ObjectPropertyValue -Object $Raw -Name "approval_manifest_sha256" -Default "")
        last_verified_at                 = [string](Get-ObjectPropertyValue -Object $Raw -Name "last_verified_at" -Default "")
        last_verified_summary            = [string](Get-ObjectPropertyValue -Object $Raw -Name "last_verified_summary" -Default "")
        hardware_checks                  = [ordered]@{
            scanner = $scanner
            receipt = $receipt
            drawer  = $drawer
        }
        offline_key_custody_confirmed    = [bool](Get-ObjectPropertyValue -Object $Raw -Name "offline_key_custody_confirmed" -Default $false)
        offline_key_custody_confirmed_at = [string](Get-ObjectPropertyValue -Object $Raw -Name "offline_key_custody_confirmed_at" -Default "")
        owner_open_sales_authorized      = [bool](Get-ObjectPropertyValue -Object $Raw -Name "owner_open_sales_authorized" -Default $false)
        revision                         = [string](Get-ObjectPropertyValue -Object $Raw -Name "revision" -Default "")
        updated_at                       = [string](Get-ObjectPropertyValue -Object $Raw -Name "updated_at" -Default "")
    }
}

function Read-CutoverState {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$WorkDir
    )

    $statePath = Get-CutoverStatePath -WorkDir $WorkDir
    if (-not (Test-Path -LiteralPath $statePath -PathType Leaf)) {
        return (Get-DefaultCutoverState)
    }

    $rawText = Get-Content -LiteralPath $statePath -Raw -Encoding UTF8
    if ([string]::IsNullOrWhiteSpace($rawText)) {
        throw "Estado de corte vacío. Conserve el archivo para soporte."
    }
    $parsed = $rawText | ConvertFrom-Json
    return (ConvertTo-NormalizedCutoverState -Raw $parsed)
}

function Write-AtomicUtf8File {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path,
        [Parameter(Mandatory = $true)]
        [string]$Content,
        [string]$Context = "atomic-file",
        [string[]]$SecretValues = @()
    )

    Assert-NoSecretLeak -Text $Content -Context $Context -SecretValues $SecretValues

    $dir = Split-Path -Parent $Path
    if (-not [string]::IsNullOrWhiteSpace($dir) -and -not (Test-Path -LiteralPath $dir -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }

    $tmpPath = "$Path.$([Guid]::NewGuid().ToString('N')).tmp"
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    try {
        [System.IO.File]::WriteAllText($tmpPath, $Content, $utf8NoBom)
        if (Test-Path -LiteralPath $Path -PathType Leaf) {
            [System.IO.File]::Replace($tmpPath, $Path, [System.Management.Automation.Language.NullString]::Value)
        } else {
            [System.IO.File]::Move($tmpPath, $Path)
        }
    } catch {
        if (Test-Path -LiteralPath $tmpPath -PathType Leaf) {
            Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        }
        throw
    }
}

function Get-ImportEvidence {
    param([string]$WorkDir, $State, [string]$Migrator, [switch]$RestoreExports)

    $plan = Join-Path $WorkDir "migration/plan"
    $approval = Join-Path $plan "approval-manifest.json"
    $seeds = Join-Path $WorkDir "migration/sqlite"
    $secret = Join-Path $WorkDir "keys/master-db.dpapi"
    if ($State.store_code -ne "master" -or $State.store_role -ne "master") {
        throw "Identidad de Blanco incorrecta. Solicite revisión de soporte."
    }
    if (-not $Migrator -or -not (Test-Path -LiteralPath $Migrator -PathType Leaf)) {
        throw "Falta fdb-migrator.exe del kit autorizado."
    }
    if (-not $State.approval_manifest_sha256 -or -not (Test-Path -LiteralPath $approval -PathType Leaf) -or
        (Get-FileSha256Lower -Path $approval) -ne $State.approval_manifest_sha256) {
        throw "La aprobación original falta o cambió. Recupere el plan aprobado con soporte."
    }
    try {
        $approved = Get-Content -LiteralPath $approval -Raw -Encoding UTF8 | ConvertFrom-Json
        $digest = [string]$approved.plan_snapshot_sha256
        if ($approved.no_post_freeze_sales_confirmed -ne $true -or $digest -notmatch '^[a-f0-9]{64}$') { throw }
    } catch {
        throw "La aprobación del plan no contiene el cierre y la huella requeridos."
    }
    if ($State.journal.plan_snapshot_sha256 -and $State.journal.plan_snapshot_sha256 -ne $digest) {
        throw "El plan aprobado difiere del registro local."
    }
    if ($State.master_url -notmatch '^https?://[a-zA-Z0-9.-]+(:[0-9]+)?/?$') {
        throw "Verifique la dirección original del servidor de Blanco con soporte."
    }
    try {
        $url = Read-ProtectedMasterDbUrl -SecretFile $secret
    } catch {
        throw "No se pudo leer la credencial protegida de PostgreSQL. Verifique permisos con soporte."
    }
    $mode = if ($RestoreExports) { "--recover-exports" } else { "--verify-import" }
    try {
        $previousErrorAction = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        $output = $url | & $Migrator apply $mode --catalog-cleanup --plan $plan --approval-manifest $approval --postgres-url-stdin --server-url $State.master_url --export-sqlite-dir $seeds 2>&1
        $exitCode = $LASTEXITCODE
    } catch {
        throw "No se pudo consultar el comprobante de PostgreSQL. Verifique acceso y versión del migrador."
    } finally {
        $ErrorActionPreference = $previousErrorAction
        $url = $null
    }
    $json = $output | Out-String
    if ($exitCode -ne 0) {
        $category = switch -Regex ($json) {
            'receipt conflict' { "comprobante de migración"; break }
            'database conflict' { "identidad de PostgreSQL"; break }
            'seed conflict' { "integridad SQLite"; break }
            'credential conflict' { "credencial de tienda"; break }
            'baseline conflict' { "filas originales de venta"; break }
            'missing legacy evidence' { "evidencia incompleta del corte anterior"; break }
            default { "conexión, plan o comprobante de PostgreSQL" }
        }
        throw "Verificación fallida ($category). Conserve el plan, las bases y las credenciales para soporte."
    }
    try {
        $proof = $json | ConvertFrom-Json
        if ($proof.committed -isnot [bool] -or -not $proof.committed -or $proof.plan_snapshot_sha256 -ne $digest -or
            $proof.stores.Count -ne 3 -or ($State.journal.migration_id -and $State.journal.migration_id -ne $proof.migration_id)) {
            throw
        }
        $exports = [ordered]@{}
        foreach ($store in $proof.stores) {
            if (@("master","store2","store3") -notcontains $store.code -or $exports.Contains($store.code) -or
                -not $store.store_id -or $store.seed -isnot [bool] -or $store.credential -isnot [bool]) { throw }
            $exports[$store.code] = [ordered]@{
                store_id = [string]$store.store_id
                seed = $store.seed
                credential = $store.credential
            }
        }
        return [ordered]@{
            database = "committed"
            migration_id = [string]$proof.migration_id
            plan_snapshot_sha256 = $digest
            exports = $exports
        }
    } catch {
        throw "El comprobante de PostgreSQL no coincide con el plan de las tres tiendas. Consulte a soporte."
    }
}

function Save-ImportCheckpoint {
    param([string]$WorkDir, $State, $Evidence)
    foreach ($field in @("database","migration_id","plan_snapshot_sha256","exports")) {
        $State.journal.$field = $Evidence.$field
    }
    $State.apply_state = "completed"
    $State.stage = "database_committed"
    $State.last_verified_at = Get-CutoverUtcNowIso
    $State.last_verified_summary = "Importación de PostgreSQL confirmada para las tres tiendas."
    Write-CutoverState -WorkDir $WorkDir -State $State | Out-Null
}

function Enter-CutoverWriter {
    param([string]$WorkDir)
    $dir = Join-Path $WorkDir "state"
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    try {
        return [IO.File]::Open((Join-Path $dir "migration.lock"), 'OpenOrCreate', 'ReadWrite', 'None')
    } catch {
        throw "No se pudo bloquear el corte. Revise permisos y cierre otras sesiones de configuración."
    }
}

function Assert-CutoverAdministrator {
    if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
        $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
        if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw "Ejecute como Administrador para configurar Blanco."
        }
    }
}

function Write-CutoverState {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$WorkDir,
        [Parameter(Mandatory = $true)]
        $State,
        [string[]]$SecretValues = @()
    )

    $ownWriter = $null
    $held = Get-Variable -Name migrationWriter -ValueOnly -ErrorAction SilentlyContinue
    if ($null -eq $held -or $held.Name -ne [IO.Path]::GetFullPath((Join-Path $WorkDir "state/migration.lock"))) {
        $ownWriter = Enter-CutoverWriter -WorkDir $WorkDir
    }
    try {
        $normalized = ConvertTo-NormalizedCutoverState -Raw $State
        $statePath = Get-CutoverStatePath -WorkDir $WorkDir
        $prior = Read-CutoverState -WorkDir $WorkDir
        if ($prior.revision -ne $normalized.revision) {
            throw "El estado cambió en otra sesión. Vuelva a consultar el diagnóstico."
        }
        $normalized.revision = [Guid]::NewGuid().ToString("N")
        $normalized.updated_at = [DateTime]::UtcNow.ToString("o")
        $json = $normalized | ConvertTo-Json -Depth 8
        Write-AtomicUtf8File -Path $statePath -Content $json -Context "cutover-state.json" -SecretValues $SecretValues
        $State.revision = $normalized.revision
        $State.updated_at = $normalized.updated_at
        return $statePath
    } finally {
        if ($null -ne $ownWriter) { $ownWriter.Dispose() }
    }
}

function Redact-SecretText {
    [CmdletBinding()]
    param(
        [AllowEmptyString()]
        [string]$Text = "",
        [string[]]$SecretValues = @()
    )

    if ([string]::IsNullOrEmpty($Text)) {
        return ""
    }

    $result = $Text
    $result = [regex]::Replace($result, '(?i)postgres(?:ql)?://[^ \r\n"'']+', '[REDACTED_DB_URL]')
    $result = [regex]::Replace($result, '(?i)\bPGPASSWORD\s*=\s*("[^"]*"|''[^'']*''|[^\s;&]+)', 'PGPASSWORD=[REDACTED]')
    $result = [regex]::Replace($result, '(?i)\bADMIN_TOKEN\s*=\s*("[^"]*"|''[^'']*''|[^\s;&]+)', 'ADMIN_TOKEN=[REDACTED]')
    $result = [regex]::Replace($result, '(?i)(bearer_token|sync_token)(\s*[:=]\s*["'']?)([^"'',\s}]+)', '${1}${2}[REDACTED]')
    $result = [regex]::Replace($result, '(?i)\b(Authorization\s*:\s*Bearer\s+)([^\r\n"'',\s}]+)', '${1}[REDACTED]')
    $result = [regex]::Replace($result, '(?i)\b((?:admin_|api_|auth_|access_|bearer_|sync_)?token|(?:pg_|db_|master_)?password|(?:age_|private_|secret_)?key|secret)(\s*[:=]\s*["'']?)([^"'',\s};&]+)', '${1}${2}[REDACTED]')
    $result = [regex]::Replace($result, 'AGE-SECRET-KEY-[A-Z0-9]+', '[REDACTED_AGE_KEY]')

    foreach ($secret in $SecretValues) {
        if (-not [string]::IsNullOrWhiteSpace($secret) -and $secret.Length -ge 4) {
            $result = [regex]::Replace($result, [regex]::Escape($secret), '[REDACTED]')
        }
    }

    return $result
}

function Assert-NoSecretLeak {
    [CmdletBinding()]
    param(
        [AllowEmptyString()]
        [string]$Text = "",
        [string]$Context = "output",
        [string[]]$SecretValues = @()
    )

    if ([string]::IsNullOrEmpty($Text)) {
        return
    }

    $checks = @(
        @{ Name = "postgres_url"; Pattern = '(?i)postgres(?:ql)?://[^ \r\n"'']+' },
        @{ Name = "pgpassword"; Pattern = '(?i)\bPGPASSWORD\s*=\s*(?!\[REDACTED\])("[^"]+"|''[^'']+''|[^\s;&]+)' },
        @{ Name = "admin_token"; Pattern = '(?i)\bADMIN_TOKEN\s*=\s*(?!\[REDACTED\])("[^"]+"|''[^'']+''|[^\s;&]+)' },
        @{ Name = "bearer_or_sync_token"; Pattern = '(?i)(bearer_token|sync_token)\s*[:=]\s*["'']?(?!\[REDACTED\])(?!""|'''')([^"'',\s}]+)' },
        @{ Name = "age_secret_key"; Pattern = 'AGE-SECRET-KEY-[A-Z0-9]+' }
    )

    foreach ($check in $checks) {
        if ([regex]::IsMatch($Text, $check.Pattern)) {
            throw "Se bloqueó una posible fuga de secreto ($($check.Name)) en '$Context'."
        }
    }

    foreach ($secret in $SecretValues) {
        if (-not [string]::IsNullOrWhiteSpace($secret) -and $secret.Length -ge 4) {
            if ($Text.IndexOf($secret, [System.StringComparison]::Ordinal) -ge 0) {
                throw "Se bloqueó una posible fuga de secreto (explicit_secret) en '$Context'."
            }
        }
    }
}

function Get-FileSha256Lower {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "No se encontró el archivo para calcular SHA-256: '$Path'"
    }
    if (Get-Command Get-FileHash -ErrorAction SilentlyContinue) {
        return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $hash = $sha.ComputeHash($stream)
        return ([BitConverter]::ToString($hash) -replace '-', '').ToLowerInvariant()
    } finally {
        $stream.Dispose()
        $sha.Dispose()
    }
}

function Resolve-ProductionKitRoot {
    [CmdletBinding()]
    param(
        [string]$ScriptDir = "",
        [string]$ExplicitKitRoot = ""
    )

    if (-not [string]::IsNullOrWhiteSpace($ExplicitKitRoot)) {
        return $ExplicitKitRoot
    }
    if ([string]::IsNullOrWhiteSpace($ScriptDir)) {
        $ScriptDir = $PSScriptRoot
    }
    $parent = Split-Path -Parent $ScriptDir
    if (-not [string]::IsNullOrWhiteSpace($parent) -and ((Split-Path -Leaf $parent) -ieq "tools")) {
        $grandParent = Split-Path -Parent $parent
        if (-not [string]::IsNullOrWhiteSpace($grandParent)) {
            return $grandParent
        }
    }
    return $ScriptDir
}

function Get-KitIdentity {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$KitRoot
    )

    $commitSha = ""
    $tag = ""
    $kitSha256 = ""
    $version = ""
    $metadataPresent = $false
    $buildInfoPresent = $false
    $shaSumsPresent = $false

    if (-not [string]::IsNullOrWhiteSpace($KitRoot) -and (Test-Path -LiteralPath $KitRoot -PathType Container)) {
        $metaPath = Join-Path $KitRoot "kit-metadata.json"
        if (Test-Path -LiteralPath $metaPath -PathType Leaf) {
            $metadataPresent = $true
            try {
                $meta = Get-Content -LiteralPath $metaPath -Raw -Encoding UTF8 | ConvertFrom-Json
                $commitSha = [string](Get-ObjectPropertyValue -Object $meta -Name "commit_sha" -Default $commitSha)
                if ([string]::IsNullOrWhiteSpace($commitSha)) {
                    $commitSha = [string](Get-ObjectPropertyValue -Object $meta -Name "kit_commit_sha" -Default "")
                }
                if ([string]::IsNullOrWhiteSpace($commitSha)) {
                    $commitSha = [string](Get-ObjectPropertyValue -Object $meta -Name "commit" -Default "")
                }
                $tag = [string](Get-ObjectPropertyValue -Object $meta -Name "tag" -Default $tag)
                if ([string]::IsNullOrWhiteSpace($tag)) {
                    $tag = [string](Get-ObjectPropertyValue -Object $meta -Name "kit_tag" -Default "")
                }
                $kitSha256 = [string](Get-ObjectPropertyValue -Object $meta -Name "kit_sha256" -Default $kitSha256)
                if ([string]::IsNullOrWhiteSpace($kitSha256)) {
                    $kitSha256 = [string](Get-ObjectPropertyValue -Object $meta -Name "sha256" -Default "")
                }
                $version = [string](Get-ObjectPropertyValue -Object $meta -Name "version" -Default "")
            } catch {}
        }

        $parentDir = Split-Path -Parent $KitRoot
        $buildInfoCandidates = @((Join-Path $KitRoot "build-info.json"))
        if (-not [string]::IsNullOrWhiteSpace($parentDir)) {
            $buildInfoCandidates += (Join-Path $parentDir "build-info.json")
        }
        foreach ($biPath in $buildInfoCandidates) {
            if (Test-Path -LiteralPath $biPath -PathType Leaf) {
                $buildInfoPresent = $true
                try {
                    $bi = Get-Content -LiteralPath $biPath -Raw -Encoding UTF8 | ConvertFrom-Json
                    if ([string]::IsNullOrWhiteSpace($commitSha)) {
                        $commitSha = [string](Get-ObjectPropertyValue -Object $bi -Name "commit_sha" -Default "")
                        if ([string]::IsNullOrWhiteSpace($commitSha)) {
                            $commitSha = [string](Get-ObjectPropertyValue -Object $bi -Name "commit" -Default "")
                        }
                    }
                    if ([string]::IsNullOrWhiteSpace($tag)) {
                        $tag = [string](Get-ObjectPropertyValue -Object $bi -Name "tag" -Default "")
                        if ([string]::IsNullOrWhiteSpace($tag)) {
                            $tag = [string](Get-ObjectPropertyValue -Object $bi -Name "release_tag" -Default "")
                        }
                    }
                    if ([string]::IsNullOrWhiteSpace($kitSha256)) {
                        $kitSha256 = [string](Get-ObjectPropertyValue -Object $bi -Name "production_kit_sha256" -Default "")
                    }
                    if ([string]::IsNullOrWhiteSpace($version)) {
                        $version = [string](Get-ObjectPropertyValue -Object $bi -Name "version" -Default "")
                    }
                } catch {}
                break
            }
        }

        $shaCandidates = @((Join-Path $KitRoot "SHA256SUMS.txt"))
        if (-not [string]::IsNullOrWhiteSpace($parentDir)) {
            $shaCandidates += (Join-Path $parentDir "SHA256SUMS.txt")
        }
        foreach ($sumPath in $shaCandidates) {
            if (Test-Path -LiteralPath $sumPath -PathType Leaf) {
                $shaSumsPresent = $true
                if ([string]::IsNullOrWhiteSpace($kitSha256)) {
                    try {
                        $lines = Get-Content -LiteralPath $sumPath -Encoding UTF8
                        foreach ($line in $lines) {
                            if ($line -match '^\s*([0-9a-fA-F]{64})\s+\*?POS-Production-Kit\.zip\s*$') {
                                $kitSha256 = $Matches[1].ToLowerInvariant()
                                break
                            }
                        }
                    } catch {}
                }
                break
            }
        }
    }

    return [PSCustomObject][ordered]@{
        kit_root           = $KitRoot
        kit_commit_sha     = $commitSha
        kit_tag            = $tag
        kit_sha256         = $kitSha256.ToLowerInvariant()
        version            = $version
        metadata_present   = $metadataPresent
        build_info_present = $buildInfoPresent
        sha256sums_present = $shaSumsPresent
    }
}

function Parse-PostgresUrl {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$Url
    )

    if ([string]::IsNullOrWhiteSpace($Url)) {
        throw "La URL de PostgreSQL está vacía."
    }
    $trimmed = $Url.Trim()
    if ($trimmed -notmatch '^(?i)postgres(?:ql)?://') {
        throw "La URL de PostgreSQL debe iniciar con postgres:// o postgresql://."
    }

    $uri = $null
    try {
        $uri = New-Object System.Uri($trimmed)
    } catch {
        throw "Formato de URL de PostgreSQL inválido."
    }

    $dbHost = $uri.Host
    if ([string]::IsNullOrWhiteSpace($dbHost)) {
        throw "La URL de PostgreSQL no especifica host."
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

function Set-PgEnvVars {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [hashtable]$Parsed
    )

    $names = @("PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGDATABASE", "PGSSLMODE")
    $previous = @{}
    foreach ($name in $names) {
        $existing = [Environment]::GetEnvironmentVariable($name, "Process")
        $previous[$name] = $existing
    }

    [Environment]::SetEnvironmentVariable("PGHOST", [string]$Parsed.Host, "Process")
    [Environment]::SetEnvironmentVariable("PGPORT", [string]$Parsed.Port, "Process")
    if (-not [string]::IsNullOrEmpty([string]$Parsed.User)) {
        [Environment]::SetEnvironmentVariable("PGUSER", [string]$Parsed.User, "Process")
    } else {
        [Environment]::SetEnvironmentVariable("PGUSER", $null, "Process")
    }
    if (-not [string]::IsNullOrEmpty([string]$Parsed.Password)) {
        [Environment]::SetEnvironmentVariable("PGPASSWORD", [string]$Parsed.Password, "Process")
    } else {
        [Environment]::SetEnvironmentVariable("PGPASSWORD", $null, "Process")
    }
    if (-not [string]::IsNullOrEmpty([string]$Parsed.Database)) {
        [Environment]::SetEnvironmentVariable("PGDATABASE", [string]$Parsed.Database, "Process")
    } else {
        [Environment]::SetEnvironmentVariable("PGDATABASE", $null, "Process")
    }
    if (-not [string]::IsNullOrEmpty([string]$Parsed.SslMode)) {
        [Environment]::SetEnvironmentVariable("PGSSLMODE", [string]$Parsed.SslMode, "Process")
    } else {
        [Environment]::SetEnvironmentVariable("PGSSLMODE", $null, "Process")
    }

    return $previous
}

function Clear-PgEnvVars {
    [CmdletBinding()]
    param(
        [hashtable]$Previous = $null
    )

    $names = @("PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGDATABASE", "PGSSLMODE")
    foreach ($name in $names) {
        if ($null -ne $Previous -and $Previous.ContainsKey($name)) {
            [Environment]::SetEnvironmentVariable($name, $Previous[$name], "Process")
        } else {
            [Environment]::SetEnvironmentVariable($name, $null, "Process")
        }
    }
}

function Write-RedactedLog {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$WorkDir,
        [Parameter(Mandatory = $true)]
        [string]$Message,
        [ValidateSet("INFO", "WARN", "ERROR")]
        [string]$Level = "INFO",
        [string[]]$SecretValues = @()
    )

    $logsDir = Join-Path $WorkDir "logs"
    if (-not (Test-Path -LiteralPath $logsDir -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $logsDir | Out-Null
    }
    $logPath = Join-Path $logsDir "cutover.log"
    $safe = Redact-SecretText -Text $Message -SecretValues $SecretValues
    $line = "[{0}] [{1}] {2}{3}" -f (Get-CutoverUtcNowIso), $Level, $safe, [Environment]::NewLine
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::AppendAllText($logPath, $line, $utf8NoBom)
    return $logPath
}

function Get-Firebird13Files {
    return @(
        "fbembed.dll",
        "fbclient.dll",
        "gbak.exe",
        "isql.exe",
        "icudt30.dll",
        "icuin30.dll",
        "icuuc30.dll",
        "ib_util.dll",
        "firebird.msg",
        "msvcr80.dll",
        "msvcp80.dll",
        "Microsoft.VC80.CRT.manifest",
        "intl\fbintl.dll"
    )
}

function Get-ApprovedOfflineInstallerCatalog {
    return @(
        [PSCustomObject][ordered]@{
            tool             = "tailscale"
            label_es         = "Tailscale (red privada VPN)"
            patterns         = @("tailscale-setup*.exe", "tailscale*.msi")
            suggested_file   = "tailscale-setup-*.exe"
            winget_id        = "Tailscale.Tailscale"
            roles            = @("master", "satellite")
        },
        [PSCustomObject][ordered]@{
            tool             = "postgresql"
            label_es         = "PostgreSQL 18 o 16 (psql, pg_dump, pg_restore)"
            patterns         = @("postgresql-18*windows-x64*.exe", "postgresql-16*windows-x64*.exe", "postgresql-*windows-x64*.exe")
            suggested_file   = "postgresql-18.*-windows-x64.exe"
            winget_id        = "PostgreSQL.PostgreSQL.18"
            roles            = @("master")
        },
        [PSCustomObject][ordered]@{
            tool             = "zstd"
            label_es         = "zstd (compresión de respaldos)"
            patterns         = @("zstd*win64*.zip", "zstd*.exe")
            suggested_file   = "zstd-*-win64.zip"
            winget_id        = "Facebook.Zstandard"
            roles            = @("master")
        },
        [PSCustomObject][ordered]@{
            tool             = "age"
            label_es         = "age y age-keygen (cifrado de respaldos)"
            patterns         = @("age*windows-amd64*.zip", "age*.exe")
            suggested_file   = "age-*-windows-amd64.zip"
            winget_id        = "FiloSottile.age"
            roles            = @("master")
        }
    )
}

function Get-OfflineInstallers {
    [CmdletBinding()]
    param(
        [string]$KitRoot = "",
        [string]$OfflineInstallersDir = "",
        [string[]]$MissingTools = @()
    )

    $searchDirs = @()
    if (-not [string]::IsNullOrWhiteSpace($OfflineInstallersDir)) {
        $searchDirs += $OfflineInstallersDir
    }
    if (-not [string]::IsNullOrWhiteSpace($KitRoot)) {
        $searchDirs += (Join-Path $KitRoot "offline-installers")
        $searchDirs += (Join-Path $KitRoot "installers-offline")
        $parent = Split-Path -Parent $KitRoot
        if (-not [string]::IsNullOrWhiteSpace($parent)) {
            $searchDirs += (Join-Path $parent "offline-installers")
        }
    }
    $searchDirs = @($searchDirs | Select-Object -Unique)

    $catalog = Get-ApprovedOfflineInstallerCatalog
    $results = @()
    foreach ($entry in $catalog) {
        if ($MissingTools.Count -gt 0 -and ($MissingTools -notcontains $entry.tool)) {
            continue
        }
        $foundPath = ""
        foreach ($dir in $searchDirs) {
            if (-not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
            foreach ($pattern in $entry.patterns) {
                $hit = Get-ChildItem -LiteralPath $dir -Filter $pattern -File -ErrorAction SilentlyContinue |
                    Sort-Object Name -Descending |
                    Select-Object -First 1
                if ($null -ne $hit) {
                    $foundPath = $hit.FullName
                    break
                }
            }
            if (-not [string]::IsNullOrWhiteSpace($foundPath)) { break }
        }
        $results += [PSCustomObject][ordered]@{
            tool           = $entry.tool
            label_es       = $entry.label_es
            suggested_file = $entry.suggested_file
            winget_id      = $entry.winget_id
            found          = (-not [string]::IsNullOrWhiteSpace($foundPath))
            path           = $foundPath
        }
    }
    return $results
}

function Add-PosCutoverToolPaths {
    [CmdletBinding()]
    param(
        [string]$WorkDir = "C:\POS"
    )

    $candidates = @(
        "C:\POS\tools\bin",
        (Join-Path (Join-Path $WorkDir "tools") "bin"),
        (Join-Path $WorkDir "tools"),
        "C:\POS\tools",
        "C:\Program Files\PostgreSQL\18\bin",
        "C:\Program Files\Tailscale"
    )
    foreach ($pgRoot in @("C:\Program Files\PostgreSQL", "C:\Program Files (x86)\PostgreSQL")) {
        if (Test-Path -LiteralPath $pgRoot -PathType Container) {
            Get-ChildItem -LiteralPath $pgRoot -Directory -ErrorAction SilentlyContinue |
                Sort-Object -Property @{ Expression = { $v = 0; if ([int]::TryParse($_.Name, [ref]$v)) { $v } else { -1 } }; Descending = $true }, @{ Expression = { $_.Name }; Descending = $true } |
                ForEach-Object { $candidates += (Join-Path $_.FullName "bin") }
        }
    }
    $wingetRoots = @()
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $localWinget = Join-Path (Join-Path $env:LOCALAPPDATA "Microsoft") "WinGet"
        $wingetRoots += (Join-Path $localWinget "Links")
        $wingetRoots += (Join-Path $localWinget "Packages")
    }
    if (-not [string]::IsNullOrWhiteSpace($env:ProgramData)) {
        $progWinget = Join-Path (Join-Path $env:ProgramData "Microsoft") "WinGet"
        $wingetRoots += (Join-Path $progWinget "Packages")
    }
    foreach ($root in $wingetRoots) {
        if (-not (Test-Path -LiteralPath $root -PathType Container)) { continue }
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

function Resolve-PsqlExecutable {
    [CmdletBinding()]
    param()

    $cmd = Get-Command psql.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -ne $cmd -and -not [string]::IsNullOrWhiteSpace($cmd.Source) -and (Test-Path -LiteralPath $cmd.Source -PathType Leaf)) {
        return $cmd.Source
    }
    $candidates = @("C:\Program Files\PostgreSQL\18\bin")
    foreach ($pgRoot in @("C:\Program Files\PostgreSQL", "C:\Program Files (x86)\PostgreSQL")) {
        if (Test-Path -LiteralPath $pgRoot -PathType Container) {
            Get-ChildItem -LiteralPath $pgRoot -Directory -ErrorAction SilentlyContinue |
                Sort-Object -Property @{ Expression = { $v = 0; if ([int]::TryParse($_.Name, [ref]$v)) { $v } else { -1 } }; Descending = $true }, @{ Expression = { $_.Name }; Descending = $true } |
                ForEach-Object { $candidates += (Join-Path $_.FullName "bin") }
        }
    }
    foreach ($dir in ($candidates | Select-Object -Unique)) {
        $exe = Join-Path $dir "psql.exe"
        if (Test-Path -LiteralPath $exe -PathType Leaf) {
            return $exe
        }
    }
    return ""
}

function Set-PosToolsBinAcl {
    [CmdletBinding()]
    param(
        [string]$Path = "C:\POS\tools\bin"
    )

    $parent = Split-Path -Parent $Path
    if (-not [string]::IsNullOrWhiteSpace($parent)) {
        if (Test-Path -LiteralPath $parent) {
            if (([System.IO.File]::GetAttributes($parent) -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Ruta de herramientas insegura (punto de reanálisis): $parent"
            }
        } else {
            New-Item -ItemType Directory -Force -Path $parent | Out-Null
        }
    }

    if (Test-Path -LiteralPath $Path) {
        if (([System.IO.File]::GetAttributes($Path) -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "Ruta de herramientas insegura (punto de reanálisis): $Path"
        }
        if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
            throw "La ruta de herramientas no es un directorio: $Path"
        }
    } else {
        New-Item -ItemType Directory -Force -Path $Path | Out-Null
    }

    if (([System.IO.File]::GetAttributes($Path) -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Ruta de herramientas insegura (punto de reanálisis): $Path"
    }

    $acl = New-Object System.Security.AccessControl.DirectorySecurity
    $acl.SetAccessRuleProtection($true, $false)
    $systemSid = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-18")
    $adminsSid = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-32-544")
    $usersSid = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-32-545")
    $inherit = [System.Security.AccessControl.InheritanceFlags]"ContainerInherit,ObjectInherit"
    $prop = [System.Security.AccessControl.PropagationFlags]::None
    $allow = [System.Security.AccessControl.AccessControlType]::Allow

    $acl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($systemSid, [System.Security.AccessControl.FileSystemRights]::FullControl, $inherit, $prop, $allow)))
    $acl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($adminsSid, [System.Security.AccessControl.FileSystemRights]::FullControl, $inherit, $prop, $allow)))
    $acl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($usersSid, [System.Security.AccessControl.FileSystemRights]::ReadAndExecute, $inherit, $prop, $allow)))
    $acl.SetOwner($adminsSid)
    Set-Acl -LiteralPath $Path -AclObject $acl
    return $Path
}

function New-PosManagedDatabasePassword {
    [CmdletBinding()]
    param(
        [int]$Length = 32
    )

    if ($Length -lt 16) { $Length = 16 }
    $alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789"
    $maxByte = [int]([Math]::Floor(256 / $alphabet.Length) * $alphabet.Length)
    $rng = New-Object System.Security.Cryptography.RNGCryptoServiceProvider
    try {
        $chars = New-Object System.Collections.Generic.List[char]
        $buf = New-Object byte[] 64
        while ($chars.Count -lt $Length) {
            $rng.GetBytes($buf)
            foreach ($b in $buf) {
                if ([int]$b -lt $maxByte) {
                    $chars.Add($alphabet[[int]$b % $alphabet.Length])
                    if ($chars.Count -ge $Length) { break }
                }
            }
        }
        return (-join $chars.ToArray())
    } finally {
        $rng.Dispose()
    }
}

function Install-PosOfflineTool {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$Tool,
        [Parameter(Mandatory = $true)]
        [string]$InstallerPath,
        [string]$WorkDir = "C:\POS",
        [string]$SecretFile = ""
    )

    if (-not (Test-Path -LiteralPath $InstallerPath -PathType Leaf)) {
        throw "No se encontró el instalador offline para '$Tool': $InstallerPath"
    }

    if ([string]::IsNullOrWhiteSpace($SecretFile)) {
        $SecretFile = Join-Path (Join-Path $WorkDir "keys") "master-db.dpapi"
    }

    $toolLower = $Tool.Trim().ToLowerInvariant()
    $ext = [System.IO.Path]::GetExtension($InstallerPath).ToLowerInvariant()

    if ($toolLower -eq "zstd" -or $toolLower -eq "age") {
        $toolsBin = Set-PosToolsBinAcl -Path "C:\POS\tools\bin"
        $wanted = if ($toolLower -eq "zstd") { @("zstd.exe") } else { @("age.exe", "age-keygen.exe") }

        if ($ext -eq ".zip") {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $resolvedBin = [System.IO.Path]::GetFullPath($toolsBin).TrimEnd('\') + '\'
            $extracted = @{}
            $zip = [System.IO.Compression.ZipFile]::OpenRead($InstallerPath)
            try {
                foreach ($entry in $zip.Entries) {
                    $fullName = [string]$entry.FullName
                    $norm = $fullName -replace '\\', '/'
                    if ([string]::IsNullOrWhiteSpace($norm)) { continue }
                    if ($norm.StartsWith("/") -or $norm -match '^[A-Za-z]:' -or (($norm -split '/') -contains '..')) {
                        throw "Entrada ZIP insegura ('$fullName') en $InstallerPath."
                    }
                    if ([string]::IsNullOrEmpty($entry.Name)) { continue }
                    $entryLower = $entry.Name.ToLowerInvariant()
                    if ($wanted -contains $entryLower) {
                        $destPath = Join-Path $toolsBin $entryLower
                        $resolvedDest = [System.IO.Path]::GetFullPath($destPath)
                        if (-not $resolvedDest.StartsWith($resolvedBin, [System.StringComparison]::OrdinalIgnoreCase)) {
                            throw "Ruta de extracción insegura para '$entryLower'."
                        }
                        if ((Test-Path -LiteralPath $destPath) -and (([System.IO.File]::GetAttributes($destPath) -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)) {
                            throw "Archivo destino inseguro (punto de reanálisis): $destPath"
                        }
                        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destPath, $true)
                        $extracted[$entryLower] = $true
                    }
                }
            } finally {
                $zip.Dispose()
            }
            foreach ($req in $wanted) {
                if (-not $extracted.ContainsKey($req)) {
                    throw "El archivo ZIP '$InstallerPath' no contiene '$req'."
                }
            }
            Set-PosToolsBinAcl -Path $toolsBin | Out-Null
            return $toolsBin
        }

        if ($ext -eq ".exe") {
            if ($toolLower -eq "zstd") {
                $destPath = Join-Path $toolsBin "zstd.exe"
                if ((Test-Path -LiteralPath $destPath) -and (([System.IO.File]::GetAttributes($destPath) -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)) {
                    throw "Archivo destino inseguro (punto de reanálisis): $destPath"
                }
                Copy-Item -LiteralPath $InstallerPath -Destination $destPath -Force
                Set-PosToolsBinAcl -Path $toolsBin | Out-Null
                return $toolsBin
            }
            throw "Para age utilice el archivo ZIP oficial (age-*-windows-amd64.zip) que incluye age.exe y age-keygen.exe."
        }

        throw "Formato de instalador offline no admitido para '$Tool': $InstallerPath"
    }

    if ($toolLower -eq "tailscale") {
        if ($ext -eq ".msi") {
            $proc = Start-Process -FilePath "msiexec.exe" -ArgumentList @("/i", ('"' + $InstallerPath + '"'), "/qn", "/norestart") -Wait -PassThru
            if ($proc.ExitCode -ne 0 -and $proc.ExitCode -ne 3010) {
                throw "El instalador MSI de Tailscale falló (código $($proc.ExitCode))."
            }
            return $InstallerPath
        }
        if ($ext -eq ".exe") {
            $proc = Start-Process -FilePath $InstallerPath -ArgumentList @("/install", "/quiet", "/norestart") -Wait -PassThru
            if ($proc.ExitCode -ne 0 -and $proc.ExitCode -ne 3010) {
                throw "El instalador de Tailscale falló (código $($proc.ExitCode))."
            }
            return $InstallerPath
        }
        throw "Formato de instalador offline no admitido para Tailscale: $InstallerPath"
    }

    if ($toolLower -eq "postgresql") {
        if ($ext -ne ".exe") {
            throw "Formato de instalador offline no admitido para PostgreSQL: $InstallerPath"
        }

        $existingPgServices = @(Get-Service -ErrorAction SilentlyContinue | Where-Object { $_.Name -like "postgresql*" })
        $pgPortAlreadyOpen = $false
        $tcp = $null
        try {
            $tcp = New-Object System.Net.Sockets.TcpClient
            $iar = $tcp.BeginConnect("127.0.0.1", 5432, $null, $null)
            if ($iar.AsyncWaitHandle.WaitOne(800, $false)) {
                $tcp.EndConnect($iar)
                $pgPortAlreadyOpen = $true
            }
        } catch {} finally {
            if ($null -ne $tcp) { $tcp.Close() }
        }
        $hadExistingPg = ($existingPgServices.Count -gt 0 -or $pgPortAlreadyOpen)

        if ($hadExistingPg) {
            Add-PosCutoverToolPaths -WorkDir $WorkDir
            if (-not [string]::IsNullOrWhiteSpace((Resolve-PsqlExecutable))) {
                return $InstallerPath
            }
            throw "Ya existe una instancia o servicio de PostgreSQL en este equipo. Verifique la instalación existente sin sobrescribir la base."
        }

        $pgPass = New-PosManagedDatabasePassword
        $optDir = Join-Path ([System.IO.Path]::GetTempPath()) ("pos-pg-opt-" + [Guid]::NewGuid().ToString("N"))
        $optFile = Join-Path $optDir "pg-options.txt"
        try {
            $acl = New-Object System.Security.AccessControl.DirectorySecurity
            $acl.SetAccessRuleProtection($true, $false)
            $inherit = [System.Security.AccessControl.InheritanceFlags]"ContainerInherit,ObjectInherit"
            $prop = [System.Security.AccessControl.PropagationFlags]::None
            $allow = [System.Security.AccessControl.AccessControlType]::Allow
            foreach ($sidText in @("S-1-5-18", "S-1-5-32-544")) {
                $sid = New-Object System.Security.Principal.SecurityIdentifier($sidText)
                $acl.AddAccessRule((New-Object System.Security.AccessControl.FileSystemAccessRule($sid, [System.Security.AccessControl.FileSystemRights]::FullControl, $inherit, $prop, $allow)))
            }
            $acl.SetOwner((New-Object System.Security.Principal.SecurityIdentifier("S-1-5-32-544")))
            [System.IO.Directory]::CreateDirectory($optDir, $acl) | Out-Null
            Set-Acl -LiteralPath $optDir -AclObject $acl

            $optLines = @(
                "mode=unattended",
                "unattendedmodeui=none",
                "superpassword=$pgPass",
                "serverport=5432",
                "disable-components=pgAdmin,stackbuilder"
            )
            $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
            [System.IO.File]::WriteAllText($optFile, ($optLines -join "`r`n") + "`r`n", $utf8NoBom)

            $proc = Start-Process -FilePath $InstallerPath -ArgumentList @("--optionfile", ('"' + $optFile + '"')) -Wait -PassThru
            if ($proc.ExitCode -ne 0) {
                throw "El instalador desatendido de PostgreSQL falló (código $($proc.ExitCode))."
            }
        } finally {
            if (Test-Path -LiteralPath $optFile -PathType Leaf) {
                try { [System.IO.File]::WriteAllBytes($optFile, (New-Object byte[] 64)) } catch {}
                Remove-Item -LiteralPath $optFile -Force -ErrorAction SilentlyContinue
            }
            if (Test-Path -LiteralPath $optDir -PathType Container) {
                Remove-Item -LiteralPath $optDir -Recurse -Force -ErrorAction SilentlyContinue
            }
        }

        Add-PosCutoverToolPaths -WorkDir $WorkDir
        $psqlExe = Resolve-PsqlExecutable
        if ([string]::IsNullOrWhiteSpace($psqlExe)) {
            throw "PostgreSQL finalizó pero no se encontró psql.exe."
        }

        $dbUrl = "postgresql://postgres:{0}@127.0.0.1:5432/pos_master" -f [System.Uri]::EscapeDataString($pgPass)
        $loginState = "DB_UNAVAILABLE"
        for ($attempt = 0; $attempt -lt 10; $attempt++) {
            $loginState = Test-PosDatabaseLogin -Url $dbUrl
            if ($loginState -eq "OK" -or $loginState -eq "DB_MISSING") { break }
            Start-Sleep -Seconds 2
        }

        if ($loginState -eq "DB_MISSING") {
            $target = Parse-PostgresUrl -Url $dbUrl
            $target.Database = "postgres"
            $before = Set-PgEnvVars -Parsed $target
            $prevTimeout = $env:PGCONNECT_TIMEOUT
            $prevLocale = $env:LC_ALL
            $prevEap = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            try {
                $env:PGCONNECT_TIMEOUT = '5'
                $env:LC_ALL = 'C'
                'CREATE DATABASE "pos_master";' | & $psqlExe -w -X -q -v ON_ERROR_STOP=1 2>$null | Out-Null
                if ($LASTEXITCODE -ne 0) {
                    throw "No se pudo crear la base inicial pos_master."
                }
            } finally {
                $ErrorActionPreference = $prevEap
                Clear-PgEnvVars -Previous $before
                $env:PGCONNECT_TIMEOUT = $prevTimeout
                $env:LC_ALL = $prevLocale
            }
            $loginState = Test-PosDatabaseLogin -Url $dbUrl
        }

        if ($loginState -ne "OK") {
            throw "PostgreSQL se instaló pero no se pudo validar pos_master ($loginState)."
        }

        if (-not (Get-Command Save-ProtectedMasterDbUrl -ErrorAction SilentlyContinue)) {
            $secretStorePath = Join-Path $PSScriptRoot "secret-store.ps1"
            if (Test-Path -LiteralPath $secretStorePath -PathType Leaf) {
                . $secretStorePath
            }
        }
        if (Get-Command Save-ProtectedMasterDbUrl -ErrorAction SilentlyContinue) {
            Save-ProtectedMasterDbUrl -SecretFile $SecretFile -DatabaseUrl $dbUrl | Out-Null
        }
        return $InstallerPath
    }

    throw "Herramienta offline desconocida: $Tool"
}

function Read-PosDatabaseUrl {
    Write-Host "PostgreSQL local 127.0.0.1:5432/pos_master. No use la dirección de sincronización Tailscale."
    $values = @()
    foreach ($pair in @("Servidor|127.0.0.1","Puerto|5432","Usuario|postgres","Base|pos_master")) {
        $label, $default = $pair.Split('|')
        $value = Read-Host "$label [$default]"
        if ($null -eq $value) { $value = "" }
        if ($value -match '[\x00-\x1f\x7f]') { throw "DB_INPUT: Hay caracteres de control." }
        $value = $value.Trim()
        if (-not $value) { $value = $default }
        $values += $value
    }
    $server, $port, $user, $db = $values
    if ($server -notmatch '^[a-zA-Z0-9.-]+$' -or $port -notmatch '^\d{1,5}$' -or [int]$port -lt 1 -or [int]$port -gt 65535 -or
        $db -notmatch '^[A-Za-z_][A-Za-z0-9_-]*$' -or [string]::IsNullOrWhiteSpace($user)) { throw "DB_INPUT: Revise servidor, puerto, usuario y base." }
    $secure = Read-Host "Contraseña (clic derecho para pegar en PowerShell 5.1, vacía para cancelar)" -AsSecureString
    if ($null -eq $secure) { throw "DB_INPUT: Entrada vacía o caracteres de control." }
    $pass = [Net.NetworkCredential]::new("", $secure).Password
    if ([string]::IsNullOrEmpty($pass) -or $pass -match '[\x00-\x1f\x7f]') { throw "DB_INPUT: Entrada vacía o caracteres de control." }
    if ($pass -match '[<>]' -and (Read-Host "¿La contraseña contiene literalmente < o >? [S/N]") -ine "S") { throw "Cancelado." }
    return ("postgresql://{0}:{1}@{2}:{3}/{4}" -f [Uri]::EscapeDataString($user), [Uri]::EscapeDataString($pass), $server, $port, [Uri]::EscapeDataString($db))
}

function Test-PosDatabaseLogin {
    param([string]$Url)
    $parsed = Parse-PostgresUrl -Url $Url
    if (-not $parsed.Database -or -not $parsed.User -or -not $parsed.Password -or
        $parsed.Database -match '[=\x00-\x1f]' -or $parsed.Password -match '[\x00-\x1f\x7f]') { throw "DB_INPUT: Verifique la credencial." }
    $psqlExe = Resolve-PsqlExecutable
    if ([string]::IsNullOrWhiteSpace($psqlExe)) { throw "DB_TOOLS: Instale psql." }
    $prev = Set-PgEnvVars -Parsed $parsed
    $timeout = $env:PGCONNECT_TIMEOUT
    $locale = $env:LC_ALL
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $env:PGCONNECT_TIMEOUT = '5'
        $env:LC_ALL = 'C'
        $lines = & $psqlExe -w -X -qAt -v ON_ERROR_STOP=1 -c 'SELECT current_database()' 2>&1
        $trimmedLines = @($lines | ForEach-Object { ([string]$_).Trim() })
        if ($LASTEXITCODE -eq 0 -and ($trimmedLines -ccontains $parsed.Database)) { return "OK" }
        $message = $lines | Out-String
        if ($message -match 'authentication failed|no password supplied|role .* does not exist|rol .* no existe|autenticaci.n|contrase.a') { return "DB_AUTH" }
        if ($message -match 'database .* does not exist|base de datos .* no existe') { return "DB_MISSING" }
        return "DB_UNAVAILABLE"
    } finally {
        $ErrorActionPreference = $prevEap
        Clear-PgEnvVars -Previous $prev
        $env:PGCONNECT_TIMEOUT = $timeout
        $env:LC_ALL = $locale
    }
}

function Resolve-PosDatabaseLogin {
    param([string]$SecretFile, [string]$ExplicitUrl, [switch]$ResetDbUrl, [switch]$NoPrompt )
    $cached = -not $ResetDbUrl -and -not $ExplicitUrl -and (Test-ProtectedMasterDbUrl -SecretFile $SecretFile)
    $candidate = $ExplicitUrl
    if ($cached) { $candidate = Read-ProtectedMasterDbUrl -SecretFile $SecretFile }
    while ($true) {
        if (-not $candidate) {
            if ($NoPrompt) { throw "DB_REQUIRED: Falta la credencial protegida." }
            $candidate = Read-PosDatabaseUrl
        }
        $category = Test-PosDatabaseLogin -Url $candidate
        if ($category -eq "DB_MISSING" -and -not $NoPrompt) {
            $target = Parse-PostgresUrl -Url $candidate
            $name = $target.Database
            if ($name -cnotmatch '^[a-zA-Z_][a-zA-Z0-9_-]{0,62}$') { throw "DB_INPUT: Nombre de base no admitido." }
            if ((Read-Host "No existe $name en $($target.Host). ¿Crear esta base vacía? [S/N]") -ine "S") {
                throw "Cancelado. La credencial anterior se conserva."
            }
            $psqlExe = Resolve-PsqlExecutable
            if ([string]::IsNullOrWhiteSpace($psqlExe)) { throw "DB_TOOLS: Instale psql." }
            $target.Database = "postgres"
            $before = Set-PgEnvVars -Parsed $target
            $prevTimeout = $env:PGCONNECT_TIMEOUT
            $prevLocale = $env:LC_ALL
            $prevEap = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            try {
                $env:PGCONNECT_TIMEOUT = '5'
                $env:LC_ALL = 'C'
                $query = 'CREATE DATABASE "' + $name + '";'
                $query | & $psqlExe -w -X -q -v ON_ERROR_STOP=1 2>$null | Out-Null
                if ($LASTEXITCODE -ne 0) { throw "DB_CREATE" }
            } catch {
                throw "DB_CREATE: Verifique el permiso para crear bases."
            } finally {
                $ErrorActionPreference = $prevEap
                Clear-PgEnvVars -Previous $before
                $env:PGCONNECT_TIMEOUT = $prevTimeout
                $env:LC_ALL = $prevLocale
            }
            $category = Test-PosDatabaseLogin -Url $candidate
        }
        if ($category -eq "OK") {
            if (-not $cached -and -not $ExplicitUrl) { Save-ProtectedMasterDbUrl -SecretFile $SecretFile -DatabaseUrl $candidate | Out-Null }
            return $candidate
        }
        if ($category -eq "DB_AUTH" -and -not $NoPrompt -and -not $ExplicitUrl -and
            (Read-Host "Autenticación fallida. ¿Volver a ingresar datos? [S/N]") -ieq "S") {
            $candidate = ""
            $cached = $false
            continue
        }
        if ($category -eq "DB_AUTH") {
            throw "DB_AUTH: Autenticación rechazada por PostgreSQL. Use -ResetDbUrl para corregir la credencial."
        }
        if ($category -eq "DB_MISSING") {
            throw "DB_MISSING: La base de datos configurada no existe en PostgreSQL."
        }
        if ($category -eq "DB_UNAVAILABLE") {
            throw "DB_UNAVAILABLE: No se pudo conectar al servicio PostgreSQL. Verifique que el servicio esté iniciado."
        }
        throw "${category}: Verifique el servicio, la base y la contraseña. Use -ResetDbUrl para corregir la credencial."
    }
}
