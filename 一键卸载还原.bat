@echo off
setlocal
if not exist "%~dp0scripts\uninstall.ps1" (
  echo Missing scripts\uninstall.ps1. Please extract the complete ZIP archive.
  pause
  exit /b 1
)
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\uninstall.ps1"
set "RC=%ERRORLEVEL%"
pause
exit /b %RC%
