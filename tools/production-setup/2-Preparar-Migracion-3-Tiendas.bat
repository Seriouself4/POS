@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0prepare-production-migration.ps1" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la preparacion de migracion de 3 tiendas. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
