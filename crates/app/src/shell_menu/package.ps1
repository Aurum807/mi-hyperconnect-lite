$ErrorActionPreference = 'Stop'
$name = 'MiHyperConnectLite.Explorer'
$publisher = 'CN=MiHyperConnectLite, OID.2.25.311729368913984317654407730594956997722=1'
$root = $env:MI_MENU_ROOT
$action = $env:MI_MENU_ACTION
$installed = Get-AppxPackage -Name $name | Where-Object Publisher -eq $publisher
if ($action -eq 'Status') {
    if ($installed) { 'Installed' } else { 'Missing' }
    return
}
if ($action -eq 'Remove') {
    $installed | ForEach-Object { Remove-AppxPackage -Package $_.PackageFullName }
    return
}
if ($action -ne 'Install') { throw 'Unknown Explorer package operation' }
foreach ($item in 'MiSend.dll','MiSend.ico','MiSend.msix','mi-hyperconnect.exe') {
    if (!(Test-Path -LiteralPath (Join-Path $root $item) -PathType Leaf)) {
        throw "Missing Explorer component: $item"
    }
}
$msix = Join-Path $root 'MiSend.msix'
if ($installed) { $installed | ForEach-Object { Remove-AppxPackage -Package $_.PackageFullName } }
if (([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Add-AppxPackage -Path $msix -ExternalLocation $root -AllowUnsigned
} else {
    # Pass paths as data, including spaces, quotes and non-ASCII characters.
    $data = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($root))
    $script = '$ErrorActionPreference="Stop"; $dir=[Text.Encoding]::Unicode.GetString([Convert]::FromBase64String("' + $data + '")); Add-AppxPackage -Path (Join-Path $dir "MiSend.msix") -ExternalLocation $dir -AllowUnsigned'
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
    $child = Start-Process -FilePath "$PSHOME\powershell.exe" -Verb RunAs -WindowStyle Hidden -ArgumentList "-NoProfile -NonInteractive -EncodedCommand $encoded" -PassThru -Wait
    if ($child.ExitCode -ne 0) { throw 'Windows declined unsigned package registration' }
}
if (!(Get-AppxPackage -Name $name | Where-Object Publisher -eq $publisher)) {
    throw 'Explorer package not registered for this user'
}
