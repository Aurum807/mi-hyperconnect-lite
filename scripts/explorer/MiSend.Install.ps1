param([Parameter(Mandatory)][long]$Deadline)
$ErrorActionPreference = 'Stop'
# An unanswered UAC prompt can outlive the process requesting elevation.
if ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() -ge $Deadline) {
    throw 'The registration request has expired. Please toggle the Explorer menu again.'
}
Write-Host "Registering Mi HyperConnect Lite Explorer extension from $PSScriptRoot"
Add-AppxPackage -Path (Join-Path $PSScriptRoot 'MiSend.msix') -ExternalLocation $PSScriptRoot -AllowUnsigned
