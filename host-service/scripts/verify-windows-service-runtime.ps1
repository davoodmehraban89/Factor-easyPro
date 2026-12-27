[CmdletBinding()]
param(
    [string]$InstallDirectory = "$env:RUNNER_TEMP\FactorEasyProHostServiceRuntimeTest",
    [string]$StageDirectory = '',
    [int]$Port = 18787
)

$ErrorActionPreference = 'Stop'
$serviceName = 'FactorEasyProHost'
if ([string]::IsNullOrWhiteSpace($StageDirectory)) {
    $stageDirectory = $PSScriptRoot
} else {
    $stageDirectory = (Resolve-Path -LiteralPath $StageDirectory).Path
}
$installScript = Join-Path $stageDirectory 'install-host-service.ps1'
$uninstallScript = Join-Path $stageDirectory 'uninstall-host-service.ps1'
foreach ($requiredFile in @('factor-easypro-host.exe', 'install-host-service.ps1', 'uninstall-host-service.ps1')) {
    if (-not (Test-Path -LiteralPath (Join-Path $stageDirectory $requiredFile) -PathType Leaf)) {
        throw "Windows runtime stage is incomplete; missing $requiredFile."
    }
}
$databaseName = "factor_host_ci_$([Guid]::NewGuid().ToString('N').Substring(0, 12))"
$serviceInstalled = $false
$databaseCreated = $false
$postgresWasRunning = $false
$postgresServiceName = $null
$postgresOriginalStartType = $null
$postgresPassword = 'root'
$apiToken = "factor-host-ci-$([Guid]::NewGuid().ToString('N'))-synthetic-only"
$serviceRegistryPath = "HKLM:\SYSTEM\CurrentControlSet\Services\$serviceName"

function Invoke-Psql {
    param([string]$Database, [string]$Sql)
    & $script:psql -X -v ON_ERROR_STOP=1 -h 127.0.0.1 -U postgres -d $Database -c $Sql
    if ($LASTEXITCODE -ne 0) {
        throw "psql failed for database '$Database' with exit code $LASTEXITCODE."
    }
}

