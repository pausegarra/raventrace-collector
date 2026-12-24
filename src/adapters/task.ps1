$ErrorActionPreference = 'Stop'
$user = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$name = "RavenTrace Collector $($user.User.Value)"
$job = Get-ScheduledTask -TaskPath '\' -TaskName $name -ErrorAction SilentlyContinue
$action = $env:RAVENTRACE_ACTION
$binary = $env:RAVENTRACE_BINARY
if ($job -and $job.Actions[0].Execute -ne $binary) { throw 'Unexpected task executable' }
if ($action -eq 'remove') {
    if ($job) { Unregister-ScheduledTask -InputObject $job -Confirm:$false }
    'absent'
    exit
}
if ($action -in 'install', 'restart') {
    if (!(Test-Path -LiteralPath $binary -PathType Leaf)) { throw 'Run the Windows installer first' }
    $paused = $job -and $job.State -eq 'Disabled' -and $action -eq 'install'
    $run = New-ScheduledTaskAction -Execute $binary -Argument 'run'
    $interval = New-TimeSpan -Seconds ([int]$env:RAVENTRACE_INTERVAL)
    $trigger = New-ScheduledTaskTrigger -Once -At (Get-Date).Add($interval) -RepetitionInterval $interval
    $owner = New-ScheduledTaskPrincipal -UserId $user.Name -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -Disable:$paused
    $job = Register-ScheduledTask -TaskName $name -Action $run -Trigger $trigger -Settings $settings -Principal $owner -Force
    if (!$paused) { Start-ScheduledTask -InputObject $job }
} elseif ($action -ne 'state') {
    if (!$job) { throw 'Run the Windows installer first' }
    if ($action -eq 'stop') {
        $job = Disable-ScheduledTask -InputObject $job
        Stop-ScheduledTask -InputObject $job
    } elseif ($action -eq 'start' -and $job.State -eq 'Disabled') {
        $job = Enable-ScheduledTask -InputObject $job
        Start-ScheduledTask -InputObject $job
    }
}
if (!$job) { 'absent' } elseif ($job.State -eq 'Disabled') { 'stopped' } else { 'running' }
