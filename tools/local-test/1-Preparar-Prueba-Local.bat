@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0prepare-local-test.ps1" %*
if errorlevel 1 (
    echo.
    echo [ERROR] Fallo la preparacion de prueba local. Revise el mensaje anterior.
    pause
    exit /b 1
)
pause
