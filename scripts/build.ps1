#Requires -Version 5.1
$ErrorActionPreference = 'Stop'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
$SrcFile = Join-Path $RootDir 'src\MiHyperConnectLite.cs'
$OutFile = Join-Path $RootDir 'MiHyperConnectLite.exe'
$IconFile = Join-Path $RootDir 'assets\app.ico'
$ManifestFile = Join-Path $RootDir 'assets\app.manifest'
$WindowsDir = if (-not [string]::IsNullOrWhiteSpace($env:WINDIR)) { $env:WINDIR } else { [Environment]::GetFolderPath('Windows') }
$CscPath64 = Join-Path $WindowsDir 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$CscPath32 = Join-Path $WindowsDir 'Microsoft.NET\Framework\v4.0.30319\csc.exe'
$CscPath = if (Test-Path -LiteralPath $CscPath64) { $CscPath64 } else { $CscPath32 }

if (-not (Test-Path -LiteralPath $CscPath)) {
    Write-Error "未找到 .NET Framework 4.x 编译器（已检查 $CscPath64 与 $CscPath32）。"
    exit 1
}

$cscArgs = @(
    '/nologo',
    '/target:winexe',
    '/optimize+',
    '/codepage:65001',
    '/warn:4',
    '/warnaserror+',
    "/out:$OutFile",
    '/reference:System.Windows.Forms.dll',
    '/reference:System.Drawing.dll',
    '/reference:System.Core.dll',
    '/reference:System.Web.Extensions.dll',
    '/reference:System.ServiceProcess.dll',
    '/reference:System.Security.dll'
)

if (Test-Path -LiteralPath $IconFile) {
    $cscArgs += "/win32icon:$IconFile"
}
if (Test-Path -LiteralPath $ManifestFile) {
    $cscArgs += "/win32manifest:$ManifestFile"
}
$cscArgs += $SrcFile

& $CscPath @cscArgs

if ($LASTEXITCODE -ne 0) {
    Write-Error '编译失败！'
    exit $LASTEXITCODE
}

Write-Host "编译成功：$OutFile" -ForegroundColor Green
