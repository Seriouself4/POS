@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0prepare-local-test.ps1" -Apply %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la migracion FDB a SQLite de prueba. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
