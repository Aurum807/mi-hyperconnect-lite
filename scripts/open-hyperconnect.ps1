#Requires -Version 5.1
$ErrorActionPreference = 'SilentlyContinue'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
$LiteExe = Join-Path $RootDir 'MiHyperConnectLite.exe'

if (Test-Path $LiteExe) {
    & $LiteExe --yield
    Start-Sleep -Milliseconds 500
}
Stop-Process -Name 'MiPcContinuity' -Force
Start-Sleep -Milliseconds 300

$MiRoot = 'C:\Program Files\MI\HyperConnect'
$Latest = Get-ChildItem $MiRoot -Directory |
    Where-Object { Test-Path (Join-Path $_.FullName 'hyperConnect.exe') } |
    Sort-Object { try { [version]$_.Name } catch { [version]'0.0.0.0' } } -Descending |
    Select-Object -First 1

if ($Latest) {
    $HyperExe = Join-Path $Latest.FullName 'hyperConnect.exe'
    Start-Process -FilePath $HyperExe -WorkingDirectory $Latest.FullName
}
