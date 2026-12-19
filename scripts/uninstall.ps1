#Requires -Version 5.1
$ErrorActionPreference = 'Continue'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
$BackupDir = Join-Path $RootDir 'backup'
$StateFile = Join-Path $BackupDir 'install_state.json'
$LegacyRegFile = Join-Path $BackupDir 'hkcu_run.reg'

function Get-LegacyHyperRunFromRegFile {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    try {
        # reg.exe export 默认生成 UTF-16 LE，兼容 UTF-8
        $raw = Get-Content -LiteralPath $Path -Raw -Encoding Unicode -ErrorAction Stop
        if ($raw -notmatch 'com\.xiaomi\.hyperConnect') {
            $raw = Get-Content -LiteralPath $Path -Raw -Encoding UTF8 -ErrorAction Stop
        }
        $m = [regex]::Match($raw, '(?m)^"com\.xiaomi\.hyperConnect"="(.+)"\r?$')
        if ($m.Success) {
            return ([regex]::Replace($m.Groups[1].Value, '\\(["\\])', '$1'))
        }
    } catch {}
    return $null
}

function Remove-HkcuSubKeyIfEmpty {
    param([string]$SubKeyPath)
    try {
        $k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($SubKeyPath, $false)
        if (-not $k) { return }
        $isEmpty = ($k.SubKeyCount -eq 0 -and $k.ValueCount -eq 0)
        $k.Dispose()
        if ($isEmpty) {
            [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($SubKeyPath, $false)
        }
    } catch {}
}

function Remove-HkcuValue {
    param([string]$SubKeyPath, [string]$ValueName)
    try {
        $k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($SubKeyPath, $true)
        if ($k) {
            try { $k.DeleteValue($ValueName, $false) } finally { $k.Dispose() }
        }
    } catch {}
}

function Find-HyperConnectExe {
    $regKeys = @(
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\MiPcContinuity.exe',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths\MiPcContinuity.exe',
        'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\MiPcContinuity.exe'
    )
    foreach ($rk in $regKeys) {
        try {
            $p = (Get-ItemProperty -LiteralPath $rk -ErrorAction Stop).'(default)'
            if (-not [string]::IsNullOrWhiteSpace($p)) {
                $dir = Split-Path -Parent ($p.Trim().Trim('"'))
                for ($i = 0; $i -lt 4 -and $dir; $i++) {
                    $exe = Join-Path $dir 'hyperConnect.exe'
                    if (Test-Path -LiteralPath $exe) { return $exe }
                    $dir = Split-Path -Parent $dir
                }
            }
        } catch {}
    }

    $roots = @(
        (Join-Path $env:ProgramFiles 'MI\HyperConnect'),
        (Join-Path ${env:ProgramFiles(x86)} 'MI\HyperConnect')
    ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Unique

    foreach ($root in $roots) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        $latest = Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue |
            Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'hyperConnect.exe') } |
            Sort-Object { try { [version]$_.Name } catch { [version]'0.0.0.0' } } -Descending |
            Select-Object -First 1
        if ($latest) { return (Join-Path $latest.FullName 'hyperConnect.exe') }
    }
    return $null
}

Write-Host '=== 小米互联轻量版 一键卸载与还原 ===' -ForegroundColor Yellow

# 读取安装前备份状态
$state = $null
if (Test-Path -LiteralPath $StateFile) {
    try { $state = Get-Content -LiteralPath $StateFile -Raw -Encoding UTF8 | ConvertFrom-Json } catch {}
}

# 1. 停止轻量版与独立原生进程（若小米电脑管家运行中则不强杀 MiPcContinuity）
Stop-Process -Name 'MiHyperConnectLite' -Force -ErrorAction SilentlyContinue
$pcMgrRunning = @(Get-Process -Name 'XiaomiPCManager' -ErrorAction SilentlyContinue).Count -gt 0
if (-not $pcMgrRunning) {
    Stop-Process -Name 'MiPcContinuity' -Force -ErrorAction SilentlyContinue
}
for ($i = 0; $i -lt 15; $i++) {
    $stillLite = @(Get-Process -Name 'MiHyperConnectLite' -ErrorAction SilentlyContinue).Count -gt 0
    $stillCont = (-not $pcMgrRunning) -and (@(Get-Process -Name 'MiPcContinuity' -ErrorAction SilentlyContinue).Count -gt 0)
    if (-not $stillLite -and -not $stillCont) { break }
    Start-Sleep -Milliseconds 150
}

