[CmdletBinding()]
param(
    [string]$InstallDirectory = "$env:ProgramFiles\FactorEasyPro\Host"
)
$ErrorActionPreference = 'Stop'
$serviceName = 'FactorEasyProHost'
$sourceExe = Join-Path $PSScriptRoot 'factor-easypro-host.exe'

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this script from an elevated PowerShell session.'
}
if (-not (Test-Path -LiteralPath $sourceExe -PathType Leaf)) {
    throw "Host executable not found beside this script: $sourceExe"
}

$existing = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
if ($existing) {
    if ($existing.Status -ne 'Stopped') {
        Stop-Service -Name $serviceName -Force
        $existing.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
    }
    & sc.exe delete $serviceName | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Could not remove the previous Host service registration.' }
    Start-Sleep -Seconds 2
}

New-Item -ItemType Directory -Path $InstallDirectory -Force | Out-Null
$targetExe = Join-Path $InstallDirectory 'factor-easypro-host.exe'
Copy-Item -LiteralPath $sourceExe -Destination $targetExe -Force

& sc.exe create $serviceName binPath= "`"$targetExe`"" start= demand obj= 'NT AUTHORITY\LocalService' DisplayName= 'Factor-easyPro Host (prototype)'
if ($LASTEXITCODE -ne 0) { throw 'Windows Service registration failed.' }
& sc.exe description $serviceName 'Factor-easyPro local Host prototype; loopback-only, not production-ready.'
if ($LASTEXITCODE -ne 0) { throw 'Could not set service description.' }
& sc.exe failure $serviceName reset= 86400 actions= restart/5000/restart/15000 | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Could not configure Windows Service recovery actions.' }

Write-Host 'Host service registered but NOT started.'
Write-Host 'Before starting, provision FACTOR_HOST_DATABASE_URL and FACTOR_HOST_API_TOKEN in the machine service environment.'
Write-Host 'Prototype secrets are not protected by a dedicated secret store; do not use production credentials.'
Write-Host 'The service refuses non-loopback binding. Do not expose it to LAN.'
