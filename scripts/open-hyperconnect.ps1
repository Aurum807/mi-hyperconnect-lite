#Requires -Version 5.1
$ErrorActionPreference = 'SilentlyContinue'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
$LiteExe = Join-Path $RootDir 'MiHyperConnectLite.exe'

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

if (Test-Path -LiteralPath $LiteExe) {
    & $LiteExe --yield
    for ($i = 0; $i -lt 10; $i++) {
        if (@(Get-Process -Name 'MiPcContinuity' -ErrorAction SilentlyContinue).Count -eq 0) { break }
        Start-Sleep -Milliseconds 150
    }
}

$pcMgrRunning = @(Get-Process -Name 'XiaomiPCManager' -ErrorAction SilentlyContinue).Count -gt 0
if (-not $pcMgrRunning) {
    Stop-Process -Name 'MiPcContinuity' -Force -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 20; $i++) {
        if (@(Get-Process -Name 'MiPcContinuity' -ErrorAction SilentlyContinue).Count -eq 0) { break }
        Start-Sleep -Milliseconds 150
    }
}

$HyperExe = Find-HyperConnectExe
if ($HyperExe) {
    Start-Process -FilePath $HyperExe -WorkingDirectory (Split-Path -Parent $HyperExe)
} else {
    Write-Warning '未找到官方小米互联服务主程序 hyperConnect.exe。'
}
