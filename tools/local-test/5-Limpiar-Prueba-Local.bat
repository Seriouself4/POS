@echo off
chcp 65001 >nul
setlocal
set "PS_SCRIPT=%~dp0cleanup-local-test.ps1"
if not exist "%PS_SCRIPT%" set "PS_SCRIPT=%~dp0tools\local-test\cleanup-local-test.ps1"
powershell -NoProfile -ExecutionPolicy Bypass -File "%PS_SCRIPT%" %*
if errorlevel 1 (
    echo.
    echo [ERROR] La limpieza no se completo o fue cancelada.
    pause
    exit /b 1
)
pause
