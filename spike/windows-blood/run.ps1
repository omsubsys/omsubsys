# Build the probes and run the ones named. Each probe prints PASS/FAIL lines and
# exits non-zero on a failure.
param(
    [Parameter(Mandatory)][string]$Blood,
    [string]$Clang = 'clang.exe',
    [string]$Out = "$PSScriptRoot\out",
    [string[]]$Probe = @('hello', 'ffi', 'window', 'wmi', 'setup', 'threads', 'proc', 'extra'),
    [string]$Target,
    [switch]$BuildOnly
)
$ErrorActionPreference = 'Stop'
$env:BLOOD_CC = $Clang
$env:BLOOD_TOOLCHAIN = 'local'
New-Item -ItemType Directory -Force $Out | Out-Null
Set-Location $PSScriptRoot
$failed = @()
foreach ($name in $Probe) {
    Write-Output "== $name"
    $extra = if ($Target) { @('--target', $Target) } else { @() }
    & $Blood build "winspike.$name.main" -o "$Out\$name.exe" @extra
    if ($LASTEXITCODE) { $failed += "$name (build)"; continue }
    if ($BuildOnly) { continue }
    # See task.ps1: under sshd, ssh.exe hangs with a piped stderr.
    if ($name -eq 'proc' -and $env:SSH_CONNECTION) { & "$PSScriptRoot\task.ps1" -Exe "$Out\$name.exe" }
    else { & "$Out\$name.exe" }
    if ($LASTEXITCODE) { $failed += "$name (exit $LASTEXITCODE)" }
}
if ($failed) { Write-Output "FAILED: $($failed -join ', ')"; exit 1 }
