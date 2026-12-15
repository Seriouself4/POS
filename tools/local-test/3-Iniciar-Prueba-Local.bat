@echo off
chcp 65001 >nul
setlocal
set "PS_SCRIPT=%~dp0run-local-test.ps1"
if not exist "%PS_SCRIPT%" set "PS_SCRIPT=%~dp0tools\local-test\run-local-test.ps1"
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS_SCRIPT%" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo el inicio de POS Boutique en prueba local. Revise el mensaje anterior.
    pause
    exit /b 1
)
