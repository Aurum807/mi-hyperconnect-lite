#Requires -Version 5.1
$ErrorActionPreference = 'SilentlyContinue'

Write-Host '=== 小米互联轻量版 一键卸载与还原 ===' -ForegroundColor Yellow

# 1. 停止轻量版与独立原生进程
Stop-Process -Name 'MiHyperConnectLite' -Force
Stop-Process -Name 'MiPcContinuity' -Force
Start-Sleep -Milliseconds 400

# 2. 移除开机自启计划任务
Unregister-ScheduledTask -TaskName 'MiHyperConnectLite' -Confirm:$false

# 3. 清理自定义右键菜单与「发送到」快捷方式
Remove-Item -Path 'HKCU:\Software\Classes\*\shell\MiHyperConnectLiteSend' -Recurse -Force
Remove-Item -Path 'HKCU:\Software\Classes\Directory\shell\MiHyperConnectLiteSend' -Recurse -Force
Remove-ItemProperty -Path 'HKCU:\Software\Classes\*\shell\MiDropExtMenu' -Name 'LegacyDisable'
Remove-ItemProperty -Path 'HKCU:\Software\Classes\Directory\shell\MiDropExtMenu' -Name 'LegacyDisable'
Remove-Item -Path (Join-Path $env:APPDATA 'Microsoft\Windows\SendTo\小米互联发送.lnk') -Force

# 4. 恢复原版小米互联开机自启并重新启动
$MiRoot = 'C:\Program Files\MI\HyperConnect'
if (Test-Path $MiRoot) {
    $Latest = Get-ChildItem $MiRoot -Directory |
        Where-Object { Test-Path (Join-Path $_.FullName 'hyperConnect.exe') } |
        Sort-Object { try { [version]$_.Name } catch { [version]'0.0.0.0' } } -Descending |
        Select-Object -First 1
    if ($Latest) {
        $HyperExe = Join-Path $Latest.FullName 'hyperConnect.exe'
        Set-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'com.xiaomi.hyperConnect' -Value "`"$HyperExe`" --auto-launched"
        Start-Process -FilePath $HyperExe -ArgumentList '--auto-launched' -WorkingDirectory $Latest.FullName
        Write-Host "已恢复原版小米互联开机自启并启动：$HyperExe" -ForegroundColor Green
    }
}

Write-Host '卸载与还原完成！' -ForegroundColor Green
