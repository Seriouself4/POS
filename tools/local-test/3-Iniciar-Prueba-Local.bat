@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0run-local-test.ps1" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo el inicio de POS Boutique en prueba local. Revise el mensaje anterior.
    pause
    exit /b 1
)
