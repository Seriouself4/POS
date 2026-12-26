Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\secret-store.ps1"

function Assert-ThrowsPrefix {
    param(
        [Parameter(Mandatory = $true)][scriptblock]$Action,
        [Parameter(Mandatory = $true)][string]$Prefix,
        [string]$ForbiddenText = '',
        [string]$Label = ''
    )
    $caught = $null
    try {
        & $Action
    } catch {
        $caught = $_.Exception.Message
    }
    if ($null -eq $caught) {
        throw "Expected failure ($Prefix) for $Label, but action succeeded"
    }
    if (-not ($caught -like "${Prefix}*")) {
        throw "Expected prefix '$Prefix' for $Label, got: $caught"
    }
    if (-not [string]::IsNullOrEmpty($ForbiddenText) -and $caught.Contains($ForbiddenText)) {
        throw "Error message leaked secret for $Label"
    }
}

$root = Join-Path $env:TEMP ([Guid]::NewGuid().ToString('N'))
$file = Join-Path $root 'master-db.dpapi'
try {
    $old = 'postgres://test:first@localhost/test'
    $new = 'postgres://test:second@localhost/test'
    Save-ProtectedMasterDbUrl $file $old | Out-Null
    [IO.File]::WriteAllText("$file.tmp", 'stale')
    $handle = [IO.File]::Open($file, 'Open', 'Read', 'Read')
    try {
        $failed = $false
        try { Save-ProtectedMasterDbUrl $file $new | Out-Null }
        catch { $failed = $_.Exception.Message -like 'DPAPI_REPLACE*' }
        if (-not $failed) { throw 'Locked destination accepted' }
    } finally { $handle.Dispose() }
    if ((Read-ProtectedMasterDbUrl $file) -ne $old) { throw 'Lost original credential' }
    Save-ProtectedMasterDbUrl $file $new | Out-Null
    if ((Read-ProtectedMasterDbUrl $file) -ne $new -or (Test-Path "$file.tmp")) { throw 'Failed retry' }
    Write-Host 'PASS DPAPI replacement, stale temporary file, locked destination and retry'

    # (a) Missing, corrupted, and ReadData-denied reads fail with DPAPI_READ* without leaking secret
    $missing = Join-Path $root 'missing-master-db.dpapi'
    Assert-ThrowsPrefix -Action { Read-ProtectedMasterDbUrl $missing | Out-Null } -Prefix 'DPAPI_READ' -Label 'missing file read'

    $corrupt = Join-Path $root 'corrupt-master-db.dpapi'
    [IO.File]::WriteAllBytes($corrupt, [byte[]](1, 2, 3, 4, 5, 6, 7, 8))
    Assert-ThrowsPrefix -Action { Read-ProtectedMasterDbUrl $corrupt | Out-Null } -Prefix 'DPAPI_READ' -Label 'corrupted file read'

    $denySecret = 'DenyReadLeakCheck99'
    $denyUrl = "postgres://test:$denySecret@localhost/test"
    $denyFile = Join-Path $root 'deny-read.dpapi'
    Save-ProtectedMasterDbUrl $denyFile $denyUrl | Out-Null
    $meSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User
    $denyAcl = Get-Acl -LiteralPath $denyFile
    $denyRule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        $meSid,
        [System.Security.AccessControl.FileSystemRights]::ReadData,
        [System.Security.AccessControl.AccessControlType]::Deny
    )
    $denyAcl.AddAccessRule($denyRule)
    Set-Acl -LiteralPath $denyFile -AclObject $denyAcl
    try {
        Assert-ThrowsPrefix -Action { Read-ProtectedMasterDbUrl $denyFile | Out-Null } -Prefix 'DPAPI_READ' -ForbiddenText $denySecret -Label 'ReadData-denied read'
    } finally {
        Set-MasterDbSecretFileAcl -SecretFile $denyFile
    }
    if ((Read-ProtectedMasterDbUrl $denyFile) -ne $denyUrl) { throw 'Failed to read after ACL restore' }

    # (b) Unresolvable -GrantUsers, Everyone ACL, and unprotected ACL fail with DPAPI_ACL* preserving original
    $rejected = 'postgres://test:rejected@localhost/test'
    Assert-ThrowsPrefix -Action {
        Save-ProtectedMasterDbUrl -SecretFile $file -DatabaseUrl $rejected -GrantUsers @('POS_NO_SUCH_DOMAIN_XYZ\NonExistentUser999') | Out-Null
    } -Prefix 'DPAPI_ACL' -Label 'unresolvable GrantUsers'
    if ((Read-ProtectedMasterDbUrl $file) -ne $new) { throw 'Unresolvable GrantUsers overwrote original' }

    $everyoneAcl = Get-Acl -LiteralPath $file
    $everyoneRule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        (New-Object System.Security.Principal.SecurityIdentifier('S-1-1-0')),
        [System.Security.AccessControl.FileSystemRights]::Read,
        [System.Security.AccessControl.AccessControlType]::Allow
    )
    $everyoneAcl.AddAccessRule($everyoneRule)
    Set-Acl -LiteralPath $file -AclObject $everyoneAcl
    try {
        Assert-ThrowsPrefix -Action { Save-ProtectedMasterDbUrl $file $rejected | Out-Null } -Prefix 'DPAPI_ACL' -Label 'Everyone ACL'
        if ((Read-ProtectedMasterDbUrl $file) -ne $new) { throw 'Everyone ACL failure lost original' }
    } finally {
        Set-MasterDbSecretFileAcl -SecretFile $file
    }

    $unprotAcl = Get-Acl -LiteralPath $file
    $unprotAcl.SetAccessRuleProtection($false, $true)
    Set-Acl -LiteralPath $file -AclObject $unprotAcl
    try {
        Assert-ThrowsPrefix -Action { Save-ProtectedMasterDbUrl $file $rejected | Out-Null } -Prefix 'DPAPI_ACL' -Label 'unprotected ACL'
        if ((Read-ProtectedMasterDbUrl $file) -ne $new) { throw 'Unprotected ACL failure lost original' }
    } finally {
        Set-MasterDbSecretFileAcl -SecretFile $file
    }

    # (c) Grant NT AUTHORITY\LOCAL SERVICE, overwrite without -GrantUsers, verify S-1-5-19 remains
    Grant-ProtectedMasterDbUrlAccess -SecretFile $file -GrantUsers @('NT AUTHORITY\LOCAL SERVICE')
    $updated = 'postgres://test:third@localhost/test'
    Save-ProtectedMasterDbUrl $file $updated | Out-Null
    if ((Read-ProtectedMasterDbUrl $file) -ne $updated) { throw 'Overwrite after grant failed' }
    $afterAcl = Get-Acl -LiteralPath $file
    $sidsAfter = @($afterAcl.Access | ForEach-Object { $_.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier]).Value })
    if ($sidsAfter -notcontains 'S-1-5-19') { throw 'Existing S-1-5-19 grant was lost on overwrite' }
    $new = $updated

    # (d) Stale $missing.tmp when $missing is absent
    [IO.File]::WriteAllText("$missing.tmp", 'stale-without-target')
    if (Test-ProtectedMasterDbUrl $missing) { throw 'Test-ProtectedMasterDbUrl returned true for stale .tmp only' }
    Assert-ThrowsPrefix -Action { Read-ProtectedMasterDbUrl $missing | Out-Null } -Prefix 'DPAPI_READ' -Label 'stale missing.tmp read'

    # (e) Locked $file.tmp fails with DPAPI_CLEANUP* preserving original, then retry succeeds
    $afterTmpLock = 'postgres://test:fourth@localhost/test'
    $tmpLockHandle = [IO.File]::Open("$file.tmp", 'OpenOrCreate', 'ReadWrite', 'None')
    try {
        Assert-ThrowsPrefix -Action { Save-ProtectedMasterDbUrl $file $afterTmpLock | Out-Null } -Prefix 'DPAPI_CLEANUP' -Label 'locked .tmp cleanup'
    } finally {
        $tmpLockHandle.Dispose()
    }
    if ((Read-ProtectedMasterDbUrl $file) -ne $new) { throw 'Locked .tmp failure lost original credential' }
    Save-ProtectedMasterDbUrl $file $afterTmpLock | Out-Null
    if ((Read-ProtectedMasterDbUrl $file) -ne $afterTmpLock -or (Test-Path -LiteralPath "$file.tmp")) { throw 'Retry after unlocking .tmp failed' }
    $new = $afterTmpLock
    Write-Host 'PASS DPAPI read/ACL/grant-preservation/stale-tmp/locked-tmp contracts'

    . "$PSScriptRoot\cutover-common.ps1"
    $originalPath = $env:Path
    try {
        $exe = Join-Path $root "psql.exe"
        Add-Type -OutputType ConsoleApplication -OutputAssembly $exe -TypeDefinition @'
using System;
public class TestClient {
    public static int Main(string[] args) {
        if (Array.IndexOf(args, "-w") < 0 || String.Join(" ",args).Contains("postgres://")) return 9;
        string password = Environment.GetEnvironmentVariable("PGPASSWORD");
        if (password == "unreachable") return 3;
        if (password == "missing") { Console.Error.WriteLine("database test does not exist"); return 2; }
        if (password != "p@ss<>?#&:%") { Console.Error.WriteLine("password authentication failed"); return 2; }
        Console.WriteLine(Environment.GetEnvironmentVariable("PGDATABASE"));
        return 0;
    }
}
'@
        $env:Path = "$root;$originalPath"
        if ((Get-Command psql.exe).Source -ne $exe) { throw "Unexpected PostgreSQL client" }
        $encoded = [Uri]::EscapeDataString('p@ss<>?#&:%')
        if ((Test-PosDatabaseLogin "postgres://test:$encoded@localhost/test") -ne 'OK') { throw 'Reserved password bytes' }
        foreach ($case in @('bad|DB_AUTH','missing|DB_MISSING','unreachable|DB_UNAVAILABLE')) {
            $pass, $expected = $case.Split('|')
            $failed = $false
            try { Resolve-PosDatabaseLogin -SecretFile $file -ExplicitUrl "postgres://test:$pass@localhost/test" -NoPrompt | Out-Null }
            catch { $failed = $_.Exception.Message.StartsWith($expected) }
            if (-not $failed -or (Read-ProtectedMasterDbUrl $file) -ne $new) { throw "Credential protection failed for $expected" }
        }
        $global:LASTEXITCODE = 0
        Write-Host 'PASS PostgreSQL authentication diagnostics and reserved characters'
    } finally { $env:Path = $originalPath }
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
$global:LASTEXITCODE = 0
exit 0