# 2. 移除所有轻量版开机自启项
Unregister-ScheduledTask -TaskName 'MiHyperConnectLite' -Confirm:$false -ErrorAction SilentlyContinue
Remove-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'MiHyperConnectLite' -ErrorAction SilentlyContinue

# 3. 清理自定义右键菜单与「发送到」快捷方式（使用 .NET Registry API 彻底规避 * 通配符展开）
try { [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree('Software\Classes\*\shell\MiHyperConnectLiteSend', $false) } catch {}
try { [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree('Software\Classes\Directory\shell\MiHyperConnectLiteSend', $false) } catch {}
$SendToLnk = Join-Path $env:APPDATA 'Microsoft\Windows\SendTo\小米互联发送.lnk'
if (Test-Path -LiteralPath $SendToLnk) {
    Remove-Item -LiteralPath $SendToLnk -Force -ErrorAction SilentlyContinue
}

# 还原 MiDropExtMenu（不留空键，不破坏安装前已有配置）
if ($state) {
    if (-not $state.miDropStarHadDisable) {
        Remove-HkcuValue -SubKeyPath 'Software\Classes\*\shell\MiDropExtMenu' -ValueName 'LegacyDisable'
    }
    if (-not $state.miDropStarExisted) {
        Remove-HkcuSubKeyIfEmpty -SubKeyPath 'Software\Classes\*\shell\MiDropExtMenu'
    }
    if (-not $state.miDropDirHadDisable) {
        Remove-HkcuValue -SubKeyPath 'Software\Classes\Directory\shell\MiDropExtMenu' -ValueName 'LegacyDisable'
    }
    if (-not $state.miDropDirExisted) {
        Remove-HkcuSubKeyIfEmpty -SubKeyPath 'Software\Classes\Directory\shell\MiDropExtMenu'
    }
} else {
    Remove-HkcuValue -SubKeyPath 'Software\Classes\*\shell\MiDropExtMenu' -ValueName 'LegacyDisable'
    Remove-HkcuSubKeyIfEmpty -SubKeyPath 'Software\Classes\*\shell\MiDropExtMenu'
    Remove-HkcuValue -SubKeyPath 'Software\Classes\Directory\shell\MiDropExtMenu' -ValueName 'LegacyDisable'
    Remove-HkcuSubKeyIfEmpty -SubKeyPath 'Software\Classes\Directory\shell\MiDropExtMenu'
}

# 4. 按安装前真实状态恢复原版小米互联开机自启（兼容 v1.0.0 遗留 hkcu_run.reg）
$hyperExe = Find-HyperConnectExe
$shouldRestoreRun = $true
$restoreVal = $null

if ($state) {
    $shouldRestoreRun = [bool]$state.hadHyperRun
    if ($state.origHyperRunValue) { $restoreVal = [string]$state.origHyperRunValue }
} elseif (Test-Path -LiteralPath $LegacyRegFile) {
    $legacyVal = Get-LegacyHyperRunFromRegFile -Path $LegacyRegFile
    if (-not [string]::IsNullOrWhiteSpace($legacyVal)) {
        $shouldRestoreRun = $true
        $restoreVal = $legacyVal
    } else {
        $shouldRestoreRun = $false
    }
}

if ($shouldRestoreRun) {
    if ([string]::IsNullOrWhiteSpace($restoreVal) -and $hyperExe) {
        $restoreVal = "`"$hyperExe`" --auto-launched"
    }
    if (-not [string]::IsNullOrWhiteSpace($restoreVal)) {
        Set-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'com.xiaomi.hyperConnect' -Value $restoreVal -ErrorAction SilentlyContinue
        Write-Host '已按安装前状态恢复原版小米互联开机自启。' -ForegroundColor Green
    }
    if ($hyperExe -and -not $pcMgrRunning) {
        Start-Process -FilePath $hyperExe -ArgumentList '--auto-launched' -WorkingDirectory (Split-Path -Parent $hyperExe) -ErrorAction SilentlyContinue
        Write-Host "已重新启动原版小米互联：$hyperExe" -ForegroundColor Green
    }
} else {
    Remove-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'com.xiaomi.hyperConnect' -ErrorAction SilentlyContinue
    Write-Host '安装前原版小米互联未开启自启，已保持关闭状态。' -ForegroundColor Green
}

Write-Host '卸载与还原完成！现在可安全删除本程序目录。' -ForegroundColor Green
