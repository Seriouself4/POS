@echo off
chcp 65001 >nul
setlocal
set "PS_SCRIPT=%~dp0prepare-local-test.ps1"
if not exist "%PS_SCRIPT%" set "PS_SCRIPT=%~dp0tools\local-test\prepare-local-test.ps1"
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS_SCRIPT%" -Apply %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la migracion FDB a SQLite de prueba. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
