# Put the pinned Blood, Clang and Git in C:\dev\tools, where env.ps1 looks:
#   scripts\windows\provision-tools.ps1 [-Dest DIR]
# Safe to rerun: what is already there stays. Linking also needs the MSVC build
# tools and Windows SDK, which this does not install.
param([string]$Dest = $(if ($env:OMSUBSYS_TOOLS) { $env:OMSUBSYS_TOOLS } else { 'C:\dev\tools' }))
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

# Blood has no ARM64 Windows build: the x64 one runs under emulation there.
$arm = $env:PROCESSOR_ARCHITECTURE -eq 'ARM64'
$blood = @{
    url = 'https://github.com/anomalyco/blood/releases/download/v0.0.23/blood-0.0.23-windows-x86_64.zip'
    sha = '5db3eb5c56217271f373b0000e5e6f8943a2eb22bf043af9d9da8aa95a2869dc'
}
$llvmArch, $llvmSha = if ($arm) { 'aarch64', 'de718c58ebbc5f61d58c17b90457fcf42983bc2c4a4aba3e010d108713bfd7f1' }
    else { 'x86_64', 'd96c2cc1736f4eb7fa43cb9bbdf56d93551a9ae0a9aadb9c99c3c3b2b712a234' }
$llvm = @{
    url = "https://github.com/llvm/llvm-project/releases/download/llvmorg-22.1.8/clang%2Bllvm-22.1.8-$llvmArch-pc-windows-msvc.tar.xz"
    sha = $llvmSha
}
$gitArch, $gitSha = if ($arm) { 'arm64', '84ae1d8b39131a6ad363004a3681cc9fa7490ce8eb82bc4f956fa047a2701caf' }
    else { '64-bit', 'e9a9cad9be796c049d2bf709aadb728d85615011675b8e0c67548bda66f30d28' }
$git = @{
    url = "https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/MinGit-2.56.1.2-$gitArch.zip"
    sha = $gitSha
}

# Downloads into a folder of its own and checks the SHA-256 before anything reads it.
function Get-Pinned($item, $name) {
    $dir = New-Item -ItemType Directory -Force "$Dest\download"
    $file = "$dir\$name"
    Invoke-WebRequest $item.url -OutFile $file -UseBasicParsing
    $hash = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
    if ($hash -ne $item.sha) { Remove-Item $file; throw "checksum mismatch for ${name}: $hash" }
    $file
}

# Each tool is unpacked beside its place and then renamed, so a run that stops
# half way leaves nothing that looks installed.
function Install-Tool($folder, $check, $item, $name, [scriptblock]$unpack) {
    if (Test-Path "$folder\$check") { Write-Output "$folder is there"; return }
    $file = Get-Pinned $item $name
    $part = "$folder.part"
    Remove-Item -Recurse -Force $part, $folder -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $part | Out-Null
    & $unpack $file $part
    Move-Item $part $folder
    Remove-Item $file
    Write-Output "installed $folder"
}

New-Item -ItemType Directory -Force "$Dest\blood" | Out-Null
Install-Tool "$Dest\blood\v0.0.23" 'bin\blood.exe' $blood 'blood.zip' { param($file, $to) Expand-Archive $file -DestinationPath $to -Force }
# Only the compiler, linker and headers: the whole release is several gigabytes.
Install-Tool "$Dest\llvm" 'bin\clang.exe' $llvm 'llvm.tar.xz' {
    param($file, $to)
    & "$env:SystemRoot\System32\tar.exe" -xf $file -C $to --strip-components=1 '*/bin/clang.exe' '*/bin/lld.exe' '*/bin/lld-link.exe' '*/bin/llvm-objdump.exe' '*/bin/llvm-readobj.exe' '*/lib/clang/*'
    if ($LASTEXITCODE) { throw 'unpacking LLVM failed' }
}
Install-Tool "$Dest\git" 'cmd\git.exe' $git 'mingit.zip' { param($file, $to) Expand-Archive $file -DestinationPath $to -Force }
Remove-Item "$Dest\download" -ErrorAction SilentlyContinue
$global:LASTEXITCODE = 0
