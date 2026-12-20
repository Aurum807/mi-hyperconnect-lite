param(
    [string]$Version = "2.2.0",
    [string]$DistRoot = "E:\mi-hyperconnect-rs\dist"
)

$ErrorActionPreference = "Stop"
$exe = "E:\mi-hyperconnect-rs\target\release\mi-hyperconnect.exe"
if (-not (Test-Path $exe)) { throw "Release binary missing: $exe" }

$pkgName = "MiHyperConnectLite-v$Version-win64"
$pkgDir = Join-Path $DistRoot $pkgName
$zipPath = Join-Path $DistRoot "$pkgName.zip"
$sumPath = Join-Path $DistRoot "SHA256SUMS.txt"

if (Test-Path $pkgDir) { Remove-Item $pkgDir -Recurse -Force }
if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
New-Item -ItemType Directory -Force -Path "$pkgDir\scripts" | Out-Null

Copy-Item $exe "$pkgDir\mi-hyperconnect.exe" -Force
Copy-Item "E:\mi-hyperconnect-rs\LICENSE" "$pkgDir\LICENSE" -Force
Copy-Item "E:\mi-hyperconnect-rs\THIRD_PARTY_NOTICES.md" "$pkgDir\THIRD_PARTY_NOTICES.md" -Force
Copy-Item "E:\mi-hyperconnect-rs\CHANGELOG.md" "$pkgDir\CHANGELOG.md" -Force
Copy-Item "E:\mi-hyperconnect-rs\README.md" "$pkgDir\README.md" -Force
Copy-Item "E:\mi-hyperconnect-rs\scripts\bench-memory.ps1" "$pkgDir\scripts\bench-memory.ps1" -Force

@'
@echo off
chcp 65001 >nul
start "" "%~dp0mi-hyperconnect.exe"
'@ | Set-Content -Path "$pkgDir\启动小米互联轻量版.bat" -Encoding UTF8

@'
@echo off
chcp 65001 >nul
start "" "%~dp0mi-hyperconnect.exe" --daemon
'@ | Set-Content -Path "$pkgDir\启动纯后台服务.bat" -Encoding UTF8

@'
@echo off
chcp 65001 >nul
start "" "%~dp0mi-hyperconnect.exe" --send-ui %*
'@ | Set-Content -Path "$pkgDir\发送文件.bat" -Encoding UTF8

@'
param([switch]$Remove)
$ErrorActionPreference = "Stop"
$exe = Join-Path (Split-Path $PSScriptRoot -Parent) "mi-hyperconnect.exe"
$ruleInTcp = "MiHyperConnectLite-Rust-TCP"
$ruleInUdp = "MiHyperConnectLite-Rust-UDP"

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) {
    Write-Host "需要管理员权限仅用于添加/移除 mi-hyperconnect.exe 的专用网络/本地子网入站规则。" -ForegroundColor Yellow
    $arg = if ($Remove) { "-Remove" } else { "" }
    Start-Process powershell -Verb RunAs -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" $arg"
    exit 0
}

Remove-NetFirewallRule -DisplayName $ruleInTcp -ErrorAction SilentlyContinue
Remove-NetFirewallRule -DisplayName $ruleInUdp -ErrorAction SilentlyContinue

if (-not $Remove) {
    if (-not (Test-Path $exe)) { throw "未找到 $exe" }
    New-NetFirewallRule -DisplayName $ruleInTcp -Direction Inbound -Action Allow -Protocol TCP -Program $exe -Profile Private -RemoteAddress LocalSubnet | Out-Null
    New-NetFirewallRule -DisplayName $ruleInUdp -Direction Inbound -Action Allow -Protocol UDP -Program $exe -Profile Private -RemoteAddress LocalSubnet | Out-Null
    Write-Host "已仅对 mi-hyperconnect.exe 添加专用网络/本地子网 TCP+UDP 入站放行规则。" -ForegroundColor Green
} else {
    Write-Host "已移除 mi-hyperconnect.exe 防火墙规则。" -ForegroundColor Green
}
Read-Host "按回车键退出"
'@ | Set-Content -Path "$pkgDir\scripts\config-firewall.ps1" -Encoding UTF8

@'
@echo off
chcp 65001 >nul
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\config-firewall.ps1"
'@ | Set-Content -Path "$pkgDir\配置防火墙放行(可选).bat" -Encoding UTF8

@'
@echo off
chcp 65001 >nul
echo 正在停止小米互联轻量版并移除开机自启与右键菜单项...
taskkill /IM mi-hyperconnect.exe /F >nul 2>&1
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v MiHyperConnectLite /f >nul 2>&1
reg delete "HKCU\Software\Classes\*\shell\MiHyperConnectLiteSend" /f >nul 2>&1
reg delete "HKCU\Software\Classes\Directory\shell\MiHyperConnectLiteSend" /f >nul 2>&1
if exist "%APPDATA%\Microsoft\Windows\SendTo\小米互联发送.lnk" del /f /q "%APPDATA%\Microsoft\Windows\SendTo\小米互联发送.lnk" >nul 2>&1
echo 已停止进程并移除开机自启、右键菜单与「发送到」入口。
echo 如曾添加防火墙规则，可右键管理员运行 scripts\config-firewall.ps1 -Remove 移除。
echo 如需清理本地账号凭证、配置与日志，请手动删除：
echo   %LOCALAPPDATA%\aurum807\mi-hyperconnect-lite
echo   %APPDATA%\aurum807\mi-hyperconnect-lite
pause
'@ | Set-Content -Path "$pkgDir\一键卸载还原.bat" -Encoding UTF8

Compress-Archive -Path "$pkgDir\*" -DestinationPath $zipPath -Force

$exeHash = (Get-FileHash -Algorithm SHA256 $exe).Hash
$zipHash = (Get-FileHash -Algorithm SHA256 $zipPath).Hash
@"
$zipHash  $pkgName.zip
$exeHash  mi-hyperconnect.exe
"@ | Set-Content -Path $sumPath -Encoding ASCII

Get-Item $zipPath, $sumPath | Select-Object Name, Length
Get-Content $sumPath
