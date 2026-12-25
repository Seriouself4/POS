@echo off
chcp 65001 >nul
setlocal
set "PS_SCRIPT=%~dp0tools\production-setup\reconcile-staggered-store.ps1"
if not exist "%PS_SCRIPT%" set "PS_SCRIPT=%~dp0reconcile-staggered-store.ps1"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%PS_SCRIPT%" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la actualizacion de sucursal rezagada. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
