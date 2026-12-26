Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\secret-store.ps1"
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
        Write-Host 'PASS PostgreSQL authentication diagnostics and reserved characters'
    } finally { $env:Path = $originalPath }
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
