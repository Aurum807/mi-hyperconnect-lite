@echo off
setlocal
if not exist "%~dp0scripts\install.ps1" (
  echo Please extract the ZIP archive before running installer.
  pause
  exit /b 1
)
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\install.ps1"
set "RC=%ERRORLEVEL%"
pause
exit /b %RC%
