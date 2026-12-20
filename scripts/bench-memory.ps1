<#
.SYNOPSIS
    Reproducible memory & CPU benchmark for mi-hyperconnect-rs (Windows).
.DESCRIPTION
    Captures Working Set, Private Working Set (WorkingSet - Private), Commit Size (PrivateMemorySize64),
    and cumulative CPU seconds for mi-hyperconnect.exe and any legacy/official Xiaomi interconnect processes.
    Recommended premise: run after 5 minutes idle post-boot or 60 seconds after closing Settings window.
#>
param(
    [int]$SampleSeconds = 10,
    [string]$OutFile = ""
)

$ErrorActionPreference = "SilentlyContinue"
$targetNames = @("mi-hyperconnect", "MiHyperConnectLite", "MiPcContinuity", "MiPcContinuityService", "micont_service", "MiHyperConnect")

function Get-Snapshot {
    $rows = @()
    $procs = Get-Process | Where-Object { $targetNames -contains $_.ProcessName }
    foreach ($p in $procs) {
        $perf = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess = $($p.Id)"
        $privWsMb = if ($perf -and $null -ne $perf.WorkingSetPrivate) {
            [math]::Round($perf.WorkingSetPrivate / 1MB, 2)
        } else {
            [math]::Round($p.PrivateMemorySize64 / 1MB, 2)
        }
        $rows += [PSCustomObject]@{
            Name        = $p.ProcessName
            PID         = $p.Id
            WS_MB       = [math]::Round($p.WorkingSet64 / 1MB, 2)
            PrivateWS_MB= $privWsMb
            Commit_MB   = [math]::Round($p.PrivateMemorySize64 / 1MB, 2)
            CPU_s       = [math]::Round($p.CPU, 3)
            Path        = $p.Path
        }
    }
    return $rows
}

Write-Host "=== Mi HyperConnect Memory Benchmark (Start) ===" -ForegroundColor Cyan
$s1 = Get-Snapshot
if ($s1.Count -eq 0) {
    Write-Warning "No matching processes found."
    exit 0
}
$s1 | Format-Table Name, PID, WS_MB, PrivateWS_MB, Commit_MB, CPU_s -AutoSize

Write-Host "Waiting $SampleSeconds s to measure average CPU delta..." -ForegroundColor DarkGray
Start-Sleep -Seconds $SampleSeconds
$s2 = Get-Snapshot

$report = @()
foreach ($r2 in $s2) {
    $r1 = $s1 | Where-Object { $_.PID -eq $r2.PID } | Select-Object -First 1
    $cpuDelta = if ($r1) { [math]::Round($r2.CPU_s - $r1.CPU_s, 3) } else { 0 }
    $avgCpuPct = [math]::Round(($cpuDelta / [math]::Max($SampleSeconds, 1)) * 100, 2)
    $report += [PSCustomObject]@{
        Name          = $r2.Name
        PID           = $r2.PID
        WS_MB         = $r2.WS_MB
        PrivateWS_MB  = $r2.PrivateWS_MB
        Commit_MB     = $r2.Commit_MB
        CPU_Delta_s   = $cpuDelta
        Avg_CPU_Pct   = $avgCpuPct
    }
}

Write-Host "=== Benchmark Result (${SampleSeconds}s window) ===" -ForegroundColor Green
$report | Format-Table -AutoSize
$totalPriv = [math]::Round(($report | Measure-Object -Property PrivateWS_MB -Sum).Sum, 2)
$totalWs   = [math]::Round(($report | Measure-Object -Property WS_MB -Sum).Sum, 2)
Write-Host "Total Working Set: $totalWs MB | Total Private Working Set: $totalPriv MB" -ForegroundColor Yellow

if ($OutFile) {
    $payload = [PSCustomObject]@{
        Timestamp = (Get-Date).ToString("o")
        WindowSec = $SampleSeconds
        OS        = (Get-CimInstance Win32_OperatingSystem).Caption
        Processes = $report
        TotalWS_MB = $totalWs
        TotalPrivateWS_MB = $totalPriv
    }
    $payload | ConvertTo-Json -Depth 4 | Set-Content -Path $OutFile -Encoding UTF8
    Write-Host "Saved JSON report to $OutFile"
}
