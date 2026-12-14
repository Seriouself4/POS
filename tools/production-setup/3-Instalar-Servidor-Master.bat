@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0setup-master-production.ps1" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la instalacion del servidor Master. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
