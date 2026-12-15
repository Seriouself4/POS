@echo off
chcp 65001 >nul
setlocal
set "PS_SCRIPT=%~dp0capture-store-hardware.ps1"
if not exist "%PS_SCRIPT%" set "PS_SCRIPT=%~dp0tools\production-setup\capture-store-hardware.ps1"
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS_SCRIPT%" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la captura de hardware de la tienda. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
