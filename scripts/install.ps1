#Requires -Version 5.1
$ErrorActionPreference = 'Stop'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
$ExePath = Join-Path $RootDir 'MiHyperConnectLite.exe'
$IconsDir = Join-Path $RootDir 'icons'
$BackupDir = Join-Path $RootDir 'backup'
$StateFile = Join-Path $BackupDir 'install_state.json'

function Get-LegacyHyperRunFromRegFile {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    try {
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

function Test-XiaomiPcManagerConflict {
    if (@(Get-Process -Name 'XiaomiPCManager' -ErrorAction SilentlyContinue).Count -gt 0) {
        return $true
    }
    $markerSet = $false
    foreach ($pair in @(
        @([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64),
        @([Microsoft.Win32.RegistryHive]::CurrentUser, [Microsoft.Win32.RegistryView]::Default)
    )) {
        try {
            $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($pair[0], $pair[1])
            try {
                $k = $base.OpenSubKey('SOFTWARE\MI\HyperConnect\InterconnectConflict')
                if ($k) {
                    try {
                        $v = $k.GetValue('XiaomiPCManager')
                        if ($null -ne $v -and [int]$v -eq 1) { $markerSet = $true }
                    } finally { $k.Dispose() }
                }
            } finally { $base.Dispose() }
        } catch {}
        if ($markerSet) { break }
    }
    if (-not $markerSet) { return $false }
    try {
        $hklm64 = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
        try {
            $k = $hklm64.OpenSubKey('SOFTWARE\Timi Personal Computing\Update\Clients\XiaomiPCManager')
            if ($k) {
                try {
                    $ip = [string]$k.GetValue('InstallPath')
                    if (-not [string]::IsNullOrWhiteSpace($ip)) {
                        $exe = Join-Path ($ip.Trim().Trim('"')) 'XiaomiPcManager.exe'
                        if (Test-Path -LiteralPath $exe) { return $true }
                    }
                } finally { $k.Dispose() }
            }
        } finally { $hklm64.Dispose() }
    } catch {}
    return $false
}

function Find-HyperConnectInstall {
    $regKeys = @(
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\MiPcContinuity.exe',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths\MiPcContinuity.exe',
        'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\MiPcContinuity.exe'
    )
    foreach ($rk in $regKeys) {
        try {
            $p = (Get-ItemProperty -LiteralPath $rk -ErrorAction Stop).'(default)'
            if (-not [string]::IsNullOrWhiteSpace($p)) {
                $clean = $p.Trim().Trim('"')
                if (Test-Path -LiteralPath $clean) {
                    $dir = Split-Path -Parent $clean
                    for ($i = 0; $i -lt 4 -and $dir; $i++) {
                        if (Test-Path -LiteralPath (Join-Path $dir 'hyperConnect.exe')) {
                            return @{ ContinuityExe = $clean; InstallDir = $dir }
                        }
                        $dir = Split-Path -Parent $dir
                    }
                    return @{ ContinuityExe = $clean; InstallDir = (Split-Path -Parent $clean) }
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
            Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'resources\native-interconnect\win32\MiPcContinuity.exe') } |
            Sort-Object { try { [version]$_.Name } catch { [version]'0.0.0.0' } } -Descending |
            Select-Object -First 1
        if ($latest) {
            return @{
                ContinuityExe = (Join-Path $latest.FullName 'resources\native-interconnect\win32\MiPcContinuity.exe')
                InstallDir = $latest.FullName
            }
        }
    }
    return $null
}

Write-Host '=== 小米互联轻量版 v1.3.3 一键安装 ===' -ForegroundColor Cyan

# 0. 检查是否在临时目录或压缩包预览目录中运行
$sysTemp = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath()).TrimEnd('\') + '\'
$normRoot = [System.IO.Path]::GetFullPath($RootDir).TrimEnd('\') + '\'
if ($normRoot.StartsWith($sysTemp, [System.StringComparison]::OrdinalIgnoreCase) -or
    $normRoot -match '\\AppData\\Local\\Temp\\' -or
    $normRoot -match '\\INetCache\\') {
    Write-Warning '检测到当前正从临时目录运行，请先将压缩包完整解压到固定文件夹（如 D:\Tools\MiHyperConnectLite）后再安装！'
    exit 1
}

# 1. 动态检测官方小米互联安装目录（兼容自定义盘符）
$miInfo = Find-HyperConnectInstall
if (-not $miInfo) {
    Write-Error '未检测到小米互联服务（已检查注册表 App Paths 与 Program Files\MI\HyperConnect）。请先安装官方小米互联服务后再运行本安装程序。'
    exit 1
}
Write-Host "已检测到官方底层组件：$($miInfo.ContinuityExe)" -ForegroundColor Green

# 2. 检查核心 Windows 服务与小米电脑管家冲突
foreach ($svcName in @('micont_service', 'MiPcContinuityService')) {
    $svc = Get-Service -Name $svcName -ErrorAction SilentlyContinue
    if (-not $svc) {
        Write-Warning "未检测到系统服务 $svcName，请确认官方小米互联服务安装完整。"
    } elseif ($svc.Status -ne 'Running') {
        Write-Warning "系统服务 $svcName 当前状态为 $($svc.Status)，建议先启动官方小米互联服务一次以完成服务初始化。"
    }
}

if (Test-XiaomiPcManagerConflict) {
    Write-Warning '检测到「小米电脑管家」正在运行或已启用互联接管标记，两者可能争用互联通道。轻量版启动后会自动避让管家进程。'
}

try {
    $pubProfiles = @(Get-NetConnectionProfile -ErrorAction SilentlyContinue | Where-Object { $_.NetworkCategory -eq 'Public' -and $_.IPv4Connectivity -ne 'Disconnected' })
    if ($pubProfiles.Count -gt 0) {
        $names = ($pubProfiles | ForEach-Object { "$($_.InterfaceAlias)($($_.Name))" }) -join '、'
        Write-Warning "提示：当前网络 [$names] 为「公用网络」。若遇到手机/平板向电脑发文件连接超时，建议在 Windows 网络设置中切换为「专用网络」，或检查防火墙/杀毒软件是否放行了 MiPcContinuity.exe。"
    }
} catch {}

# 3. 若尚未编译可执行文件，自动编译
if (-not (Test-Path -LiteralPath $ExePath)) {
    Write-Host '正在编译 MiHyperConnectLite.exe ...'
    & (Join-Path $ScriptDir 'build.ps1')
    if (-not (Test-Path -LiteralPath $ExePath)) {
        Write-Error '编译未生成 MiHyperConnectLite.exe。'
        exit 1
    }
}

# 4. 尝试从本机原版提取官方图标（正确路径：Assets\midrop_logo.ico；不存在则回退内置矢量图标）
New-Item -ItemType Directory -Path $IconsDir -Force | Out-Null
$continuityDir = Split-Path -Parent $miInfo.ContinuityExe
$icoCandidates = @(
    (Join-Path $continuityDir 'Assets\midrop_logo.ico'),
    (Join-Path $continuityDir 'Assets\midrop\midrop_logo.ico')
)
foreach ($src in $icoCandidates) {
    if (Test-Path -LiteralPath $src) {
        Copy-Item -LiteralPath $src -Destination (Join-Path $IconsDir 'midrop_logo.ico') -Force
        break
    }
}
$extractedIco = Join-Path $IconsDir 'midrop_logo.ico'
$IconValue = if (Test-Path -LiteralPath $extractedIco) { $extractedIco } else { $ExePath }

# 5. 保存安装前原始状态（仅首次安装时写入，兼容 v1.0.0 升级保留 hkcu_run.reg）
New-Item -ItemType Directory -Path $BackupDir -Force | Out-Null
$LegacyRegFile = Join-Path $BackupDir 'hkcu_run.reg'
if (-not (Test-Path -LiteralPath $StateFile)) {
    $runPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $origRunVal = $null
    $hadRunVal = $false
    try {
        $props = Get-ItemProperty -LiteralPath $runPath -ErrorAction Stop
        if ($props.PSObject.Properties.Name -contains 'com.xiaomi.hyperConnect') {
            $hadRunVal = $true
            $origRunVal = [string]$props.'com.xiaomi.hyperConnect'
        }
    } catch {}

    # 若从 v1.0.0 升级而来（已有 hkcu_run.reg 但无 install_state.json），优先读取原备份记录
    if (-not $hadRunVal -and (Test-Path -LiteralPath $LegacyRegFile)) {
        $legacyRun = Get-LegacyHyperRunFromRegFile -Path $LegacyRegFile
        if (-not [string]::IsNullOrWhiteSpace($legacyRun)) {
            $hadRunVal = $true
            $origRunVal = $legacyRun
        }
    }

    $miDropStarKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Classes\*\shell\MiDropExtMenu')
    $miDropStarExisted = ($null -ne $miDropStarKey)
    $miDropStarHadDisable = $false
    if ($miDropStarKey) {
        try { $miDropStarHadDisable = ($miDropStarKey.GetValueNames() -contains 'LegacyDisable') } finally { $miDropStarKey.Dispose() }
    }

    $miDropDirKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Classes\Directory\shell\MiDropExtMenu')
    $miDropDirExisted = ($null -ne $miDropDirKey)
    $miDropDirHadDisable = $false
    if ($miDropDirKey) {
        try { $miDropDirHadDisable = ($miDropDirKey.GetValueNames() -contains 'LegacyDisable') } finally { $miDropDirKey.Dispose() }
    }

    $stateObj = [ordered]@{
        installedAt = (Get-Date).ToString('o')
        hadHyperRun = $hadRunVal
        origHyperRunValue = $origRunVal
        miDropStarExisted = $miDropStarExisted
        miDropDirExisted = $miDropDirExisted
        miDropStarHadDisable = $miDropStarHadDisable
        miDropDirHadDisable = $miDropDirHadDisable
        autostartMode = 'none'
        installDir = $miInfo.InstallDir
    }
    [System.IO.File]::WriteAllText($StateFile, ($stateObj | ConvertTo-Json -Depth 4), (New-Object System.Text.UTF8Encoding $false))
    if (-not (Test-Path -LiteralPath $LegacyRegFile)) {
        try { & reg.exe export 'HKCU\Software\Microsoft\Windows\CurrentVersion\Run' $LegacyRegFile /y | Out-Null } catch {}
    }
}

# 6. 关闭原版小米互联主程序开机自启并停止正在运行的进程
try {
    Remove-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'com.xiaomi.hyperConnect' -ErrorAction SilentlyContinue
} catch {}
Stop-Process -Name 'hyperConnect' -Force -ErrorAction SilentlyContinue
Stop-Process -Name 'MiHyperConnectLite' -Force -ErrorAction SilentlyContinue
for ($i = 0; $i -lt 15; $i++) {
    if (@(Get-Process -Name 'MiHyperConnectLite' -ErrorAction SilentlyContinue).Count -eq 0 -and
        @(Get-Process -Name 'hyperConnect' -ErrorAction SilentlyContinue).Count -eq 0) { break }
    Start-Sleep -Milliseconds 150
}

# 7. 配置右键菜单「用小米互联发送」+「发送到」快捷方式（使用 .NET Registry API 彻底规避 * 通配符展开）
foreach ($subPath in @('Software\Classes\*\shell\MiHyperConnectLiteSend', 'Software\Classes\Directory\shell\MiHyperConnectLiteSend')) {
    $k = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($subPath)
    try {
        $k.SetValue('', '用小米互联发送', [Microsoft.Win32.RegistryValueKind]::String)
        $k.SetValue('Icon', $IconValue, [Microsoft.Win32.RegistryValueKind]::String)
        $k.SetValue('MultiSelectModel', 'Player', [Microsoft.Win32.RegistryValueKind]::String)
    } finally { $k.Dispose() }
    $ck = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("$subPath\command")
    try {
        $ck.SetValue('', "`"$ExePath`" --send `"%1`"", [Microsoft.Win32.RegistryValueKind]::String)
    } finally { $ck.Dispose() }
}

# 隐藏原版会拉起 Electron 主程序的右键菜单项
foreach ($hidePath in @('Software\Classes\*\shell\MiDropExtMenu', 'Software\Classes\Directory\shell\MiDropExtMenu')) {
    $hk = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($hidePath)
    try {
        $hk.SetValue('LegacyDisable', '', [Microsoft.Win32.RegistryValueKind]::String)
    } finally { $hk.Dispose() }
}

# 添加「发送到」菜单项
$SendToDir = Join-Path $env:APPDATA 'Microsoft\Windows\SendTo'
if (-not (Test-Path -LiteralPath $SendToDir)) {
    New-Item -ItemType Directory -Path $SendToDir -Force | Out-Null
}
$SendToLnk = Join-Path $SendToDir '小米互联发送.lnk'
$ws = New-Object -ComObject WScript.Shell
$sc = $null
try {
    $sc = $ws.CreateShortcut($SendToLnk)
    $sc.TargetPath = $ExePath
    $sc.Arguments = '--send'
    $sc.WorkingDirectory = $RootDir
    $sc.IconLocation = "$IconValue,0"
    $sc.Save()
} finally {
    if ($sc) { [System.Runtime.InteropServices.Marshal]::ReleaseComObject($sc) | Out-Null }
    if ($ws) { [System.Runtime.InteropServices.Marshal]::ReleaseComObject($ws) | Out-Null }
}

# 8. 注册开机自启（优先计划任务，若受策略限制则自动降级为 HKCU Run）
$autostartMode = 'none'
$TaskName = 'MiHyperConnectLite'
$currentUser = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name

try {
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false -ErrorAction SilentlyContinue
    $Action = New-ScheduledTaskAction -Execute $ExePath -WorkingDirectory $RootDir
    $Trigger = New-ScheduledTaskTrigger -AtLogOn -User $currentUser
    $Trigger.Delay = 'PT15S'
    $Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 0) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
    $Principal = New-ScheduledTaskPrincipal -UserId $currentUser -LogonType Interactive -RunLevel Limited
    Register-ScheduledTask -TaskName $TaskName -Action $Action -Trigger $Trigger -Settings $Settings -Principal $Principal -Description '小米互联轻量版后台服务（双向文件互传 + 跨设备剪贴板同步）' -ErrorAction Stop | Out-Null
    $autostartMode = 'task'
    # 清理可能残留的 Run 降级项
    Remove-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'MiHyperConnectLite' -ErrorAction SilentlyContinue
    Write-Host '已配置开机自启：计划任务 MiHyperConnectLite（登录后延迟 15 秒启动）' -ForegroundColor Green
} catch {
    Write-Warning "计划任务注册失败（$($_.Exception.Message)），已自动改用当前用户启动项 HKCU\Run。"
    Set-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'MiHyperConnectLite' -Value "`"$ExePath`""
    $autostartMode = 'run'
}

# 更新 autostartMode 到状态文件
try {
    $loaded = Get-Content -LiteralPath $StateFile -Raw -Encoding UTF8 | ConvertFrom-Json
    $loaded.autostartMode = $autostartMode
    [System.IO.File]::WriteAllText($StateFile, ($loaded | ConvertTo-Json -Depth 4), (New-Object System.Text.UTF8Encoding $false))
} catch {}

# 9. 立即启动并打开账号与状态窗口
Start-Process -FilePath $ExePath -ArgumentList '--login' -WorkingDirectory $RootDir

Write-Host ''
Write-Host '安装完成！' -ForegroundColor Green
Write-Host '- 后台已启用：双向文件互传 + 跨设备剪贴板同步（文字/图片/文件）'
Write-Host '- 右键任意文件/文件夹 -> 「用小米互联发送」或「发送到 -> 小米互联发送」'
Write-Host '- 双击右下角托盘图标可随时打开账号与运行状态界面'
Write-Host '- 若为全新安装，请在弹出的界面中按提示扫码登录并确认隐私政策（可点击「自定义文件存储路径」修改保存目录）'
Write-Host '- 如需完整还原为安装前状态，运行「一键卸载还原.bat」即可'
