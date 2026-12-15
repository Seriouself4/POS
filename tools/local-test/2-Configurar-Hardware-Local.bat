@echo off
chcp 65001 >nul
setlocal
set "PS_SCRIPT=%~dp0configure-local-hardware.ps1"
if not exist "%PS_SCRIPT%" set "PS_SCRIPT=%~dp0tools\local-test\configure-local-hardware.ps1"
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS_SCRIPT%" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la configuracion de hardware local. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
