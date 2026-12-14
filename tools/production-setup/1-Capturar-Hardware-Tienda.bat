@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0capture-store-hardware.ps1" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la captura de hardware de la tienda. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
