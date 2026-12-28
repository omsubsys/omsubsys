# Dot-source on Windows. Finds the pinned Blood, Clang and Git, by default in C:\dev\tools.
$tools = if ($env:OMSUBSYS_TOOLS) { $env:OMSUBSYS_TOOLS } else { 'C:\dev\tools' }
if (-not $env:BLOOD) { $env:BLOOD = "$tools\blood\v0.0.23\bin\blood.exe" }
if (-not $env:BLOOD_CC) { $env:BLOOD_CC = "$tools\llvm\bin\clang.exe" }
if (-not $env:BLOOD_GIT) { $env:BLOOD_GIT = "$tools\git\cmd\git.exe" }
$env:BLOOD_TOOLCHAIN = 'local'
# Where scripts/windows/linux-agents leaves them; build.ps1 packs what it finds.
if (-not $env:OMSUBSYS_LINUX_AGENTS -and (Test-Path "$tools\linux-agents")) { $env:OMSUBSYS_LINUX_AGENTS = "$tools\linux-agents" }
foreach ($p in $env:BLOOD, $env:BLOOD_CC, $env:BLOOD_GIT) { if (-not (Test-Path $p)) { throw "$p is missing" } }
$version = & $env:BLOOD --version
if ($version -notlike 'blood 0.0.23 *') { throw "Blood 0.0.23 is required; found $version" }
