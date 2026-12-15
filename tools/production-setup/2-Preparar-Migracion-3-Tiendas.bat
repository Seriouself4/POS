@echo off
chcp 65001 >nul
setlocal
set "PS_SCRIPT=%~dp0prepare-production-migration.ps1"
if not exist "%PS_SCRIPT%" set "PS_SCRIPT=%~dp0tools\production-setup\prepare-production-migration.ps1"
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS_SCRIPT%" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la preparacion de migracion de 3 tiendas. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
