@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install-release.ps1" %*
set EXITCODE=%ERRORLEVEL%
if not "%NOPAUSE%"=="1" pause
endlocal & exit /b %EXITCODE%
