@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0configure-local-hardware.ps1" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la configuracion de hardware local. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
