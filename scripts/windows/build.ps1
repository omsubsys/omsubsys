# Build a Windows program: scripts\windows\build.ps1 [-Out DIR] [-Target windows-arm64] [ENTRY=NAME.exe ...]
param([string]$Out = 'C:\dev\target\omsubsys-blood', [string]$Target, [string[]]$Program = @('winclient.main=omsubsys.exe', 'winviewer.main=omsubsys-viewer.exe', 'winhyperv_helper.main=omsubsys-hyperv-helper.exe'))
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\env.ps1"
# Runs on x86-64 processors older than v3 too.
$env:BLOOD_CPU = 'generic'
New-Item -ItemType Directory -Force $Out | Out-Null
Push-Location "$PSScriptRoot\..\..\src"
try {
    cmd /c "`"$env:BLOOD`" pkg fetch 2>&1"
    if ($LASTEXITCODE) { throw 'blood pkg fetch failed' }
    # The launcher sends this to the machine to read app icons.
    Copy-Item remote\icons.py $Out
    # Set up access needs the installer and, from a release, the Linux agents.
    Copy-Item remote\install-linux.sh $Out
    if ($env:OMSUBSYS_LINUX_AGENTS) { tar.exe -cf "$Out\linux-agents.tar" -C $env:OMSUBSYS_LINUX_AGENTS . ; if ($LASTEXITCODE) { throw 'cannot pack the Linux agents' } }
    foreach ($p in $Program) {
        $entry, $name = $p -split '=', 2
        $cross = if ($Target) { "--target $Target" }
        cmd /c "`"$env:BLOOD`" build $entry -o `"$Out\$name`" $cross 2>&1"
        if ($LASTEXITCODE) { throw "building $entry failed" }
        if ($name -eq 'omsubsys.exe') { & "$PSScriptRoot\set-icon.ps1" "$Out\$name" "$PSScriptRoot\..\..\packaging\omarchy-icon.png" }
        if ($name -eq 'omsubsys-hyperv-helper.exe') { & "$PSScriptRoot\require-admin.ps1" "$Out\$name" }
    }
} finally { Pop-Location }
