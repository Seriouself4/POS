<#
.SYNOPSIS
    Almacén local protegido (DPAPI LocalMachine + ACL NTFS estricta) para DATABASE_URL.
.DESCRIPTION
    Cifra y descifra DATABASE_URL en <WorkDir>\keys\master-db.dpapi usando
    System.Security.Cryptography.ProtectedData con DataProtectionScope::LocalMachine
    y entropía fija de dominio. Restringe la ACL NTFS únicamente a SYSTEM, Administradores
    y usuarios explícitos de respaldo (solo lectura). Nunca imprime secretos.
    Compatible estrictamente con Windows PowerShell 5.1.
#>

Set-StrictMode -Version Latest

Add-Type -AssemblyName System.Security

function Get-MasterDbEntropyBytes {
    return [System.Text.Encoding]::UTF8.GetBytes("POS-MasterServer-DatabaseUrl-v1")
}

function Set-MasterDbSecretFileAcl {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$SecretFile,
        [string[]]$GrantUsers = @(),
        [switch]$PreserveExistingGrantUsers
    )

    if (-not (Test-Path -LiteralPath $SecretFile -PathType Leaf)) {
        throw "No existe el archivo de credencial protegida."
    }

    $systemSid = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-18")
    $adminsSid = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-32-544")
    $usersSid = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-32-545")
    $authUsersSid = New-Object System.Security.Principal.SecurityIdentifier("S-1-5-11")

    $existingAcl = Get-Acl -LiteralPath $SecretFile
    $preservedUsers = @()
    if ($PreserveExistingGrantUsers) {
        foreach ($rule in $existingAcl.Access) {
            if ($rule.AccessControlType -ne [System.Security.AccessControl.AccessControlType]::Allow) {
                continue
            }
            $idValue = ""
            try {
                $sid = $rule.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier])
                $idValue = $sid.Value
            } catch {
                $idValue = ""
            }
            if ($idValue -eq $systemSid.Value -or $idValue -eq $adminsSid.Value -or
                $idValue -eq $usersSid.Value -or $idValue -eq $authUsersSid.Value) {
                continue
            }
            if (-not [string]::IsNullOrWhiteSpace($rule.IdentityReference.Value)) {
                $preservedUsers += $rule.IdentityReference.Value
            }
        }
    }

    $acl = New-Object System.Security.AccessControl.FileSecurity
    $acl.SetAccessRuleProtection($true, $false)

    $systemRule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        $systemSid,
        [System.Security.AccessControl.FileSystemRights]::FullControl,
        [System.Security.AccessControl.AccessControlType]::Allow
    )
    $adminsRule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        $adminsSid,
        [System.Security.AccessControl.FileSystemRights]::FullControl,
        [System.Security.AccessControl.AccessControlType]::Allow
    )
    $acl.AddAccessRule($systemRule)
    $acl.AddAccessRule($adminsRule)

    $allGrantUsers = @($preservedUsers + $GrantUsers | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Unique)
    foreach ($user in $allGrantUsers) {
        $trimmed = $user.Trim()
        if ($trimmed -ieq "Users" -or $trimmed -ieq "BUILTIN\Users" -or $trimmed -ieq "Usuarios" -or
            $trimmed -ieq "Authenticated Users" -or $trimmed -ieq "NT AUTHORITY\Authenticated Users" -or
            $trimmed -ieq "Usuarios autentificados" -or $trimmed -ieq "Everyone" -or $trimmed -ieq "Todos") {
            continue
        }
        try {
            $account = New-Object System.Security.Principal.NTAccount($trimmed)
            $sid = $account.Translate([System.Security.Principal.SecurityIdentifier])
            if ($sid.Value -eq $usersSid.Value -or $sid.Value -eq $authUsersSid.Value) {
                continue
            }
            $userRule = New-Object System.Security.AccessControl.FileSystemAccessRule(
                $sid,
                [System.Security.AccessControl.FileSystemRights]::Read,
                [System.Security.AccessControl.AccessControlType]::Allow
            )
            $acl.AddAccessRule($userRule)
        } catch {
            throw "No se pudo resolver la cuenta Windows '$trimmed' para asignar lectura a la credencial protegida."
        }
    }

    Set-Acl -LiteralPath $SecretFile -AclObject $acl
}

