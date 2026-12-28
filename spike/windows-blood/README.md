# OMS-56: can Blood build the Windows app?

Throwaway probes, not a port. Each `winspike.<name>.main` prints `PASS`, `FAIL`,
`SKIP` or `NOTE` lines and exits non-zero on a failure. They only read system
state.

| Probe | What it exercises |
| --- | --- |
| `hello` | build and run |
| `ffi` | struct layouts, wide strings, callbacks from Windows, also on a foreign thread |
| `window` | window procedure, Direct2D frame with pixel read-back, input and DPI messages |
| `wmi` | COM, BSTR, VARIANT, SAFEARRAY, WMI queries and a method call |
| `setup` | services, token, registry, SID lookup, `ShellExecuteExW`, DISM |
| `threads` | worker threads and tasks beside a message loop |
| `proc` | `ssh.exe` and binary pipes through `std.sys` |
| `extra` | named pipes, mutex, Job Object, DPAPI, random bytes |

Needs Blood 0.0.23 and Clang 16 or newer with `lld-link`, plus the MSVC build
tools and a Windows SDK:

```powershell
$blood = .\fetch-blood.ps1 -Dest $env:TEMP\blood
.\run.ps1 -Blood $blood -Clang 'C:\Program Files\LLVM\bin\clang.exe'
```

`cpu.ps1` checks which CPUs the compiler and its output need, with Intel SDE.
`window.exe --desktop` also drives the window with real input; run it only in a
desktop session nobody is using. CI: `.github/workflows/windows-spike.yml`.
