# Test the packages the Windows client uses: scripts\windows\test.ps1 [PACKAGE ...]
param([Parameter(ValueFromRemainingArguments)][string[]]$Package = @('omcore', 'panels', 'vmcontract', 'vmseed', 'win', 'winvm', 'wininput', 'winviewer', 'winclient', 'winclient_dev', 'winhyperv', 'winlocalvm'))
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\env.ps1"
Push-Location "$PSScriptRoot\..\..\src"
try {
    cmd /c "`"$env:BLOOD`" pkg fetch 2>&1"
    if ($LASTEXITCODE) { throw 'blood pkg fetch failed' }
    $failed = @()
    foreach ($p in $Package) {
        Write-Output "== $p"
        # `blood test` refuses a package without tests, which is not a failure here.
        if (-not (Select-String -Path "$p\*.blood" -Pattern '^test ' -Quiet)) { Write-Output 'no tests'; continue }
        cmd /c "`"$env:BLOOD`" test $p 2>&1"
        if ($LASTEXITCODE) { $failed += $p }
    }
    if ($failed) { Write-Output "FAILED: $($failed -join ', ')"; exit 1 }
} finally { Pop-Location }
