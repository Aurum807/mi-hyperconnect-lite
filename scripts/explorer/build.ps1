param([Parameter(Mandatory)][string]$Destination)
$ErrorActionPreference = 'Stop'
$dest = (Resolve-Path -LiteralPath $Destination).Path
$vswhere = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'Install Visual Studio C++ x64 build tools and Windows SDK' }
$dev = Join-Path $vs 'Common7\Tools\VsDevCmd.bat'
$stage = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot "../../target/explorer-$([guid]::NewGuid())"))
$previousDev = $env:MI_VS_DEV
$pushed = $false
try {
    $assets = New-Item -ItemType Directory -Path "$stage\assets" -Force
    Copy-Item -LiteralPath "$PSScriptRoot\AppxManifest.xml" -Destination $assets.FullName
    Copy-Item -LiteralPath "$PSScriptRoot\..\..\crates\app\assets\app.ico" -Destination "$dest\MiSend.ico"
    Add-Type -AssemblyName System.Drawing
    $icon = New-Object System.Drawing.Icon("$dest\MiSend.ico",256,256)
    $bitmap = $icon.ToBitmap()
    foreach ($size in 150,44) {
        $logo = if ($size -eq 150) {'Logo.png'} else {'Small.png'}
        $scaled = New-Object System.Drawing.Bitmap($bitmap,$size,$size)
        $scaled.Save("$assets\$logo", [System.Drawing.Imaging.ImageFormat]::Png)
        $scaled.Dispose()
    }
    $bitmap.Dispose()
    $icon.Dispose()
    Push-Location -LiteralPath $stage
    $pushed = $true
    Copy-Item "$PSScriptRoot\Menu.cpp","$PSScriptRoot\Smoke.cpp","$dest\MiSend.ico" .
    $env:MI_VS_DEV = $dev
    # Sparse packages intentionally reference the EXE and DLL outside the MSIX.
    cmd.exe /d /c 'call "%MI_VS_DEV%" -arch=x64 -host_arch=x64 && cl /nologo /utf-8 /std:c++17 /O2 /MT /EHsc /LD Menu.cpp shlwapi.lib ole32.lib runtimeobject.lib /link /OUT:MiSend.dll && cl /nologo /utf-8 /std:c++17 /MT /EHsc Smoke.cpp ole32.lib && Smoke.exe && makeappx pack /o /nv /d assets /p MiSend.msix'
    if ($LASTEXITCODE) { throw 'Failed to build Explorer extension' }
    Copy-Item MiSend.dll,MiSend.msix $dest -Force
    Copy-Item -LiteralPath "$PSScriptRoot\MiSend.Install.ps1" -Destination $dest -Force
} finally {
    if ($pushed) { Pop-Location }
    $env:MI_VS_DEV = $previousDev
    if (Test-Path -LiteralPath $stage) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
