@echo off
chcp 65001 >nul 2>&1
setlocal EnableExtensions
set "EXITCODE=0"
if "%~1"=="" goto sin_argumentos

powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install-release.ps1" %*
set "EXITCODE=%ERRORLEVEL%"
goto finalizar

:sin_argumentos
if not exist "%~dp0installer-wizard.ps1" goto falta_asistente
powershell -NoProfile -ExecutionPolicy Bypass -STA -WindowStyle Hidden -File "%~dp0installer-wizard.ps1"
set "EXITCODE=%ERRORLEVEL%"
if not "%EXITCODE%"=="0" goto fallo_asistente
goto finalizar

:falta_asistente
echo.
echo No se encontró installer-wizard.ps1 junto a "Instalar Spotlite.cmd".
echo Descomprime todo el ZIP en una carpeta y vuelve a ejecutar "Instalar Spotlite.cmd".
echo También puedes usar SpotliteSetup.exe como instalador.
echo.
set "EXITCODE=1"
goto finalizar

:fallo_asistente
echo.
echo El asistente de instalación terminó con errores (código de salida: %EXITCODE%).
echo Puedes usar SpotliteSetup.exe como instalador o revisar el error mostrado por el asistente.
echo.
goto finalizar

:finalizar
if not "%NOPAUSE%"=="1" pause
endlocal & exit /b %EXITCODE%
