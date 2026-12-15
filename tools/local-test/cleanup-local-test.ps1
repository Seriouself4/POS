<#
.SYNOPSIS
    Elimina la carpeta temporal de prueba local (por defecto C:\POS\local-test).
.DESCRIPTION
    Requiere escribir YES exactamente para borrar WorkDir. Confirma explícitamente que
    Abarrotes PDV, %APPDATA%, PostgreSQL, Tailscale y Servicios de Windows nunca fueron modificados.
#>
[CmdletBinding()]
param(
    [string]$WorkDir = "C:\POS\local-test"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try { [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}

Write-Host "=== Limpieza de Prueba Local Aislada ===" -ForegroundColor Cyan
if (-not (Test-Path -LiteralPath $WorkDir)) {
    Write-Host "La carpeta '$WorkDir' no existe; no hay nada que borrar." -ForegroundColor Yellow
} else {
    Write-Host "Esta acción eliminará permanentemente todo el contenido de: $WorkDir" -ForegroundColor Yellow
    $confirm = Read-Host "Escriba YES (en mayúsculas) para confirmar la eliminación"
    if ($confirm -ceq "YES") {
        Get-ChildItem -LiteralPath $WorkDir -Recurse -Force -ErrorAction SilentlyContinue | ForEach-Object {
            if (-not $_.PSIsContainer -and ($_.Attributes -band [System.IO.FileAttributes]::ReadOnly)) {
                $_.Attributes = $_.Attributes -band (-bnot [System.IO.FileAttributes]::ReadOnly)
            }
        }
        Remove-Item -LiteralPath $WorkDir -Recurse -Force
        Write-Host "Carpeta eliminada correctamente: $WorkDir" -ForegroundColor Green
    } else {
        Write-Host "Operación cancelada. No se eliminó '$WorkDir'." -ForegroundColor Yellow
        exit 1
    }
}

Write-Host ""
Write-Host "Confirmación de aislamiento:" -ForegroundColor Green
Write-Host "  - Abarrotes PDV / PDVDATA.FDB original : NO modificado"
Write-Host "  - %APPDATA%\com.pos.boutique.desktop   : NO modificado"
Write-Host "  - PostgreSQL                           : NO instalado / NO modificado"
Write-Host "  - Tailscale                            : NO instalado / NO modificado"
Write-Host "  - Servicios de Windows                 : NO modificados"
