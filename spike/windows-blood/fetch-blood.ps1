# Download a pinned Blood release for Windows x64, check its SHA-256 and unpack it.
param([string]$Dest = "$PWD\.blood", [string]$Version = '0.0.23')
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$pins = @{
    '0.0.23' = '5db3eb5c56217271f373b0000e5e6f8943a2eb22bf043af9d9da8aa95a2869dc'
    '0.0.25' = '5a1b0c39c73243f5371d05e60f9f9880255f1d8e3b5069a86c4c77f4bf81b914'
}
if (-not $pins[$Version]) { throw "no pinned checksum for Blood $Version" }
$name = "blood-$Version-windows-x86_64.zip"
New-Item -ItemType Directory -Force $Dest | Out-Null
$zip = Join-Path $Dest $name
if (-not (Test-Path $zip)) {
    Invoke-WebRequest "https://github.com/anomalyco/blood/releases/download/v$Version/$name" -OutFile $zip
}
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
if ($hash -ne $pins[$Version]) { throw "checksum mismatch for ${name}: $hash" }
$out = Join-Path $Dest "v$Version"
if (-not (Test-Path "$out\bin\blood.exe")) { Expand-Archive $zip -DestinationPath $out -Force }
Write-Output "$out\bin\blood.exe"
