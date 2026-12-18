#Requires -Version 5.1
$ErrorActionPreference = 'Stop'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
$SrcFile = Join-Path $RootDir 'src\MiHyperConnectLite.cs'
$OutFile = Join-Path $RootDir 'MiHyperConnectLite.exe'
$CscPath = 'C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe'

if (-not (Test-Path $CscPath)) {
    Write-Error "未找到 .NET Framework 4.x 编译器：$CscPath"
    exit 1
}

& $CscPath /nologo /target:winexe /optimize+ /codepage:65001 `
    "/out:$OutFile" `
    /reference:System.Windows.Forms.dll `
    /reference:System.Drawing.dll `
    /reference:System.Core.dll `
    /reference:System.Web.Extensions.dll `
    $SrcFile

if ($LASTEXITCODE -ne 0) {
    Write-Error '编译失败！'
    exit $LASTEXITCODE
}

Write-Host "编译成功：$OutFile" -ForegroundColor Green
