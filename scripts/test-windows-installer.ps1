# Only run in an empty, disposable GitHub-hosted Windows user profile.
$ErrorActionPreference = 'Stop'
$root = Join-Path $env:LOCALAPPDATA 'RavenTrace'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RAVENTRACE_RUNNER -ne 'github-hosted' -or (Test-Path $root)) {
    throw 'Installer check requires an empty GitHub-hosted profile'
}
$setup = (Get-Item 'target/dist/*-Setup.exe').FullName
$binary = Join-Path $root 'bin/raventrace-collector.exe'
$config = Join-Path $root 'config.toml'
New-Item -ItemType Directory -Path $root | Out-Null
(Get-Content config.toml -Raw).Replace('enabled = true', 'enabled = false') | Set-Content $config
function Invoke-RavenTraceSetup([string]$File) {
    $result = Start-Process -FilePath $File -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -PassThru -Wait
    if ($result.ExitCode -ne 0) { throw "Setup failed with exit code $($result.ExitCode)" }
}
Invoke-RavenTraceSetup $setup
$first = & $binary status --json | ConvertFrom-Json
if (!$first.device_id -or $first.sync_enabled -or $first.status -ne 'running') { throw 'Installation failed' }
& $binary stop
if ($LASTEXITCODE) { throw 'Could not pause scheduled collection' }
Invoke-RavenTraceSetup $setup
$second = & $binary status --json | ConvertFrom-Json
if ($first.device_id -ne $second.device_id -or $second.status -ne 'stopped') { throw 'Upgrade changed the installation' }
Invoke-RavenTraceSetup (Get-Item "$root\bin\unins*.exe").FullName
if ((Test-Path $binary) -or !(Test-Path "$root\collector.sqlite")) { throw 'Unexpected uninstall state' }
