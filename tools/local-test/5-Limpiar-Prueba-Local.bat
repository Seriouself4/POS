@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0cleanup-local-test.ps1" %*
if errorlevel 1 (
    echo.
    echo [ERROR] La limpieza no se completo o fue cancelada.
    pause
    exit /b 1
)
pause