function Save-ProtectedMasterDbUrl {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$SecretFile,
        [Parameter(Mandatory = $true)]
        [string]$DatabaseUrl,
        [string[]]$GrantUsers = @()
    )

    if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) {
        throw "La credencial de base de datos no puede estar vacía."
    }
    $trimmedUrl = $DatabaseUrl.Trim()
    if ($trimmedUrl -notmatch '^(?i)postgres(?:ql)?://') {
        throw "La credencial de base de datos debe iniciar con postgres:// o postgresql://."
    }

    $dir = Split-Path -Parent $SecretFile
    if (-not [string]::IsNullOrWhiteSpace($dir) -and -not (Test-Path -LiteralPath $dir -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }

    $plainBytes = $null
    $entropy = $null
    $protectedBytes = $null
    $ErrorActionPreference = "Stop"
    $stage = Join-Path $dir ".dpapi-stage"
    $lock = $null
    $tmpPath = $null
    $failure = "DPAPI_ACL: Revise los permisos de Administradores y SYSTEM en keys."
    try {
        $acl = New-Object System.Security.AccessControl.DirectorySecurity
        $acl.SetAccessRuleProtection($true, $false)
        foreach ($id in @("S-1-5-18", "S-1-5-32-544")) {
            $sid = [Security.Principal.SecurityIdentifier]::new($id)
            $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
                $sid, "FullControl", "ContainerInherit,ObjectInherit", "None", "Allow"))
        }
        [IO.Directory]::CreateDirectory($stage, $acl) | Out-Null
        if (([IO.File]::GetAttributes($stage) -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "ACL" }
        Set-Acl -LiteralPath $stage -AclObject $acl
        $section = [Security.AccessControl.AccessControlSections]::Access
        $actual = Get-Acl -LiteralPath $stage
        if (-not $actual.AreAccessRulesProtected -or $actual.Access.Count -ne 2) { throw "ACL" }
        foreach ($rule in $actual.Access) {
            if ($rule.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value -notin @("S-1-5-18","S-1-5-32-544") -or
                $rule.AccessControlType -ne "Allow" -or $rule.FileSystemRights -ne "FullControl") { throw "ACL" }
        }
        $failure = "DPAPI_LOCK: Cierre el otro asistente y vuelva a intentar."
        $lock = [IO.File]::Open((Join-Path $stage "writer.lock"), "OpenOrCreate", "ReadWrite", "None")
        $failure = "DPAPI_CLEANUP: Revise archivos temporales bloqueados en keys."
        [IO.File]::Delete("$SecretFile.tmp")
        $tmpPath = Join-Path $stage ([IO.Path]::GetRandomFileName())
        $failure = "DPAPI_WRITE: Verifique el espacio y los permisos de keys."
        $plainBytes = [Text.Encoding]::UTF8.GetBytes($trimmedUrl)
        $entropy = Get-MasterDbEntropyBytes
        $protectedBytes = [Security.Cryptography.ProtectedData]::Protect($plainBytes, $entropy, "LocalMachine")
        [IO.File]::WriteAllBytes($tmpPath, $protectedBytes)
        $failure = "DPAPI_ACL: Revise los permisos de la cuenta de respaldo."
        Set-MasterDbSecretFileAcl -SecretFile $tmpPath -GrantUsers $GrantUsers
        $expected = (Get-Acl -LiteralPath $tmpPath).GetSecurityDescriptorSddlForm($section)
        $failure = "DPAPI_REPLACE: Cierre procesos que bloquean la credencial y reintente."
        if ([IO.File]::Exists($SecretFile)) {
            # ReplaceFile preserves destination ACLs. Refuse to carry forward unexpected permissions.
            if ((Get-Acl -LiteralPath $SecretFile).GetSecurityDescriptorSddlForm($section) -ne $expected) {
                $failure = "DPAPI_ACL: Verifique los permisos existentes y la cuenta de respaldo."
                throw "ACL"
            }
            [IO.File]::Replace($tmpPath, $SecretFile, (Join-Path $stage "previous.dpapi"))
        } else {
            [IO.File]::Move($tmpPath, $SecretFile)
        }
        if ((Get-Acl -LiteralPath $SecretFile).GetSecurityDescriptorSddlForm($section) -ne $expected) { throw "ACL" }
        $failure = "DPAPI_CLEANUP: Verifique la copia anterior en keys."
        [IO.File]::Delete((Join-Path $stage "previous.dpapi"))
    } catch {
        throw $failure
    } finally {
        if ($null -ne $lock) { $lock.Dispose() }
        if ($tmpPath) {
            try { [IO.File]::Delete($tmpPath) } catch { Write-Warning "DPAPI_CLEANUP: Revise keys." }
        }
        if ($null -ne $plainBytes) { [Array]::Clear($plainBytes, 0, $plainBytes.Length) }
        if ($null -ne $entropy) { [Array]::Clear($entropy, 0, $entropy.Length) }
        if ($null -ne $protectedBytes) { [Array]::Clear($protectedBytes, 0, $protectedBytes.Length) }
        $trimmedUrl = $null
    }

    return $SecretFile
}

