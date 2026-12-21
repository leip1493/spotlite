@echo off
setlocal EnableExtensions
set "DIR=%~dp0"
set "NOPAUSE=%NOPAUSE%"
if "%~1"=="" if not "%SPOTLITE_UNINSTALL_NO_GUI%"=="1" if exist "%DIR%uninstaller-wizard.ps1" goto gui
pushd "%TEMP%" >nul 2>&1
powershell -NoProfile -ExecutionPolicy Bypass -File "%DIR%uninstall.ps1" -KeepSelfCmd %*
set "EC=%ERRORLEVEL%"
if "%EC%"=="0" if not exist "%DIR%uninstall.ps1" goto selfdelete
if not "%NOPAUSE%"=="1" pause
exit /b %EC%

:selfdelete
if not "%NOPAUSE%"=="1" pause
set "HELPER=%TEMP%\spotlite-cleanup-%RANDOM%-%RANDOM%.cmd"
(
  echo @echo off
  echo setlocal EnableDelayedExpansion
  echo del /f /q "!DIR!Desinstalar Spotlite.cmd" ^>nul 2^>^&1
  echo rmdir "!DIR!" ^>nul 2^>^&1
  echo ^(goto^) 2^>nul ^& del /f /q "%%~f0" ^& exit /b !EC!
) > "%HELPER%"
"%HELPER%"
exit /b %EC%

:gui
start "" powershell -NoProfile -ExecutionPolicy Bypass -STA -WindowStyle Hidden -File "%DIR%uninstaller-wizard.ps1" -SelfCleanup
exit /b 0
