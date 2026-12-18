#Requires -Version 5.1
$ErrorActionPreference = 'Stop'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
$ExePath = Join-Path $RootDir 'MiHyperConnectLite.exe'
$IconsDir = Join-Path $RootDir 'icons'
$BackupDir = Join-Path $RootDir 'backup'

Write-Host '=== 小米互联轻量版 一键安装 ===' -ForegroundColor Cyan

# 1. 检测官方小米互联安装目录
$MiRoot = 'C:\Program Files\MI\HyperConnect'
if (-not (Test-Path $MiRoot)) {
    Write-Error '未检测到小米互联服务（C:\Program Files\MI\HyperConnect）。请先安装官方小米互联服务后再运行本安装程序。'
    exit 1
}

$LatestDir = Get-ChildItem $MiRoot -Directory |
    Where-Object { Test-Path (Join-Path $_.FullName 'resources\native-interconnect\win32\MiPcContinuity.exe') } |
    Sort-Object { try { [version]$_.Name } catch { [version]'0.0.0.0' } } -Descending |
    Select-Object -First 1

if (-not $LatestDir) {
    Write-Error '未找到 MiPcContinuity.exe，请确认官方小米互联服务安装完整。'
    exit 1
}
Write-Host "已检测到官方底层目录：$($LatestDir.FullName)" -ForegroundColor Green

# 2. 若尚未编译可执行文件，自动编译
if (-not (Test-Path $ExePath)) {
    Write-Host '正在编译 MiHyperConnectLite.exe ...'
    & (Join-Path $ScriptDir 'build.ps1')
}

# 3. 尝试从本机原版提取官方图标（可选，失败自动回退内置矢量图标）
New-Item -ItemType Directory -Path $IconsDir -Force | Out-Null
$NativeAssets = Join-Path $LatestDir.FullName 'resources\native-interconnect\win32\Assets'
$IcoSrc = Join-Path $NativeAssets 'midrop\midrop_logo.ico'
if (Test-Path $IcoSrc) {
    Copy-Item $IcoSrc (Join-Path $IconsDir 'midrop_logo.ico') -Force
}

# 4. 备份当前注册表
New-Item -ItemType Directory -Path $BackupDir -Force | Out-Null
try { reg.exe export 'HKCU\Software\Microsoft\Windows\CurrentVersion\Run' (Join-Path $BackupDir 'hkcu_run.reg') /y | Out-Null } catch {}

# 5. 关闭原版小米互联主程序开机自启并停止正在运行的重型主程序
try {
    Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'com.xiaomi.hyperConnect' -ErrorAction SilentlyContinue
} catch {}
Stop-Process -Name 'hyperConnect' -Force -ErrorAction SilentlyContinue
Stop-Process -Name 'MiHyperConnectLite' -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 400

# 6. 配置右键菜单「用小米互联发送」+「发送到」快捷方式（仅 HKCU，不改动系统文件）
$IconValue = if (Test-Path (Join-Path $IconsDir 'midrop_logo.ico')) { Join-Path $IconsDir 'midrop_logo.ico' } else { $ExePath }

foreach ($baseKey in @('HKCU:\Software\Classes\*\shell\MiHyperConnectLiteSend', 'HKCU:\Software\Classes\Directory\shell\MiHyperConnectLiteSend')) {
    New-Item -Path $baseKey -Force | Out-Null
    Set-ItemProperty -Path $baseKey -Name '(Default)' -Value '用小米互联发送'
    Set-ItemProperty -Path $baseKey -Name 'Icon' -Value $IconValue
    Set-ItemProperty -Path $baseKey -Name 'MultiSelectModel' -Value 'Player'
    New-Item -Path "$baseKey\command" -Force | Out-Null
    Set-ItemProperty -Path "$baseKey\command" -Name '(Default)' -Value "`"$ExePath`" --send `"%1`""
}

# 隐藏原版会拉起 Electron 主程序的右键菜单项
foreach ($hideKey in @('HKCU:\Software\Classes\*\shell\MiDropExtMenu', 'HKCU:\Software\Classes\Directory\shell\MiDropExtMenu')) {
    New-Item -Path $hideKey -Force | Out-Null
    Set-ItemProperty -Path $hideKey -Name 'LegacyDisable' -Value ''
}

# 添加「发送到」菜单项
$SendToLnk = Join-Path $env:APPDATA 'Microsoft\Windows\SendTo\小米互联发送.lnk'
$ws = New-Object -ComObject WScript.Shell
$sc = $ws.CreateShortcut($SendToLnk)
$sc.TargetPath = $ExePath
$sc.Arguments = '--send'
$sc.WorkingDirectory = $RootDir
$sc.IconLocation = $IconValue
$sc.Save()

# 7. 注册开机自启计划任务（登录后延迟 15 秒启动）
$TaskName = 'MiHyperConnectLite'
Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false -ErrorAction SilentlyContinue
$Action = New-ScheduledTaskAction -Execute $ExePath -WorkingDirectory $RootDir
$Trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$Trigger.Delay = 'PT15S'
$Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 0) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
$Principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited
Register-ScheduledTask -TaskName $TaskName -Action $Action -Trigger $Trigger -Settings $Settings -Principal $Principal -Description '小米互联轻量版后台服务（双向文件互传 + 跨设备剪贴板同步）' | Out-Null

# 8. 立即启动并打开账号登录/状态窗口
Start-Process -FilePath $ExePath -ArgumentList '--login' -WorkingDirectory $RootDir

Write-Host ''
Write-Host '安装完成！' -ForegroundColor Green
Write-Host '- 后台已启用：双向文件互传 + 跨设备剪贴板同步（文字/图片/文件）'
Write-Host '- 右键任意文件/文件夹 -> 「用小米互联发送」或「发送到 -> 小米互联发送」'
Write-Host '- 点击右下角托盘图标可随时打开账号登录与状态管理界面'
Write-Host '- 如需完整还原为原版行为，运行「一键卸载还原.bat」即可'