function Read-ProtectedMasterDbUrl {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$SecretFile
    )

    if (-not (Test-Path -LiteralPath $SecretFile -PathType Leaf)) {
        throw "No existe la credencial protegida de la base de datos."
    }

    $protectedBytes = $null
    $entropy = $null
    $plainBytes = $null
    try {
        $protectedBytes = [System.IO.File]::ReadAllBytes($SecretFile)
        if ($null -eq $protectedBytes -or $protectedBytes.Length -eq 0) {
            throw "Archivo vacío."
        }
        $entropy = Get-MasterDbEntropyBytes
        $plainBytes = [System.Security.Cryptography.ProtectedData]::Unprotect(
            $protectedBytes,
            $entropy,
            [System.Security.Cryptography.DataProtectionScope]::LocalMachine
        )
        $value = [System.Text.Encoding]::UTF8.GetString($plainBytes)
        if ([string]::IsNullOrWhiteSpace($value) -or ($value -notmatch '^(?i)postgres(?:ql)?://')) {
            throw "Formato inválido."
        }
        return $value
    } catch {
        throw "No se pudo leer o descifrar la credencial protegida de la base de datos."
    } finally {
        if ($null -ne $plainBytes) { [Array]::Clear($plainBytes, 0, $plainBytes.Length) }
        if ($null -ne $entropy) { [Array]::Clear($entropy, 0, $entropy.Length) }
        if ($null -ne $protectedBytes) { [Array]::Clear($protectedBytes, 0, $protectedBytes.Length) }
    }
}

function Test-ProtectedMasterDbUrl {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$SecretFile
    )

    try {
        $val = Read-ProtectedMasterDbUrl -SecretFile $SecretFile
        $ok = (-not [string]::IsNullOrWhiteSpace($val))
        $val = $null
        return $ok
    } catch {
        return $false
    }
}

function Grant-ProtectedMasterDbUrlAccess {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [string]$SecretFile,
        [Parameter(Mandatory = $true)]
        [string[]]$GrantUsers
    )

    if (-not (Test-Path -LiteralPath $SecretFile -PathType Leaf)) {
        throw "No existe la credencial protegida de la base de datos."
    }
    Set-MasterDbSecretFileAcl -SecretFile $SecretFile -GrantUsers $GrantUsers -PreserveExistingGrantUsers
}
