# Run a built probe from a scheduled task (session 0, no desktop) and print its
# output. ssh.exe started below an sshd session hangs when its stderr is a pipe,
# so probes that spawn it cannot run straight from an SSH shell.
param([Parameter(Mandatory)][string]$Exe, [int]$Seconds = 120)
$ErrorActionPreference = 'Stop'
$log = "$Exe.log"
Remove-Item $log -ErrorAction SilentlyContinue
$action = New-ScheduledTaskAction -Execute cmd.exe -Argument "/c `"`"$Exe`" > `"$log`" 2>&1`""
$principal = New-ScheduledTaskPrincipal -UserId "$env:COMPUTERNAME\$env:USERNAME" -LogonType S4U
Register-ScheduledTask oms56-probe -Action $action -Principal $principal -Force | Out-Null
try {
    Start-ScheduledTask oms56-probe
    $end = (Get-Date).AddSeconds($Seconds)
    Start-Sleep -Milliseconds 500
    while ((Get-ScheduledTask oms56-probe).State -eq 'Running' -and (Get-Date) -lt $end) { Start-Sleep -Milliseconds 500 }
    $result = (Get-ScheduledTaskInfo oms56-probe).LastTaskResult
}
finally {
    Stop-ScheduledTask oms56-probe
    Unregister-ScheduledTask oms56-probe -Confirm:$false
}
Get-Content $log -Encoding UTF8
exit $result
