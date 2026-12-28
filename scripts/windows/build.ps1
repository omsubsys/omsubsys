# Build a Windows program: scripts\windows\build.ps1 [-Out DIR] [-Target windows-arm64] [ENTRY=NAME.exe ...]
param([string]$Out = 'C:\dev\target\omsubsys-blood', [string]$Target, [string[]]$Program = @('winclient.main=omsubsys.exe', 'winviewer.main=omsubsys-viewer.exe', 'winhyperv_helper.main=omsubsys-hyperv-helper.exe'))
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\env.ps1"
# Runs on x86-64 processors older than v3 too.
$env:BLOOD_CPU = 'generic'
# Resolved here, while a relative path still means the caller's folder.
$agents = if ($env:OMSUBSYS_LINUX_AGENTS) { (Resolve-Path $env:OMSUBSYS_LINUX_AGENTS).Path }
New-Item -ItemType Directory -Force $Out | Out-Null
Push-Location "$PSScriptRoot\..\..\src"
try {
    cmd /c "`"$env:BLOOD`" pkg fetch 2>&1"
    if ($LASTEXITCODE) { throw 'blood pkg fetch failed' }
    # The launcher sends this to the machine to read app icons.
    Copy-Item remote\icons.py $Out
    Copy-Item ..\VERSION $Out
    # Set up access needs the installer and the Linux agents beside the launcher.
    Copy-Item remote\install-linux.sh $Out
    Remove-Item "$Out\linux-agents.tar" -ErrorAction SilentlyContinue
    if ($agents) {
        $names = foreach ($arch in 'aarch64', 'x86_64') {
            foreach ($agent in 'x11-bridge-agent', 'wayland-bridge-agent', 'omsubsys-server') {
                $file = "$agent-$arch"
                $want = (-split (Get-Content "$agents\$file.sha256" -Raw))[0]
                if ((Get-FileHash "$agents\$file" -Algorithm SHA256).Hash -ne $want) { throw "checksum mismatch for $file" }
                $file; "$file.sha256"
            }
        }
        # Named one by one: the installer extracts bare names, so no "./" prefix.
        & "$env:SystemRoot\System32\tar.exe" -cf "$Out\linux-agents.tar" -C $agents $names
        if ($LASTEXITCODE) { throw 'cannot pack the Linux agents' }
    }
    foreach ($p in $Program) {
        $entry, $name = $p -split '=', 2
        $cross = if ($Target) { "--target $Target" }
        cmd /c "`"$env:BLOOD`" build $entry -o `"$Out\$name`" $cross 2>&1"
        if ($LASTEXITCODE) { throw "building $entry failed" }
        if ($name -eq 'omsubsys.exe') { & "$PSScriptRoot\set-icon.ps1" "$Out\$name" "$PSScriptRoot\..\..\packaging\omarchy-icon.png" }
        if ($name -eq 'omsubsys-hyperv-helper.exe') { & "$PSScriptRoot\require-admin.ps1" "$Out\$name" }
    }
} finally { Pop-Location }
