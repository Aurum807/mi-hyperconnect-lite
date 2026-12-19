@echo off
setlocal
if not exist "%~dp0MiHyperConnectLite.exe" (
  echo Missing MiHyperConnectLite.exe. Please extract the complete ZIP archive or run build.ps1.
  pause
  exit /b 1
)
start "" "%~dp0MiHyperConnectLite.exe" --login
