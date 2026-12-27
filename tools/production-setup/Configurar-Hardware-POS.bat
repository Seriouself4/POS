@echo off
chcp 65001 >nul
setlocal
set "PS_SCRIPT=%~dp0configure-production-hardware.ps1"
if not exist "%PS_SCRIPT%" set "PS_SCRIPT=%~dp0tools\production-setup\configure-production-hardware.ps1"
if not exist "%PS_SCRIPT%" (
    echo [ERROR] No se encontro configure-production-hardware.ps1.
    exit /b 1
)
set "SKIP_PAUSE=0"
echo %* | findstr /I /C:"-StatusJson" /C:"-NonInteractive" >nul
if not errorlevel 1 set "SKIP_PAUSE=1"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%PS_SCRIPT%" %*
set "EXIT_CODE=%ERRORLEVEL%"
if not "%EXIT_CODE%"=="0" (
    if "%SKIP_PAUSE%"=="0" (
        echo.
        echo [ERROR] La configuracion de hardware termino con codigo %EXIT_CODE%. Revise el mensaje anterior.
        pause
    )
    exit /b %EXIT_CODE%
)
if "%SKIP_PAUSE%"=="0" pause
exit /b 0