try {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Run this runtime verification from an elevated PowerShell session.'
    }

    $postgresService = Get-Service -Name 'postgresql-x64-*' -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -First 1
    if (-not $postgresService) {
        throw 'The Windows runner has no preinstalled PostgreSQL service (expected postgresql-x64-17).'
    }
    $postgresServiceName = $postgresService.Name
    $postgresWasRunning = $postgresService.Status -eq 'Running'
    $postgresStartMode = (Get-CimInstance Win32_Service -Filter "Name='$postgresServiceName'").StartMode
    $postgresOriginalStartType = switch ($postgresStartMode) {
        'Disabled' { 'Disabled' }
        'Auto' { 'Automatic' }
        default { 'Manual' }
    }
    if (-not $postgresWasRunning) {
        # GitHub's Windows image ships PostgreSQL installed but disabled.
        if ($postgresStartMode -eq 'Disabled') {
            Set-Service -Name $postgresServiceName -StartupType Manual
        }
        Start-Service -Name $postgresServiceName
    }
    (Get-Service -Name $postgresServiceName).WaitForStatus('Running', [TimeSpan]::FromSeconds(60))

    if ($env:PGBIN) {
        $script:psql = Join-Path $env:PGBIN 'psql.exe'
    } else {
        $script:psql = (Get-Command 'psql.exe' -ErrorAction Stop).Source
    }
    if (-not (Test-Path -LiteralPath $script:psql -PathType Leaf)) {
        throw "PostgreSQL client was not found at $script:psql."
    }

    $env:PGPASSWORD = $postgresPassword
    Invoke-Psql -Database 'postgres' -Sql "CREATE DATABASE $databaseName"
    $databaseCreated = $true

    # Set this before invoking the installer so finally can clean up a
    # partially-created SCM registration if installation fails midway.
    $serviceInstalled = $true
    & $installScript -InstallDirectory $InstallDirectory
    if ($LASTEXITCODE -ne 0) { throw 'Windows Host service registration failed.' }

    $service = Get-CimInstance Win32_Service -Filter "Name='$serviceName'"
    if (-not $service) { throw 'Host service was not registered with SCM.' }
    if ($service.StartMode -ne 'Manual') { throw "Expected Manual start mode, got $($service.StartMode)." }
    if ($service.StartName -ne 'NT AUTHORITY\LocalService') { throw "Unexpected service identity: $($service.StartName)." }
    if (-not (Test-Path -LiteralPath (Join-Path $InstallDirectory 'factor-easypro-host.exe'))) {
        throw 'Installed Host executable is missing.'
    }

    $databaseUrl = "postgres://postgres:$postgresPassword@127.0.0.1:5432/$databaseName"
    $serviceEnvironment = @(
        "FACTOR_HOST_DATABASE_URL=$databaseUrl",
        "FACTOR_HOST_API_TOKEN=$apiToken",
        "FACTOR_HOST_BIND=127.0.0.1:$Port"
    )
    New-ItemProperty -Path $serviceRegistryPath -Name 'Environment' -PropertyType MultiString -Value $serviceEnvironment -Force | Out-Null

    $registeredEnvironment = (Get-ItemProperty -Path $serviceRegistryPath -Name 'Environment').Environment
    foreach ($required in $serviceEnvironment) {
        if ($registeredEnvironment -notcontains $required) {
            throw "Service-specific environment was not persisted: $($required.Split('=')[0])."
        }
    }

    Start-Service -Name $serviceName
    (Get-Service -Name $serviceName).WaitForStatus('Running', [TimeSpan]::FromSeconds(60))

    $readyUri = "http://127.0.0.1:$Port/health/ready"
    $liveUri = "http://127.0.0.1:$Port/health/live"
    $deadline = (Get-Date).AddSeconds(45)
    $ready = $false
    do {
        try {
            $health = Invoke-RestMethod -Uri $readyUri -Method Get -TimeoutSec 3
            if ($health.status -eq 'ready') {
                $ready = $true
                break
            }
        } catch {
            Start-Sleep -Seconds 1
        }
    } while ((Get-Date) -lt $deadline)

    if (-not $ready) {
        throw 'Windows Host service reported Running but /health/ready did not become ready.'
    }
    $live = Invoke-RestMethod -Uri $liveUri -Method Get -TimeoutSec 3
    if ($live.status -ne 'live') { throw 'Windows Host liveness endpoint did not return live.' }

    $migrationCount = & $script:psql -X -t -A -v ON_ERROR_STOP=1 -h 127.0.0.1 -U postgres -d $databaseName -c 'SELECT COUNT(*) FROM _sqlx_migrations'
    if ($LASTEXITCODE -ne 0 -or [int]("$migrationCount".Trim()) -lt 1) {
        throw 'Host service did not apply its SQLx migrations to the test database.'
    }

    Write-Host "Windows Host runtime verified: service Running, $migrationCount SQLx migrations applied, /health/ready=ready, /health/live=live."

    Stop-Service -Name $serviceName
    (Get-Service -Name $serviceName).WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
    $stopped = Get-CimInstance Win32_Service -Filter "Name='$serviceName'"
    if (-not $stopped -or $stopped.State -ne 'Stopped' -or $stopped.ExitCode -ne 0) {
        throw 'Windows Host service did not stop cleanly.'
    }

    & $uninstallScript
    if ($LASTEXITCODE -ne 0) { throw 'Windows Host service unregistration failed.' }
    $serviceInstalled = $false
    Start-Sleep -Seconds 2
    if (Get-CimInstance Win32_Service -Filter "Name='$serviceName'") {
        throw 'Windows Host service registration remains after uninstall.'
    }

    Remove-Item -LiteralPath $InstallDirectory -Recurse -Force -ErrorAction SilentlyContinue
    Write-Host 'Windows Host service stop and uninstall verified.'
}
finally {
    if (Get-Service -Name $serviceName -ErrorAction SilentlyContinue) {
        $current = Get-Service -Name $serviceName
        if ($current.Status -ne 'Stopped') {
            Stop-Service -Name $serviceName -Force -ErrorAction SilentlyContinue
            (Get-Service -Name $serviceName).WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
        }
        if ($serviceInstalled -and (Test-Path -LiteralPath $uninstallScript)) {
            & $uninstallScript
        }
    }

    if ($databaseCreated -and $script:psql -and (Test-Path -LiteralPath $script:psql)) {
        try { Invoke-Psql -Database 'postgres' -Sql "DROP DATABASE IF EXISTS $databaseName" } catch { Write-Warning $_ }
    }
    if ($postgresServiceName -and -not $postgresWasRunning) {
        Stop-Service -Name $postgresServiceName -Force -ErrorAction SilentlyContinue
        if ($postgresOriginalStartType) {
            Set-Service -Name $postgresServiceName -StartupType $postgresOriginalStartType -ErrorAction SilentlyContinue
        }
    }
    Remove-Item Env:PGPASSWORD -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $InstallDirectory -Recurse -Force -ErrorAction SilentlyContinue
}
