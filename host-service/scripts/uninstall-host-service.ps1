[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$serviceName = 'FactorEasyProHost'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this script from an elevated PowerShell session.'
}

$existing = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
if (-not $existing) {
    Write-Host 'Factor-easyPro Host service is not registered.'
    exit 0
}
if ($existing.Status -ne 'Stopped') {
    Stop-Service -Name $serviceName -Force
    $existing.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
}
& sc.exe delete $serviceName | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Windows Service removal failed.' }
Write-Host 'Factor-easyPro Host service registration removed. The binary and database were not deleted.'
