$ErrorActionPreference = 'Stop'
$name = 'MiHyperConnectLite.Explorer'
$publisher = 'CN=MiHyperConnectLite, OID.2.25.311729368913984317654407730594956997722=1'
$root = $env:MI_MENU_ROOT
$action = $env:MI_MENU_ACTION
$installed = Get-AppxPackage -Name $name | Where-Object Publisher -eq $publisher
if ($action -eq 'Status') {
    if ($installed) { exit 0 }
    exit 3
}
if ($action -eq 'Remove') {
    $installed | ForEach-Object { Remove-AppxPackage -Package $_.PackageFullName }
    return
}
if ($action -ne 'Install') { throw 'Unknown Explorer package operation' }
foreach ($item in 'MiSend.dll','MiSend.ico','MiSend.msix','MiSend.Install.ps1','mi-hyperconnect.exe') {
    if (!(Test-Path -LiteralPath (Join-Path $root $item) -PathType Leaf)) {
        throw "Missing Explorer component: $item"
    }
}
if ($installed) { $installed | ForEach-Object { Remove-AppxPackage -Package $_.PackageFullName } }
$helper = Join-Path $root 'MiSend.Install.ps1'
$child = Start-Process -FilePath "$PSHOME\powershell.exe" -Verb RunAs -ArgumentList ('-NoProfile -NonInteractive -File "' + $helper + '" -Deadline ' + $env:MI_MENU_DEADLINE) -PassThru
if (!$child.WaitForExit(30000)) { throw 'Explorer installer timed out' }
if ($child.ExitCode -ne 0) { throw 'Windows declined unsigned package registration' }
if (!(Get-AppxPackage -Name $name | Where-Object Publisher -eq $publisher)) {
    throw 'Explorer package not registered for this user'
}
