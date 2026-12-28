# Which CPUs do the compiler and the programs it builds need? Builds `hello` and
# `window` with each BLOOD_CPU setting, counts AVX2-and-later instructions, then
# runs them and the compiler on emulated older CPUs with Intel SDE.
param(
    [Parameter(Mandatory)][string]$Blood,
    [string]$Clang = 'clang.exe',
    [Parameter(Mandatory)][string]$Objdump,
    [Parameter(Mandatory)][string]$Work
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$env:BLOOD_CC = $Clang
$env:BLOOD_TOOLCHAIN = 'local'
New-Item -ItemType Directory -Force "$Work\cpu" | Out-Null
$name = 'sde-external-10.17.0-2026-12-02-win'
# Intel's download page lists two SHA-512 sums; the served .tar.xz matches this one.
$tar = "$Work\$name.tar.xz"
if (-not (Test-Path $tar)) { curl.exe -sSfL -o $tar "https://downloadmirror.intel.com/934942/$name.tar.xz" }
$hash = (Get-FileHash $tar -Algorithm SHA512).Hash.ToLower()
if ($hash -ne '3d1e79e3c3506664eedcddd7d7c107a6806beb25ed5d21ec10a389af19f25c487cabd1d722dfeafac0741578b28a94dd7af178fe5bc837363cf4ada29b17104f') { throw "bad SDE checksum: $hash" }
if (-not (Test-Path "$Work\$name\sde.exe")) { tar.exe -xf $tar -C $Work }
$sde = "$Work\$name\sde.exe"

# Instructions that x86-64-v3 adds and a baseline CPU would fault on.
$v3 = '\t(v[a-z0-9]+|andn|bextr|blsi|blsmsk|blsr|bzhi|pdep|pext|rorx|sarx|shlx|shrx|mulx|lzcnt|tzcnt|movbe)[lqwd]?\t'
function Count-V3([string]$exe) { (& $Objdump -d --no-show-raw-insn $exe | Select-String -Pattern $v3).Count }

function Try-Run([string]$label, [string]$cpu, [string]$exe, [string[]]$arguments) {
    $text = & cmd.exe /c "`"$sde`" -$cpu -- `"$exe`" $($arguments -join ' ') 2>&1"
    $first = ($text | Where-Object { $_ } | Select-Object -First 2) -join ' / '
    "  $label on -${cpu}: exit $LASTEXITCODE  $first"
}

Set-Location $PSScriptRoot
foreach ($cpu in @('', 'generic', 'x86-64', 'x86-64-v2')) {
    $label = if ($cpu) { $cpu } else { 'default' }
    if ($cpu) { $env:BLOOD_CPU = $cpu } else { Remove-Item Env:BLOOD_CPU -ErrorAction SilentlyContinue }
    foreach ($probe in 'hello', 'ffi') {
        $exe = "$Work\cpu\$probe-$label.exe"
        & $Blood build "winspike.$probe.main" -o $exe | Out-Null
        if ($LASTEXITCODE) { throw "build failed: $probe BLOOD_CPU=$label" }
        "BLOOD_CPU=$label $probe.exe: $(Count-V3 $exe) instructions beyond baseline"
        foreach ($old in 'nhm', 'snb', 'hsw') { Try-Run "$probe.exe" $old $exe @() }
    }
}
Remove-Item Env:BLOOD_CPU -ErrorAction SilentlyContinue
"blood.exe: $(Count-V3 $Blood) instructions beyond baseline"
foreach ($old in 'nhm', 'snb', 'hsw') { Try-Run 'blood.exe --version' $old $Blood @('--version') }
# A cold build does far more than --version does. BLOOD_CPU=generic, so that the
# program it leaves behind can run on the CPU that built it.
$env:BLOOD_CPU = 'generic'
$cache = $env:BLOOD_CACHE_DIR
foreach ($old in 'nhm', 'snb') {
    $env:BLOOD_CACHE_DIR = "$Work\cpu\cache-$old"
    Remove-Item -Recurse -Force $env:BLOOD_CACHE_DIR -ErrorAction SilentlyContinue
    $exe = "$Work\cpu\built-on-$old.exe"
    Remove-Item $exe -ErrorAction SilentlyContinue
    Try-Run 'cold blood.exe build' $old $Blood @('build', 'winspike.ffi.main', '-o', "`"$exe`"")
    if (Test-Path $exe) { Try-Run 'the program it built' $old $exe @() }
}
$env:BLOOD_CACHE_DIR = $cache
